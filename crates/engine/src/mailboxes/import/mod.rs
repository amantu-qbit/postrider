//! `mailboxes.import`: mail from the files of other programs goes into a mailbox.
//!
//! The messages are put on the server, one after the other, and come from there with the next sync like all others.
//! So every device has them, and nothing here has to remember what is still to be uploaded. Only the mail of a drop
//! box stays on this device. What the mailbox has already is left out: an import that was interrupted is simply
//! done again.
//!
//! Mail that is imported is not new mail, unless it has arrived in the inbox within the last day: the store decides
//! that by the time at which the message was received, as with everything that turns up in the inbox.

mod file;
mod message;

use super::long::{self, Progress, Server};
use crate::account::{Account, take_in};
use crate::compute::compute;
use crate::session::Session;
use file::MailFile;
use message::{Message, Nothing, unreadable};
use pr_store::Change;
use pr_types::api::{AppEvent, ImportMailReq, ImportMailRes, View};
use pr_types::{
    Error, ErrorKind, HeaderData, MailboxId, MailboxKind, MailboxRole, RemoteChange, RemoteContent,
    RemoteFlags, RemoteMessage, RemoteOp, RemoteRef, Result, SyncBatch,
};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// So many messages in a row that could not be imported: that is not because of the messages.
const HOPELESS: u32 = 12;
/// One that was tried again and again because of the connection counts as so many of them.
const UNREACHABLE: u32 = 4;
/// How often the mailbox is synced while more is coming.
const SHOW_EVERY: Duration = Duration::from_secs(2);

/// `mailboxes.import`
pub(crate) async fn import(s: &Arc<Session>, req: ImportMailReq) -> Result<ImportMailRes> {
    let files = req
        .paths
        .iter()
        .map(|p| s.paths.check(p))
        .collect::<Result<Vec<_>>>()?;
    if files.is_empty() {
        return Err(Error::invalid("Choose a file with mail first"));
    }
    let place = Place::find(s, req.mailbox_id).await?;
    let done = Arc::new(AtomicU32::new(0));
    let count = done.clone();
    let work = |stop| Import::new(s, place, done, stop).run(files);
    let result = long::run(
        s,
        |m| &m.import,
        "Another import is still running. Wait until it has finished.",
        work,
    )
    .await;
    match result {
        Ok(Some(res)) => Ok(res),
        Ok(None) => Err(so_far(Error::cancelled("The import was stopped"), &count)),
        Err(e) => Err(so_far(e, &count)),
    }
}

/// `mailboxes.cancel_import`
pub(crate) async fn cancel_import(s: &Arc<Session>) -> Result<()> {
    s.mailboxes.import.stop().await;
    Ok(())
}

/// What has been imported stays, and the user has to know that.
fn so_far(e: Error, count: &AtomicU32) -> Error {
    let done = match count.load(Ordering::Relaxed) {
        0 => return e,
        1 => "One message has been imported".to_owned(),
        n => format!("{n} messages have been imported"),
    };
    let what = e.message.trim_end_matches('.');
    Error {
        message: format!("{what}. {done}. Import the same files again to get the rest."),
        ..e
    }
}

/// What the last import has put into a mailbox. The next sync brings it, but whoever stops an import may start it
/// again before that.
#[derive(Default)]
pub(super) struct Uploaded(Mutex<(Option<MailboxId>, HashSet<u64>)>);

impl Uploaded {
    fn lock(&self) -> MutexGuard<'_, (Option<MailboxId>, HashSet<u64>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn hash(message_id: &str) -> u64 {
        let mut h = DefaultHasher::new();
        message_id.hash(&mut h);
        h.finish()
    }
    /// From here on only what goes into this mailbox counts.
    fn begin(&self, mailbox: MailboxId) {
        let mut last = self.lock();
        if last.0 != Some(mailbox) {
            *last = (Some(mailbox), HashSet::new());
        }
    }
    fn note(&self, message_id: &str) {
        self.lock().1.insert(Self::hash(message_id));
    }
    fn has(&self, message_id: &str) -> bool {
        self.lock().1.contains(&Self::hash(message_id))
    }
}

/// The mailbox that everything goes into.
struct Place {
    account: Arc<Account>,
    mailbox: MailboxId,
    /// The name it has on the server. `None` for the mailboxes of a drop box, which are on this device only.
    remote_id: Option<String>,
    /// Everything that is in it is known here, so nobody has to ask the server about it.
    is_known: bool,
}

impl Place {
    async fn find(s: &Arc<Session>, id: MailboxId) -> Result<Self> {
        let m = s.store.mailbox(id).await?;
        let account = s.account(m.account_id)?;
        let caps = account.caps();
        if !m.selectable {
            return Err(Error::invalid(
                "There can be no mail in this folder, only other folders",
            ));
        }
        if m.kind == MailboxKind::Label && !caps.multi_mailbox {
            return Err(Error::invalid(
                "In this account mail is in folders. Import it into one of them, and add the label then.",
            ));
        }
        if matches!(
            m.role,
            Some(MailboxRole::Flagged | MailboxRole::Important | MailboxRole::All)
        ) {
            return Err(Error::invalid(
                "Mail cannot be put into this one. Choose another.",
            ));
        }
        let remote_id = if caps.drop_box {
            None
        } else {
            let all = s.store.stored_mailboxes(m.account_id).await?;
            let there = all
                .into_iter()
                .find(|b| b.id == id)
                .map(|b| b.remote.remote_id);
            Some(there.ok_or_else(|| {
                Error::conflict("The server does not have this folder yet. Try again in a moment.")
            })?)
        };
        let coverage = s
            .store
            .view_coverage(View::Mailbox { mailbox_id: id })
            .await?;
        let is_known = coverage.elsewhere.is_empty() && coverage.incomplete.is_empty();
        Ok(Self {
            account,
            mailbox: id,
            remote_id,
            is_known,
        })
    }
}

struct Import {
    s: Arc<Session>,
    place: Place,
    server: Server,
    stop: CancellationToken,
    progress: Progress,
    /// For whoever has stopped it, or hears of an error.
    count: Arc<AtomicU32>,
    out: ImportMailRes,
    /// So many in a row could not be imported.
    unlucky: u32,
    shown: Instant,
}

impl Import {
    fn new(s: &Arc<Session>, place: Place, count: Arc<AtomicU32>, stop: CancellationToken) -> Self {
        Self {
            server: Server::new(s, place.account.id, "The messages go to the server"),
            progress: Progress::new(s, |done, total, waits| AppEvent::ImportProgress {
                done,
                total,
                waits,
            }),
            place,
            stop,
            count,
            out: ImportMailRes::default(),
            unlucky: 0,
            shown: Instant::now(),
            s: s.clone(),
        }
    }

    async fn run(mut self, files: Vec<PathBuf>) -> Result<ImportMailRes> {
        self.s.mailboxes.uploaded.begin(self.place.mailbox);
        let result = self.all(&files).await;
        self.show();
        let ImportMailRes {
            imported,
            present,
            refused,
            ..
        } = self.out;
        tracing::info!(files = files.len(), imported, present, refused, "import");
        result.map(|()| self.out)
    }

    async fn all(&mut self, files: &[PathBuf]) -> Result<()> {
        self.progress.tell();
        let mut mail = Vec::new();
        for path in files {
            match self.counted(path).await? {
                0 => self.refuse("There is no mail in one of the files. Postrider reads mbox files and single messages (.eml)."),
                n => {
                    self.progress.total = self.progress.total.saturating_add(n);
                    mail.push(path);
                }
            }
        }
        if mail.is_empty() {
            return Err(Error::invalid(
                "There is no mail in this file. Postrider reads mbox files and single messages (.eml).",
            ));
        }
        self.progress.tell();
        for path in mail {
            self.file(path).await?;
        }
        self.progress.tell();
        Ok(())
    }

    /// The number of messages in a file.
    async fn counted(&self, path: &Path) -> Result<u32> {
        let (path, stop) = (path.to_owned(), self.stop.clone());
        let count = move || {
            let Some(mut file) = MailFile::open(&path, stop)? else {
                return Ok(0);
            };
            let mut n = 0;
            while file.next()?.is_some() {
                n += 1;
            }
            Ok(n)
        };
        reading(count).await
    }

    async fn file(&mut self, path: &Path) -> Result<()> {
        let (path, stop) = (path.to_owned(), self.stop.clone());
        let mut file = reading(move || MailFile::open(&path, stop)).await?;
        while let Some(mut f) = file.take() {
            let now = self.s.now();
            let next = compute(move || {
                let next = f
                    .next()?
                    .map(|piece| Message::new(&f, piece, now))
                    .transpose()?;
                Ok::<_, std::io::Error>((f, next))
            });
            let (f, next) = next.await?.map_err(unreadable)?;
            file = match next {
                Some(m) => {
                    self.one(m).await?;
                    Some(f)
                }
                None => None,
            };
        }
        Ok(())
    }

    async fn one(&mut self, m: std::result::Result<Message, Nothing>) -> Result<()> {
        match m {
            Err(Nothing::Deleted) => {}
            Err(Nothing::Unreadable) => self.refuse("One of the messages cannot be read"),
            Ok(m)
                if self
                    .s
                    .store
                    .has_message(self.place.mailbox, m.message_id.clone())
                    .await? =>
            {
                self.out.present += 1
            }
            Ok(m) => {
                let result = match self.place.remote_id.clone() {
                    Some(remote_id) => self.upload(&m, remote_id).await,
                    None => self.keep(&m).await,
                };
                match result {
                    Ok(()) => {
                        self.unlucky = 0;
                        self.out.imported += 1;
                        self.count.store(self.out.imported, Ordering::Relaxed);
                        if self.shown.elapsed() >= self.s.pace(SHOW_EVERY) {
                            self.show();
                        }
                    }
                    Err(e) if e.kind == ErrorKind::NotFound => {
                        return Err(Error::not_found("The folder does not exist any more"));
                    }
                    Err(e) => {
                        self.unlucky += if e.is_transient() { UNREACHABLE } else { 1 };
                        // One that wants to be left alone for hours means all of them.
                        let is_for_all =
                            matches!(e.kind, ErrorKind::Storage | ErrorKind::RateLimited);
                        if e.kind.needs_user() || is_for_all || self.unlucky >= HOPELESS {
                            return Err(e);
                        }
                        self.refuse(&e.message);
                    }
                }
            }
        }
        self.progress.one();
        Ok(())
    }

    fn refuse(&mut self, why: &str) {
        self.out.refused += 1;
        self.out.reason.get_or_insert_with(|| why.to_owned());
    }

    /// Put a message on the server.
    async fn upload(&mut self, m: &Message, mailbox: String) -> Result<()> {
        let mut tries = 0;
        let uploaded = &self.s.mailboxes.uploaded;
        let mut may_be_there = !self.place.is_known || uploaded.has(&m.message_id);
        // Before it is tried: also what is stopped in the middle may have arrived.
        uploaded.note(&m.message_id);
        loop {
            let a = self.server.connected(&mut self.progress).await?;
            let op = RemoteOp::Append {
                mailbox: mailbox.clone(),
                message: m,
                flags: m.flags,
                received_at: Some(m.received_at),
                message_id: m.message_id.clone(),
                replace: None,
            };
            // What the user does meanwhile waits for one message at most.
            let turn = a.turn().await;
            let result = a.apply_again(&turn, op, may_be_there).await;
            drop(turn);
            match result {
                Ok(_) => {
                    self.server.answered(&a);
                    return Ok(());
                }
                Err(e) => {
                    self.server
                        .again(&mut self.progress, &a, &mut tries, e)
                        .await?
                }
            }
            // It may have it, although we have not heard so.
            may_be_there = true;
        }
    }

    /// Put a message into a mailbox that is on this device only.
    async fn keep(&mut self, m: &Message) -> Result<()> {
        let raw = m.whole().await?;
        let message = RemoteMessage {
            r#ref: RemoteRef::Id(String::new()),
            global_id: None,
            thread_key: None,
            mailboxes: Vec::new(),
            flags: RemoteFlags {
                known: pr_types::Flags::all(),
                set: m.flags,
            },
            revision: None,
            received_at: m.received_at,
            size: raw.len() as u64,
            headers: HeaderData::Parsed(Box::default()),
            parts: Vec::new(),
            preview: None,
            content: Some(RemoteContent::Raw(raw)),
        };
        let batch = SyncBatch {
            changes: vec![RemoteChange::Upsert(Box::new(message))],
            state: None,
        };
        let read = take_in(&self.s.store, batch, self.place.account.auth_server(), true).await?;
        for change in read.changes {
            if let Change::Upsert(m) = change {
                self.s
                    .tell(self.s.store.import_message(self.place.mailbox, *m).await?);
            }
        }
        Ok(())
    }

    /// Let the user see what has come so far.
    fn show(&mut self) {
        self.shown = Instant::now();
        if let Some(id) = &self.place.remote_id {
            // The account is another one if its settings have changed.
            self.s
                .account(self.place.account.id)
                .unwrap_or_else(|_| self.place.account.clone())
                .mailbox_changed(id);
        }
    }
}

/// Read from the disk, for as long as it takes.
async fn reading<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T> {
    let result = tokio::task::spawn_blocking(work).await;
    result
        .map_err(|_| Error::cancelled("The program is about to end"))?
        .map_err(unreadable)
}
