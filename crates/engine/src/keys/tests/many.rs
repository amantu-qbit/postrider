//! How long it takes with many keys. Prints numbers; only what is far off fails.
//!
//! `cargo test --release -p pr-engine keys::tests::many -- --ignored --nocapture --test-threads 1`

use super::world::*;
use crate::keys::{check_recipients, learn, list, open};
use crate::testing::Bench;
use pr_crypto::pgp::{self, Recipients, SecretKey};
use pr_types::api::{KeySource, RecipientCheckReq, SignatureState};
use pr_types::{Address, MessageHeaders};
use std::time::{Duration, Instant};

const MANY: usize = 2000;

/// Time of the best of some attempts.
async fn best<T, F: Future<Output = T>>(what: &str, mut work: impl FnMut() -> F) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let start = Instant::now();
        work().await;
        best = best.min(start.elapsed());
    }
    println!("{what}: {best:.1?}");
    best
}

async fn once<T>(what: &str, work: impl Future<Output = T>) -> (T, Duration) {
    let start = Instant::now();
    let done = work.await;
    let time = start.elapsed();
    println!("{what}: {time:.1?}");
    (done, time)
}

fn address(n: usize) -> String {
    format!("p{n}@example.org")
}

/// With this many keys that came with mail, and one of my own.
async fn world() -> (Bench, Vec<SecretKey>) {
    let mut b = bench().await;
    own(&b, &key(&b, ME)).await;
    let now = b.session.now();
    let start = Instant::now();
    let keys: Vec<SecretKey> = (0..MANY).map(|n| key(&b, &address(n))).collect();
    println!("making {MANY} keys: {:.1?}", start.elapsed());
    let mail: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(n, k)| {
            let value = pr_crypto::autocrypt::Header::new(&address(n), k, false, now)
                .unwrap()
                .to_value();
            let from = vec![Address::new(None, &address(n))];
            (
                MessageHeaders {
                    from,
                    autocrypt: Some(value),
                    date: Some(now),
                    ..Default::default()
                },
                now,
            )
        })
        .collect();
    once(
        "learning them from as many messages, in batches of 100",
        async {
            for batch in mail.chunks(100) {
                learn(&b.session, batch.to_vec()).await.unwrap();
            }
        },
    )
    .await;
    once("the same messages again", async {
        for batch in mail.chunks(100) {
            learn(&b.session, batch.to_vec()).await.unwrap();
        }
    })
    .await;
    // Nothing is in memory.
    b.restart().await;
    (b, keys)
}

fn from_sender(b: &Bench, n: usize, k: &SecretKey, me: &SecretKey) -> bytes::Bytes {
    let to = Recipients {
        own: k.public(),
        others: &[me.public()],
    };
    let armored = pgp::encrypt(&plain("Hello"), &to, Some(k), b.session.now()).unwrap();
    encrypted(&address(n), armored).into()
}

#[test]
#[ignore = "takes a minute and is meant for an optimised build"]
fn two_thousand_keys() {
    run(async {
        let (b, keys) = world().await;
        let s = &b.session;
        let me = {
            let k = key(&b, ME);
            own(&b, &k).await;
            k
        };
        let check = async |people: std::ops::Range<usize>| {
            let emails = people.map(address).collect();
            check_recipients(
                s,
                RecipientCheckReq {
                    emails,
                    lookup: false,
                },
            )
            .await
            .unwrap()
        };
        let (c, first) = once("check_recipients, one, for the first time", check(5..6)).await;
        assert!(c[0].pgp);
        best("check_recipients, one", async || check(5..6).await).await;
        once(
            "check_recipients, a hundred, for the first time",
            check(100..200),
        )
        .await;
        let all = best("check_recipients, a hundred", async || {
            check(100..200).await
        })
        .await;

        let raw = from_sender(&b, 7, &keys[7], &me);
        let parsed = pr_mime::parse_message(&raw);
        let protection = parsed.protection.unwrap();
        let look = async || {
            open(s, &parsed.headers, raw.clone(), &protection, true)
                .await
                .security
                .signature
        };
        assert_eq!(
            once("open, sender known", look()).await.0,
            SignatureState::Valid
        );
        let opening = best("open, sender known", look).await;

        // Nothing is known about the sender, so all keys have to be looked at.
        let stranger = SecretKey::generate(None, "x@example.org", None, s.now() - 5).unwrap();
        let signature = pgp::sign_detached(&plain("Hello"), &stranger, s.now())
            .unwrap()
            .armored;
        let raw: bytes::Bytes =
            message("x@example.org", signed_pgp(&plain("Hello"), signature)).into();
        let parsed = pr_mime::parse_message(&raw);
        let protection = parsed.protection.unwrap();
        let look = async || {
            open(s, &parsed.headers, raw.clone(), &protection, true)
                .await
                .security
                .signature
        };
        assert_eq!(
            once("open, signer unknown, for the first time", look())
                .await
                .0,
            SignatureState::UnknownKey
        );
        best("open, signer unknown", look).await;

        let (known, _) = once("list, after that", async { list(s).await.unwrap() }).await;
        assert_eq!(known.len(), MANY + 2);
        best("list", async || list(s).await.unwrap()).await;

        let newcomer = key(&b, "new@example.org");
        once("a new key", known_key(&b, &newcomer)).await;
        once("open after that, signer unknown", look()).await;
        assert!(
            first < Duration::from_secs(1)
                && all < Duration::from_secs(1)
                && opening < Duration::from_secs(1)
        );
    });
}

async fn known_key(b: &Bench, k: &SecretKey) {
    known(b, k, KeySource::Autocrypt).await;
}
