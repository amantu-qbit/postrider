//! Nobody waits for the answer any more, or the program ends, while something is going on.

use super::world::*;
use crate::keys::lookup::tests::Fetch;
use crate::keys::{check_recipients, generate, import, learn, lookup, open};
use crate::testing::Bench;
use pr_crypto::autocrypt::Header;
use pr_types::api::{GenerateKeyReq, ImportKeyReq, LookupKeyReq, RecipientCheckReq, Security};
use pr_types::{Address, MessageHeaders};
use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

async fn request(b: &Bench) -> GenerateKeyReq {
    GenerateKeyReq {
        identity_id: identity(b).await.id,
        expires_days: None,
    }
}

/// Until nothing is going on any more: whatever is needs the session.
async fn idle(b: &Bench, before: usize) {
    b.until("everything ends", async || {
        Arc::strong_count(&b.session) <= before
    })
    .await;
}

#[test]
fn a_key_is_made_and_entered_or_not_made_at_all() {
    run(async {
        let b = bench().await;
        let before = Arc::strong_count(&b.session);
        // Whoever has only just asked gets nothing.
        let req = request(&b).await;
        let mut asked = Box::pin(generate(&b.session, req));
        let once = poll_fn(|cx| Poll::Ready(asked.as_mut().poll(cx))).await;
        assert!(once.is_pending());
        drop(asked);
        idle(&b, before).await;
        assert!(b.session.store.keys().await.unwrap().is_empty());

        // From some moment on, a key is made without anybody waiting for it.
        let mut with = 0;
        let mut wait = Duration::ZERO;
        while with < 10 {
            let req = request(&b).await;
            let made = tokio::time::timeout(wait, generate(&b.session, req)).await;
            idle(&b, before).await;
            let mut all = b.session.store.keys().await.unwrap();
            let entered = identity(&b).await.pgp_key;
            match all.pop() {
                Some(k) => {
                    with += 1;
                    assert!(k.key.private && all.is_empty());
                    assert_eq!(entered.as_ref(), Some(&k.key.fingerprint));
                    b.session
                        .store
                        .delete_key(&k.key.fingerprint)
                        .await
                        .unwrap();
                }
                None => {
                    assert_eq!(entered, None);
                    assert!(made.is_err(), "somebody was told that there is one");
                }
            }
            wait += Duration::from_micros(500);
        }
    });
}

/// A message is opened again and again by somebody who changes their mind. That costs nothing but time.
#[test]
fn a_message_that_was_closed_before_it_was_open() {
    run(async {
        let b = bench().await;
        own(&b, &key(&b, ME)).await;
        let raw = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        for n in 0..40 {
            let wait = Duration::from_micros(n * 100);
            let _ = tokio::time::timeout(wait, opened(&b, raw.clone())).await;
        }
        assert_eq!(text(&opened(&b, raw).await).trim(), "x");
    });
}

#[test]
fn the_end_comes_in_the_middle() {
    run(async {
        let mut b = bench().await;
        own(&b, &key(&b, ME)).await;
        let raw = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        let ann = key(&b, ANN);
        for wait in [0, 1, 2, 5, 10, 20, 50] {
            let s = &b.session;
            // This provider never answers.
            let never: Fetch = Arc::new(|_| Box::pin(std::future::pending()));
            *s.keys.lookups.instead.lock().unwrap() = Some(never);
            let mut going = tokio::task::JoinSet::new();
            let (me, req) = (s.clone(), request(&b).await);
            going.spawn(async move { drop(generate(&me, req).await) });
            let (me, text) = (s.clone(), ann.public().to_armored().unwrap());
            let req = ImportKeyReq {
                text: Some(text.into()),
                path: None,
                password: None,
            };
            going.spawn(async move { drop(import(&me, req).await) });
            let me = s.clone();
            going.spawn(async move {
                let emails = (0..50).map(|n| format!("p{n}@example.org")).collect();
                drop(
                    check_recipients(
                        &me,
                        RecipientCheckReq {
                            emails,
                            lookup: true,
                        },
                    )
                    .await,
                );
                let email = BOB.to_owned();
                drop(lookup(&me, LookupKeyReq { email }).await);
            });
            let (me, now, value) = (s.clone(), s.now(), {
                let header = Header::gossip(ANN, ann.public(), s.now()).unwrap();
                header.to_value()
            });
            going.spawn(async move {
                let headers = MessageHeaders {
                    from: vec![Address::new(None, ANN)],
                    autocrypt: Some(value),
                    ..MessageHeaders::default()
                };
                drop(learn(&me, vec![(headers, now)]).await);
            });
            let (me, mail) = (s.clone(), raw.clone());
            going.spawn(async move {
                let parsed = pr_mime::parse_message(&mail);
                let protection = parsed.protection.unwrap();
                let Security {
                    decrypted, problem, ..
                } = open(&me, &parsed.headers, mail, &protection, true)
                    .await
                    .security;
                assert!(decrypted || problem.is_some(), "nobody says why");
            });
            tokio::time::sleep(Duration::from_millis(wait)).await;

            let start = std::time::Instant::now();
            b.restart().await;
            assert!(start.elapsed() < Duration::from_secs(4), "it waited");
            let all = tokio::time::timeout(Duration::from_secs(20), async {
                while let Some(done) = going.join_next().await {
                    done.unwrap();
                }
            });
            all.await.expect("a request never ends");

            // Whatever is there is complete.
            let entered = identity(&b).await.pgp_key.unwrap();
            assert!(b.session.store.key(&entered).await.unwrap().key.private);
            assert!(opened(&b, raw.clone()).await.security.decrypted);
        }
    });
}
