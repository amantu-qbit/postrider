//! What tests of writing need.

pub mod keys;

use crate::testing::Bench;
use crate::testing::server::{FakeServer, Seen, Style};
use bytes::Bytes;
use pr_store::{AccountSettings, NewAttachment, NewFile};
use pr_types::api::{
    AttachReq, AttachSource, ComposeFrom, ComposeReq, CryptoScheme, Draft, DraftAttachment,
    DraftKind, Identity, SaveDraftReq, SaveDraftRes,
};
use pr_types::{Address, DraftId, MessageId, MessageSource, ProviderCaps, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The smallest picture there is.
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\nIDATx\x9cc\0\x01\0\0\x05\0\x01\r\n-\xb4\0\0\0\0IEND\xaeB`\x82";

/// What the last row of a [`long_table`] says.
pub const END: &str = "the end";

/// A table with so many rows before the last one. Each of them are three elements and texts.
pub fn long_table(rows: usize) -> String {
    let rows = "<tr><td>1</td></tr>".repeat(rows);
    format!("<table>{rows}<tr><td>{END}</td></tr></table>")
}

/// A session whose account has nothing to do, and has not asked its server for anything.
pub async fn idle() -> Bench {
    let b = Bench::idle(FakeServer::new(Style::Folders)).await;
    let caps = ProviderCaps {
        create_mailboxes: true,
        ..ProviderCaps::default()
    };
    let known = AccountSettings {
        caps: Some(caps),
        ..AccountSettings::default()
    };
    b.session.store.update_account(b.id, known).await.unwrap();
    b
}

pub async fn identity(b: &Bench) -> Identity {
    let account = b.session.store.account(b.id).await.unwrap();
    account
        .identities
        .into_iter()
        .find(|i| i.is_default)
        .unwrap()
}

pub fn person(name: &str, email: &str) -> Address {
    Address::new(Some(name), email)
}

/// An empty draft with a reserved id, not saved.
pub async fn empty(b: &Bench) -> Draft {
    let me = identity(b).await;
    Draft {
        id: b.session.store.reserve_draft().await.unwrap(),
        rev: 0,
        account_id: b.id,
        identity_id: me.id,
        related: None,
        thread_id: None,
        kind: DraftKind::New,
        to: vec![person("Ann", "ann@example.org")],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Lunch".into(),
        html: "<div>At <b>one</b>?</div>".into(),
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

pub async fn file(b: &Bench, data: &[u8]) -> NewFile {
    let mut w = b.session.store.create_file().unwrap();
    w.write_all(data).await.unwrap();
    w.finish(false).await.unwrap()
}

/// Attach a file, past everything that checks files.
pub async fn attach(
    b: &Bench,
    draft: &mut Draft,
    name: &str,
    mime: &str,
    content_id: Option<&str>,
    data: &[u8],
) -> DraftAttachment {
    let new = NewAttachment {
        name: name.into(),
        mime: mime.into(),
        content_id: content_id.map(str::to_owned),
        was_encrypted: false,
    };
    let a = b
        .session
        .store
        .attach(draft.id, new, file(b, data).await)
        .await
        .unwrap();
    let writing = &b.session.writing;
    writing.change_files(draft.id, |all| all.push(a.clone()));
    draft.attachments.push(a.clone());
    a
}

pub async fn bytes(m: &Arc<dyn MessageSource>) -> Bytes {
    let mut out = Vec::new();
    m.open().await.unwrap().read_to_end(&mut out).await.unwrap();
    assert_eq!(out.len() as u64, m.len(), "the length was promised");
    out.into()
}

pub async fn text(m: &Arc<dyn MessageSource>) -> String {
    String::from_utf8(bytes(m).await.to_vec()).unwrap()
}

/// The header of a message, unfolded.
pub fn head(raw: &str) -> String {
    let head = raw.split("\r\n\r\n").next().unwrap();
    head.replace("\r\n ", " ").replace("\r\n\t", " ")
}

/// The value of a field.
pub fn field<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{}: ", name.to_lowercase());
    let line = head
        .split("\r\n")
        .find(|l| l.to_lowercase().starts_with(&prefix))?;
    line.get(prefix.len()..)
}

/// Stores the draft, which it is told about.
pub async fn save(b: &Bench, draft: &mut Draft) -> SaveDraftRes {
    let res = crate::writing::draft_save(
        &b.session,
        SaveDraftReq {
            draft: draft.clone(),
            force: false,
        },
    )
    .await
    .unwrap();
    (draft.rev, draft.thread_id, draft.on_server) = (res.rev, Some(res.thread_id), res.on_server);
    res
}

pub async fn stored(b: &Bench, id: DraftId) -> Draft {
    b.session.store.draft(id).await.unwrap()
}

/// How many files the store keeps.
pub fn files(b: &Bench) -> usize {
    let dir = b.session.options.data_dir.with_file_name("store");
    std::fs::read_dir(dir.join("files")).unwrap().count()
}

/// What otherwise happens a few minutes after the start: the store throws away the files that belong to nothing.
pub async fn swept_up(b: &Bench) {
    while b.session.store.tidy(Duration::ZERO).await.unwrap() {}
}

/// A server that several devices of the user share.
pub fn shared(style: Style) -> FakeServer {
    FakeServer::new(style).with(|o| o.shared = true)
}

/// A message that has arrived.
pub async fn received(b: &mut Bench, raw: impl Into<Bytes>, subject: &str) -> MessageId {
    b.server.deliver("INBOX", raw);
    b.settled().await;
    message(b, subject).await
}

/// The newest message of the conversation with this subject.
pub async fn message(b: &Bench, subject: &str) -> MessageId {
    let row = b
        .row(subject)
        .await
        .unwrap_or_else(|| panic!("no conversation {subject:?}"));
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

/// A message from its header and its body, with the line ends of mail.
pub fn raw(header: &str, body: &str) -> String {
    let lines = |t: &str| t.replace("\r\n", "\n").replace('\n', "\r\n");
    format!(
        "{}\r\n\r\n{}",
        lines(header.trim_matches('\n')),
        lines(body)
    )
}

/// Waits until the copy of the draft is on the server and everything is quiet. Returns it.
pub async fn uploaded(b: &mut Bench, id: DraftId) -> Seen {
    b.until("the draft is on the server", || async {
        b.session.store.draft(id).await.is_ok_and(|d| d.on_server)
    })
    .await;
    b.settled().await;
    let mut all = b.server.messages("Drafts");
    all.pop().expect("a draft on the server")
}

/// The message with this number as the server has it.
pub fn raw_of(server: &FakeServer, m: &Seen) -> String {
    raw_if_there(server, m).unwrap()
}
/// The same, if it was not deleted in this moment.
pub fn raw_if_there(server: &FakeServer, m: &Seen) -> Option<String> {
    Some(String::from_utf8(server.raw(m.id)?.to_vec()).unwrap())
}

/// Waits until every draft was looked at and nothing is on its way to the server, and then long enough for
/// everything that would happen by itself. For drafts that stay here, with which device and server never agree.
pub async fn quiet(b: &Bench) {
    let store = &b.session.store;
    for _ in 0..2 {
        b.until("nothing is on its way", || async {
            for w in store.draft_uploads().await.unwrap() {
                // Those of an account that is off wait as long as it is.
                if store.account(w.account_id).await.unwrap().enabled {
                    return false;
                }
            }
            store.queued_operations(None).await.unwrap() == 0
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Waits until the server has the newest version of every draft.
pub async fn up_to_date(b: &Bench) {
    b.until("the server has everything", || async {
        let store = &b.session.store;
        store.draft_uploads().await.unwrap().is_empty()
            && store.queued_operations(None).await.unwrap() == 0
    })
    .await;
}

/// Attach a file the way the interface does it with what was pasted.
pub async fn paste(b: &Bench, draft: &Draft, name: &str, data: &[u8]) -> DraftAttachment {
    let source = AttachSource::Bytes {
        name: name.into(),
        mime: String::new(),
        base64: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data),
    };
    let req = AttachReq {
        draft_id: draft.id,
        source,
        inline: name.ends_with(".png"),
    };
    crate::writing::draft_attach(&b.session, req).await.unwrap()
}

/// A part of a message, with its content in base64.
pub fn raw_part(mime: &str, header: &str, data: &[u8]) -> String {
    let text = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(76)
        .map(|l| std::str::from_utf8(l).unwrap())
        .collect();
    format!(
        "Content-Type: {mime}\nContent-Transfer-Encoding: base64\n{header}\n\n{}",
        lines.join("\n")
    )
}

// ── How a message begins ──

pub async fn start(b: &Bench, from: ComposeFrom) -> Result<Draft> {
    crate::writing::start(&b.session, ComposeReq { from }).await
}

pub async fn blank(b: &Bench) -> Draft {
    start(b, ComposeFrom::Blank { account_id: None })
        .await
        .unwrap()
}

pub fn reply(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::Reply {
        message_id,
        all: false,
    }
}

pub fn reply_all(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::Reply {
        message_id,
        all: true,
    }
}

pub fn forward(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::Forward {
        message_id,
        as_attachment: false,
    }
}

pub fn enclose(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::Forward {
        message_id,
        as_attachment: true,
    }
}
