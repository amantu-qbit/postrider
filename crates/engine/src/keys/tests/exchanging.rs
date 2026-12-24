//! Two and more people who write to each other, each with an engine of their own.

use super::world::*;
use crate::keys::learn;
use pr_types::api::{KeySource, KeyTrust, SignatureState};
use pr_types::{Address, MessageHeaders};

/// Nobody has to do anything for it but write to each other.
#[test]
fn after_one_message_each_they_can_encrypt() {
    run(async {
        let (mut ann, bob) = (bench_of(ANN).await, bench_of(BOB).await);
        new_key(&ann).await;
        new_key(&bob).await;
        assert!(!check(&ann, BOB).await.pgp && !check(&bob, ANN).await.pgp);

        let hello = one(&ann, Letter::clear(&[BOB], "Hello Bob")).await;
        assert!(
            receive(&bob, hello).await.is_none(),
            "it is neither signed nor encrypted"
        );
        let c = check(&bob, "Ann@Example.org").await;
        assert_eq!(
            (c.email.as_str(), c.pgp, c.verified, c.note),
            ("Ann@Example.org", true, false, None)
        );

        // Bob can encrypt his answer, and that is how Ann gets his key.
        let answer = one(&bob, Letter::to(&[ANN], "Hello Ann")).await;
        assert!(!String::from_utf8_lossy(&answer).contains("Hello"));
        while !quiet(&mut ann).await {}
        let o = receive(&ann, answer).await.unwrap();
        assert_eq!(text(&o).trim(), "Hello Ann");
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        keys_changed(&mut ann).await;
        assert!(check(&ann, BOB).await.pgp);

        let last = one(&ann, Letter::to(&[BOB], "Goodbye Bob")).await;
        let o = receive(&bob, last.clone()).await.unwrap();
        assert_eq!(text(&o).trim(), "Goodbye Bob");
        // The copy in Sent can be read by whoever sent it.
        let o = opened(&ann, last).await;
        assert_eq!(text(&o).trim(), "Goodbye Bob");
        assert_eq!(o.security.signature, SignatureState::Trusted);

        let known = keys_of(&bob, ANN).await;
        assert_eq!(known.len(), 1);
        assert_eq!(
            (known[0].source, known[0].trust),
            (KeySource::Autocrypt, KeyTrust::Unverified)
        );
        assert!(known[0].in_use && !known[0].private);
    });
}

/// Whoever gets an encrypted message together with others can answer to all of them.
#[test]
fn an_encrypted_message_introduces_its_recipients_to_each_other() {
    run(async {
        let (ann, mut bob, carl) = (
            bench_of(ANN).await,
            bench_of(BOB).await,
            bench_of("carl@example.com").await,
        );
        for b in [&ann, &bob, &carl] {
            new_key(b).await;
        }
        for b in [&bob, &carl] {
            let hello = one(b, Letter::clear(&[ANN], "Hello Ann")).await;
            receive(&ann, hello).await;
        }
        let both = one(
            &ann,
            Letter {
                cc: vec!["Carl@example.com".into()],
                ..Letter::to(&[BOB], "To you both")
            },
        )
        .await;
        assert!(
            !String::from_utf8_lossy(&both).contains("Gossip"),
            "only those who can read the message learn of it"
        );

        // From a message that cannot be trusted nothing is learned.
        let forged = String::from_utf8(both.to_vec())
            .unwrap()
            .replacen(ANN, "eve@example.org", 1);
        let o = receive(&bob, forged.into()).await.unwrap();
        assert_ne!(o.security.signature, SignatureState::Valid);
        assert!(!check(&bob, "carl@example.com").await.pgp);

        receive(&bob, both.clone()).await.unwrap();
        bob.until("Bob knows Carl", async || {
            check(&bob, "carl@example.com").await.pgp
        })
        .await;
        let to_all = Letter {
            cc: vec!["carl@example.com".into()],
            ..Letter::to(&[ANN], "Thank you")
        };
        let answer = one(&bob, to_all).await;
        for b in [&ann, &carl] {
            assert_eq!(
                text(&receive(b, answer.clone()).await.unwrap()).trim(),
                "Thank you"
            );
        }
        while !quiet(&mut bob).await {}
        receive(&bob, both).await.unwrap();
        assert!(quiet(&mut bob).await, "reading it again brings nothing new");
    });
}

#[test]
fn another_key_for_the_same_address_changes_nothing_but_is_noticed() {
    run(async {
        let mut b = bench().await;
        let now = b.session.now();
        let (first, second) = (key(&b, ANN), key(&b, ANN));
        learn(&b.session, vec![with_key(&b, ANN, &first, now - 100)])
            .await
            .unwrap();
        keys_changed(&mut b).await;
        assert_eq!(check(&b, ANN).await.note, None);
        learn(&b.session, vec![with_key(&b, ANN, &second, now - 50)])
            .await
            .unwrap();
        keys_changed(&mut b).await;

        let c = check(&b, ANN).await;
        assert!(c.pgp && c.note.unwrap().contains("Another key"));
        assert_eq!(used(&b, ANN).await, [first.fingerprint()]);
        // Only the user can change that.
        trust(&b, &second.fingerprint(), KeyTrust::Verified).await;
        assert_eq!(used(&b, ANN).await, [second.fingerprint()]);
        assert!(check(&b, ANN).await.verified);
    });
}

#[test]
fn which_headers_count() {
    run(async {
        let mut b = bench().await;
        let now = b.session.now();
        let k = key(&b, ANN);
        let good = with_key(&b, ANN, &k, now - 100);
        let other = with_key(&b, BOB, &key(&b, BOB), now - 100).0.autocrypt;
        let mut bad = Vec::new();
        let mut but = |change: &dyn Fn(&mut MessageHeaders)| {
            let mut headers = good.0.clone();
            change(&mut headers);
            bad.push((headers, good.1));
        };
        but(&|h| h.from.push(Address::new(None, BOB)));
        but(&|h| h.from.clear());
        but(&|h| h.autocrypt = other.clone());
        but(&|h| h.autocrypt = Some("addr=ann@example.org; keydata=AAAA".into()));
        but(&|h| h.autocrypt = Some(String::new()));
        but(&|h| {
            h.authentication_results =
                vec!["mx.example.com; dmarc=fail header.from=example.org".into()]
        });
        but(&|h| h.content_type = Some("multipart/report".into()));
        but(&|h| h.autocrypt = None);
        learn(&b.session, bad).await.unwrap();
        assert!(quiet(&mut b).await);
        assert!(crate::keys::list(&b.session).await.unwrap().is_empty());

        // A date in the future counts as now, so that it cannot block what comes later.
        let mut future = with_key(&b, ANN, &k, now + 400 * DAY);
        future.1 = now;
        learn(&b.session, vec![future]).await.unwrap();
        keys_changed(&mut b).await;
        b.session.pass_time(100);
        let newer = k.set_expiry(Some(now + 90 * DAY), now).unwrap();
        learn(&b.session, vec![with_key(&b, ANN, &newer, now + 90)])
            .await
            .unwrap();
        keys_changed(&mut b).await;
        assert_eq!(keys_of(&b, ANN).await[0].expires, Some(now + 90 * DAY));
    });
}

/// Nobody gets to fill the store.
#[test]
fn a_flood_of_keys_ends_somewhere() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let flood: Vec<_> = (0..60)
            .map(|n| with_key(&b, ANN, &key(&b, ANN), now - 100 + n))
            .collect();
        let first = flood[0].clone();
        learn(&b.session, flood).await.unwrap();
        let known = keys_of(&b, ANN).await;
        assert!(known.len() <= 16, "{}", known.len());
        let used: Vec<_> = known.iter().filter(|k| k.in_use).collect();
        assert_eq!(used.len(), 1);
        let value = first.0.autocrypt.unwrap();
        let first = pr_crypto::autocrypt::Header::parse(&value, ANN, b.session.now()).unwrap();
        assert_eq!(used[0].fingerprint, first.key.fingerprint());
    });
}

/// Mail comes in while somebody reads, and in several accounts at once.
#[test]
fn many_things_at_once() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let people: Vec<String> = (0..12).map(|n| format!("p{n}@example.org")).collect();
        let keys: Vec<_> = people.iter().map(|p| key(&b, p)).collect();
        let all = || {
            people
                .iter()
                .zip(&keys)
                .map(|(p, k)| with_key(&b, p, k, now))
                .collect::<Vec<_>>()
        };
        let learning = |mail| {
            tokio::spawn({
                let s = b.session.clone();
                async move { learn(&s, mail).await }
            })
        };
        let tasks: Vec<_> = (0..8).map(|_| learning(all())).collect();
        // Whoever asked may lose interest at any moment.
        tasks[0].abort();
        tasks[5].abort();
        for t in tasks {
            if let Ok(done) = t.await {
                done.unwrap();
            }
        }
        for (p, k) in people.iter().zip(&keys) {
            let known = keys_of(&b, p).await;
            assert_eq!(
                known.iter().map(|k| &k.fingerprint).collect::<Vec<_>>(),
                [&k.fingerprint()]
            );
        }
    });
}

/// An address can be written in several ways and is still the same.
#[test]
fn addresses_with_other_letters() {
    run(async {
        let mut b = bench().await;
        let unicode = "ann@b\u{fc}cher.example.org";
        let k = key(&b, unicode);
        let (mut headers, date) = with_key(&b, unicode, &k, b.session.now());
        headers.from = vec![Address::new(None, "Ann@xn--bcher-kva.example.org")];
        learn(&b.session, vec![(headers, date)]).await.unwrap();
        keys_changed(&mut b).await;
        for written in [
            unicode,
            "ANN@B\u{dc}CHER.example.org",
            "ann@xn--bcher-kva.example.org",
            " ann@XN--BCHER-KVA.EXAMPLE.ORG ",
        ] {
            let c = check(&b, written).await;
            assert!(c.pgp, "{written}");
            assert_eq!(c.email, written);
        }
    });
}
