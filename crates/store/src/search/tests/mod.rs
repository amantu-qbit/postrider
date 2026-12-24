//! A small mailbox to search in, and what is tested with it.

mod filters;
mod hostile;
mod operators;
mod pages;
mod random;
mod speed;
mod suggest;
mod upkeep;

use crate::accounts::NewAccount;
use crate::message::IncomingMessage;
use crate::testing::{TempDir, open};
use crate::{Batch, BodyText, Matches, Query, Store};
use pr_types::api::{ListReq, ThreadPage, View};
use pr_types::{
    AccountConfig, AccountId, Address, Category, Flags, Incoming, MailboxId, MailboxKind,
    MailboxRole, MessageHeaders, MessageId, Outgoing, PartRole, ProviderCaps, RemoteFlags,
    RemoteMailbox, RemotePart, RemoteRef, SignIn, SyncScope, SyncState, ThreadId, Timestamp,
    TransferEncoding,
};
use std::cell::Cell;

/// What the clock of a store in tests says.
const NOW: Timestamp = 1_800_000_000;
const DAY: Timestamp = 24 * 3600;

/// A store with two accounts: one with labels, the other with folders.
struct Home {
    dir: TempDir,
    store: Store,
    /// `me@example.org`, with labels. Everything outside of the bins is in "All mail" as well.
    me: AccountId,
    /// `boss@firm.example`, with folders.
    firm: AccountId,
    /// Makes ids of messages.
    count: Cell<u32>,
}

/// A message to be stored.
#[derive(Debug)]
struct Letter(IncomingMessage);

/// From Anna to me, in the inbox, not read. Each is a minute newer than the one stored before it.
fn letter(subject: &str) -> Letter {
    Letter(IncomingMessage {
        r#ref: RemoteRef::Id(String::new()),
        global_id: None,
        thread_key: None,
        mailboxes: vec!["inbox".into()],
        flags: RemoteFlags {
            known: Flags::all(),
            set: Flags::empty(),
        },
        revision: None,
        received_at: 0,
        size: 1000,
        headers: MessageHeaders {
            subject: subject.into(),
            from: vec![Address::new(Some("Anna Schmidt"), "anna@friends.example")],
            to: vec![Address::new(Some("Me Myself"), "me@example.org")],
            ..MessageHeaders::default()
        },
        parts: Vec::new(),
        preview: None,
        category: Category::Primary,
        body: None,
        raw: None,
        from_verified: true,
    })
}

impl Letter {
    fn from(mut self, name: &str, email: &str) -> Self {
        self.0.headers.from = vec![Address::new(Some(name).filter(|n| !n.is_empty()), email)];
        self
    }
    fn to(mut self, name: &str, email: &str) -> Self {
        self.0.headers.to = vec![Address::new(Some(name).filter(|n| !n.is_empty()), email)];
        self
    }
    fn text(mut self, text: &str) -> Self {
        self.0.body = Some(BodyText {
            text: Some(text.into()),
            ..BodyText::default()
        });
        self
    }
    fn html(mut self, html: &str) -> Self {
        self.0.body.get_or_insert_default().html = Some(html.into());
        self
    }
    /// Beginning of a text that is not here.
    fn preview(mut self, text: &str) -> Self {
        self.0.preview = Some(text.into());
        self
    }
    fn at(mut self, mailboxes: &[&str]) -> Self {
        self.0.mailboxes = mailboxes.iter().map(|m| (*m).to_owned()).collect();
        self
    }
    fn flags(mut self, flags: Flags) -> Self {
        self.0.flags.set = flags;
        self
    }
    fn received(mut self, at: Timestamp) -> Self {
        self.0.received_at = at;
        self
    }
    fn size(mut self, bytes: u64) -> Self {
        self.0.size = bytes;
        self
    }
    fn category(mut self, category: Category) -> Self {
        self.0.category = category;
        self
    }
    fn file(mut self, name: &str) -> Self {
        self.0.parts.push(part(self.0.parts.len(), name));
        self
    }
    /// Change anything else.
    fn with(mut self, f: impl FnOnce(&mut IncomingMessage)) -> Self {
        f(&mut self.0);
        self
    }
}

fn part(n: usize, name: &str) -> RemotePart {
    RemotePart {
        id: format!("{}", n + 2),
        mime: "application/octet-stream".into(),
        charset: None,
        encoding: TransferEncoding::Base64,
        name: Some(name.into()),
        size: 10_000,
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    }
}

fn mailbox(path: &str, role: Option<MailboxRole>, kind: MailboxKind) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: path.to_lowercase(),
        path: path.split('/').map(str::to_owned).collect(),
        parent: path.rsplit_once('/').map(|(p, _)| p.to_lowercase()),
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

impl Home {
    async fn new() -> Self {
        use MailboxRole as R;
        let dir = TempDir::new();
        let store = open(&dir).await;
        let mut accounts = Vec::new();
        for (email, multi) in [("me@example.org", true), ("boss@firm.example", false)] {
            let account = store.add_account(NewAccount {
                email: email.into(),
                name: String::new(),
                display_name: "Me".into(),
                config: AccountConfig {
                    incoming: Incoming::Graph,
                    outgoing: Outgoing::SameAsIncoming,
                    sieve: None,
                    sign_in: SignIn::Password,
                },
                caps: ProviderCaps {
                    multi_mailbox: multi,
                    keywords: true,
                    ..ProviderCaps::default()
                },
            });
            let id = account.await.unwrap().id;
            let folder = |(path, role)| mailbox(path, role, MailboxKind::Folder);
            let list = [
                ("Inbox", R::Inbox),
                ("Sent", R::Sent),
                ("Drafts", R::Drafts),
                ("Trash", R::Trash),
                ("Junk", R::Junk),
            ];
            let mut list: Vec<_> = list
                .into_iter()
                .map(|(p, r)| folder((p, Some(r))))
                .collect();
            if multi {
                list.push(folder(("All mail", Some(R::All))));
                let labels = [
                    "Work",
                    "Work/Special offers",
                    "To do",
                    "Überweisung",
                    "Inbox/later",
                ];
                list.extend(labels.map(|path| mailbox(path, None, MailboxKind::Label)));
            } else {
                list.extend(
                    [
                        ("Archive", Some(R::Archive)),
                        ("Projects", None),
                        ("Projects/Alpha", None),
                    ]
                    .map(folder),
                );
            }
            store.reconcile_mailboxes(id, list).await.unwrap();
            accounts.push(id);
        }
        Self {
            dir,
            store,
            me: accounts[0],
            firm: accounts[1],
            count: Cell::new(0),
        }
    }

    /// The servers have told everything.
    async fn complete(&self) {
        for account in [self.me, self.firm] {
            let all = self.store.stored_mailboxes(account).await.unwrap();
            let mailboxes = all.into_iter().map(|m| m.remote.remote_id).collect();
            let scope = SyncScope {
                id: "all".into(),
                mailboxes,
                rank: 0,
                poll: None,
            };
            self.store
                .set_scopes(account, vec![scope.clone()])
                .await
                .unwrap();
            let pass = self.store.begin_sync(account, &scope).await.unwrap();
            let state = Some(SyncState::encode(&1).unwrap());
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
            let pass = self.store.begin_backfill(account, &scope).await.unwrap();
            self.store.end_backfill(&pass, true).await.unwrap();
        }
    }

    /// Store messages of one account.
    async fn add_to(&self, account: AccountId, letters: Vec<Letter>) -> Vec<MessageId> {
        let messages = letters.into_iter().map(|Letter(mut m)| {
            let n = self.count.get() + 1;
            self.count.set(n);
            if account == self.firm {
                let mailbox = m.mailboxes.first().cloned().unwrap_or_default();
                m.r#ref = RemoteRef::Uid {
                    mailbox,
                    uidvalidity: 1,
                    uid: n,
                };
            } else {
                m.r#ref = RemoteRef::Id(format!("r{n}"));
                if !m.mailboxes.iter().any(|b| b == "trash" || b == "junk") {
                    m.mailboxes.push("all mail".into());
                }
            }
            m.headers
                .message_id
                .get_or_insert_with(|| format!("{n}@example.net"));
            if m.received_at == 0 {
                m.received_at = NOW - DAY + 60 * i64::from(n);
            }
            m
        });
        let look = self.store.begin_look(account, Vec::new()).await.unwrap();
        self.store
            .add_found(&look, messages.collect())
            .await
            .unwrap()
            .ids
    }

    async fn add(&self, letters: Vec<Letter>) -> Vec<MessageId> {
        self.add_to(self.me, letters).await
    }

    async fn mailbox(&self, account: AccountId, remote_id: &str) -> MailboxId {
        let all = self.store.stored_mailboxes(account).await.unwrap();
        all.iter()
            .find(|m| m.remote.remote_id == remote_id)
            .unwrap()
            .id
    }

    async fn thread(&self, id: MessageId) -> ThreadId {
        self.store.message(id).await.unwrap().thread_id
    }

    async fn page(&self, query: &str, offset: u32, limit: u32) -> ThreadPage {
        let view = View::Search {
            query: query.into(),
            account_id: None,
        };
        self.store
            .search(
                ListReq {
                    view,
                    offset,
                    limit,
                    preview: false,
                },
                Vec::new(),
            )
            .await
            .unwrap()
    }

    /// Subjects of the conversations found, newest first.
    async fn find(&self, query: &str) -> String {
        let page = self.page(query, 0, 500).await;
        assert_eq!(page.total as usize, page.items.len(), "{query}");
        page.items
            .into_iter()
            .map(|t| t.subject)
            .collect::<Vec<_>>()
            .join(", ")
    }

    async fn matching(&self, query: &str, ids: &[MessageId]) -> Matches {
        let (query, _) = Query::parse_at(query, false, NOW);
        self.store.matching(&query, ids.to_vec()).await.unwrap()
    }
}
