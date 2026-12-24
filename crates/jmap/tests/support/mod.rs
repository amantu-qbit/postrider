//! What the tests have in common.

#![allow(dead_code, reason = "each test program uses its part")]

pub mod dice;
pub mod front;
pub mod moods;
pub mod raw;
pub mod script;
pub mod store;
pub mod watching;

use pr_jmap::JmapProvider;
use pr_net::{NetContext, NetOptions};
use pr_testbed::{Server, Testbed, User};
use pr_types::{
    BackfillReport, Credential, MailProvider, RemoteChange, RemoteMailbox, RemoteRef, Result,
    StaticCredential, SyncBatch, SyncContext, SyncReport, SyncScope,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use store::Store;

/// Trusts the servers of the testbed.
pub fn net(tb: &Testbed) -> NetContext {
    net_with(tb, Duration::from_secs(30))
}

pub fn net_with(tb: &Testbed, io_timeout: Duration) -> NetContext {
    let extra_roots = vec![tb.ca_der().to_vec().into()];
    NetContext::new(NetOptions {
        extra_roots,
        io_timeout,
        ..NetOptions::default()
    })
    .unwrap()
}

pub fn password(user: &User) -> Arc<StaticCredential> {
    Arc::new(StaticCredential(Credential::Password(
        user.password.clone().into(),
    )))
}

pub fn provider(tb: &Testbed, user: &User) -> JmapProvider {
    JmapProvider::new(
        net(tb),
        tb.jmap().session_url.clone(),
        user.name.clone(),
        password(user),
    )
}

/// A provider that reaches Stalwart through this port.
pub fn provider_at(tb: &Testbed, user: &User, port: u16, io_timeout: Duration) -> JmapProvider {
    let url = format!("https://{}:{port}/jmap/session", tb.host());
    JmapProvider::new(
        net_with(tb, io_timeout),
        url,
        user.name.clone(),
        password(user),
    )
}

/// A provider that talks to Stalwart in disguise.
pub fn provider_behind(tb: &Testbed, user: &User, front: &front::Front) -> JmapProvider {
    JmapProvider::new(
        net_with(tb, Duration::from_secs(10)),
        front.url(),
        user.name.clone(),
        password(user),
    )
}

pub fn user(tb: &Testbed, tag: &str) -> User {
    tb.user_on(Server::Stalwart, tag)
}

pub fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// A small message that no other test has.
pub fn mail(subject: &str, more: &str) -> Vec<u8> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let id = format!("{}.{n}.{}@test.example", std::process::id(), now());
    with_id(&id, subject, more)
}

/// `more`: further header lines, each with its line break.
pub fn with_id(id: &str, subject: &str, more: &str) -> Vec<u8> {
    format!(
        "From: Ada <ada@example.org>\r\nTo: Bob <bob@example.com>\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n\
         Date: Tue, 23 Dec 2026 10:00:00 +0000\r\n{more}Content-Type: text/plain; charset=utf-8\r\n\r\n\
         This is the text of {subject}.\r\n"
    )
    .into_bytes()
}

/// The only scope, for these mailboxes.
pub fn scope_of(p: &JmapProvider, mailboxes: &[RemoteMailbox]) -> SyncScope {
    let mut scopes = p.scopes(mailboxes);
    assert_eq!(scopes.len(), 1);
    scopes.remove(0)
}

/// Lists the mailboxes, as the engine does before a sync, and returns the scope for all it knows,
/// labels included.
pub async fn look(p: &JmapProvider, store: &Store) -> SyncScope {
    store.learn(&p.list_mailboxes().await.unwrap());
    scope_of(p, &store.mailboxes())
}

/// Nothing happens any more, so there is nothing to report and nothing to write. Stalwart joins
/// conversations a moment after it has answered, so it may take more than one look.
pub async fn assert_quiet(p: &JmapProvider, store: &Store, scope: &SyncScope) {
    let scope = store.current(scope);
    let mut news = Vec::new();
    for _ in 0..10 {
        let (state, commits) = {
            let inner = store.lock();
            (inner.state.clone(), inner.commits)
        };
        let changed = p.changed(&[(scope.clone(), state)]).await.unwrap();
        let report = sync(p, store, &scope).await.unwrap();
        let written = store.lock().commits - commits;
        if changed.is_empty() && report == SyncReport::default() && written == 0 {
            return;
        }
        news.push((changed, report, written));
    }
    panic!("always something new with {:?}: {news:?}", scope.mailboxes);
}

/// Syncs until the store claims to be where the server is, and returns what the server has there.
///
/// Stalwart joins conversations a moment after it has answered. So a message can get another id
/// between the answer that names it and the question about it, and then it takes another sync until
/// it is there.
pub async fn arrive(
    p: &JmapProvider,
    store: &Store,
    scope: &SyncScope,
    raw: &raw::Raw,
) -> BTreeMap<String, raw::Truth> {
    for _ in 0..20 {
        sync(p, store, scope).await.unwrap();
        let state = store.lock().state.clone().unwrap();
        let state: serde_json::Value = serde_json::from_slice(&state.0).unwrap();
        let truth = raw.everything().await;
        // It only moves forward, so it was there all the time.
        if state["email"] == raw.state().await {
            return truth;
        }
    }
    panic!("the server does not come to rest");
}

/// Syncs until there is nothing more to do.
pub async fn sync(p: &JmapProvider, store: &Store, scope: &SyncScope) -> Result<SyncReport> {
    let mut all = SyncReport::default();
    loop {
        let scope = store.current(scope);
        let report = p.sync(&scope, &store.context(&scope)).await?;
        all.added += report.added;
        all.updated += report.updated;
        all.removed += report.removed;
        if !report.more {
            return Ok(all);
        }
    }
}

pub async fn backfill(
    p: &JmapProvider,
    store: &Store,
    scope: &SyncScope,
) -> Result<BackfillReport> {
    let mut all = BackfillReport::default();
    loop {
        let scope = store.current(scope);
        let report = p.backfill(&scope, &store.context(&scope)).await?;
        all.added += report.added;
        if report.done {
            return Ok(BackfillReport { done: true, ..all });
        }
    }
}

/// The store learns of a message without a sync, as after a search.
pub async fn find(p: &JmapProvider, store: &Store, scope: &SyncScope, id: &str) {
    let found = p
        .fetch_messages(&[RemoteRef::Id(id.to_owned())])
        .await
        .unwrap();
    let changes = found
        .into_iter()
        .map(|m| RemoteChange::Upsert(Box::new(m)))
        .collect();
    store
        .context(scope)
        .commit(SyncBatch {
            changes,
            state: None,
        })
        .await
        .unwrap();
}

/// Everything the engine does until the store has all mail.
pub async fn catch_up(p: &JmapProvider, store: &Store) -> SyncScope {
    let scope = look(p, store).await;
    sync(p, store, &scope).await.unwrap();
    backfill(p, store, &scope).await.unwrap();
    // Whatever has happened in the meantime.
    sync(p, store, &scope).await.unwrap();
    scope
}
