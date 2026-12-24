//! Whose key it is: what somebody can do with a key that carries the address of somebody else.

use super::certificates::{self, detached, own_certificate, sign};
use super::programs::pki::PERSON;
use super::world::*;
use crate::keys::learn::Learned;
use crate::keys::{learn, open};
use crate::testing::Bench;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_crypto::autocrypt::Header;
use pr_crypto::pgp::{PublicKey, SecretKey};
use pr_types::api::{CryptoScheme, KeySource, KeyTrust, SignatureState};
use pr_types::{Address, MessageHeaders};

const MALLORY: &str = "mallory@example.net";
const EVE: &str = "eve@example.com";

/// The header of an ordinary message by Mallory, with a key as he has made it.
fn from_mallory(b: &Bench, key: &[u8]) -> (MessageHeaders, i64) {
    let headers = MessageHeaders {
        from: vec![Address::new(None, MALLORY)],
        autocrypt: Some(format!("addr={MALLORY}; keydata={}", STANDARD.encode(key))),
        ..MessageHeaders::default()
    };
    (headers, b.session.now())
}

/// Mallory writes the address of Ann into his key and goes on sending it from his own address, where nothing
/// has to be forged.
#[test]
fn a_key_does_not_count_for_the_address_of_somebody_else() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        for verified in [false, true] {
            let b = bench().await;
            let mallory = gpg.generate(&format!("Mallory <{MALLORY}>"), CURVE25519);
            let exported = || gpg.run(&["--export", &mallory], b"");
            learn(&b.session, vec![from_mallory(&b, &exported())])
                .await
                .unwrap();
            if verified {
                // The user has met him, and it is his key.
                trust(&b, &mallory, KeyTrust::Verified).await;
                assert!(check(&b, MALLORY).await.verified);
            }
            let ann = key(&b, ANN);
            b.session.pass_time(10);
            learn(&b.session, vec![with_key(&b, ANN, &ann, b.session.now())])
                .await
                .unwrap();
            assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);

            gpg.run(&["--quick-add-uid", &mallory, &format!("Ann <{ANN}>")], b"");
            b.session.pass_time(10);
            learn(&b.session, vec![from_mallory(&b, &exported())])
                .await
                .unwrap();
            assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
            let c = check(&b, ANN).await;
            assert_eq!((c.verified, c.note), (false, None));
            assert_eq!(check(&b, MALLORY).await.verified, verified);
        }
    });
}

/// A key that does not even name the address of its sender.
#[test]
fn a_key_for_somebody_else_is_not_taken() {
    run(async {
        let b = bench().await;
        let planted = key(&b, ANN);
        learn(
            &b.session,
            vec![from_mallory(&b, &planted.public().to_bytes())],
        )
        .await
        .unwrap();
        assert!(!check(&b, ANN).await.pgp);
        assert!(keys_of(&b, ANN).await.is_empty());
    });
}

/// What others say about the key of somebody counts until their own arrives.
#[test]
fn the_owner_of_an_address_knows_better_than_others() {
    run(async {
        let (mut b, eve) = (bench().await, bench_of(EVE).await);
        new_key(&b).await;
        new_key(&eve).await;
        receive(&b, one(&eve, Letter::clear(&[ME], "Hi")).await).await;
        receive(&eve, one(&b, Letter::clear(&[EVE], "Hi")).await).await;
        // Eve has made this key herself.
        let planted = key(&eve, ANN);
        known(&eve, &planted, KeySource::Autocrypt).await;
        let both = || Letter {
            cc: vec![ANN.into()],
            ..Letter::to(&[ME], "To you both")
        };
        receive(&b, one(&eve, both()).await).await;
        b.until("the user can answer to all", async || {
            check(&b, ANN).await.pgp
        })
        .await;
        assert_eq!(used(&b, ANN).await, [planted.fingerprint()]);

        let ann = key(&b, ANN);
        learn(&b.session, vec![with_key(&b, ANN, &ann, b.session.now())])
            .await
            .unwrap();
        assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
        assert_eq!(check(&b, ANN).await.note, None, "that is no news");

        // Nor does it say anything if somebody goes on talking.
        while !quiet(&mut b).await {}
        trust(&eve, &planted.fingerprint(), KeyTrust::Rejected).await;
        known(&eve, &key(&eve, ANN), KeySource::Autocrypt).await;
        eve.session.pass_time(10);
        b.session.pass_time(10);
        receive(&b, one(&eve, both()).await).await;
        while !quiet(&mut b).await {}
        assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
        assert_eq!(check(&b, ANN).await.note, None);
    });
}

/// Eve says that this is the key of somebody else.
async fn said(b: &mut Bench, email: &str, key: &PublicKey) {
    b.session.pass_time(10);
    let header = Header::gossip(email, key, b.session.now()).unwrap();
    let headers = MessageHeaders {
        from: vec![Address::new(None, EVE)],
        to: vec![Address::new(None, ME), Address::new(None, email)],
        ..MessageHeaders::default()
    };
    let learned = Learned {
        certificate: None,
        gossip: vec![header.to_value()],
    };
    learn::from_message(&b.session, &headers, learned);
    while !quiet(b).await {}
}

/// Somebody sends their own key.
async fn sent(b: &Bench, email: &str, key: &SecretKey) {
    b.session.pass_time(10);
    let mail = vec![with_key(b, email, key, b.session.now())];
    learn(&b.session, mail).await.unwrap();
}

#[test]
fn what_others_say_keeps_nothing_from_the_owner() {
    run(async {
        let mut b = bench().await;
        let keys: Vec<_> = (0..7).map(|_| key(&b, ANN)).collect();
        for k in &keys[..6] {
            said(&mut b, ANN, k.public()).await;
        }
        assert_eq!(keys_of(&b, ANN).await.len(), 4, "nobody needs more");
        assert_eq!(used(&b, ANN).await, [keys[0].fingerprint()]);
        assert!(check(&b, ANN).await.note.is_some(), "they do not agree");

        sent(&b, ANN, &keys[6]).await;
        assert_eq!(used(&b, ANN).await, [keys[6].fingerprint()]);
        assert_eq!(check(&b, ANN).await.note, None);
        // One of the others was hers as well, but it is not what she used first.
        sent(&b, ANN, &keys[1]).await;
        assert_eq!(used(&b, ANN).await, [keys[6].fingerprint()]);
        let note = check(&b, ANN).await.note.unwrap();
        assert!(note.starts_with("Another key has turned up"), "{note}");

        for _ in 0..20 {
            sent(&b, ANN, &key(&b, ANN)).await;
        }
        let known = keys_of(&b, ANN).await.len();
        assert_eq!(known, 3 + 16, "each has a limit of its own");
        assert_eq!(used(&b, ANN).await, [keys[6].fingerprint()]);
    });
}

/// The user has met Mallory. Then somebody says that his key is the one of Ann.
#[test]
fn a_decision_is_about_the_addresses_that_were_there() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let mut b = bench().await;
        let mallory = gpg.generate(&format!("Mallory <{MALLORY}>"), CURVE25519);
        let exported = || gpg.run(&["--export", &mallory], b"");
        let mail = vec![from_mallory(&b, &exported())];
        learn(&b.session, mail).await.unwrap();
        trust(&b, &mallory, KeyTrust::Verified).await;
        assert_eq!(keys_of(&b, MALLORY).await[0].trust, KeyTrust::Verified);
        gpg.run(&["--quick-add-uid", &mallory, &format!("Ann <{ANN}>")], b"");
        let mut found = pr_crypto::import(&exported(), None).unwrap().pgp.public;
        said(&mut b, ANN, &found.remove(0)).await;

        // Nobody knows a better one, but it is nothing the user has decided.
        let signed = async |b: &Bench, from: &str| {
            let entity = plain("Hello");
            let signature = gpg.run(
                &["--armor", "--local-user", &mallory, "--detach-sign"],
                &entity,
            );
            let raw = message(from, signed_pgp(&entity, signature));
            opened(b, raw).await.security.signature
        };
        let c = check(&b, ANN).await;
        assert!(c.pgp && !c.verified, "{c:?}");
        assert_eq!(signed(&b, ANN).await, SignatureState::Valid);
        assert!(check(&b, MALLORY).await.verified);
        assert_eq!(signed(&b, MALLORY).await, SignatureState::Trusted);
        // There is only one answer in the list, and it must not say too much.
        let shown = keys_of(&b, ANN).await.remove(0);
        assert_eq!((shown.emails.len(), shown.trust), (2, KeyTrust::Unverified));

        // Whoever decides now has seen both addresses.
        trust(&b, &mallory, KeyTrust::Verified).await;
        assert!(check(&b, ANN).await.verified);
        assert_eq!(signed(&b, ANN).await, SignatureState::Trusted);
        assert_eq!(keys_of(&b, ANN).await[0].trust, KeyTrust::Verified);
        trust(&b, &mallory, KeyTrust::Unverified).await;
        assert!(!check(&b, MALLORY).await.verified);
        // What was rejected is rejected for everybody.
        trust(&b, &mallory, KeyTrust::Rejected).await;
        for email in [ANN, MALLORY] {
            assert!(!check(&b, email).await.pgp);
            assert_eq!(signed(&b, email).await, SignatureState::UnknownKey);
        }
    });
}

/// The user has compared the fingerprint of a key. When it expires, that says nothing about another one,
/// which somebody may have sent long before to be next.
#[test]
fn nothing_that_arrived_by_itself_takes_the_place_of_a_verified_key() {
    run(async {
        for decision in [KeySource::Autocrypt, KeySource::Imported] {
            let b = bench().await;
            own(&b, &key(&b, ME)).await;
            let now = b.session.now();
            let ann = SecretKey::generate(Some("Ann"), ANN, Some(now + DAY), now).unwrap();
            known(&b, &ann, decision).await;
            if decision == KeySource::Autocrypt {
                trust(&b, &ann.fingerprint(), KeyTrust::Verified).await;
            }
            let other = key(&b, ANN);
            known(&b, &other, KeySource::Autocrypt).await;
            assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
            b.session.pass_time(2 * DAY);

            assert!(Letter::to(&[ANN], "x").protect(&b).await.is_err());
            let c = check(&b, ANN).await;
            let note = c.note.unwrap();
            assert!(!c.pgp && note.contains("expired"), "{note}");
            assert!(note.contains("nother key has turned up"), "{note}");
            assert!(used(&b, ANN).await.is_empty());

            // Its owner extends it, and nobody has to decide anything.
            let newer = ann
                .set_expiry(Some(now + 90 * DAY), b.session.now())
                .unwrap();
            learn(&b.session, vec![with_key(&b, ANN, &newer, b.session.now())])
                .await
                .unwrap();
            assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
            b.session.pass_time(90 * DAY);
            // Or the user decides.
            trust(&b, &other.fingerprint(), KeyTrust::Verified).await;
            assert_eq!(used(&b, ANN).await, [other.fingerprint()]);
            assert!(check(&b, ANN).await.verified);
        }
    });
}

/// A certificate that nobody vouches for names whomever its maker likes, and cannot be cut.
#[test]
fn a_certificate_counts_for_the_address_it_was_sent_from() {
    run(async {
        let Some((mut b, pki)) = certificates::world(&[("ann", ANN)]).await else {
            return;
        };
        pki.issue(&Request {
            name: "mallory",
            key: "P-256",
            issuer: "mallory",
            extensions: &format!("{PERSON}; subjectAltName=email:{MALLORY},email:{ANN}"),
            ..Default::default()
        });
        let entity = pki.dir.read("entity");
        let mail = |from: &str, name: &str| {
            message(from, detached(&entity, &sign(&pki, name, "entity", "")))
        };
        let o = opened(&b, mail(MALLORY, "mallory")).await;
        assert_eq!(o.security.signature, SignatureState::Valid);
        keys_changed(&mut b).await;
        assert!(check(&b, MALLORY).await.smime);
        assert!(!check(&b, ANN).await.smime);

        // The user thinks nothing of it, whoever uses it.
        let known = keys_of(&b, MALLORY).await.remove(0);
        trust(&b, &known.fingerprint, KeyTrust::Rejected).await;
        let forged = opened(&b, mail(ANN, "mallory")).await;
        assert_eq!(forged.security.signature, SignatureState::UnknownKey);
        assert!(!check(&b, ANN).await.smime);
    });
}

/// An authority also vouches for whoever has got into her mailbox.
#[test]
fn a_second_certificate_of_an_authority_does_not_replace_the_first() {
    run(async {
        let Some((b, pki)) = certificates::world(&[("ann", ANN), ("other", ANN)]).await else {
            return;
        };
        let entity = pki.dir.read("entity");
        for (n, name) in ["ann", "other"].into_iter().enumerate() {
            let raw = message(ANN, detached(&entity, &sign(&pki, name, "entity", "")));
            let o = opened(&b, raw).await;
            assert_eq!(o.security.signature, SignatureState::Trusted);
            b.until("the certificate is known", async || {
                keys_of(&b, ANN).await.len() == n + 1
            })
            .await;
        }
        let known = keys_of(&b, ANN).await;
        assert_eq!(used(&b, ANN).await, [known[0].fingerprint.clone()]);
        let c = check(&b, ANN).await;
        assert!(c.verified && c.smime);
        assert!(c.note.unwrap().starts_with("Another key has turned up"));
        // The user takes the other one.
        trust(&b, &known[1].fingerprint, KeyTrust::Verified).await;
        assert_eq!(used(&b, ANN).await, [known[1].fingerprint.clone()]);
        assert_eq!(check(&b, ANN).await.note, None);
    });
}

/// Which kind of encryption a message to these people gets.
async fn kind(b: &Bench, to: &[&str]) -> Option<CryptoScheme> {
    let mut copies = Letter::to(to, "x").protect(b).await.ok()?;
    let copy = copies.next().await.unwrap().unwrap();
    let raw = [
        format!("From: {ME}\r\nTo: {ANN}\r\n").into_bytes(),
        copy.content.to_bytes(u64::MAX).await.unwrap().to_vec(),
    ]
    .concat();
    opened(b, raw).await.security.scheme
}

/// A key of the other kind is no way around it either.
#[test]
fn the_order_holds_for_both_kinds_together() {
    run(async {
        let Some((b, pki)) = certificates::world(&[("me", ME), ("ann", ANN), ("bob", BOB)]).await
        else {
            return;
        };
        own(&b, &key(&b, ME)).await;
        own_certificate(&b, &pki, "me").await;
        // An authority vouches for hers.
        let file = [pki.dir.read("ann.pem"), pki.dir.read("mail-ca.pem")].concat();
        paste(&b, &file).await;
        assert!(check(&b, ANN).await.verified);
        assert_eq!(kind(&b, &[ANN]).await, Some(CryptoScheme::Smime));
        let planted = key(&b, ANN);
        known(&b, &planted, KeySource::Autocrypt).await;
        let c = check(&b, ANN).await;
        assert!(c.verified && c.smime && !c.pgp, "{c:?}");
        assert!(c.note.unwrap().contains("OpenPGP"));
        assert_eq!(kind(&b, &[ANN]).await, Some(CryptoScheme::Smime));

        // The other way round.
        let bob = key(&b, BOB);
        known(&b, &bob, KeySource::Autocrypt).await;
        trust(&b, &bob.fingerprint(), KeyTrust::Verified).await;
        pki.issue(&Request {
            name: "planted",
            email: Some(BOB),
            key: "P-256",
            issuer: "planted",
            ..Default::default()
        });
        pki.dir.write("entity", plain("x"));
        let raw = message(
            BOB,
            detached(&plain("x"), &sign(&pki, "planted", "entity", "")),
        );
        opened(&b, raw).await;
        b.until("the certificate is known", async || {
            keys_of(&b, BOB).await.len() == 2
        })
        .await;
        let c = check(&b, BOB).await;
        assert!(c.verified && c.pgp && !c.smime, "{c:?}");
        assert!(c.note.unwrap().contains("S/MIME"));
        assert_eq!(kind(&b, &[BOB]).await, Some(CryptoScheme::OpenPgp));
        // And now there is nothing that works for both.
        assert_eq!(kind(&b, &[ANN, BOB]).await, None);

        // The user takes the key for hers.
        trust(&b, &planted.fingerprint(), KeyTrust::Verified).await;
        let c = check(&b, ANN).await;
        assert!(c.verified && c.pgp && c.smime && c.note.is_none(), "{c:?}");
        assert_eq!(kind(&b, &[ANN, BOB]).await, Some(CryptoScheme::OpenPgp));
    });
}

/// "Here is my new key", says a file, and has a private key in it.
#[test]
fn a_private_key_is_only_the_users_own_if_it_has_their_address() {
    run(async {
        let b = bench().await;
        let theirs = key(&b, ANN);
        let armored = theirs.to_armored(&"password".to_owned().into()).unwrap();
        let done = read_text(&b, &armored, Some("password")).await.unwrap();
        let k = &done.keys[0];
        assert!(k.private && k.source == KeySource::Imported);
        assert_eq!(k.trust, KeyTrust::Unverified);
        assert!(!check(&b, ANN).await.verified);
        assert_eq!(identity(&b).await.pgp_key, None);
        // What is signed with it is not from the user.
        let ann = bench_of(ANN).await;
        own(&ann, &theirs).await;
        let letter = Letter {
            encrypt: false,
            ..Letter::to(&[ME], "Hello")
        };
        let raw = one(&ann, letter).await;
        let signature = async || opened(&b, raw.clone()).await.security.signature;
        assert_eq!(signature().await, SignatureState::Valid);
        trust(&b, &theirs.fingerprint(), KeyTrust::Verified).await;
        assert_eq!(signature().await, SignatureState::Trusted);
        trust(&b, &theirs.fingerprint(), KeyTrust::Rejected).await;

        // The address becomes one of the user's, and they do not remember what they did here.
        let mut who = identity(&b).await;
        who.email = ANN.into();
        b.session.store.save_identity(who).await.unwrap();
        read_text(&b, &armored, Some("password")).await.unwrap();
        let k = keys_of(&b, ANN).await.remove(0);
        assert_eq!((k.source, k.trust), (KeySource::Own, KeyTrust::Verified));
        assert_eq!(identity(&b).await.pgp_key, Some(theirs.fingerprint()));
        assert_eq!(signature().await, SignatureState::Trusted);
    });
}

/// Somebody has a look at what is in Junk.
#[test]
fn nothing_is_learned_from_junk() {
    run(async {
        let Some((mut b, pki)) = certificates::world(&[]).await else {
            return;
        };
        pki.issue(&Request {
            name: "ann",
            email: Some(ANN),
            key: "P-256",
            issuer: "ann",
            ..Default::default()
        });
        let raw = message(
            ANN,
            detached(&pki.dir.read("entity"), &sign(&pki, "ann", "entity", "")),
        );
        let parsed = pr_mime::parse_message(&raw);
        let protection = parsed.protection.unwrap();
        let o = open(&b.session, &parsed.headers, raw.into(), &protection, false).await;
        assert_eq!(o.security.signature, SignatureState::Valid);
        while !quiet(&mut b).await {}
        assert!(!check(&b, ANN).await.smime);
    });
}
