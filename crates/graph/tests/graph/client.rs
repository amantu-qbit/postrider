//! What the engine does with a provider, with a store in memory that follows the rules of the real
//! one: a message keeps its row when it loses its place, whoever names it again finds it, and what
//! is not in a list disappears only if the list covers its date.

use async_trait::async_trait;
use pr_graph::GraphProvider;
use pr_graph::mock::{GraphServer, Item, Mailbox};
use pr_net::{NetContext, NetOptions};
use pr_types::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// The token that is valid now, as the sign-in of an account has it.
pub struct Tokens {
    mailbox: Mailbox,
    token: Mutex<String>,
    pub renewed: AtomicU32,
}

#[async_trait]
impl CredentialSource for Tokens {
    async fn credential(&self) -> Result<Credential> {
        Ok(Credential::Bearer(
            self.token.lock().unwrap().clone().into(),
        ))
    }
    async fn invalidate(&self) {
        self.renewed.fetch_add(1, Ordering::Relaxed);
        *self.token.lock().unwrap() = self.mailbox.token();
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    /// Folders and labels. Empty for a message that has lost its place.
    pub at: BTreeSet<String>,
    pub flags: Flags,
    pub message: RemoteMessage,
}

#[derive(Default)]
struct Scope {
    state: Option<SyncState>,
    complete: bool,
}

#[derive(Default)]
struct Data {
    mailboxes: Vec<RemoteMailbox>,
    rows: HashMap<String, Row>,
    scopes: BTreeMap<String, Scope>,
}

/// The engine's side of an account.
pub struct Client {
    pub graph: GraphProvider,
    pub mailbox: Mailbox,
    pub tokens: Arc<Tokens>,
    data: Mutex<Data>,
    /// So many commits fail from now on, as when the disk is full.
    pub broken_commits: AtomicU32,
    /// Messages that were handed over in full, all in all.
    pub received: AtomicU32,
    /// A message is in a folder that is in no list yet.
    unknown_folder: AtomicBool,
}

/// What a scope sees of the store.
struct Context<'a> {
    client: &'a Client,
    scope: &'a SyncScope,
}

pub fn net() -> NetContext {
    NetContext::new(NetOptions::default()).unwrap()
}

impl Client {
    pub fn new(server: &GraphServer, mailbox: &Mailbox) -> Self {
        Self::at(&server.url(), mailbox)
    }

    /// Something else than the server itself answers.
    pub fn at(url: &str, mailbox: &Mailbox) -> Self {
        let token = Mutex::new(mailbox.token());
        let tokens = Arc::new(Tokens {
            mailbox: mailbox.clone(),
            token,
            renewed: AtomicU32::new(0),
        });
        Self {
            graph: GraphProvider::new(net(), tokens.clone())
                .with_base(url)
                .unwrap(),
            mailbox: mailbox.clone(),
            tokens,
            data: Mutex::default(),
            broken_commits: AtomicU32::new(0),
            received: AtomicU32::new(0),
            unknown_folder: AtomicBool::new(false),
        }
    }

    /// Gives up when nothing comes in for so long.
    pub fn impatient(server: &GraphServer, mailbox: &Mailbox, patience: Duration) -> Self {
        let client = Self::new(server, mailbox);
        let options = NetOptions {
            io_timeout: patience,
            ..NetOptions::default()
        };
        let net = NetContext::new(options).unwrap();
        let graph = GraphProvider::new(net, client.tokens.clone())
            .with_base(&server.url())
            .unwrap();
        Self { graph, ..client }
    }

    /// The program is started again: the store is still there, and nothing else is.
    pub fn restarted(self, server: &GraphServer) -> Self {
        Self {
            data: self.data,
            ..Self::new(server, &self.mailbox)
        }
    }

    /// Lets time pass for what is remembered on disk.
    pub fn advance(&self, seconds: i64) {
        fn earlier(v: &mut serde_json::Value, seconds: i64) {
            for (name, v) in v.as_object_mut().into_iter().flatten() {
                match v
                    .as_i64()
                    .filter(|_| matches!(name.as_str(), "retry" | "checked" | "since"))
                {
                    Some(t) => *v = (t - seconds).into(),
                    None => earlier(v, seconds),
                }
            }
        }
        for scope in self.data().scopes.values_mut() {
            if let Some(state) = &mut scope.state {
                let mut json: serde_json::Value = serde_json::from_slice(&state.0).unwrap();
                earlier(&mut json, seconds);
                state.0 = serde_json::to_vec(&json).unwrap();
            }
        }
    }

    /// Whether some folder does without the feed of changes at the moment.
    pub fn is_without_feed(&self) -> bool {
        let closed = |s: &SyncState| String::from_utf8_lossy(&s.0).contains(r#""closed""#);
        self.data()
            .scopes
            .values()
            .any(|s| s.state.as_ref().is_some_and(closed))
    }

    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap()
    }

    pub async fn list(&self) -> Result<()> {
        let list = self.graph.list_mailboxes().await?;
        let mut data = self.data();
        // Whatever was in a folder that is gone has lost its place.
        let known: HashSet<&str> = list.iter().map(|m| m.remote_id.as_str()).collect();
        for row in data.rows.values_mut() {
            row.at
                .retain(|m| m.starts_with("kw:") || known.contains(m.as_str()));
            if !row.at.iter().any(|m| !m.starts_with("kw:")) {
                row.at.clear();
            }
        }
        data.scopes.retain(|id, _| known.contains(id.as_str()));
        for scope in self.graph.scopes(&list) {
            data.scopes.entry(scope.id).or_default();
        }
        // The list does not contain labels, and does not have to.
        data.mailboxes.retain(|m| m.kind == MailboxKind::Label);
        data.mailboxes.splice(0..0, list);
        Ok(())
    }

    pub fn mailboxes(&self) -> Vec<RemoteMailbox> {
        self.data().mailboxes.clone()
    }

    pub fn scopes(&self) -> Vec<SyncScope> {
        self.graph.scopes(&self.mailboxes())
    }

    /// The scope of a folder, by its well-known name, path or id.
    pub fn scope(&self, folder: &str) -> SyncScope {
        let id = self.mailbox.folder(folder);
        self.scopes().into_iter().find(|s| s.id == id).unwrap()
    }

    pub fn is_complete(&self, scope: &SyncScope) -> bool {
        self.data()
            .scopes
            .get(&scope.id)
            .is_some_and(|s| s.complete)
    }

    fn context<'a>(&'a self, scope: &'a SyncScope) -> Context<'a> {
        Context {
            client: self,
            scope,
        }
    }

    /// One call of `sync`, with what the engine does about errors.
    pub async fn sync_once(&self, scope: &SyncScope) -> Result<SyncReport> {
        let result = self.graph.sync(scope, &self.context(scope)).await;
        self.reset_if_expired(scope, &result);
        result
    }

    pub async fn backfill_once(&self, scope: &SyncScope) -> Result<BackfillReport> {
        let result = self.graph.backfill(scope, &self.context(scope)).await;
        self.reset_if_expired(scope, &result);
        if result.as_ref().is_ok_and(|r| r.done)
            && let Some(s) = self.data().scopes.get_mut(&scope.id)
        {
            s.complete = true;
        }
        result
    }

    fn reset_if_expired<T>(&self, scope: &SyncScope, result: &Result<T>) {
        if result
            .as_ref()
            .is_err_and(|e| e.kind == ErrorKind::StateExpired)
            && let Some(s) = self.data().scopes.get_mut(&scope.id)
        {
            *s = Scope::default();
        }
    }

    pub async fn sync(&self, scope: &SyncScope) -> Result<()> {
        loop {
            match self.sync_once(scope).await {
                Ok(report) if report.more => {}
                Ok(_) => return Ok(()),
                Err(e) if e.kind == ErrorKind::StateExpired => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// All scopes with what is remembered about them.
    pub fn states(&self) -> Vec<(SyncScope, Option<SyncState>)> {
        let data = self.data();
        let state = |s: &SyncScope| data.scopes.get(&s.id).and_then(|s| s.state.clone());
        self.graph
            .scopes(&data.mailboxes)
            .into_iter()
            .map(|s| (state(&s), s))
            .map(|(a, b)| (b, a))
            .collect()
    }

    /// Asks what has changed and gets it. Returns the scopes that were named.
    pub async fn poll(&self) -> Result<Vec<String>> {
        let asked = self.states();
        let changed = self.graph.changed(&asked).await?;
        for (scope, _) in asked.iter().filter(|(s, _)| changed.contains(&s.id)) {
            match self.sync(scope).await {
                // The folder was deleted, which the next list will show.
                Err(e) if e.kind == ErrorKind::NotFound => {}
                result => result?,
            }
        }
        if self.unknown_folder.load(Ordering::Relaxed) {
            self.list().await?;
            self.unknown_folder.store(false, Ordering::Relaxed);
        }
        Ok(changed)
    }

    /// Until everything is here.
    pub async fn settle(&self) -> Result<()> {
        self.list().await?;
        self.poll().await?;
        for scope in self.scopes() {
            for _ in 0..1000 {
                if self.is_complete(&scope) {
                    break;
                }
                match self.backfill_once(&scope).await {
                    Err(e) if e.kind == ErrorKind::StateExpired => self.sync(&scope).await?,
                    Err(e) if e.kind == ErrorKind::NotFound => break,
                    Err(e) => return Err(e),
                    Ok(_) => {}
                }
            }
        }
        Ok(())
    }

    pub fn rows(&self) -> HashMap<String, Row> {
        self.data().rows.clone()
    }

    pub fn row(&self, id: &str) -> Row {
        self.data()
            .rows
            .get(id)
            .expect("the store has this message")
            .clone()
    }

    /// Ids of the messages in a folder, newest first.
    pub fn ids(&self, folder: &str) -> Vec<String> {
        let folder = self.mailbox.folder(folder);
        let data = self.data();
        let mut all: Vec<(i64, &String)> = Vec::new();
        all.extend(
            data.rows
                .iter()
                .filter(|(_, r)| r.at.contains(&folder))
                .map(|(id, r)| (r.message.received_at, id)),
        );
        all.sort_by(|a, b| b.cmp(a));
        all.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// What is different between the store and the server, for everything that is visible.
    pub fn differences(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut data = self.data();
        let data = &mut *data;
        let mut rows = std::mem::take(&mut data.rows);
        for folder in data
            .mailboxes
            .iter()
            .filter(|m| m.kind == MailboxKind::Folder)
        {
            for item in self.mailbox.messages(&folder.remote_id) {
                match rows.remove(&item.id) {
                    None => out.push(format!("{} is missing", describe(&item))),
                    Some(row) => {
                        if let Some(what) = differs(&row, &item) {
                            out.push(format!("{}: {what}", describe(&item)));
                        }
                        data.rows.insert(item.id, row);
                    }
                }
            }
        }
        for (id, row) in rows {
            if !row.at.is_empty() {
                out.push(format!("{} is still in {:?}", short(&id), row.at));
            }
            data.rows.insert(id, row);
        }
        out.sort();
        out
    }

    #[track_caller]
    pub fn assert_same(&self) {
        let all = self.differences();
        let some: Vec<_> = all.iter().take(20).collect();
        assert!(
            all.is_empty(),
            "{} messages are not as they are on the server: {some:#?}",
            all.len()
        );
    }
}

fn describe(item: &Item) -> String {
    let subject = String::from_utf8_lossy(&item.raw)
        .lines()
        .find_map(|l| l.strip_prefix("Subject: ").map(str::to_owned));
    format!("{:?} ({})", subject.unwrap_or_default(), short(&item.id))
}

/// The part of an id that differs.
pub fn short(id: &str) -> &str {
    id.get(20..28).unwrap_or(id)
}

/// The flags that a message has on the server.
pub fn flags_of(item: &Item) -> Flags {
    let mut flags = Flags::empty();
    flags.set(Flags::SEEN, item.read);
    flags.set(Flags::FLAGGED, item.flagged);
    flags.set(Flags::DRAFT, item.draft);
    flags.set(Flags::ANSWERED, matches!(item.last_verb, Some(102 | 103)));
    flags.set(Flags::FORWARDED, item.last_verb == Some(104));
    flags
}

fn differs(row: &Row, item: &Item) -> Option<String> {
    let labels = item.categories.iter().map(|c| format!("kw:{c}"));
    let at: BTreeSet<String> = labels.chain([item.folder.clone()]).collect();
    let flags = flags_of(item);
    if row.at != at {
        return Some(format!("is in {:?} and not in {at:?}", row.at));
    }
    // The server keeps only what was done last.
    let earlier = row.flags & (Flags::ANSWERED | Flags::FORWARDED);
    if row.flags != flags | earlier {
        return Some(format!("has {:?} and not {flags:?}", row.flags));
    }
    if row.message.received_at != item.received_at {
        return Some(format!(
            "came at {} and not at {}",
            row.message.received_at, item.received_at
        ));
    }
    let subject = pr_mime::parse_headers(&item.raw).subject;
    let known = headers(&row.message).subject;
    (known != subject).then(|| format!("has the subject {known:?}"))
}

/// The headers, in whatever form they came.
pub fn headers(m: &RemoteMessage) -> MessageHeaders {
    match &m.headers {
        HeaderData::Raw(raw) => pr_mime::parse_headers(raw),
        HeaderData::Parsed(headers) => (**headers).clone(),
    }
}

#[async_trait]
impl SyncContext for Context<'_> {
    fn state(&self) -> Option<SyncState> {
        self.client
            .data()
            .scopes
            .get(&self.scope.id)
            .and_then(|s| s.state.clone())
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        // Another task may run here, or the future may be dropped.
        tokio::task::yield_now().await;
        let broken = &self.client.broken_commits;
        if broken
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(Error::storage("The disk is full"));
        }
        assert!(
            batch.changes.len() <= 5000,
            "a batch of {} changes",
            batch.changes.len()
        );
        let mut data = self.client.data();
        let data = &mut *data;
        for change in batch.changes {
            self.apply(data, change);
        }
        if let (Some(state), Some(scope)) = (batch.state, data.scopes.get_mut(&self.scope.id)) {
            assert!(state.0.len() < 20_000, "a state of {} bytes", state.0.len());
            scope.state = Some(state);
        }
        Ok(())
    }

    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!("not for this server")
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        panic!("only for drop boxes")
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }
    fn progress(&self, done: u64, total: Option<u64>) {
        assert!(total.is_none_or(|t| done <= t), "{done} of {total:?}");
    }
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl Context<'_> {
    fn apply(&self, data: &mut Data, change: RemoteChange) {
        let is_folder = |id: &str| !id.starts_with("kw:");
        let known = |data: &mut Data, all: &[String]| {
            for m in all {
                if data.mailboxes.iter().any(|k| k.remote_id == *m) {
                    continue;
                }
                assert!(is_folder(m), "the label {m}, which nobody has heard of");
                // It exists, or it would not be named. The next list tells more.
                data.mailboxes.push(placeholder(m));
                self.client.unknown_folder.store(true, Ordering::Relaxed);
            }
        };
        match change {
            RemoteChange::Mailbox(m) => {
                // What a scope announces belongs to it, and when something is missing in its own
                // folder, it would be removed from that one as well.
                assert_eq!(m.kind, MailboxKind::Label, "a folder of another scope");
                if !data.mailboxes.iter().any(|k| k.remote_id == m.remote_id) {
                    data.mailboxes.push(*m);
                }
            }
            RemoteChange::Upsert(m) => {
                let RemoteRef::Id(id) = m.r#ref.clone() else {
                    panic!("an address of IMAP")
                };
                known(data, &m.mailboxes);
                assert_eq!(
                    m.mailboxes.iter().filter(|m| is_folder(m)).count(),
                    1,
                    "one folder"
                );
                self.client.received.fetch_add(1, Ordering::Relaxed);
                let at = m.mailboxes.iter().cloned().collect();
                let before = data.rows.get(&id).map_or(Flags::empty(), |r| r.flags);
                let flags = before.difference(m.flags.known).union(m.flags.set);
                data.rows.insert(
                    id,
                    Row {
                        at,
                        flags,
                        message: *m,
                    },
                );
            }
            RemoteChange::Update {
                r#ref: RemoteRef::Id(id),
                flags,
                mailboxes,
            } => {
                known(data, mailboxes.as_deref().unwrap_or_default());
                let Some(row) = data.rows.get_mut(&id) else {
                    return;
                };
                if let Some(f) = flags {
                    row.flags = row.flags.difference(f.known).union(f.set);
                }
                if let Some(m) = mailboxes {
                    row.at = m.into_iter().collect();
                }
            }
            RemoteChange::Remove(RemoteRef::Id(id)) => self.remove(data, &id),
            RemoteChange::RetainIds {
                from,
                until,
                present,
            } => {
                assert!(from < until, "{from}..{until}");
                let present: HashSet<String> = present.into_iter().collect();
                let covered = |r: &Row| {
                    (from..until).contains(&r.message.received_at) && r.at.contains(&self.scope.id)
                };
                let gone = data
                    .rows
                    .iter()
                    .filter(|(id, r)| covered(r) && !present.contains(*id));
                for id in gone.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
                    self.remove(data, &id);
                }
            }
            other => panic!("not for this server: {other:?}"),
        }
    }

    /// Unless it is somewhere else by now.
    fn remove(&self, data: &mut Data, id: &str) {
        if let Some(row) = data
            .rows
            .get_mut(id)
            .filter(|r| r.at.contains(&self.scope.id))
        {
            row.at.clear();
        }
    }
}

fn placeholder(id: &str) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: id.to_owned(),
        path: vec![id.to_owned()],
        parent: None,
        stable_id: None,
        role: None,
        kind: MailboxKind::Folder,
        selectable: true,
        subscribed: true,
        can_rename: false,
        can_delete: false,
        total: None,
        unread: None,
        color: None,
    }
}

/// A plain message.
pub fn mail(n: usize) -> String {
    format!(
        "Received: from mx.example by mail.example; Mon, 12 Nov 2018 10:01:02 +0000\r\n\
         From: Ann {n} <ann{n}@else.example>\r\nTo: me@here.example\r\nSubject: Message {n}\r\n\
         Date: Mon, 12 Nov 2018 10:01:02 +0000\r\nMessage-ID: <m{n}@else.example>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThis is message {n}.\r\n"
    )
}

pub const NOON: Timestamp = 1_790_000_000;

/// A server, and a mailbox with `n` messages in the inbox, one every ten minutes, the last at
/// [`NOON`].
pub async fn inbox_with(n: usize) -> (GraphServer, Client) {
    let server = GraphServer::start().await;
    let mailbox = server.user("me@here.example");
    for i in 0..n {
        mailbox.store("inbox", mail(i), NOON - 600 * (n - 1 - i) as i64);
    }
    let client = Client::new(&server, &mailbox);
    (server, client)
}

/// Waits until such a request arrives. Those of the past count as well, unless they have been taken
/// with [`GraphServer::requests`].
pub async fn seen(server: &GraphServer, request: &str) {
    while !server
        .requests()
        .iter()
        .any(|r| r.trim_start().starts_with(request))
    {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// Fails the test if a request was made that the documentation forbids.
#[track_caller]
pub fn assert_lawful(server: &GraphServer) {
    let violations = server.violations();
    assert!(violations.is_empty(), "{violations:#?}");
}
