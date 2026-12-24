//! Tests of the whole path, from a server in memory to what the interface gets.

mod attached;
mod conversations;
mod encrypted;
mod files;
mod invites;
mod large;
mod pictures;
mod receipts;
mod resource;
mod senders;
mod signed;
mod source;
mod table;
mod trouble;
mod unsubscribe;

use super::{body, thread};
use crate::session::Session;
use crate::testing::server::{FakeServer, Style};
use crate::testing::{Bench, last_month};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use pr_mime::AuthServer;
use pr_types::api::{
    AppEvent, BodyReq, Contact, Identity, Message, MessageBody, Settings, ThreadDetail, ThreadRef,
};
use pr_types::{Address, ContactId, Error, IdentityId, MessageId, Result};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const BOTH: [Style; 2] = [Style::Folders, Style::Labels];
const ANN: &str = "Ann Example <ann@example.org>";
/// A picture of one pixel.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\
    \x00\x00\x00\rIDATx\x9cc\x64\xf8\xcfP\x0f\x00\x03\x86\x01\x80Z4}k\x00\x00\x00\x00IEND\xaeB`\x82";

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

// ── Messages ──

fn next() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// A message with these header lines, and what every message has unless it is among them. `entity` begins
/// with header lines, too.
fn mail(head: &str, entity: &str) -> Bytes {
    let mut all = head.trim_end().to_owned();
    let usual = [
        ("From", ANN.to_owned()),
        ("To", "me@example.com".to_owned()),
        ("Message-ID", format!("<{}@tests.example>", next())),
        ("Date", "Wed, 23 Dec 2026 09:00:00 +0000".to_owned()),
        ("MIME-Version", "1.0".to_owned()),
    ];
    for (name, value) in usual {
        if !all.lines().any(|l| {
            l.to_lowercase()
                .starts_with(&format!("{}:", name.to_lowercase()))
        }) {
            all.push_str(&format!("\n{name}: {value}"));
        }
    }
    format!("{all}\n{entity}\n")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .into()
}

fn text(content: &str) -> String {
    format!("Content-Type: text/plain; charset=utf-8\n\n{content}")
}
fn html(content: &str) -> String {
    format!("Content-Type: text/html; charset=utf-8\n\n{content}")
}
/// `head` can have more lines, such as a Content-ID.
fn file_with(head: &str, mime: &str, data: &[u8]) -> String {
    let data = STANDARD.encode(data);
    let lines: Vec<&str> = data
        .as_bytes()
        .chunks(76)
        .map(|l| std::str::from_utf8(l).unwrap())
        .collect();
    format!(
        "Content-Type: {mime}\nContent-Transfer-Encoding: base64\n{head}\n\n{}",
        lines.join("\n")
    )
}
fn file(name: &str, mime: &str, data: &[u8]) -> String {
    file_with(
        &format!("Content-Disposition: attachment; filename=\"{name}\""),
        mime,
        data,
    )
}
/// `kind` is `mixed`, or `related; type="text/html"`.
fn multipart(kind: &str, parts: &[String]) -> String {
    let boundary = format!("=_{}", next());
    let parts: String = parts
        .iter()
        .map(|p| format!("--{boundary}\n{p}\n"))
        .collect();
    format!("Content-Type: multipart/{kind}; boundary=\"{boundary}\"\n\n{parts}--{boundary}--")
}

// ── What the interface gets ──

/// Everything on this server is here. With a large mailbox, and next to many other programs, the first sync
/// takes longer than a [`Bench`] waits for anything.
async fn begin(server: FakeServer) -> Bench {
    let mut b = Bench::idle(server).await;
    b.session.begin().await.unwrap();
    let start = Instant::now();
    loop {
        let scopes = b.session.store.scopes(b.id).await.unwrap();
        if !scopes.is_empty() && scopes.iter().all(|s| s.complete) {
            break;
        }
        let waited = start.elapsed();
        assert!(
            waited < Duration::from_secs(180),
            "the first sync does not end"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    b.settled().await;
    b
}

/// An account with these messages in its inbox. The last one is the newest.
async fn with(style: Style, mails: impl IntoIterator<Item = Bytes>) -> Bench {
    let server = FakeServer::new(style);
    for (i, raw) in (0_i64..).zip(mails) {
        server.deliver_at("INBOX", raw, last_month(i));
    }
    begin(server).await
}

/// Long before texts are fetched without being asked for.
const LONG_AGO: i64 = 1_300_000_000;

/// The same, but their texts are still on the server. Nobody has opened them yet.
async fn without_texts(style: Style, mails: impl IntoIterator<Item = Bytes>) -> Bench {
    let server = FakeServer::new(style);
    for (i, raw) in (0..).zip(mails) {
        server.deliver_at("INBOX", raw, LONG_AGO + i * 60);
    }
    begin(server).await
}
/// Without opening its conversation, which would fetch the text.
async fn id_of(b: &Bench, subject: &str) -> MessageId {
    let row = b
        .row(subject)
        .await
        .unwrap_or_else(|| panic!("there is no conversation {subject:?}"));
    b.session
        .store
        .thread(row.id)
        .await
        .unwrap()
        .messages
        .last()
        .unwrap()
        .id
}

/// The conversation with this subject.
async fn conversation(b: &Bench, subject: &str) -> ThreadDetail {
    let row = b
        .row(subject)
        .await
        .unwrap_or_else(|| panic!("there is no conversation {subject:?}"));
    thread(&b.session, ThreadRef { thread_id: row.id })
        .await
        .unwrap()
}
/// The last message in it, except for what was written from here because of it.
async fn message(b: &Bench, subject: &str) -> Message {
    let mut all = conversation(b, subject).await.messages;
    let last = all.iter().rposition(|m| m.subject == subject);
    all.swap_remove(last.unwrap_or(all.len() - 1))
}
async fn read(b: &Bench, message_id: MessageId, load_images: bool) -> Result<MessageBody> {
    body(
        &b.session,
        BodyReq {
            message_id,
            load_images,
        },
    )
    .await
}
/// The text of the last message in this conversation.
async fn shown(b: &Bench, subject: &str) -> MessageBody {
    let id = message(b, subject).await.id;
    read(b, id, false).await.unwrap()
}
/// What a person would read.
fn words(body: &MessageBody) -> String {
    pr_mime::html_to_text(&body.html).trim().to_owned()
}

// ── People ──

async fn contact(b: &Bench, name: &str, email: &str) {
    let contact = Contact {
        id: ContactId(0),
        name: name.into(),
        email: email.into(),
        frequency: 0,
        last_contact: None,
        saved: true,
        allow_images: false,
        blocked: false,
        category: None,
    };
    b.session.store.save_contact(contact).await.unwrap();
    b.session.send(AppEvent::ContactsChanged);
}
async fn wrote_to(b: &Bench, email: &str) {
    b.session
        .store
        .wrote_to(vec![Address::new(None, email)], b.session.now())
        .await
        .unwrap();
    b.session.send(AppEvent::ContactsChanged);
}

/// Another address of the user.
async fn alias(b: &Bench, name: &str, email: &str) {
    let first = b
        .session
        .store
        .account(b.id)
        .await
        .unwrap()
        .identities
        .remove(0);
    let new = Identity {
        id: IdentityId(0),
        name: name.into(),
        email: email.into(),
        is_default: false,
        ..first
    };
    b.session.store.save_identity(new).await.unwrap();
}

/// From now on the server of the account says who has sent a message.
fn checks_senders(b: &Bench) {
    b.account()
        .set_auth_server(Some(AuthServer::Id("mx.example.com".into())));
}
/// What it says, such as `dmarc=pass`.
fn verdict(results: &str) -> String {
    format!("Authentication-Results: mx.example.com; {results}")
}

fn set(b: &Bench, change: impl FnOnce(&mut Settings)) {
    let mut settings = Settings::clone(&b.session.settings());
    change(&mut settings);
    b.session.set_settings(settings);
}

// ── What is outside of the program ──

type Answer = Pin<Box<dyn Future<Output = Result<Bytes>> + Send>>;

/// The web, as far as these tests know it. Until one of them says otherwise there is none.
pub(super) struct StandIn {
    /// `GET https://…`
    asked: Vec<String>,
    answer: Arc<dyn Fn(&str) -> Answer + Send + Sync>,
}

impl Default for StandIn {
    fn default() -> Self {
        Self {
            asked: Vec::new(),
            answer: Arc::new(|_| Box::pin(async { Err(Error::network("There is no connection")) })),
        }
    }
}

impl StandIn {
    pub async fn ask(s: &Session, method: &str, url: &str, limit: usize) -> Result<Bytes> {
        let answer = {
            let mut web = s.reading.web.stand_in.lock().unwrap();
            let request = format!("{method} {url}");
            web.asked.push(request.clone());
            (web.answer)(&request)
        };
        answer.await.and_then(|a| {
            if a.len() > limit {
                Err(Error::quota("This is too large"))
            } else {
                Ok(a)
            }
        })
    }
}

/// Let the web answer like this from now on.
fn web<F: Future<Output = Result<Bytes>> + Send + 'static>(
    b: &Bench,
    answer: impl Fn(String) -> F + Send + Sync + 'static,
) {
    b.session.reading.web.stand_in.lock().unwrap().answer =
        Arc::new(move |request| Box::pin(answer(request.to_owned())));
}
/// What was asked of it since the last time.
fn asked(b: &Bench) -> Vec<String> {
    std::mem::take(&mut b.session.reading.web.stand_in.lock().unwrap().asked)
}

/// Whoever opens files for the user.
#[derive(Default)]
pub(super) struct Hands {
    opened: Vec<PathBuf>,
    fail: bool,
}

impl Hands {
    pub fn take(s: &Session, path: &Path) -> Result<()> {
        let mut hands = s.reading.hands.lock().unwrap();
        hands.opened.push(path.to_owned());
        if hands.fail {
            Err(Error::not_found("There is no program for this"))
        } else {
            Ok(())
        }
    }
}

/// The files that were opened since the last time.
fn handed(b: &Bench) -> Vec<PathBuf> {
    std::mem::take(&mut b.session.reading.hands.lock().unwrap().opened)
}

/// Names in a folder, in order. None if it is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect(),
        Err(_) => Vec::new(),
    };
    all.sort();
    all
}

fn downloads(b: &Bench) -> PathBuf {
    b.session.options.downloads_dir.clone()
}

/// Messages that were handed to the outbox since the last time.
async fn posted(b: &Bench) -> Vec<(crate::outbox::Letter, pr_mime::Parsed)> {
    let letters = std::mem::take(&mut *b.session.outbox.posted.lock().unwrap());
    let mut out = Vec::new();
    for letter in letters {
        let mut raw = Vec::new();
        letter
            .message
            .open()
            .await
            .unwrap()
            .read_to_end(&mut raw)
            .await
            .unwrap();
        out.push((letter, pr_mime::parse_message(&raw)));
    }
    out
}
