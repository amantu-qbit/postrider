#![allow(dead_code, reason = "every test binary uses another part of this")]

pub mod client;
pub mod gromox;
pub mod lmtp;
pub mod mock;
pub mod model;
pub mod relay;
pub mod scenarios;
pub mod sending;
pub mod stalwart;
pub mod store;
pub mod two_clients;
pub mod xsd;

use pr_ews::EwsProvider;
use pr_net::NetContext;
use pr_types::{
    Address, ContentRequest, ContentSink, Credential, Envelope, Error, Flags, MailProvider,
    MailboxKind, MailboxRole, OpOutcome, Priority, RemoteContent, RemoteMailbox, RemoteOp,
    RemoteRef, Result, StaticCredential, SyncScope,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

pub const PASSWORD: &str = "correct horse 7";

/// Time enough for everything that should happen, also on a machine with a lot of other work. Who
/// waits longer waits for something that does not come.
pub const LONG: Duration = Duration::from_secs(90);

/// Polls a future at most so often and then drops it. `None` if that was before its end.
///
/// A future can be dropped between any two polls. This reaches every one of these moments, however
/// slow the machine is. With `late`, whatever the future waits for has happened when it goes.
pub async fn dropped_after<F: Future>(polls: usize, late: bool, future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut left = polls;
    std::future::poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(None);
        }
        left -= 1;
        match future.as_mut().poll(cx) {
            Poll::Ready(output) => Poll::Ready(Some(output)),
            Poll::Pending if left == 0 && !late => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// A mailbox on some server.
pub struct User {
    pub address: String,
    pub password: String,
    pub url: String,
    pub net: NetContext,
    /// Delivers a message as another mail server would.
    pub deliver: Box<dyn Fn(&str) + Send + Sync>,
    /// What the server does differently from Exchange, so that no scenario asks for it.
    pub quirks: Quirks,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Quirks {
    /// `QueryString` finds everything.
    pub no_text_search: bool,
    /// Messages have no preview.
    pub no_preview: bool,
    /// Pictures in a text do not say that they are.
    pub nothing_is_inline: bool,
    /// Categories cannot be looked for.
    pub no_category_search: bool,
    /// Of two changes at the same time, one can get lost.
    pub last_writer_wins: bool,
    /// Everybody can read who else got a copy.
    pub shows_hidden_recipients: bool,
    /// Folders do not tell when they last changed.
    pub folders_say_little: bool,
    /// Folders cannot be deleted for good.
    pub folders_go_to_the_bin: bool,
    /// Nothing shows that a message is the same one as in another folder.
    pub no_search_key: bool,
    /// Whether an automatic reply goes to contacts only cannot be said.
    pub replies_to_everybody: bool,
}

impl User {
    /// Another client of the same mailbox each time.
    pub fn provider(&self) -> EwsProvider {
        self.provider_at(&self.url)
    }

    /// One that takes another way to the server.
    pub fn provider_at(&self, url: &str) -> EwsProvider {
        let password = Credential::Password(self.password.as_str().into());
        let credentials = StaticCredential(password);
        EwsProvider::new(
            self.net.clone(),
            url.to_owned(),
            self.address.clone(),
            Arc::new(credentials),
        )
    }

    pub fn deliver(&self, message: &str) {
        (self.deliver)(message);
    }
}

pub fn simple(subject: &str) -> String {
    format!(
        "From: Someone <someone@example.org>\r\nTo: you@example.org\r\nSubject: {subject}\r\n\
         Date: Tue, 1 Dec 2026 10:00:00 +0000\r\nMessage-ID: {}\r\n\r\nHello {subject}\r\n",
        message_id(subject)
    )
}

/// A finished message to send.
pub fn letter(subject: &str, from: &User, to: &[&User], cc: &[&User]) -> String {
    let list = |users: &[&User]| {
        let all: Vec<String> = users
            .iter()
            .map(|u| format!("You <{}>", u.address))
            .collect();
        all.join(", ")
    };
    let mut head = format!("From: Me <{}>\r\nTo: {}\r\n", from.address, list(to));
    if !cc.is_empty() {
        head += &format!("Cc: {}\r\n", list(cc));
    }
    format!(
        "{head}Subject: {subject}\r\nDate: Tue, 1 Dec 2026 10:00:00 +0000\r\nMessage-ID: {}\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=us-ascii\r\n\r\nHello {subject}\r\n",
        message_id(subject)
    )
}

pub fn envelope(from: &User, to: &[&User]) -> Envelope {
    Envelope {
        mail_from: from.address.clone(),
        rcpt_to: to.iter().map(|u| u.address.clone()).collect(),
        require_tls: false,
    }
}

pub fn message_id(subject: &str) -> String {
    format!("<{}@example.org>", subject.replace(' ', "."))
}

pub fn role(mailboxes: &[RemoteMailbox], role: MailboxRole) -> String {
    mailboxes
        .iter()
        .find(|m| m.role == Some(role))
        .unwrap_or_else(|| panic!("no {role:?}"))
        .remote_id
        .clone()
}

pub fn scope<'a>(scopes: &'a [SyncScope], id: &str) -> &'a SyncScope {
    scopes.iter().find(|s| s.id == id).unwrap()
}

/// Stores a message with a provider.
pub async fn append(
    provider: &EwsProvider,
    mailbox: &str,
    message: &str,
    flags: Flags,
    received_at: Option<i64>,
) -> Result<RemoteRef> {
    let bytes = bytes::Bytes::copy_from_slice(message.as_bytes());
    let id = message
        .lines()
        .find_map(|l| l.strip_prefix("Message-ID: "))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let op = RemoteOp::Append {
        mailbox: mailbox.to_owned(),
        message: &bytes,
        flags,
        received_at,
        message_id: id,
        replace: None,
    };
    let outcome = provider.apply(op, false).await?;
    assert!(outcome.failed.is_empty());
    Ok(outcome.created.expect("where the message is"))
}

pub async fn create_folder(
    provider: &EwsProvider,
    name: &str,
    parent: Option<&str>,
) -> Result<RemoteMailbox> {
    let op = RemoteOp::CreateMailbox {
        name: name.into(),
        parent: parent.map(str::to_owned),
        kind: MailboxKind::Folder,
    };
    let outcome: OpOutcome = provider.apply(op, false).await?;
    Ok(outcome.mailbox.expect("the new folder"))
}

pub async fn flag(
    provider: &EwsProvider,
    refs: &[RemoteRef],
    add: Flags,
    remove: Flags,
) -> Result<OpOutcome> {
    provider
        .apply(
            RemoteOp::SetFlags {
                refs: refs.to_vec(),
                add,
                remove,
            },
            false,
        )
        .await
}

pub async fn label(
    provider: &EwsProvider,
    refs: &[RemoteRef],
    add: &[&str],
    remove: &[&str],
) -> Result<OpOutcome> {
    let ids = |names: &[&str]| names.iter().map(|name| format!("kw:{name}")).collect();
    provider
        .apply(
            RemoteOp::SetLabels {
                refs: refs.to_vec(),
                add: ids(add),
                remove: ids(remove),
            },
            false,
        )
        .await
}

pub fn address(name: Option<&str>, email: &str) -> Address {
    Address::new(name, email)
}

/// Collects contents by token.
#[derive(Default)]
pub struct Sink(pub Mutex<HashMap<u64, Result<RemoteContent>>>);

#[async_trait::async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, content: Result<RemoteContent>) -> Result<()> {
        let old = self.0.lock().unwrap().insert(token, content);
        assert!(old.is_none(), "{token} was delivered twice");
        Ok(())
    }
}

impl Sink {
    /// Everything for these requests, in their order. Panics if something is missing.
    pub async fn ask(
        provider: &EwsProvider,
        requests: Vec<ContentRequest>,
        priority: Priority,
    ) -> Vec<Result<RemoteContent, Error>> {
        let sink = Self::default();
        let tokens: Vec<u64> = requests.iter().map(|r| r.token).collect();
        provider
            .fetch_content(requests, priority, &sink)
            .await
            .unwrap();
        let mut all = sink.0.into_inner().unwrap();
        tokens
            .iter()
            .map(|token| all.remove(token).expect("an answer to every request"))
            .collect()
    }
}
