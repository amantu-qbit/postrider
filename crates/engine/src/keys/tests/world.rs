//! People, programs and messages for the tests.

pub use super::programs::pki::{Pki, Request};
pub use super::programs::{CURVE25519, Gpg, RSA3072, text as lossy};

use crate::keys::recipients;
use crate::keys::ring::{New, Public, change, save, stored_form};
use crate::keys::{
    Copies, Opened, Show, Wish, autocrypt, check_recipients, generate, import, learn, open, protect,
};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use bytes::Bytes;
use pr_crypto::pgp::SecretKey;
use pr_mime::{Content, OutgoingHeaders};
use pr_types::api::{
    AppEvent, GenerateKeyReq, Identity, ImportKeyReq, ImportKeyRes, Key, KeySource, KeyTrust,
    RecipientCheck, RecipientCheckReq,
};
use pr_types::{Address, ErrorKind, MessageHeaders, Result, Secret};
use std::future::Future;
use std::time::Duration;

pub const DAY: i64 = 86_400;
/// The address of the account.
pub const ME: &str = "me@example.com";
pub const ANN: &str = "ann@example.org";
pub const BOB: &str = "bob@example.net";

pub fn run(f: impl Future<Output = ()>) {
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = runtime.worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(f)
}

/// A session with an account that has nothing to do.
pub async fn bench() -> Bench {
    Bench::idle(FakeServer::new(Style::Folders)).await
}

/// The same for somebody else.
pub async fn bench_of(email: &str) -> Bench {
    let b = bench().await;
    let mut who = identity(&b).await;
    who.email = email.into();
    b.session.store.save_identity(who).await.unwrap();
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

/// An OpenPGP key, a day old.
pub fn key(b: &Bench, email: &str) -> SecretKey {
    SecretKey::generate(Some("Somebody"), email, None, b.session.now() - DAY).unwrap()
}

/// Store the private key of the user, and enter it into the identity.
pub async fn own(b: &Bench, key: &SecretKey) {
    let private = Some(stored_form(std::slice::from_ref(key)).unwrap());
    store(
        b,
        Public::Pgp(Box::new(key.public().clone())),
        private,
        KeySource::Own,
    )
    .await;
    let mut who = identity(b).await;
    who.pgp_key = Some(key.fingerprint());
    b.session.store.save_identity(who).await.unwrap();
}

/// Store the public key of somebody.
pub async fn known(b: &Bench, key: &SecretKey, source: KeySource) {
    store(b, Public::Pgp(Box::new(key.public().clone())), None, source).await;
}

pub async fn store(
    b: &Bench,
    public: Public,
    private: Option<zeroize::Zeroizing<Vec<u8>>>,
    source: KeySource,
) {
    // As if it had been sent for the first address that it names.
    let key = match &public {
        Public::Pgp(k) => k.describe(KeyTrust::Unverified, source, b.session.now()),
        Public::Smime(c) => c.describe(KeyTrust::Unverified, source),
    };
    let email = key.emails.into_iter().next();
    let is_decided = matches!(source, KeySource::Own | KeySource::Imported);
    let arrived = email
        .filter(|_| !is_decided)
        .map(|e| (e, pr_store::Origin::Owner));
    let (s, new) = (
        b.session.clone(),
        New {
            public,
            private,
            source,
            arrived,
        },
    );
    change(&b.session, async move { save(&s, new).await })
        .await
        .unwrap();
}

pub async fn trust(b: &Bench, fingerprint: &str, trust: KeyTrust) {
    b.session
        .store
        .set_key_trust(fingerprint, trust)
        .await
        .unwrap();
}

/// What the interface lists for this address.
pub async fn keys_of(b: &Bench, email: &str) -> Vec<Key> {
    let mut all = crate::keys::list(&b.session).await.unwrap();
    all.retain(|k| k.emails.iter().any(|e| e == email));
    all
}

/// Wait for this event.
pub async fn keys_changed(b: &mut Bench) {
    b.event("keys changed", |e| {
        matches!(e, AppEvent::KeysChanged).then_some(())
    })
    .await;
}

/// Whether nothing is said about keys for a while.
pub async fn quiet(b: &mut Bench) -> bool {
    let changed = b.event("nothing", |e| {
        matches!(e, AppEvent::KeysChanged).then_some(())
    });
    tokio::time::timeout(Duration::from_millis(200), changed)
        .await
        .is_err()
}

// ── Messages ──

/// What the reader of a message gets.
pub async fn opened(b: &Bench, raw: impl Into<Bytes>) -> Opened {
    let raw = raw.into();
    let parsed = pr_mime::parse_message(&raw);
    let protection = parsed.protection.expect("neither signed nor encrypted");
    open(&b.session, &parsed.headers, raw, &protection, true).await
}

/// The text of a message that was opened.
pub fn text(o: &Opened) -> String {
    match &o.show {
        Show::Message => panic!("it was not opened: {:?}", o.security),
        Show::Entity(e) => pr_mime::parse_message(e).body.text.unwrap_or_default(),
        Show::Pieces { pieces, .. } => panic!("{pieces:?}"),
    }
}

/// A part of a message with only text in it, with the line ends of mail.
pub fn plain(text: &str) -> Vec<u8> {
    let text = text.replace('\n', "\r\n");
    format!("Content-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n").into_bytes()
}

pub fn message(from: &str, rest: impl AsRef<[u8]>) -> Vec<u8> {
    let head = format!("From: {from}\r\nTo: {ME}\r\nSubject: Lunch\r\nMIME-Version: 1.0\r\n");
    [head.as_bytes(), rest.as_ref()].concat()
}

/// `multipart/encrypted`
pub fn encrypted(from: &str, armored: impl AsRef<[u8]>) -> Vec<u8> {
    let head = "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=enc\r\n\r\n\
         --enc\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\r\n\
         --enc\r\nContent-Type: application/octet-stream\r\n\r\n";
    message(
        from,
        [head.as_bytes(), armored.as_ref(), b"\r\n--enc--\r\n"].concat(),
    )
}

/// `multipart/signed`, without the header of the message.
pub fn signed(entity: &[u8], protocol: &str, micalg: &str, signature: impl AsRef<[u8]>) -> Vec<u8> {
    let head = format!(
        "Content-Type: multipart/signed; protocol=\"{protocol}\"; micalg={micalg}; boundary=sig\r\n\r\n--sig\r\n"
    );
    let middle = format!("\r\n--sig\r\nContent-Type: {protocol}\r\n");
    [
        head.as_bytes(),
        entity,
        middle.as_bytes(),
        signature.as_ref(),
        b"\r\n--sig--\r\n",
    ]
    .concat()
}

pub fn signed_pgp(entity: &[u8], armored: impl AsRef<[u8]>) -> Vec<u8> {
    let signature = [b"\r\n", armored.as_ref()].concat();
    signed(entity, "application/pgp-signature", "pgp-sha512", signature)
}

// ── Sending ──

/// A message to these people, as it leaves.
pub struct Letter {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub text: String,
    pub sign: bool,
    pub encrypt: bool,
}

impl Letter {
    pub fn to(to: &[&str], text: &str) -> Self {
        let to = to.iter().map(|e| (*e).to_owned()).collect();
        let text = text.to_owned();
        Self {
            to,
            cc: Vec::new(),
            bcc: Vec::new(),
            text,
            sign: true,
            encrypt: true,
        }
    }
    pub fn clear(to: &[&str], text: &str) -> Self {
        Self {
            sign: false,
            encrypt: false,
            ..Self::to(to, text)
        }
    }

    pub fn wish(&self, b: &Bench) -> Wish {
        Wish {
            scheme: None,
            sign: self.sign,
            encrypt: self.encrypt,
            to: self.to.clone(),
            cc: self.cc.clone(),
            bcc: self.bcc.clone(),
            date: b.session.now(),
        }
    }

    pub async fn protect(&self, b: &Bench) -> pr_types::Result<Copies> {
        let content = Content {
            text: Some(self.text.clone()),
            ..Content::default()
        };
        let content = content.into_entity().await?;
        protect(&b.session, &identity(b).await, content, self.wish(b)).await
    }

    /// Everything that is handed to the server: who gets it, and what.
    pub async fn send(&self, b: &Bench) -> Vec<(Vec<String>, Bytes)> {
        let me = identity(b).await;
        let mut headers =
            OutgoingHeaders::new(Address::new(Some(&me.name), &me.email), b.session.now());
        let addresses = |l: &[String]| l.iter().map(|e| Address::new(None, e)).collect::<Vec<_>>();
        headers.to = addresses(&self.to);
        headers.cc = addresses(&self.cc);
        headers.subject = "Lunch".into();
        headers.autocrypt = autocrypt(&b.session, &me).await.unwrap();
        let mut copies = self.protect(b).await.unwrap();
        let mut out = Vec::new();
        while let Some(copy) = copies.next().await.unwrap() {
            let raw = headers
                .message(&copy.content)
                .unwrap()
                .to_bytes(u64::MAX)
                .await
                .unwrap();
            out.push((copy.recipients, raw));
        }
        out
    }
}

/// New mail arrives and is read.
pub async fn receive(b: &Bench, raw: Bytes) -> Option<Opened> {
    let parsed = pr_mime::parse_message(&raw);
    learn(&b.session, vec![(parsed.headers.clone(), b.session.now())])
        .await
        .unwrap();
    Some(open(&b.session, &parsed.headers, raw, &parsed.protection?, true).await)
}

// ── Exchanging keys ──

/// Make a key for the identity.
pub async fn new_key(b: &Bench) -> Key {
    let identity_id = identity(b).await.id;
    generate(
        &b.session,
        GenerateKeyReq {
            identity_id,
            expires_days: None,
        },
    )
    .await
    .unwrap()
}

pub async fn check(b: &Bench, email: &str) -> RecipientCheck {
    let req = RecipientCheckReq {
        emails: vec![email.into()],
        lookup: false,
    };
    check_recipients(&b.session, req).await.unwrap().remove(0)
}

/// The only copy of a message.
pub async fn one(b: &Bench, letter: Letter) -> Bytes {
    let mut all = letter.send(b).await;
    assert_eq!(all.len(), 1);
    all.remove(0).1
}

/// The header of a message from this address that carries this key.
pub fn with_key(b: &Bench, email: &str, key: &SecretKey, date: i64) -> (MessageHeaders, i64) {
    let header = pr_crypto::autocrypt::Header::new(email, key, false, b.session.now()).unwrap();
    let headers = MessageHeaders {
        from: vec![Address::new(None, email)],
        date: Some(date),
        autocrypt: Some(header.to_value()),
        ..Default::default()
    };
    (headers, date)
}

/// The keys that mail to this address is encrypted with.
pub async fn used(b: &Bench, email: &str) -> Vec<String> {
    let picks = recipients::pick(&b.session, &[email.to_owned()])
        .await
        .unwrap();
    let used = picks.into_iter().flat_map(|p| [p.pgp, p.smime]).flatten();
    used.map(|k| k.stored.key.fingerprint).collect()
}

// ── Keys from elsewhere ──

pub const PASSWORD: &str = "correct horse";

pub async fn read_text(b: &Bench, text: &str, password: Option<&str>) -> Result<ImportKeyRes> {
    let password = password.map(Secret::from);
    import(
        &b.session,
        ImportKeyReq {
            text: Some(text.into()),
            path: None,
            password,
        },
    )
    .await
}

pub fn kind<T>(r: Result<T>) -> ErrorKind {
    r.err().expect("this must not work").kind
}

/// Read a file with keys, as if the user had pasted it.
pub async fn paste(b: &Bench, keys: &[u8]) {
    let text = Some(Secret::from(lossy(keys)));
    let done = import(
        &b.session,
        ImportKeyReq {
            text,
            path: None,
            password: None,
        },
    )
    .await
    .unwrap();
    assert!(!done.keys.is_empty() && done.skipped == 0);
}
