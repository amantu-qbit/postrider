//! `mailboxes.export`: every mailbox becomes a file that other programs can read.
//!
//! What is on this device is copied. The rest comes from the server in small portions and with low priority, so
//! that reading goes on meanwhile, and is not kept here. A mailbox that is not completely known here is
//! listed by the server. Nothing in memory grows with the size of a mailbox, except the list of what the server
//! has from the same period.
//!
//! An export contains what was there when it began. What disappears in the meantime is left out.

mod fetch;
mod files;
mod listing;
mod mbox;

use super::long::{self, Progress, Server};
use crate::session::Session;
use fetch::{Found, Wanted};
use files::{Unfinished, new_folder};
use pr_store::StoredMessage;
use pr_types::api::{AppEvent, ExportMailboxReq, Mailbox, SavedPaths, View};
use pr_types::{AccountId, Error, ErrorKind, MailboxId, MailboxRole, MessageId, Result};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Messages of a mailbox that are read from the store at a time.
const PAGE: u32 = 500;
/// How long to wait for the address of a message that is just being moved.
const MOVED_WITHIN: Duration = Duration::from_secs(60);

/// `mailboxes.export`
pub(crate) async fn export(s: &Arc<Session>, req: ExportMailboxReq) -> Result<SavedPaths> {
    let folder = s.paths.check(&req.path)?;
    if !tokio::fs::metadata(&folder).await.is_ok_and(|m| m.is_dir()) {
        return Err(Error::invalid(
            "This folder does not exist any more. Choose another one.",
        ));
    }
    let export = Export::new(s, &req, folder).await?;
    let done = long::run(
        s,
        |m| &m.export,
        "Another export is still running. Wait until it has finished.",
        |_| export.run(),
    )
    .await?;
    done.ok_or_else(|| {
        Error::cancelled("The export was stopped. Files that were complete have been kept.")
    })
}

/// `mailboxes.cancel_export`
pub(crate) async fn cancel_export(s: &Arc<Session>) -> Result<()> {
    s.mailboxes.export.stop().await;
    Ok(())
}

struct Export {
    s: Arc<Session>,
    account: AccountId,
    /// Chosen by the user.
    folder: PathBuf,
    /// The name of the folder that everything goes into, if it is a whole account.
    inside: Option<String>,
    mailboxes: Vec<Mailbox>,
    /// All of the account, for the folders that are made for them.
    all: Vec<Mailbox>,
    made: HashMap<Option<MailboxId>, PathBuf>,
    progress: Progress,
    server: Server,
    /// How long we are ready to wait for messages that are just being moved.
    patience: Duration,
    /// So many messages in a row could not be had because of the connection.
    unlucky: u32,
    /// Messages that have disappeared since they were listed.
    gone: u32,
    /// Messages that exist, but could not be had.
    withheld: u32,
    /// There may be more messages that nobody has listed.
    unlisted: bool,
}

/// The file of one mailbox, which is made when there is something to write.
struct Out {
    folder: PathBuf,
    file: Option<Unfinished>,
    /// Messages to be asked for next, and their size.
    wanted: Vec<Wanted>,
    size: u64,
}

impl Out {
    async fn mbox(&mut self) -> Result<&mut mbox::Mbox> {
        if self.file.is_none() {
            self.file = Some(Unfinished::create(&self.folder).await?);
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| Error::internal("There is no file"))?;
        Ok(&mut file.mbox)
    }
}

impl Export {
    async fn new(s: &Arc<Session>, req: &ExportMailboxReq, folder: PathBuf) -> Result<Self> {
        let a = s.account(req.account_id)?;
        let mut all = s.store.mailboxes().await?;
        all.retain(|m| m.account_id == a.id);
        let mailboxes: Vec<Mailbox> = match req.mailbox_id {
            Some(id) => {
                let m = all
                    .iter()
                    .find(|m| m.id == id)
                    .ok_or_else(|| Error::not_found("This one does not exist any more"))?;
                if !m.selectable {
                    return Err(Error::invalid(
                        "There can be no mail in this folder, only other folders",
                    ));
                }
                vec![m.clone()]
            }
            // Two of them are lists of messages that are in the others.
            None => {
                let is_place = |m: &&Mailbox| {
                    !matches!(m.role, Some(MailboxRole::Flagged | MailboxRole::Important))
                };
                all.iter()
                    .filter(|m| m.selectable)
                    .filter(is_place)
                    .cloned()
                    .collect()
            }
        };
        Ok(Self {
            account: a.id,
            folder,
            inside: req.mailbox_id.is_none().then(|| a.email.clone()),
            mailboxes,
            all,
            made: HashMap::new(),
            progress: Progress::new(s, |done, total, waits| AppEvent::ExportProgress {
                done,
                total,
                waits,
            }),
            server: Server::new(s, a.id, "Not all of this mail is on this device"),
            patience: MOVED_WITHIN,
            unlucky: 0,
            gone: 0,
            withheld: 0,
            unlisted: false,
            s: s.clone(),
        })
    }

    async fn run(mut self) -> Result<SavedPaths> {
        let mut paths = Vec::new();
        let result = self.write_all(&mut paths).await;
        tracing::info!(
            files = paths.len(),
            messages = self.progress.done,
            gone = self.gone,
            withheld = self.withheld,
            "export"
        );
        result.map_err(|e| {
            if paths.is_empty() {
                return e;
            }
            let what = e.message.trim_end_matches('.');
            Error {
                message: format!("{what}. Files that were complete have been kept."),
                ..e
            }
        })?;
        match self.withheld {
            0 if self.unlisted => Err(listing::unlisted()),
            0 => Ok(SavedPaths { paths }),
            1 => Err(Error::protocol(
                "The server did not give away one of the messages. All others have been exported.",
            )),
            n => Err(Error::protocol(format!(
                "The server did not give away {n} messages. All others have been exported."
            ))),
        }
    }

    async fn write_all(&mut self, paths: &mut Vec<String>) -> Result<()> {
        let mailboxes = std::mem::take(&mut self.mailboxes);
        for m in &mailboxes {
            self.progress.total += self.count(m.id).await?;
        }
        self.progress.tell();
        for m in &mailboxes {
            if let Some(file) = self.write(m).await? {
                let folder = self.folder_of(m).await?;
                let path = file.complete(folder, &m.name).await?;
                paths.push(path.to_string_lossy().into_owned());
            }
        }
        Ok(())
    }

    /// Messages of a mailbox that are known here.
    async fn count(&self, mailbox: MailboxId) -> Result<u32> {
        let (mut after, mut count) = (MessageId(0), 0);
        loop {
            let ids = self
                .s
                .store
                .messages_after(Some(self.account), Some(mailbox), after, PAGE)
                .await?;
            let Some(last) = ids.last() else {
                return Ok(count);
            };
            after = *last;
            count += u32::try_from(ids.len()).unwrap_or(0);
        }
    }

    /// Where the file of a mailbox goes. The folders of a whole account look like its mailboxes.
    async fn folder_of(&mut self, m: &Mailbox) -> Result<PathBuf> {
        let Some(name) = self.inside.clone() else {
            return Ok(self.folder.clone());
        };
        // Those above it, and the folder that has all of them.
        let mut path = vec![(None, name)];
        let above = |m: &Mailbox| self.all.iter().find(|p| Some(p.id) == m.parent_id);
        // No longer than there are mailboxes, even if a server puts two of them into each other.
        let mut chain: Vec<&Mailbox> = std::iter::successors(above(m), |m| above(m))
            .take(self.all.len())
            .collect();
        chain.reverse();
        path.extend(chain.into_iter().map(|m| (Some(m.id), m.name.clone())));
        let mut at = self.folder.clone();
        for (id, name) in path {
            at = match self.made.get(&id) {
                Some(there) => there.clone(),
                None => new_folder(at, &name).await?,
            };
            self.made.insert(id, at.clone());
        }
        Ok(at)
    }

    /// `None` if there is nothing in it.
    async fn write(&mut self, m: &Mailbox) -> Result<Option<Unfinished>> {
        let mut out = Out {
            folder: self.folder.clone(),
            file: None,
            wanted: Vec::new(),
            size: 0,
        };
        let coverage = self
            .s
            .store
            .view_coverage(View::Mailbox { mailbox_id: m.id })
            .await?;
        let is_whole = coverage.elsewhere.is_empty() && coverage.incomplete.is_empty();
        let mut last = MessageId(0);
        self.patience = MOVED_WITHIN;
        loop {
            let ids = self
                .s
                .store
                .messages_after(Some(self.account), Some(m.id), last, PAGE)
                .await?;
            let Some(end) = ids.last() else { break };
            last = *end;
            for id in ids {
                self.known(&mut out, id).await?;
            }
        }
        if !is_whole {
            self.unknown(&mut out, m.id, last).await?;
        }
        self.fetch(&mut out).await?;
        Ok(out.file)
    }

    /// Write a message that is known here. Its text may have to come from the server.
    async fn known(&mut self, out: &mut Out, id: MessageId) -> Result<()> {
        let m = match self.s.store.message(id).await {
            Err(e) if e.kind == ErrorKind::NotFound => {
                self.miss();
                return Ok(());
            }
            m => m?,
        };
        if self.copy(out, &m).await? {
            {
                self.progress.one();
                return Ok(());
            }
        }
        let m = if m.r#ref.is_some() {
            Found::At(Box::new(m))
        } else {
            self.find(id, None).await?
        };
        match m {
            Found::At(m) => match Wanted::known(*m) {
                Some(w) => self.want(out, w).await,
                None => {
                    self.withhold();
                    Ok(())
                }
            },
            Found::Gone => {
                self.miss();
                Ok(())
            }
            Found::Lost => {
                self.withhold();
                Ok(())
            }
        }
    }

    /// Whether the complete message is on this device.
    async fn copy(&mut self, out: &mut Out, m: &StoredMessage) -> Result<bool> {
        let Some(file) = self.s.store.raw(m.id).await? else {
            return Ok(false);
        };
        files::check_room(&self.folder, file.len()).await?;
        let mbox = out.mbox().await?;
        let damaged =
            |kind| tracing::warn!(message = m.id.0, ?kind, "a stored message cannot be read");
        let mut reader = match file.reader().await {
            Ok(r) => r,
            Err(e) => {
                damaged(e.kind);
                return Ok(false);
            }
        };
        mbox.begin(fetch::sender(&m.headers), m.received_at, m.flags)
            .await
            .map_err(files::disk)?;
        let mut buffer = vec![0; 64 << 10];
        loop {
            let n = match reader.read(&mut buffer).await {
                Ok(n) => n,
                Err(_) => {
                    damaged(ErrorKind::Storage);
                    mbox.forget().await.map_err(files::disk)?;
                    return Ok(false);
                }
            };
            let Some(some) = buffer.get(..n).filter(|b| !b.is_empty()) else {
                break;
            };
            mbox.write_all(some).await.map_err(files::disk)?;
        }
        mbox.end().await.map_err(files::disk)?;
        Ok(true)
    }
}
