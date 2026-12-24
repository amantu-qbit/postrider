//! One user with a store, and a server next to it, for tests that say step by step what happens.

use super::server::{Dice, Mail, Server, me};
pub use super::server::{Kind, Letter, Style, person};
use super::world::copy;
use crate::testing::{TempDir, keys};
use crate::{
    BodyText, Changes, NewAccount, NewAttachment, NewFile, NextSending, Operation, OutgoingCopy,
    Sending, Store,
};
use pr_types::api::{Action, Draft, DraftKind, SendRes, Target, ThreadDetail, ThreadRow, View};
use pr_types::{
    AccountConfig, AccountId, DraftId, Envelope, Error, ErrorKind, Flags, IdentityId, Incoming,
    MailboxId, MailboxRole, MessageHeaders, MessageId, Outgoing, RemoteOp, SignIn, SyncScope,
    ThreadId,
};
use std::collections::{BTreeMap, BTreeSet};
use tokio::io::AsyncWriteExt;

pub struct Desk {
    pub dir: TempDir,
    runs: u32,
    ahead: i64,
    pub store: Store,
    pub server: Server,
    pub account: AccountId,
    pub identity: IdentityId,
    pub dice: Dice,
    /// What the server had done when we last began to ask it for news.
    heard: u64,
    /// Messages that we have deleted although somebody had changed them since. Where a message keeps its id wherever it
    /// goes, the contract has no way to say that a draft is to be deleted only if it still is one, so what another
    /// device has just sent can be lost.
    pub unlucky: BTreeSet<u32>,
    /// What was made into a message, by Message-ID.
    pub written: BTreeMap<String, Draft>,
}

pub fn new_account(email: &str, style: &Style) -> NewAccount {
    NewAccount {
        email: email.to_owned(),
        name: String::new(),
        display_name: "Me".into(),
        config: AccountConfig {
            incoming: Incoming::Graph,
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in: SignIn::Password,
        },
        caps: style.caps(),
    }
}

impl Desk {
    /// Everything has been synchronised.
    pub async fn new(kind: Kind) -> Self {
        Self::with(Style::plain(kind), 1).await
    }

    pub async fn with(style: Style, seed: u64) -> Self {
        Self::open(style, seed, false).await
    }

    /// `fsync`: wait for the disk. Slow, and of no use to a test that only kills the program.
    pub async fn open(style: Style, seed: u64, fsync: bool) -> Self {
        let mut dice = Dice::new(seed);
        let mut server = Server::new(style, &mut dice);
        server.complete();
        let dir = TempDir::new();
        let store = Store::open_with(dir.path().join("store0"), keys(), fsync)
            .await
            .unwrap();
        let account = store
            .add_account(new_account(&me().email, &style))
            .await
            .unwrap();
        let identity = account.identities[0].id;
        let (account, written) = (account.id, BTreeMap::new());
        let mut d = Self {
            dir,
            runs: 0,
            ahead: 0,
            store,
            server,
            account,
            identity,
            dice,
            heard: 0,
            unlucky: BTreeSet::new(),
            written,
        };
        d.sync().await;
        d
    }

    /// Another account of the user, which is never synchronised.
    pub async fn second_account(&self, drop_box: bool) -> (AccountId, IdentityId) {
        let mut new = new_account("other@example.org", &self.server.style);
        new.caps.drop_box = drop_box;
        let a = self.store.add_account(new).await.unwrap();
        (a.id, a.identities[0].id)
    }

    pub fn pass_time(&mut self, seconds: i64) {
        self.store.advance_clock(seconds);
        self.ahead += seconds;
    }

    /// The program is killed and started again. What has not been written by now is lost.
    pub async fn kill(&mut self) {
        let at = |n| self.dir.path().join(format!("store{n}"));
        let (old, new) = (at(self.runs), at(self.runs + 1));
        self.runs += 1;
        copy(&old, &new).unwrap();
        self.store = Store::open_with(new, keys(), false).await.unwrap();
        let _ = std::fs::remove_dir_all(old);
        self.store.advance_clock(self.ahead);
        while self.store.catch_up().await.unwrap().is_some() {}
    }

    // ── What the engine does ──

    pub async fn sync(&mut self) -> Changes {
        self.heard = self.server.clock();
        let mut out = Changes::default();
        out.merge(
            self.store
                .reconcile_mailboxes(self.account, self.server.mailboxes())
                .await
                .unwrap()
                .changes,
        );
        self.store
            .set_scopes(self.account, self.server.scopes())
            .await
            .unwrap();
        for scope in self.server.scopes() {
            while let Err(e) = self.sync_scope(&scope, &mut out).await {
                assert_eq!(e.kind, ErrorKind::StateExpired);
                self.store
                    .reset_scope(self.account, &scope.id)
                    .await
                    .unwrap();
            }
        }
        out
    }

    async fn sync_scope(&mut self, scope: &SyncScope, out: &mut Changes) -> pr_types::Result<()> {
        let pass = self.store.begin_sync(self.account, scope).await?;
        for b in self
            .server
            .sync(&scope.id, pass.state.as_ref(), &mut self.dice)?
        {
            out.merge(self.store.apply_batch(&pass, b).await?.changes);
        }
        out.merge(self.store.end_sync(&pass, false).await?);
        loop {
            let pass = self.store.begin_backfill(self.account, scope).await?;
            let (batches, done) =
                self.server
                    .backfill(&scope.id, pass.state.as_ref(), &mut self.dice)?;
            for b in batches {
                out.merge(self.store.apply_batch(&pass, b).await?.changes);
            }
            out.merge(self.store.end_backfill(&pass, done).await?);
            if done {
                return Ok(());
            }
        }
    }

    pub async fn next(&self) -> Option<Operation> {
        self.store
            .next_operation(self.account)
            .await
            .unwrap()
            .operation
    }

    fn note_unlucky(&mut self, op: &Operation) {
        let RemoteOp::Delete { refs } = op.remote() else {
            return;
        };
        if matches!(self.server.style.kind, Kind::Immutable | Kind::Sets) {
            let all = refs.iter().filter_map(|r| self.server.find(r));
            let is_new = |key: &u32| self.server.mails[key].changed > self.heard;
            self.unlucky.extend(all.filter(is_new));
        }
    }

    /// The server does what it is asked to do, and says so.
    pub async fn carry_out(&mut self, op: Operation) -> Changes {
        self.note_unlucky(&op);
        let result = self.server.apply(&op.remote(), op.retry(), || None);
        assert!(
            self.server.complaints.is_empty(),
            "{:?}",
            self.server.complaints
        );
        let answer = match result {
            Ok(outcome) => self.store.complete(op, outcome).await.unwrap(),
            Err(e) => self.store.fail(op, &e).await.unwrap(),
        };
        assert!(answer.refused.is_empty(), "{:?}", answer.refused);
        answer.changes
    }

    /// The server does it, but we do not hear of it.
    pub async fn carry_out_unheard(&mut self, op: Operation) -> Changes {
        self.note_unlucky(&op);
        self.server
            .apply(&op.remote(), op.retry(), || None)
            .unwrap();
        self.store
            .fail(op, &Error::new(ErrorKind::Timeout, "no answer"))
            .await
            .unwrap()
            .changes
    }

    /// Carry out everything that can be carried out now.
    pub async fn push(&mut self) -> Changes {
        let mut out = Changes::default();
        while let Some(op) = self.next().await {
            out.merge(self.carry_out(op).await);
        }
        out
    }

    /// Until nothing is left to do.
    pub async fn settle(&mut self) -> Changes {
        let mut out = Changes::default();
        for _ in 0..3 {
            out.merge(self.push().await);
            out.merge(self.sync().await);
        }
        self.pass_time(60);
        out.merge(self.push().await);
        out.merge(self.sync().await);
        let left = self
            .store
            .queued_operations(Some(self.account))
            .await
            .unwrap();
        assert_eq!(
            left,
            0,
            "{:#?}",
            self.store.explain(self.account).await.unwrap()
        );
        self.check().await;
        out
    }

    /// Make the message for the present version of a draft.
    pub async fn build(&mut self, id: DraftId) -> (NewFile, Draft, MessageHeaders) {
        let mut file = self.store.create_file().unwrap();
        let d = self.store.draft(id).await.unwrap();
        file.write_all(d.html.as_bytes()).await.unwrap();
        let file = file.finish(false).await.unwrap();
        let mut headers = self.headers_of(&d);
        let mut topic = self.server.letters.len();
        if let (Some(m), Some(thread)) = (d.related, d.thread_id) {
            let all = self.thread(thread).await.messages;
            let original = all.iter().find(|x| x.id == m).map(|m| &m.subject);
            let is_it = |l: &&Letter| Some(&l.headers.subject) == original;
            if let Some(original) = self.server.letters.iter().find(is_it) {
                topic = original.topic;
                headers.in_reply_to = original.headers.message_id.iter().cloned().collect();
            }
        }
        self.server.letters.push(Letter {
            headers: headers.clone(),
            received_at: self.store.now(),
            size: file.len(),
            topic,
        });
        (file, d, headers)
    }

    fn headers_of(&mut self, d: &Draft) -> MessageHeaders {
        let message_id = format!("{}@desk", self.written.len());
        self.written.insert(message_id.clone(), d.clone());
        MessageHeaders {
            from: vec![me()],
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            date: Some(self.store.now()),
            message_id: Some(message_id),
            ..MessageHeaders::default()
        }
    }

    pub async fn upload(&mut self, id: DraftId) -> Changes {
        let (file, d, headers) = self.build(id).await;
        self.store
            .upload_draft(id, d.rev, file, headers)
            .await
            .unwrap()
    }

    /// What goes into the outbox for the present version of a draft: one copy for everybody.
    pub async fn outgoing(&mut self, id: DraftId) -> crate::Outgoing {
        let (file, draft, headers) = self.build(id).await;
        let everybody = headers.to.iter().chain(&headers.cc).chain(&headers.bcc);
        let envelope = Envelope {
            mail_from: me().email,
            rcpt_to: everybody.map(|a| a.email.clone()).collect(),
            require_tls: false,
        };
        crate::Outgoing {
            account_id: draft.account_id,
            headers,
            parts: Vec::new(),
            body: BodyText {
                text: Some(draft.html.replace("<p>", "").replace("</p>", "")),
                html: Some(draft.html),
                ..BodyText::default()
            },
            copies: vec![OutgoingCopy { envelope, file }],
            sent_copy: None,
            keep: true,
            send_at: self.store.now() + 10,
            scheduled: false,
            thread_id: draft.thread_id,
            related: draft.related.map(|m| (m, Flags::ANSWERED)),
            archive: false,
            draft: Some((id, draft.rev)),
        }
    }

    /// Something that the program writes by itself, because of what the Message-ID stands for.
    pub async fn own_letter(&self, message_id: &str) -> crate::Outgoing {
        let envelope = Envelope {
            mail_from: String::new(),
            rcpt_to: vec![person(1).email],
            require_tls: false,
        };
        let headers = MessageHeaders {
            from: vec![me()],
            to: vec![person(1)],
            subject: "Forwarded".into(),
            date: Some(self.store.now()),
            message_id: Some(message_id.into()),
            ..MessageHeaders::default()
        };
        let file = self.file(b"forwarded").await;
        crate::Outgoing {
            account_id: self.account,
            headers,
            parts: Vec::new(),
            body: BodyText::default(),
            copies: vec![OutgoingCopy { envelope, file }],
            sent_copy: None,
            keep: false,
            send_at: self.store.now(),
            scheduled: false,
            thread_id: None,
            related: None,
            archive: false,
            draft: None,
        }
    }

    /// Put a draft into the outbox. There are ten seconds to take it back.
    pub async fn send(&mut self, id: DraftId) -> SendRes {
        let message = self.outgoing(id).await;
        self.store.enqueue(message).await.unwrap().0
    }

    /// The copy to be sent now.
    pub async fn hand_out(&self) -> Option<Sending> {
        let now = self.store.now();
        match self.store.next_sending(now, Vec::new()).await.unwrap() {
            NextSending::Now(s) => Some(*s),
            _ => None,
        }
    }

    /// The server puts what it has sent into a folder by itself: what it was given, which does not say
    /// who got it without the others knowing, with a line of its own.
    pub fn save_copy(&mut self, message_id: &str, to: MailboxRole) -> u32 {
        let is_it = |l: &&Letter| l.headers.message_id.as_deref() == Some(message_id);
        let mut letter = self.server.letters.iter().find(is_it).unwrap().clone();
        letter.headers.bcc.clear();
        letter.size += 50;
        self.server.letters.push(letter);
        let place = self.server.with_role(to).unwrap();
        self.server
            .deliver(self.server.letters.len() - 1, place, Flags::SEEN)
    }

    /// The server, or another device, puts a mail somewhere else.
    pub fn move_on_server(&mut self, mail: u32, from: MailboxRole, to: MailboxRole) {
        let (from, to) = (
            self.server.with_role(from).unwrap(),
            self.server.with_role(to).unwrap(),
        );
        if self.server.is_folder(to) {
            self.server.move_to(mail, to);
        } else {
            self.server.relabel(mail, &[to], &[from]);
        }
    }

    // ── What the user does ──

    /// A letter to somebody, which is not stored yet.
    pub async fn letter(&self, subject: &str) -> Draft {
        Draft {
            id: self.store.reserve_draft().await.unwrap(),
            rev: 0,
            account_id: self.account,
            identity_id: self.identity,
            related: None,
            thread_id: None,
            kind: DraftKind::New,
            to: vec![person(1)],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: subject.to_owned(),
            html: format!("<p>About {subject}</p>"),
            quote_html: None,
            quote_encrypted: false,
            plain_text: false,
            attachments: Vec::new(),
            sign: false,
            encrypt: false,
            scheme: pr_types::api::CryptoScheme::OpenPgp,
            crypto_chosen: false,
            request_receipt: false,
            high_priority: false,
            on_server: false,
            updated_at: 0,
        }
    }

    /// Save it, and return it as it is now.
    pub async fn save(&self, d: Draft) -> Draft {
        let (saved, _) = self.store.save_draft(d, false).await.unwrap();
        self.store.draft(saved.draft_id).await.unwrap()
    }

    /// A stored draft.
    pub async fn draft(&self, subject: &str) -> Draft {
        self.save(self.letter(subject).await).await
    }

    /// The same with other text, stored.
    pub async fn go_on(&self, d: &Draft, subject: &str) -> Draft {
        self.save(Draft {
            subject: subject.into(),
            html: format!("<p>About {subject}</p>"),
            ..d.clone()
        })
        .await
    }

    pub async fn file(&self, content: &[u8]) -> NewFile {
        let mut f = self.store.create_file().unwrap();
        f.write_all(content).await.unwrap();
        f.finish(false).await.unwrap()
    }

    pub async fn attach(&self, id: DraftId, name: &str, content: &[u8]) -> String {
        let new = NewAttachment {
            name: name.into(),
            mime: "text/plain".into(),
            ..NewAttachment::default()
        };
        self.store
            .attach(id, new, self.file(content).await)
            .await
            .unwrap()
            .id
    }

    pub async fn attached(&self, id: DraftId, attachment: &str) -> Vec<u8> {
        self.store
            .draft_file(id, attachment)
            .await
            .unwrap()
            .1
            .read_all(1 << 20)
            .await
            .unwrap()
    }

    pub async fn act(&self, thread: ThreadId, action: Action) -> Changes {
        self.store
            .act(
                Target::Threads {
                    ids: vec![thread],
                    view: None,
                },
                action,
            )
            .await
            .unwrap()
            .changes
    }

    // ── What others do ──

    /// Somebody writes to the user, who has not synchronised since.
    pub fn deliver(&mut self, subject: &str, to: MailboxRole, flags: Flags) -> u32 {
        let n = self.server.letters.len();
        let headers = MessageHeaders {
            from: vec![if to == MailboxRole::Inbox {
                person(1)
            } else {
                me()
            }],
            to: vec![if to == MailboxRole::Inbox {
                me()
            } else {
                person(1)
            }],
            subject: subject.into(),
            date: Some(self.store.now()),
            message_id: Some(format!("{n}@elsewhere")),
            ..MessageHeaders::default()
        };
        self.server.letters.push(Letter {
            headers,
            received_at: self.store.now(),
            size: 1000,
            topic: n,
        });
        let place = self.server.with_role(to).unwrap();
        self.server.deliver(n, place, flags)
    }

    // ── What can be seen ──

    pub async fn mailbox(&self, role: MailboxRole) -> MailboxId {
        self.mailbox_of(self.account, role).await
    }

    pub async fn mailbox_of(&self, account: AccountId, role: MailboxRole) -> MailboxId {
        let all = self.store.mailboxes().await.unwrap();
        all.iter()
            .find(|m| m.account_id == account && m.role == Some(role))
            .unwrap()
            .id
    }

    pub async fn list(&self, role: MailboxRole) -> Vec<ThreadRow> {
        let view = View::Role {
            role,
            account_id: None,
            category: None,
        };
        self.store.list(view, 0, 100).await.unwrap().items
    }

    pub async fn subjects(&self, role: MailboxRole) -> Vec<String> {
        let mut all: Vec<String> = self
            .list(role)
            .await
            .into_iter()
            .map(|t| t.subject)
            .collect();
        all.sort();
        all
    }

    pub async fn thread(&self, id: ThreadId) -> ThreadDetail {
        self.store.thread(id).await.unwrap().detail
    }

    /// The message with this subject.
    pub async fn message(&self, role: MailboxRole, subject: &str) -> MessageId {
        for t in self.list(role).await {
            let found = self
                .thread(t.id)
                .await
                .messages
                .into_iter()
                .find(|m| m.subject == subject);
            if let Some(m) = found {
                return m.id;
            }
        }
        panic!("there is no such message");
    }

    pub fn mails_in(&self, role: MailboxRole) -> Vec<(u32, &Mail)> {
        let place = self.server.with_role(role);
        let here = |m: &Mail| place.is_some_and(|p| m.places().contains(&p));
        self.server
            .mails
            .iter()
            .filter(|(_, m)| here(m))
            .map(|(k, m)| (*k, m))
            .collect()
    }

    /// What everybody else sees there.
    pub fn on_server(&self, role: MailboxRole) -> Vec<String> {
        let subject = |m: &Mail| self.server.letters[m.letter].headers.subject.clone();
        let mut all: Vec<String> = self
            .mails_in(role)
            .into_iter()
            .map(|(_, m)| subject(m))
            .collect();
        all.sort();
        all
    }

    /// Everything that was computed ahead is right, and no file is there in vain.
    pub async fn check(&self) {
        assert_eq!(self.store.verify().await.unwrap(), Vec::<String>::new());
        while self
            .store
            .tidy(std::time::Duration::from_secs(5))
            .await
            .unwrap()
        {}
        assert_eq!(self.store.verify().await.unwrap(), Vec::<String>::new());
        let known = self.known_files().await;
        let mut there = self.files().await;
        // The test itself may still have a letter in hand.
        let doomed = self.store.inner.files.doomed();
        there.retain(|f| !doomed.contains(f));
        assert_eq!(there, known, "files on disk, and files that somebody owns");
    }

    async fn known_files(&self) -> Vec<String> {
        let names = |c: &rusqlite::Connection| -> crate::fault::Res<Vec<String>> {
            let mut s = c.prepare("SELECT name FROM file ORDER BY name")?;
            Ok(s.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        self.store
            .read(crate::db::Lane::Normal, names)
            .await
            .unwrap()
    }

    /// Names of all files, sorted.
    pub async fn files(&self) -> Vec<String> {
        // The store answers first and deletes files then. It does nothing else before that is done.
        let nothing = |_: &mut crate::work::Work<'_>| Ok(());
        let (lane, commit) = (crate::db::Lane::Normal, crate::db::Commit::Alone);
        self.store.write(lane, commit, nothing).await.unwrap();
        let mut out = Vec::new();
        let mut folders = vec![self.dir.path().join(format!("store{}/files", self.runs))];
        while let Some(f) = folders.pop() {
            for e in std::fs::read_dir(f).into_iter().flatten().flatten() {
                match e.file_type().unwrap().is_dir() {
                    true => folders.push(e.path()),
                    false => out.push(e.file_name().into_string().unwrap()),
                }
            }
        }
        out.sort();
        out
    }
}

/// Whether an operation uploads something.
pub fn is_upload(op: &Operation) -> bool {
    matches!(op.remote(), RemoteOp::Append { .. })
}
