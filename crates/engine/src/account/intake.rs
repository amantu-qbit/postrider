//! From what a server reports to what the store keeps.

use super::Account;
use super::answer::Arriving;
use super::read::{self, Reading};
use crate::arrivals::{self, News};
use crate::compute::compute;
use crate::filters;
use crate::session::Session;
use async_trait::async_trait;
use pr_mime::AuthServer;
use pr_store::{Batch, Change, IncomingMessage, NewFile, Pass, Store};
use pr_types::{
    BackfillReport, Error, RemoteChange, RemoteMessage, Result, SyncBatch, SyncContext, SyncReport,
    SyncScope, SyncState, Timestamp, UidSet,
};
use std::sync::{Arc, Mutex, PoisonError};

/// Bring one scope up to date, or one step closer to it. Waits for the turn.
pub(super) async fn sync(
    session: &Arc<Session>,
    account: &Arc<Account>,
    scope: &SyncScope,
) -> Result<SyncReport> {
    let turn = account.turn().await;
    let pass = session.store.begin_sync(account.id, scope).await?;
    filters::syncs(session, account.id, scope).await;
    let intake = Intake::new(session, account, scope, pass);
    let result = account
        .answer(&intake.arriving, account.link.provider.sync(scope, &intake))
        .await;
    if let Ok(report) = &result {
        session.tell(session.store.end_sync(&intake.pass, report.more).await?);
    }
    drop(turn);
    // Also after an error: what has been stored will not be new the next time.
    let news = intake.news.into_inner();
    let goes_on = result.as_ref().is_ok_and(|report| report.more);
    arrivals::announce(session, account, scope, news, goes_on).await;
    filters::synced(session, account.id, scope, goes_on || result.is_err());
    result
}

/// Fetch one portion of older mail. Waits for the turn.
pub(super) async fn backfill(
    session: &Arc<Session>,
    account: &Arc<Account>,
    scope: &SyncScope,
) -> Result<BackfillReport> {
    let _turn = account.turn().await;
    let pass = session.store.begin_backfill(account.id, scope).await?;
    let intake = Intake::new(session, account, scope, pass);
    let report = account
        .answer(
            &intake.arriving,
            account.link.provider.backfill(scope, &intake),
        )
        .await?;
    session.tell(
        session
            .store
            .end_backfill(&intake.pass, report.done)
            .await?,
    );
    Ok(report)
}

/// One call of a provider's `sync` or `backfill`, as seen by the provider.
struct Intake<'a> {
    session: &'a Arc<Session>,
    account: &'a Arc<Account>,
    scope: &'a SyncScope,
    pass: Pass,
    state: Mutex<Option<SyncState>>,
    news: tokio::sync::Mutex<News>,
    arriving: Arriving,
}

impl<'a> Intake<'a> {
    fn new(
        session: &'a Arc<Session>,
        account: &'a Arc<Account>,
        scope: &'a SyncScope,
        pass: Pass,
    ) -> Self {
        let state = Mutex::new(pass.state.clone());
        let news = tokio::sync::Mutex::default();
        Self {
            session,
            account,
            scope,
            pass,
            state,
            news,
            arriving: Arriving::default(),
        }
    }
}

#[async_trait]
impl SyncContext for Intake<'_> {
    fn state(&self) -> Option<SyncState> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let _storing = self.arriving.storing();
        let only_copy = self.account.caps().drop_box;
        let state = batch.state.clone();
        let again = batch
            .changes
            .iter()
            .any(|c| matches!(c, RemoteChange::ResetMailbox { .. }));
        let batch = take_in(
            &self.session.store,
            batch,
            self.account.auth_server(),
            only_copy,
        )
        .await?;
        let applied = self.session.store.apply_batch(&self.pass, batch).await?;
        if state.is_some() {
            *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        }
        self.account.has_received(applied.report.added);
        if applied.unknown_mailboxes {
            self.account.mailbox_appeared();
        }
        if again {
            // Its older mail is to be fetched again, too.
            self.account.selection_changed();
        }
        let mut changes = applied.changes;
        if !applied.new.is_empty() {
            // Before anybody hears of them, so that they appear where the rules want them.
            let mut news = self.news.lock().await;
            changes.merge(arrivals::process(self.session, self.account, &mut news).await);
        }
        self.session.tell(changes);
        Ok(())
    }

    async fn known_uids(&self, mailbox: &str, uidvalidity: u32) -> Result<UidSet> {
        self.session
            .store
            .known_uids(self.account.id, mailbox, uidvalidity)
            .await
    }

    async fn known_ids(&self) -> Result<Vec<String>> {
        self.session.store.known_ids(self.account.id).await
    }

    /// Headers of everything are kept: they are small, and lists and search would have holes.
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }

    fn progress(&self, done: u64, total: Option<u64>) {
        drop(self.arriving.storing());
        self.account.status.progress(&self.scope.id, done, total);
    }

    fn is_cancelled(&self) -> bool {
        self.account.tasks.stopping()
    }
}

/// Parse what has to be parsed.
pub(crate) async fn take_in(
    store: &Store,
    batch: SyncBatch,
    server: Option<AuthServer>,
    only_copy: bool,
) -> Result<Batch> {
    let state = batch.state;
    let read = compute(move || {
        let change = |c| change(c, server.as_ref(), only_copy);
        batch.changes.into_iter().map(change).collect::<Vec<_>>()
    })
    .await?;
    let mut changes = Vec::with_capacity(read.len());
    for (mut change, raw) in read {
        if let (Change::Upsert(m), Some(raw)) = (&mut change, raw) {
            m.raw = Some(keep(store, &raw, only_copy).await?);
        }
        changes.push(change);
    }
    Ok(Batch {
        changes,
        state,
        durable: only_copy,
    })
}

/// Write a complete message to a file that belongs to nothing yet.
pub(super) async fn keep(store: &Store, raw: &[u8], durable: bool) -> Result<NewFile> {
    let mut file = store.create_file()?;
    tokio::io::AsyncWriteExt::write_all(&mut file, raw)
        .await
        .map_err(|_| Error::storage("A message could not be written to the disk"))?;
    file.finish(durable).await
}

fn change(
    c: RemoteChange,
    server: Option<&AuthServer>,
    only_copy: bool,
) -> (Change, Option<bytes::Bytes>) {
    let c = match c {
        RemoteChange::Upsert(m) => {
            let (m, raw) = message(*m, server, only_copy);
            return (Change::Upsert(Box::new(m)), raw);
        }
        RemoteChange::Mailbox(m) => Change::Mailbox(m),
        RemoteChange::Update {
            r#ref,
            flags,
            mailboxes,
        } => Change::Update {
            r#ref,
            flags,
            mailboxes,
        },
        RemoteChange::Remove(r) => Change::Remove(r),
        RemoteChange::RetainUids {
            mailbox,
            uidvalidity,
            range,
            present,
        } => Change::RetainUids {
            mailbox,
            uidvalidity,
            range,
            present,
        },
        RemoteChange::RetainIds {
            from,
            until,
            present,
        } => Change::RetainIds {
            from,
            until,
            present,
        },
        RemoteChange::ResetMailbox {
            mailbox,
            uidvalidity,
        } => Change::ResetMailbox {
            mailbox,
            uidvalidity,
        },
    };
    (c, None)
}

/// Read a message as far as it came, and what of it has to be kept as it is. One that cannot be read
/// must not stop those behind it.
fn message(
    mut m: RemoteMessage,
    server: Option<&AuthServer>,
    only_copy: bool,
) -> (IncomingMessage, Option<bytes::Bytes>) {
    let headers = read::guarded(|| read::headers(&m.headers)).unwrap_or_default();
    let content = m.content.take();
    let mut out = IncomingMessage::new(m, headers);
    // A row keeps the first one it gets. If the server could not read the message, that is ours, which comes
    // with the text.
    out.preview = out.preview.filter(|p| is_readable(p));
    out.preview = read::guarded(|| {
        out.preview
            .as_deref()
            .map(|p| pr_mime::without_attribution(p).to_owned())
    })
    .flatten();
    let mut raw = None;
    if let Some(content) = content {
        raw = read::raw_to_keep(&content, only_copy);
        match read::guarded(|| read::content(&out.parts, &content)) {
            Some(Reading {
                body,
                preview,
                parts,
                headers,
            }) => {
                out.body = Some(body);
                // That of the server is made with less care.
                out.preview = preview.or(out.preview);
                out.parts = parts.unwrap_or(out.parts);
                out.headers = headers.unwrap_or(out.headers);
            }
            // The next one to ask for the text finds out that there is none.
            None => tracing::warn!("a message could not be read"),
        }
    }
    let judged = read::guarded(|| {
        (
            pr_mime::classify(&out.headers),
            pr_mime::auth_verdict(&out.headers, server).dmarc == Some(true),
        )
    });
    (out.category, out.from_verified) = judged.unwrap_or_default();
    (out, raw)
}

/// If a server does not know the character set of a message, it puts a replacement character in the place
/// of every word.
pub(super) fn is_readable(preview: &str) -> bool {
    10 * preview.matches(char::REPLACEMENT_CHARACTER).count() <= preview.chars().count()
}
