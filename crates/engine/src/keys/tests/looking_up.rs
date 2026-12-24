//! Asking the providers of others for keys. They are played by a function, or by a small server on this
//! computer: the real client refuses to connect to one here, and rightly so.

use super::certificates;
use super::world::*;
use crate::keys::lookup::tests::Fetch;
use crate::keys::{check_recipients, lookup};
use crate::testing::Bench;
use bytes::Bytes;
use pr_crypto::pgp::SecretKey;
use pr_types::api::{
    KeySource, KeyTrust, LookupKeyReq, RecipientCheck, RecipientCheckReq, Settings,
};
use pr_types::{Error, ErrorKind, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Answers by URL. Everything else is a host that does not exist.
#[derive(Default)]
struct Providers {
    answers: Mutex<HashMap<String, Result<Bytes>>>,
    asked: Mutex<Vec<String>>,
    now: AtomicUsize,
    most: AtomicUsize,
    slow: Mutex<Duration>,
}

impl Providers {
    fn new(b: &Bench) -> Arc<Self> {
        let me = Arc::new(Self::default());
        let answering = me.clone();
        let fetch: Fetch = Arc::new(move |url| {
            let me = answering.clone();
            Box::pin(async move { me.answer(url).await })
        });
        *b.session.keys.lookups.instead.lock().unwrap() = Some(fetch);
        me
    }
    async fn answer(&self, url: String) -> Result<Bytes> {
        self.asked.lock().unwrap().push(url.clone());
        self.most.fetch_max(
            self.now.fetch_add(1, Ordering::SeqCst) + 1,
            Ordering::SeqCst,
        );
        let slow = *self.slow.lock().unwrap();
        tokio::time::sleep(slow).await;
        self.now.fetch_sub(1, Ordering::SeqCst);
        let answer = self.answers.lock().unwrap().get(&url).cloned();
        answer.unwrap_or_else(|| Err(Error::network("There is no such host")))
    }
    fn has(&self, email: &str, advanced: bool, answer: Result<Bytes>) {
        let places = pr_crypto::wkd::locations(email).unwrap();
        let url = if advanced {
            places.advanced
        } else {
            places.direct
        };
        self.answers.lock().unwrap().insert(url, answer);
    }
    /// What was asked since the last time.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

fn public(k: &SecretKey) -> Result<Bytes> {
    Ok(k.public().to_bytes().into())
}

async fn check(b: &Bench, emails: &[&str]) -> Vec<RecipientCheck> {
    let req = RecipientCheckReq {
        emails: emails.iter().map(|e| (*e).to_owned()).collect(),
        lookup: true,
    };
    check_recipients(&b.session, req).await.unwrap()
}

/// Until nobody is asked any more.
async fn idle(b: &Bench) {
    b.until("all lookups end", async || b.session.keys.lookups.is_idle())
        .await;
}

#[test]
fn keys_of_recipients_turn_up_by_themselves() {
    run(async {
        let mut b = bench().await;
        let providers = Providers::new(&b);
        let ann = key(&b, ANN);
        // The advanced address does not exist, as with most providers. They see how the name was written.
        providers.has("Ann@example.org", false, public(&ann));
        let c = check(&b, &["Ann@example.org", BOB]).await;
        assert!(
            !c[0].pgp && !c[1].pgp,
            "the answer does not wait for anybody"
        );
        keys_changed(&mut b).await;
        let c = check(&b, &["Ann@example.org", BOB]).await;
        assert_eq!((c[0].pgp, c[0].verified, c[1].pgp), (true, false, false));
        let known = keys_of(&b, ANN).await;
        assert_eq!(
            (known[0].source, known[0].trust),
            (KeySource::Wkd, KeyTrust::Unverified)
        );

        idle(&b).await;
        let asked = providers.asked();
        assert_eq!(
            asked.iter().filter(|u| u.contains("example.net")).count(),
            2,
            "{asked:?}"
        );
        assert!(
            asked[0].contains("openpgpkey.example.org/")
                || asked[1].contains("openpgpkey.example.org/")
        );
        check(&b, &[BOB, ANN]).await;
        idle(&b).await;
        assert!(providers.asked().is_empty(), "a miss is remembered");
        b.session.pass_time(DAY + 1);
        check(&b, &[BOB]).await;
        idle(&b).await;
        assert_eq!(providers.asked().len(), 2);
    });
}

/// A certificate may be there because the provider is not to be trusted.
#[test]
fn nobody_is_asked_next_to_a_certificate_that_was_decided_for() {
    run(async {
        let Some((b, pki)) = certificates::world(&[("ann", ANN)]).await else {
            return;
        };
        let providers = Providers::new(&b);
        paste(&b, &pki.dir.read("ann.pem")).await;
        assert!(check(&b, &[ANN]).await[0].smime);
        idle(&b).await;
        assert!(providers.asked().is_empty());

        // One that just came along is no reason.
        pki.issue(&Request {
            name: "bob",
            email: Some(BOB),
            key: "P-256",
            issuer: "bob",
            ..Default::default()
        });
        let signature = certificates::sign(&pki, "bob", "entity", "");
        let raw = message(
            BOB,
            certificates::detached(&pki.dir.read("entity"), &signature),
        );
        opened(&b, raw).await;
        b.until("his certificate is known", async || {
            check(&b, &[BOB]).await[0].smime
        })
        .await;
        idle(&b).await;
        assert!(!providers.asked().is_empty());
    });
}

/// The provider of a recipient does not hear of mail that is not going to be encrypted.
#[test]
fn nobody_is_asked_unless_encryption_is_wanted() {
    run(async {
        let b = bench().await;
        let providers = Providers::new(&b);
        providers.has(ANN, false, public(&key(&b, ANN)));
        let req = RecipientCheckReq {
            emails: vec![ANN.into()],
            lookup: false,
        };
        assert!(!check_recipients(&b.session, req).await.unwrap()[0].pgp);
        idle(&b).await;
        assert!(providers.asked().is_empty());
    });
}

/// A provider that has the advanced address means what it says there.
#[test]
fn a_no_is_a_no_and_a_failure_is_forgotten_sooner() {
    run(async {
        let b = bench().await;
        let providers = Providers::new(&b);
        providers.has(ANN, true, Err(Error::not_found("no such file")));
        providers.has(ANN, false, public(&key(&b, ANN)));
        check(&b, &[ANN]).await;
        idle(&b).await;
        assert_eq!(providers.asked().len(), 1);

        for (kind, places) in [
            (ErrorKind::Network, 2),
            (ErrorKind::Timeout, 1),
            (ErrorKind::Certificate, 1),
            (ErrorKind::Protocol, 1),
        ] {
            providers.has(BOB, true, Err(Error::new(kind, "it does not work")));
            providers.has(BOB, false, Err(Error::new(kind, "it does not work")));
            check(&b, &[BOB]).await;
            idle(&b).await;
            assert_eq!(providers.asked().len(), places, "{kind:?}");
            check(&b, &[BOB]).await;
            idle(&b).await;
            assert!(providers.asked().is_empty(), "{kind:?}");
            b.session.pass_time(601);
        }
        providers.has(BOB, true, public(&key(&b, BOB)));
        check(&b, &[BOB]).await;
        idle(&b).await;
        assert!(check(&b, &[BOB]).await[0].pgp);
    });
}

#[test]
fn nobody_is_asked_without_need() {
    run(async {
        let mut b = bench().await;
        let providers = Providers::new(&b);
        known(&b, &key(&b, ANN), KeySource::Autocrypt).await;
        // Known, my own, and those that nobody outside should hear about.
        let inside = [
            ANN,
            ME,
            "boss@intranet",
            "a@server.local",
            "a@[10.0.0.1]",
            "a@127.0.0.1",
            "Ann",
            "",
            "a@b@c",
        ];
        let c = check(&b, &inside).await;
        assert_eq!(
            c.iter().map(|c| c.email.as_str()).collect::<Vec<_>>(),
            inside
        );
        idle(&b).await;
        assert_eq!(providers.asked(), Vec::<String>::new());

        b.settings = Settings {
            key_lookup: false,
            ..Settings::default()
        };
        b.session.set_settings(b.settings.clone());
        check(&b, &[BOB]).await;
        idle(&b).await;
        assert!(providers.asked().is_empty());

        // The user can still ask, and as often as they like.
        let ask = async || {
            lookup(
                &b.session,
                LookupKeyReq {
                    email: format!(" {BOB} "),
                },
            )
            .await
        };
        assert_eq!(ask().await.unwrap_err().kind, ErrorKind::Network);
        providers.has(BOB, false, Err(Error::not_found("no such file")));
        assert!(ask().await.unwrap().is_empty());
        let bob = key(&b, BOB);
        providers.has(BOB, false, public(&bob));
        let found = ask().await.unwrap();
        assert_eq!(
            (found.len(), found[0].fingerprint.clone(), found[0].in_use),
            (1, bob.fingerprint(), true)
        );
        assert_eq!(
            lookup(
                &b.session,
                LookupKeyReq {
                    email: "nonsense".into()
                }
            )
            .await
            .unwrap_err()
            .kind,
            ErrorKind::Invalid
        );
    });
}

#[test]
fn answers_that_make_no_sense() {
    run(async {
        let mut b = bench().await;
        let providers = Providers::new(&b);
        let carl = key(&b, "carl@example.com");
        for junk in [
            Bytes::new(),
            "<html>".into(),
            public(&carl).unwrap(),
            vec![0x99; 100_000].into(),
        ] {
            providers.has(ANN, true, Ok(junk));
            assert!(
                lookup(&b.session, LookupKeyReq { email: ANN.into() })
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(quiet(&mut b).await);
        assert!(crate::keys::list(&b.session).await.unwrap().is_empty());

        // One that turns up later than another is stored, but not used.
        let (first, second) = (key(&b, ANN), key(&b, ANN));
        known(&b, &first, KeySource::Autocrypt).await;
        providers.has(ANN, true, public(&second));
        let found = lookup(&b.session, LookupKeyReq { email: ANN.into() })
            .await
            .unwrap();
        assert_eq!(
            (found[0].fingerprint.clone(), found[0].in_use),
            (second.fingerprint(), false)
        );
        assert!(check(&b, &[ANN]).await[0].note.is_some());
    });
}

/// The user types quickly, and everything they typed is asked for once, a few at a time.
#[test]
fn a_few_at_a_time_and_each_once() {
    run(async {
        let b = bench().await;
        let providers = Providers::new(&b);
        *providers.slow.lock().unwrap() = Duration::from_millis(20);
        let people: Vec<String> = (0..30).map(|n| format!("p{n}@example.org")).collect();
        let all: Vec<&str> = people.iter().map(String::as_str).collect();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            assert_eq!(check(&b, &all).await.len(), 30);
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "{:?}",
                start.elapsed()
            );
        }
        idle(&b).await;
        assert_eq!(providers.asked().len(), 60, "each at both places");
        assert!(providers.most.load(Ordering::SeqCst) <= 4);
    });
}

/// Neither one that never answers nor the end of the session may leave anything behind.
#[test]
fn a_provider_that_does_not_answer() {
    run(async {
        let mut b = bench().await;
        let providers = Providers::new(&b);
        *providers.slow.lock().unwrap() = Duration::from_secs(600);
        let e = lookup(&b.session, LookupKeyReq { email: ANN.into() })
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        check(&b, &[BOB]).await;
        let old = b.session.clone();
        b.restart().await;
        assert!(old.keys.lookups.is_idle());
    });
}

/// With a server that speaks HTTP, as far as that is needed here.
#[test]
fn from_a_server() {
    run(async {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut b = bench().await;
        let ann = key(&b, ANN);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let path = pr_crypto::wkd::locations(ANN).unwrap().direct;
        let path = path.strip_prefix("https://example.org").unwrap().to_owned();
        let body = ann.public().to_bytes();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = listener.accept().await {
                let mut request = vec![0; 4096];
                let n = c.read(&mut request).await.unwrap();
                let found = String::from_utf8_lossy(&request[..n])
                    .starts_with(&format!("GET {path} HTTP/1.1\r\n"));
                let (status, body) = if found {
                    ("200 OK", &body[..])
                } else {
                    ("404 Not Found", &b"no"[..])
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                c.write_all(&[head.as_bytes(), body].concat())
                    .await
                    .unwrap();
            }
        });
        let fetch: Fetch = Arc::new(move |url| {
            Box::pin(async move {
                let Some(rest) = url.strip_prefix("https://example.org") else {
                    return Err(Error::network("There is no such host"));
                };
                let network = |_| Error::network("The connection was lost");
                let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .map_err(network)?;
                let request = format!("GET {rest} HTTP/1.1\r\nHost: example.org\r\n\r\n");
                c.write_all(request.as_bytes()).await.map_err(network)?;
                let mut answer = Vec::new();
                c.read_to_end(&mut answer).await.map_err(network)?;
                let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                if !answer.starts_with(b"HTTP/1.1 200") {
                    return Err(Error::not_found("no such file"));
                }
                Ok(answer.split_off(end + 4).into())
            })
        });
        *b.session.keys.lookups.instead.lock().unwrap() = Some(fetch);
        check(&b, &[ANN]).await;
        keys_changed(&mut b).await;
        assert_eq!(keys_of(&b, ANN).await[0].fingerprint, ann.fingerprint());
        let nobody = lookup(
            &b.session,
            LookupKeyReq {
                email: "nobody@example.org".into(),
            },
        )
        .await
        .unwrap();
        assert!(nobody.is_empty());
    });
}
