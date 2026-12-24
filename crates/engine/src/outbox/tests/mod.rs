//! Sending, against a mail server in memory that fails when it is told to.
//!
//! What counts in the end is what the server has got, and what the user was told.

mod accounts;
mod cancelling;
mod divided;
mod early;
mod filing;
mod letters;
mod protected;
mod quitting;
mod random;
mod roads;
mod sending;
mod stuck;
mod trouble;

use super::*;
use crate::events::Events;
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use pr_types::api::{
    AppEvent, CryptoScheme, DraftKind, NotifyKind, OutboxState, SendReq, SendRes, SyncPhase,
};
use pr_types::{Address, MailboxRole, Timestamp};
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

const BOTH: [Style; 2] = [Style::Folders, Style::Labels];
const ANN: &str = "ann@example.org";
const BOB: &str = "bob@example.org";
const CAT: &str = "cat@example.org";
const HOUR: Timestamp = 3600;

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

/// Everything goes out at once.
async fn hasty(server: FakeServer) -> Bench {
    let mut b = Bench::new(server).await;
    undo_period(&mut b, 0);
    b
}

fn undo_period(b: &mut Bench, seconds: u32) {
    b.settings.undo_send_secs = seconds;
    b.session.set_settings(b.settings.clone());
}

/// The same for all clocks.
fn pass(b: &Bench, seconds: Timestamp) {
    b.session.store.advance_clock(seconds);
    b.session.pass_time(seconds);
}

/// A computer that can lose its power. Whatever runs on it then stops where it is.
struct Computer(Option<Runtime>);

impl Computer {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build();
        Self(Some(runtime.unwrap()))
    }
    fn begin<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        self.0.as_ref().unwrap().spawn(work)
    }
    async fn cut(&mut self) {
        let old = std::mem::replace(self, Self::new()).0.take().unwrap();
        // The store has threads of its own. They end when nobody has work for them any more.
        old.shutdown_background();
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// The next submissions. The connection of the account itself is not affected.
fn fails(b: &Bench, fault: Fault, times: usize) {
    for _ in 0..times {
        b.server.fault(Call::Submit, fault.clone());
    }
}

/// For [`Fault::Hold`]: lets one through at once.
fn open_gate() -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    gate.notify_one();
    gate
}

// ── What the user does ──

fn people(all: &[&str]) -> Vec<Address> {
    all.iter().map(|a| Address::new(None, a)).collect()
}

/// As the composer has it before it is saved for the first time.
async fn draft_from(s: &Session, account: AccountId, to: &[&str], subject: &str) -> Draft {
    let row = s.store.account(account).await.unwrap();
    Draft {
        id: s.store.reserve_draft().await.unwrap(),
        rev: 0,
        account_id: account,
        identity_id: row.identities[0].id,
        related: None,
        thread_id: None,
        kind: DraftKind::New,
        to: people(to),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: subject.into(),
        html: format!("<div>This is about {subject}.</div>"),
        quote_html: None,
        quote_encrypted: false,
        plain_text: false,
        attachments: Vec::new(),
        sign: false,
        encrypt: false,
        scheme: CryptoScheme::OpenPgp,
        crypto_chosen: false,
        request_receipt: false,
        high_priority: false,
        on_server: false,
        updated_at: 0,
    }
}

/// Another account, as soon as it is known which mailboxes it has. The bench cannot say that beforehand.
async fn joined(b: &Bench, email: &str, server: &FakeServer) -> AccountId {
    let id = b.add_account(email, server).await;
    b.until("its mailboxes are known", || async {
        !b.session
            .store
            .stored_mailboxes(id)
            .await
            .unwrap()
            .is_empty()
    })
    .await;
    id
}

async fn draft(b: &Bench, to: &[&str], subject: &str) -> Draft {
    draft_from(&b.session, b.id, to, subject).await
}

fn request(draft: Draft) -> SendReq {
    SendReq {
        draft,
        send_at: None,
        archive: false,
        reveal_files: false,
    }
}

async fn try_send(b: &Bench, to: &[&str], subject: &str) -> Result<SendRes> {
    send(&b.session, request(draft(b, to, subject).await)).await
}

async fn sent(b: &Bench, to: &[&str], subject: &str) -> OutboxId {
    try_send(b, to, subject).await.unwrap().outbox_id
}

/// As with encryption, only that everybody gets a copy of their own. None of them says who is hidden. If
/// somebody is, the one for Sent does.
async fn copies_to(
    s: &Session,
    account: AccountId,
    all: &[&str],
    hidden: &[&str],
    subject: &str,
) -> OutboxId {
    let others = all.iter().filter(|who| !hidden.contains(who));
    let to = others.copied().collect::<Vec<_>>().join(", ");
    let head = format!(
        "Message-ID: <{}@example.com>\r\nSubject: {subject}\r\nFrom: me@example.com\r\nTo: {to}\r\nDate: Mon, 14 Dec 2026 10:00:00 +0000\r\n",
        subject.replace(' ', "-")
    );
    let file = async |raw: String| {
        let to = s.store.create_file().unwrap();
        copies::write(&bytes::Bytes::from(raw), to).await.unwrap()
    };
    let mut copies = Vec::new();
    for who in all {
        let (file, _) = file(format!("{head}\r\nfor {who}")).await;
        let envelope = pr_types::Envelope {
            mail_from: "me@example.com".into(),
            rcpt_to: vec![(*who).into()],
            require_tls: false,
        };
        copies.push(pr_store::OutgoingCopy { envelope, file });
    }
    let bcc = format!("Bcc: {}\r\n", hidden.join(", "));
    let bcc = if hidden.is_empty() { "" } else { &bcc };
    let (own, headers) = file(format!("{head}{bcc}\r\nfor me")).await;
    let outgoing = pr_store::Outgoing {
        account_id: account,
        headers,
        parts: Vec::new(),
        body: pr_store::BodyText::default(),
        copies,
        sent_copy: (!hidden.is_empty()).then_some(own),
        keep: true,
        send_at: s.now(),
        scheduled: false,
        thread_id: None,
        related: None,
        archive: false,
        draft: None,
    };
    let (res, changes) = s.store.enqueue(outgoing).await.unwrap();
    s.tell(changes);
    s.outbox.bell.notify_one();
    res.outbox_id
}

fn by(id: OutboxId) -> OutboxRef {
    OutboxRef { outbox_id: id }
}

// ── What the user sees ──

async fn item(b: &Bench, id: OutboxId) -> Option<OutboxItem> {
    let all = list(&b.session).await.unwrap();
    all.into_iter().find(|i| i.id == id)
}

async fn state(b: &Bench, id: OutboxId) -> Option<OutboxState> {
    item(b, id).await.map(|i| i.state)
}

/// Until `outbox.list` says so. `None`: until it is not mentioned any more.
async fn until(
    b: &Bench,
    id: OutboxId,
    state: impl Into<Option<OutboxState>>,
) -> Option<OutboxItem> {
    let state = state.into();
    let what = format!("{id:?} is {state:?}");
    b.until(&what, || async {
        item(b, id).await.map(|i| i.state) == state
    })
    .await;
    item(b, id).await
}

/// Until nothing is on its way, and everything that was sent is filed on both sides.
async fn at_rest(b: &Bench) {
    let left = || async {
        let (outbox, store) = (list(&b.session).await.unwrap(), &b.session.store);
        outbox.len()
            + store.unfiled().await.unwrap().len()
            + store.queued_operations(Some(b.id)).await.unwrap() as usize
    };
    step_by_step(b, "the outbox is empty", left).await;
    settled(b).await;
}

/// However many there are and however busy the computer is, one more is done after a while.
async fn step_by_step<F: Future<Output = usize>>(b: &Bench, what: &str, left: impl Fn() -> F) {
    loop {
        let now = left().await;
        if now == 0 {
            break;
        }
        b.until(what, || async { left().await < now }).await;
    }
}

/// Until this many messages have arrived.
async fn until_submitted(b: &Bench, n: usize) {
    let left = || async { n.saturating_sub(b.server.submitted().len()) };
    step_by_step(b, "one more is sent", left).await;
}

/// Until device and server have the same, except for drafts. Those are uploaded by another part.
async fn settled(b: &Bench) {
    b.until("device and server have the same", || async {
        let store = &b.session.store;
        if store.queued_operations(Some(b.id)).await.unwrap() > 0
            || b.account().status().state != SyncPhase::Idle
        {
            return false;
        }
        for m in store.stored_mailboxes(b.id).await.unwrap() {
            let here = store.messages_after(None, Some(m.id), MessageId(0), 500);
            let there = b.server.messages(&m.remote.remote_id).len();
            if m.remote.role != Some(MailboxRole::Drafts) && here.await.unwrap().len() != there {
                return false;
            }
        }
        true
    })
    .await;
}

/// What the user is told when there is nothing to tell.
const NOTHING: [(String, String); 0] = [];

/// Hears what the user is told about messages, as title and text.
struct Ears(Events);

impl Ears {
    /// From the last start of the program on.
    fn of(b: &mut Bench) -> Self {
        let others = b.session.bus.subscribe();
        Self(std::mem::replace(&mut b.events, others))
    }

    /// The program ends and begins again, but not between telling the user something and noting it. They would
    /// hear that twice, which is as it should be.
    async fn anew(b: &mut Bench) -> Self {
        // Whoever writes into the diary keeps it to themselves meanwhile.
        b.session.outbox.diary.settled(&b.session).await;
        b.restart().await;
        Self::of(b)
    }

    /// `None` when the program has ended.
    async fn hear(&mut self) -> Option<(String, String)> {
        loop {
            if let AppEvent::Notify {
                kind: NotifyKind::SendFailed,
                title,
                body,
                ..
            } = self.0.next().await?
            {
                return Some((title, body));
            }
        }
    }

    /// Until the user is told something.
    async fn next(&mut self) -> (String, String) {
        let limit = Duration::from_secs(60);
        let next = tokio::time::timeout(limit, self.hear()).await;
        let next = next.expect("nobody has told the user anything");
        next.expect("the program has ended")
    }

    /// What the user is told, if that is one thing.
    async fn only(&mut self) -> (String, String) {
        let one = self.next().await;
        assert_eq!(self.all().await, NOTHING, "after {one:?}");
        one
    }

    /// Everything since the last time, and what comes within a moment.
    async fn all(&mut self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let moment = Duration::from_millis(80);
        while let Ok(Some(e)) = tokio::time::timeout(moment, self.hear()).await {
            out.push(e);
        }
        out
    }
}

// ── What the server has got ──

/// Recipient and subject of everything it has accepted, in alphabetical order.
fn received(server: &FakeServer) -> Vec<(String, String)> {
    let mut out: Vec<_> = server
        .submitted()
        .into_iter()
        .flat_map(|s| {
            let subject = pr_mime::parse_headers(&s.raw).subject;
            let to = s.envelope.rcpt_to.into_iter();
            to.map(move |who| (who, subject.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    out.sort();
    out
}

fn subjects(server: &FakeServer) -> Vec<String> {
    let subject = |s: crate::testing::server::Submitted| pr_mime::parse_headers(&s.raw).subject;
    server.submitted().into_iter().map(subject).collect()
}
