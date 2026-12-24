//! Scenarios: what exactly happens in one situation. What can happen in between, in any order, is
//! the business of `model/`.

mod accounts;
mod actions;
mod content;
mod crash;
mod lists;
mod mailboxes;
mod plans;
mod queue;
mod sealed;
mod sync;
mod threads;
mod upkeep;

use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::testing::{TempDir, block_on, open};
use crate::{
    Acted, Applied, Batch, Change, Changes, IncomingMessage, MailboxSettings, NewAccount, NewFile,
    NextOperation, Operation, OperationKind, Store,
};
use pr_types::api::{Action, Target, View};
use pr_types::{
    AccountConfig, AccountId, Address, Category, Flags, Incoming, MailboxId, MailboxKind,
    MailboxRole, MessageHeaders, MessageId, OpOutcome, Outgoing, ProviderCaps, RemoteFlags,
    RemoteMailbox, RemoteOp, RemoteRef, SignIn, SyncScope, SyncState, ThreadId, Timestamp,
    UidRange, UidSet,
};
use rusqlite::{Connection, OptionalExtension};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// The clock of the tests stands still here.
const NOW: Timestamp = 1_800_000_000;
const DAY: Timestamp = 24 * 3600;
const ME: &str = "me@example.org";

/// How the server of an account works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// IMAP: numbers in folders.
    Folders,
    /// Google over IMAP: three folders and labels.
    Google,
    /// JMAP: a set of mailboxes.
    Sets,
}
const SHAPES: [Shape; 3] = [Shape::Folders, Shape::Google, Shape::Sets];

/// An account whose server exists only as what the test says about it.
struct Desk {
    store: Store,
    account: AccountId,
    shape: Shape,
    /// Mailboxes whose mail is not kept on this device.
    off: RefCell<BTreeSet<String>>,
    dir: TempDir,
}

/// A message. Everything that is not said follows from its number.
#[derive(Debug, Clone)]
struct Letter {
    n: u32,
    from: Address,
    to: Address,
    subject: String,
    references: Vec<String>,
    received_at: Timestamp,
    flags: Flags,
    size: u64,
    thread_key: Option<String>,
    global_id: Option<String>,
    category: Category,
}

fn person(name: &str) -> Address {
    Address::new(Some(name), &format!("{}@example.com", name.to_lowercase()))
}
fn me() -> Address {
    Address::new(None, ME)
}
fn message_id(n: u32) -> String {
    format!("letter{n}@example.com")
}

fn letter(n: u32) -> Letter {
    Letter {
        n,
        from: person("Ann"),
        to: me(),
        subject: format!("Subject {n}"),
        references: Vec::new(),
        received_at: NOW - 40 * DAY + i64::from(n) * 60,
        flags: Flags::SEEN,
        size: 1000 + u64::from(n),
        thread_key: None,
        global_id: None,
        category: Category::Primary,
    }
}

impl Letter {
    fn from(self, name: &str) -> Self {
        Self {
            from: person(name),
            ..self
        }
    }
    fn mine(self) -> Self {
        Self {
            from: me(),
            to: person("Ann"),
            ..self
        }
    }
    fn reply_to(self, n: u32) -> Self {
        Self {
            references: vec![message_id(n)],
            ..self
        }
    }
    fn subject(self, s: &str) -> Self {
        Self {
            subject: s.into(),
            ..self
        }
    }
    fn at(self, received_at: Timestamp) -> Self {
        Self {
            received_at,
            ..self
        }
    }
    fn unread(self) -> Self {
        Self {
            flags: self.flags - Flags::SEEN,
            ..self
        }
    }
    fn flags(self, flags: Flags) -> Self {
        Self { flags, ..self }
    }
    fn thread_key(self, k: &str) -> Self {
        Self {
            thread_key: Some(k.into()),
            ..self
        }
    }
    fn global_id(self, id: &str) -> Self {
        Self {
            global_id: Some(id.into()),
            ..self
        }
    }
    fn category(self, category: Category) -> Self {
        Self { category, ..self }
    }

    fn headers(&self) -> MessageHeaders {
        MessageHeaders {
            message_id: Some(message_id(self.n)),
            references: self.references.clone(),
            subject: self.subject.clone(),
            from: vec![self.from.clone()],
            to: vec![self.to.clone()],
            date: Some(self.received_at),
            ..MessageHeaders::default()
        }
    }
}

impl Shape {
    /// `remote_id`, role and kind of the mailboxes.
    fn mailboxes(self) -> Vec<(&'static str, Option<MailboxRole>, MailboxKind)> {
        use MailboxKind::{Folder, Label};
        use MailboxRole as R;
        let roles = [
            ("Inbox", R::Inbox),
            ("Sent", R::Sent),
            ("Drafts", R::Drafts),
            ("Trash", R::Trash),
            ("Junk", R::Junk),
        ];
        let kind = |role: Option<R>| match self {
            Self::Folders => Folder,
            Self::Google if matches!(role, Some(R::All | R::Trash | R::Junk)) => Folder,
            Self::Google | Self::Sets => Label,
        };
        let archive = if self == Self::Google {
            ("All", Some(R::All))
        } else {
            ("Archive", Some(R::Archive))
        };
        let named = roles.map(|(name, role)| (name, Some(role)));
        let all = named
            .into_iter()
            .chain([archive, ("Work", None), ("Home", None)]);
        all.map(|(name, role)| (name, role, kind(role))).collect()
    }
    fn is_folder(self, name: &str) -> bool {
        self.mailboxes()
            .iter()
            .any(|(n, _, kind)| *n == name && *kind == MailboxKind::Folder)
    }
    /// Where mail is that has been archived.
    fn archive(self) -> &'static str {
        if self == Self::Google {
            "All"
        } else {
            "Archive"
        }
    }
}

fn mailbox(name: &str, role: Option<MailboxRole>, kind: MailboxKind) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: name.into(),
        path: vec![name.into()],
        parent: None,
        stable_id: None,
        role,
        kind,
        selectable: true,
        subscribed: true,
        can_rename: true,
        can_delete: true,
        total: None,
        unread: None,
        color: None,
    }
}

fn account(shape: Shape) -> NewAccount {
    NewAccount {
        email: ME.into(),
        name: String::new(),
        display_name: "Me".into(),
        config: AccountConfig {
            incoming: Incoming::Graph,
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in: SignIn::Password,
        },
        caps: ProviderCaps {
            multi_mailbox: shape != Shape::Folders,
            keywords: true,
            create_mailboxes: true,
            ..ProviderCaps::default()
        },
    }
}

impl Desk {
    /// An account whose mailboxes are known, and were empty when they were read.
    async fn new(shape: Shape) -> Self {
        let dir = TempDir::new();
        let store = open(&dir).await;
        let account = store.add_account(account(shape)).await.unwrap().id;
        let desk = Self {
            store,
            account,
            shape,
            off: RefCell::default(),
            dir,
        };
        desk.list().await;
        for scope in desk.scopes() {
            desk.read_all(&scope).await;
        }
        desk
    }

    fn list_of_server(&self) -> Vec<RemoteMailbox> {
        self.shape
            .mailboxes()
            .into_iter()
            .map(|(name, role, kind)| mailbox(name, role, kind))
            .collect()
    }

    /// Fetch the list of mailboxes.
    async fn list(&self) {
        self.store
            .reconcile_mailboxes(self.account, self.list_of_server())
            .await
            .unwrap();
        self.store
            .set_scopes(self.account, self.scopes())
            .await
            .unwrap();
    }

    /// What there is to sync: every mailbox whose mail is kept.
    fn scopes(&self) -> Vec<SyncScope> {
        let scope = |id: &str, mailboxes: Vec<&str>| SyncScope {
            id: id.into(),
            mailboxes: mailboxes.into_iter().map(str::to_owned).collect(),
            rank: 0,
            poll: None,
        };
        let off = self.off.borrow();
        let mut names: Vec<&str> = self.shape.mailboxes().iter().map(|(n, ..)| *n).collect();
        names.retain(|n| !off.contains(*n));
        match self.shape {
            Shape::Folders => names.into_iter().map(|n| scope(n, vec![n])).collect(),
            Shape::Google => {
                let labels = names
                    .into_iter()
                    .filter(|n| !matches!(*n, "Trash" | "Junk"))
                    .collect();
                vec![
                    scope("All", labels),
                    scope("Trash", vec!["Trash"]),
                    scope("Junk", vec!["Junk"]),
                ]
            }
            Shape::Sets => vec![scope("mail", names)],
        }
    }

    fn scope_of(&self, place: &str) -> SyncScope {
        self.scopes()
            .into_iter()
            .find(|s| s.mailboxes.iter().any(|m| m == place))
            .unwrap()
    }

    /// Keep the mail of a mailbox on this device, or not any more. The scopes follow, as in the
    /// engine.
    async fn keep(&self, place: &str, synced: bool) -> Changes {
        let s = MailboxSettings {
            synced: Some(synced),
            ..Default::default()
        };
        let id = self.id(place).await;
        let (_, changes) = self.store.set_mailbox_settings(id, s).await.unwrap();
        if synced {
            self.off.borrow_mut().remove(place);
        } else {
            self.off.borrow_mut().insert(place.into());
        }
        self.store
            .set_scopes(self.account, self.scopes())
            .await
            .unwrap();
        changes
    }

    /// Clean up until there is nothing left to do.
    async fn tidy(&self) {
        while self.store.tidy(Duration::ZERO).await.unwrap() {}
    }

    /// Change something behind the back of the store.
    async fn damage(&self, sql: &'static str) {
        let sql = format!("/* test */ {sql}");
        self.store
            .write(Lane::Normal, Commit::Grouped, move |w| {
                Ok(w.conn.execute_batch(&sql)?)
            })
            .await
            .unwrap();
    }

    async fn read_all(&self, scope: &SyncScope) {
        let pass = self.store.begin_sync(self.account, scope).await.unwrap();
        let state = Some(SyncState(b"0".to_vec()));
        self.store
            .apply_batch(
                &pass,
                Batch {
                    state,
                    ..Batch::default()
                },
            )
            .await
            .unwrap();
        self.store.end_sync(&pass, false).await.unwrap();
        let pass = self
            .store
            .begin_backfill(self.account, scope)
            .await
            .unwrap();
        self.store.end_backfill(&pass, true).await.unwrap();
    }

    /// A completed sync of the scope that feeds this mailbox.
    async fn sync(&self, place: &str, changes: Vec<Change>) -> Applied {
        let pass = self
            .store
            .begin_sync(self.account, &self.scope_of(place))
            .await
            .unwrap();
        let state = Some(SyncState(b"1".to_vec()));
        let mut applied = self
            .store
            .apply_batch(
                &pass,
                Batch {
                    changes,
                    state,
                    durable: false,
                },
            )
            .await
            .unwrap();
        applied
            .changes
            .merge(self.store.end_sync(&pass, false).await.unwrap());
        applied
    }

    /// The address of a letter: its number in the folder that holds it, or its id.
    fn address(&self, n: u32, places: &[&str]) -> RemoteRef {
        if self.shape == Shape::Sets {
            return RemoteRef::Id(format!("id{n}"));
        }
        let folder = places
            .iter()
            .copied()
            .find(|p| self.shape.is_folder(p))
            .unwrap_or("All");
        RemoteRef::Uid {
            mailbox: folder.into(),
            uidvalidity: 1,
            uid: n,
        }
    }

    /// A letter as the server describes it when it is in these places.
    fn describe(&self, l: &Letter, places: &[&str]) -> IncomingMessage {
        let mut mailboxes: Vec<String> = places.iter().map(|p| (*p).to_owned()).collect();
        if self.shape == Shape::Google && !places.iter().any(|p| self.shape.is_folder(p)) {
            mailboxes.push("All".into());
        }
        IncomingMessage {
            r#ref: self.address(l.n, places),
            global_id: l.global_id.clone(),
            thread_key: l.thread_key.clone(),
            mailboxes,
            flags: RemoteFlags {
                known: Flags::all(),
                set: l.flags,
            },
            revision: None,
            received_at: l.received_at,
            size: l.size,
            headers: l.headers(),
            parts: Vec::new(),
            preview: Some(format!("Text {}", l.n)),
            category: l.category,
            body: None,
            raw: None,
            from_verified: false,
        }
    }

    fn upsert(&self, l: &Letter, places: &[&str]) -> Change {
        Change::Upsert(Box::new(self.describe(l, places)))
    }

    /// Letters are found in these places.
    async fn put(&self, letters: &[Letter], places: &[&str]) -> Vec<MessageId> {
        let changes = letters.iter().map(|l| self.upsert(l, places)).collect();
        self.sync(places[0], changes).await;
        let refs = letters.iter().map(|l| self.address(l.n, places)).collect();
        let found = self.store.resolve(self.account, refs).await.unwrap();
        found
            .into_iter()
            .map(|id| id.expect("just stored"))
            .collect()
    }

    async fn put_one(&self, l: &Letter, places: &[&str]) -> MessageId {
        self.put(std::slice::from_ref(l), places).await[0]
    }

    /// Of the messages in this folder, only these are left.
    fn left(&self, folder: &str, uids: &[u32]) -> Change {
        let mut present = UidSet::new();
        uids.iter().for_each(|u| present.insert(*u));
        Change::RetainUids {
            mailbox: folder.into(),
            uidvalidity: 1,
            range: UidRange {
                first: 1,
                last: u32::MAX,
            },
            present,
        }
    }

    /// A search has found these, or somebody has looked into a mailbox that is not kept.
    async fn find(&self, messages: Vec<IncomingMessage>) -> Vec<MessageId> {
        let refs = messages.iter().map(|m| m.r#ref.clone()).collect();
        let look = self.store.begin_look(self.account, refs).await.unwrap();
        let found = self.store.add_found(&look, messages).await;
        found.unwrap().ids
    }

    async fn id(&self, place: &str) -> MailboxId {
        let all = self.store.stored_mailboxes(self.account).await.unwrap();
        all.iter()
            .find(|m| m.remote.remote_id == place)
            .unwrap_or_else(|| panic!("{place} does not exist"))
            .id
    }

    async fn role(&self, role: MailboxRole) -> Option<String> {
        let all = self.store.mailboxes().await.unwrap();
        all.into_iter()
            .find(|m| m.account_id == self.account && m.role == Some(role))
            .map(|m| m.name)
    }

    async fn thread_of(&self, id: MessageId) -> ThreadId {
        self.store.message(id).await.unwrap().thread_id
    }

    /// Where the user sees a message and how it is marked, e.g. `Inbox+Work unread flagged`.
    async fn show(&self, id: MessageId) -> String {
        self.query(move |c| {
            let flags: Option<u32> =
                c.query_row("SELECT flags FROM message WHERE id = ?1", [id.0], |r| r.get(0)).optional()?;
            let Some(flags) = flags.map(Flags::from_bits_truncate) else { return Ok("gone".into()) };
            let names: Vec<String> = c
                .prepare(
                    "SELECT json_extract(b.path, '$[0]') FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                     WHERE p.message_id = ?1 AND p.state & 2 ORDER BY 1",
                )?
                .query_map([id.0], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut words = vec![if names.is_empty() { "nowhere".into() } else { names.join("+") }];
            if !flags.contains(Flags::SEEN) {
                words.push("unread".into());
            }
            words.extend((flags - Flags::SEEN).iter_names().map(|(n, _)| n.to_lowercase()));
            Ok(words.join(" "))
        })
        .await
    }

    async fn show_all(&self, ids: &[MessageId]) -> Vec<String> {
        let mut out = Vec::new();
        for id in ids {
            out.push(self.show(*id).await);
        }
        out
    }

    /// An action by a short name, such as `trash`, `to Work`, `+Work` or `-Work`.
    async fn action(&self, name: &str) -> Action {
        use Action as A;
        match name {
            "archive" => A::Archive,
            "inbox" => A::MoveToInbox,
            "trash" => A::Trash,
            "delete" => A::DeleteForever,
            "junk" => A::Junk,
            "not junk" => A::NotJunk,
            "read" => A::MarkRead,
            "unread" => A::MarkUnread,
            "star" => A::Star,
            "unstar" => A::Unstar,
            "important" => A::Important,
            "not important" => A::NotImportant,
            "mute" => A::Mute,
            "unmute" => A::Unmute,
            "snooze" => A::Snooze { until: NOW + DAY },
            "unsnooze" => A::Unsnooze,
            _ => match (name.strip_prefix("to "), name.split_at(1)) {
                (Some(place), _) => A::Move {
                    mailbox_id: self.id(place).await,
                },
                (_, ("+", place)) => A::AddLabel {
                    mailbox_id: self.id(place).await,
                },
                (_, ("-", place)) => A::RemoveLabel {
                    mailbox_id: self.id(place).await,
                },
                _ => panic!("what is {name}?"),
            },
        }
    }

    async fn query<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Res<T> + Send + 'static,
    ) -> T {
        self.store.read(Lane::Normal, f).await.unwrap()
    }

    async fn number(&self, sql: &'static str) -> i64 {
        self.query(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .await
    }

    /// Do something with one message.
    async fn click(&self, id: MessageId, action: &str) -> Acted {
        self.store
            .act(
                Target::Messages { ids: vec![id] },
                self.action(action).await,
            )
            .await
            .unwrap()
    }

    /// Do something with the conversation of a message, as seen in this mailbox. `""`: in none.
    async fn click_in(&self, place: &str, id: MessageId, action: &str) -> Acted {
        self.try_in(place, id, action).await.unwrap()
    }

    async fn try_in(&self, place: &str, id: MessageId, action: &str) -> pr_types::Result<Acted> {
        let view = if place.is_empty() {
            None
        } else {
            Some(self.view(place).await)
        };
        let ids = vec![self.thread_of(id).await];
        self.store
            .act(Target::Threads { ids, view }, self.action(action).await)
            .await
    }

    async fn view(&self, place: &str) -> View {
        View::Mailbox {
            mailbox_id: self.id(place).await,
        }
    }

    /// Numbers of the letters in a list, as far as their subjects contain them, in its order.
    async fn listed(&self, view: View) -> Vec<u32> {
        let page = self.store.list(view, 0, 100).await.unwrap();
        assert_eq!(page.total as usize, page.items.len());
        page.items
            .iter()
            .map(|r| r.subject.rsplit(' ').next().unwrap().parse().unwrap())
            .collect()
    }

    async fn next(&self) -> NextOperation {
        self.store.next_operation(self.account).await.unwrap()
    }

    /// The next operation, which has to exist.
    async fn next_op(&self) -> Operation {
        let next = self.next().await;
        next.operation
            .unwrap_or_else(|| panic!("nothing to send, but wants to sync {:?}", next.sync_first))
    }

    /// Carry out whatever is queued, on a server that agrees with everything and says where things
    /// went. Returns what it was asked to do.
    async fn send(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(op) = self.next().await.operation {
            out.push(tell(&op));
            assert!(out.len() < 50, "this never ends: {out:?}");
            let outcome = self.success(&op);
            let answer = self.store.complete(op, outcome).await.unwrap();
            assert!(
                answer.refused.is_empty() && answer.rest.is_none(),
                "{:?}",
                answer.refused
            );
        }
        out
    }

    /// What a server answers that has done everything.
    fn success(&self, op: &Operation) -> OpOutcome {
        let mut out = OpOutcome::default();
        match op.remote() {
            RemoteOp::Move { refs, to, .. } if self.shape != Shape::Sets => {
                let folder = if self.shape.is_folder(&to) || self.shape == Shape::Folders {
                    to
                } else {
                    "All".into()
                };
                // The number of a letter is still visible in its new uid.
                let moved = |r: &RemoteRef| match r {
                    RemoteRef::Uid { uid, .. } => RemoteRef::Uid {
                        mailbox: folder.clone(),
                        uidvalidity: 1,
                        uid: *uid + 1000,
                    },
                    r => r.clone(),
                };
                out.moved = refs.iter().map(|r| (r.clone(), Some(moved(r)))).collect();
            }
            RemoteOp::CreateMailbox { name, kind, .. } => {
                out.mailbox = Some(mailbox(&name, None, kind))
            }
            _ => {}
        }
        out
    }

    async fn file(&self, content: &str) -> NewFile {
        let mut file = self.store.create_file().unwrap();
        file.write_all(content.as_bytes()).await.unwrap();
        file.finish(true).await.unwrap()
    }

    /// Nothing in the store contradicts itself.
    async fn check(&self) {
        let wrong = self
            .store
            .write(Lane::Normal, Commit::Grouped, |w| {
                crate::checkup::inconsistencies(w.conn)
            })
            .await
            .unwrap();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}

/// An operation in few words, with the numbers of the letters, e.g. `Inbox > Trash 1 2`.
fn tell(op: &Operation) -> String {
    let numbers = |refs: &[RemoteRef]| {
        let mut all = BTreeSet::new();
        for r in refs {
            all.insert(match r {
                RemoteRef::Uid { uid, .. } => *uid % 1000,
                RemoteRef::Id(id) => id.trim_start_matches("id").parse().unwrap(),
            });
        }
        all.iter().map(|n| format!(" {n}")).collect::<String>()
    };
    let signed = |plus: Vec<String>, minus: Vec<String>| {
        let plus = plus.into_iter().map(|s| format!("+{s}"));
        plus.chain(minus.into_iter().map(|s| format!("-{s}")))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let names = |f: pr_types::Flags| {
        f.iter_names()
            .map(|(n, _)| n.to_owned())
            .collect::<Vec<_>>()
    };
    let retry = if op.retry() { "again: " } else { "" };
    let what = match op.remote() {
        RemoteOp::SetFlags { refs, add, remove } => {
            signed(names(add), names(remove)) + &numbers(&refs)
        }
        RemoteOp::SetLabels { refs, add, remove } => signed(add, remove) + &numbers(&refs),
        RemoteOp::Move { refs, from, to } => format!("{from} > {to}{}", numbers(&refs)),
        RemoteOp::Delete { refs } => format!("delete{}", numbers(&refs)),
        RemoteOp::DeleteDrafts { mailbox, drafts } => {
            let refs: Vec<_> = drafts.into_iter().map(|(r, _)| r).collect();
            format!("delete drafts in {mailbox}{}", numbers(&refs))
        }
        RemoteOp::CreateMailbox { name, .. } => format!("create {name}"),
        _ => format!("{op:?}"),
    };
    assert_eq!(
        op.kind() == OperationKind::CreateMailbox,
        op.message_ids().is_empty()
    );
    format!("{retry}{what}")
}
