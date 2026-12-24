//! What leaves: signed, encrypted, and to whom.

use super::certificates::{own_certificate, trust_root};
use super::world::*;
use crate::keys::protect_draft;
use crate::testing::Bench;
use pr_mime::Content;
use pr_types::ErrorKind;
use pr_types::api::{CryptoScheme, KeySource, KeyTrust, SignatureState};

const CARL: &str = "carl@example.com";

const DORA: &str = "dora@example.com";

/// Someone with GnuPG, whose key is known here.
async fn with_gpg(b: &Bench, gpg: &Gpg, email: &str) -> String {
    let fingerprint = gpg.generate(&format!("Somebody <{email}>"), CURVE25519);
    paste(b, &gpg.run(&["--armor", "--export", &fingerprint], b"")).await;
    fingerprint
}

/// Ids of the keys that a message says it can be opened with.
fn named_in(gpg: &Gpg, raw: &[u8]) -> Vec<String> {
    let listing = lossy(&gpg.try_run(&["--list-packets"], raw).stdout);
    let lines = listing.lines().filter(|l| l.contains("pubkey enc packet"));
    let mut ids: Vec<_> = lines
        .map(|l| l.split("keyid ").nth(1).unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

/// Id of the subkey for encryption.
fn subkey(gpg: &Gpg, fingerprint: &str) -> String {
    let listing = lossy(&gpg.run(&["--with-colons", "--list-keys", fingerprint], b""));
    let sub = listing.lines().find(|l| l.starts_with("sub:")).unwrap();
    sub.split(':').nth(4).unwrap().to_owned()
}

#[test]
fn hidden_recipients_leave_no_trace_with_openpgp() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let b = bench().await;
        let me = key(&b, ME);
        own(&b, &me).await;
        gpg.import(me.public().to_armored().unwrap().as_bytes());
        let mut people = Vec::new();
        for email in [ANN, BOB, CARL, DORA] {
            people.push((email, with_gpg(&b, &gpg, email).await));
        }
        let id = |n: usize| subkey(&gpg, &people[n].1);
        let mine = subkey(&gpg, &me.fingerprint());
        let letter = Letter {
            cc: vec![BOB.into()],
            // Whoever is named twice gets it once, where everybody can see them.
            bcc: vec![
                CARL.into(),
                DORA.into(),
                "Bob@Example.net".into(),
                CARL.into(),
            ],
            ..Letter::to(&[ANN], "Are you coming?")
        };
        let copies = letter.send(&b).await;
        let to: Vec<_> = copies
            .iter()
            .map(|(to, _)| to.iter().map(String::as_str).collect::<Vec<_>>())
            .collect();
        assert_eq!(to, [vec![ANN, BOB], vec![CARL], vec![DORA]]);

        let sorted = |mut ids: Vec<String>| {
            ids.sort();
            ids
        };
        for ((_, raw), readers) in copies
            .iter()
            .zip([vec![id(0), id(1)], vec![id(2)], vec![id(3)]])
        {
            assert_eq!(
                named_in(&gpg, raw),
                sorted([readers, vec![mine.clone()]].concat())
            );
        }
        // Not even those who can open a copy learn of anybody else.
        for (n, (_, raw)) in copies.iter().enumerate() {
            let inside = lossy(&gpg.run(&["--decrypt"], raw));
            assert!(inside.contains("Are you coming?"));
            let listing = lossy(&gpg.run(&["--list-packets", "--verbose"], raw)).to_uppercase();
            let all = format!("{}{inside}{listing}", lossy(raw)).to_lowercase();
            for (m, (email, fingerprint)) in people.iter().enumerate().skip(2) {
                let is_theirs = m == n + 1;
                assert!(!all.contains(email), "{email} in copy {n}");
                let named = [fingerprint, &fingerprint[24..], &id(m)]
                    .iter()
                    .any(|f| all.contains(&f.to_lowercase()));
                assert_eq!(named, is_theirs, "{email} in copy {n}:\n{listing}");
            }
        }
    });
}

#[test]
fn hidden_recipients_leave_no_trace_with_smime() {
    run(async {
        let Some(pki) = Pki::new() else { return };
        let b = bench().await;
        trust_root(&b, &pki);
        for (name, email) in [("me", ME), ("ann", ANN), ("bob", BOB), ("carl", CARL)] {
            pki.issue(&Request {
                name,
                email: Some(email),
                key: "P-256",
                ..Default::default()
            });
        }
        own_certificate(&b, &pki, "me").await;
        for name in ["ann", "bob", "carl"] {
            paste(&b, &pki.dir.read(&format!("{name}.pem"))).await;
        }
        let serial = |name: &str| {
            let line = lossy(&pki.run(&format!("x509 -in {name}.pem -noout -serial"), b""));
            line.trim().split_once('=').unwrap().1.to_lowercase()
        };
        let letter = Letter {
            bcc: vec![CARL.into()],
            ..Letter::to(&[ANN, BOB], "Are you coming?")
        };
        let copies = letter.send(&b).await;
        assert_eq!(copies.len(), 2);
        for ((_, raw), readers) in copies.iter().zip([vec!["ann", "bob"], vec!["carl"]]) {
            pki.dir.write("message", raw);
            let cms = lossy(&pki.run("cms -cmsout -print -noout -in message", b"")).to_lowercase();
            for name in ["me", "ann", "bob", "carl"] {
                let named = cms.contains(&serial(name)) || cms.contains(&format!("cn={name}"));
                assert_eq!(
                    named,
                    name == "me" || readers.contains(&name),
                    "{name}:\n{cms}"
                );
            }
            for name in &readers {
                let open = format!(
                    "cms -decrypt -in message -inkey {name}.key -recip {name}.pem -out inside"
                );
                pki.run(&open, b"");
                let inside = lossy(&pki.run(
                    "cms -verify -in inside -CAfile root.pem -purpose smimesign",
                    b"",
                ));
                assert!(inside.contains("Are you coming?"));
            }
        }
    });
}

#[test]
fn others_can_read_and_check_what_we_send() {
    run(async {
        let (Some(gpg), Some(pki)) = (Gpg::new(), Pki::new()) else {
            return;
        };
        let b = bench().await;
        let me = key(&b, ME);
        own(&b, &me).await;
        gpg.import(me.public().to_armored().unwrap().as_bytes());
        with_gpg(&b, &gpg, ANN).await;

        let sealed = Letter::to(&[ANN], "Grüße").send(&b).await.remove(0).1;
        let out = gpg.run_full(&["--decrypt"], &sealed);
        assert!(lossy(&out.stdout).contains("Gr"));
        let said = lossy(&out.stderr);
        assert!(
            said.contains(&format!("VALIDSIG {}", me.fingerprint())),
            "{said}"
        );

        let signed = Letter {
            encrypt: false,
            ..Letter::to(&[ANN, BOB], "Grüße")
        }
        .send(&b)
        .await;
        assert_eq!(
            signed.len(),
            1,
            "without encryption, one copy is enough for everybody"
        );
        let raw = &signed[0].1;
        let parsed = pr_mime::parse_message(raw);
        let Some(pr_mime::Protection::Signed {
            signed, signature, ..
        }) = parsed.protection
        else {
            panic!()
        };
        let data = gpg
            .home
            .write("data", pr_mime::part_raw(raw, &signed).unwrap());
        let signature = gpg
            .home
            .write("data.asc", pr_mime::part_bytes(raw, &signature).unwrap());
        let files = [signature.to_str().unwrap(), data.to_str().unwrap()];
        gpg.run(&["--verify", files[0], files[1]], b"");

        // The same without a key but with a certificate.
        let b = bench().await;
        trust_root(&b, &pki);
        pki.issue(&Request {
            name: "me",
            email: Some(ME),
            ..Default::default()
        });
        own_certificate(&b, &pki, "me").await;
        let signed = Letter {
            encrypt: false,
            ..Letter::to(&[ANN], "Grüße")
        }
        .send(&b)
        .await
        .remove(0)
        .1;
        pki.dir.write("message", &signed);
        let out = lossy(&pki.run(
            "cms -verify -in message -CAfile root.pem -purpose smimesign",
            b"",
        ));
        assert!(out.contains("Gr"));
        assert_eq!(
            opened(&b, signed).await.security.signature,
            SignatureState::Trusted
        );
    });
}

/// It leaves encrypted to everybody, or not at all.
#[test]
fn one_recipient_without_a_key_is_enough_to_keep_it_here() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let fails = async |letter: Letter| {
            let e = letter
                .protect(&b)
                .await
                .err()
                .expect("it must not be encrypted");
            assert_eq!(e.kind, ErrorKind::Crypto);
            assert!(!e.message.contains('@'), "{}", e.message);
            (e.message, e.detail.unwrap_or_default())
        };
        known(&b, &key(&b, ANN), KeySource::Autocrypt).await;
        assert!(
            fails(Letter::to(&[ANN], "x"))
                .await
                .0
                .contains("no key for this sender")
        );
        own(&b, &key(&b, ME)).await;
        Letter::to(&[ANN], "x").protect(&b).await.unwrap();

        for hidden in [false, true] {
            let mut letter = Letter::to(&[ANN], "x");
            let list = if hidden {
                &mut letter.bcc
            } else {
                &mut letter.cc
            };
            list.push(BOB.into());
            let (message, detail) = fails(letter).await;
            assert!(message.contains("Remove those"), "{message}");
            assert!(detail.contains(BOB) && !detail.contains(ANN), "{detail}");
        }

        let bob = key(&b, BOB).set_expiry(Some(now + DAY), now).unwrap();
        known(&b, &bob, KeySource::Autocrypt).await;
        Letter::to(&[ANN, BOB], "x").protect(&b).await.unwrap();
        trust(&b, &bob.fingerprint(), KeyTrust::Rejected).await;
        let detail = fails(Letter::to(&[ANN, BOB], "x")).await.1;
        assert!(detail.contains("not to trust"), "{detail}");
        trust(&b, &bob.fingerprint(), KeyTrust::Unverified).await;

        // It is going to be sent when his key will have expired.
        let letter = Letter::to(&[ANN, BOB], "x");
        let mut wish = letter.wish(&b);
        wish.date = now + 2 * DAY;
        let content = Content {
            text: Some("x".into()),
            ..Content::default()
        }
        .into_entity()
        .await
        .unwrap();
        let me = identity(&b).await;
        let e = crate::keys::protect(&b.session, &me, content, wish)
            .await
            .err()
            .unwrap();
        assert!(e.detail.unwrap().contains("expired"));
        b.session.pass_time(2 * DAY);
        assert!(fails(letter).await.1.contains("expired"));

        let nobody = Letter::to(&[], "x").protect(&b).await.err().unwrap();
        assert_eq!(nobody.kind, ErrorKind::Invalid);
    });
}

#[test]
fn a_sender_whose_key_does_not_work() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        known(&b, &key(&b, ANN), KeySource::Autocrypt).await;
        let me = key(&b, ME).set_expiry(Some(now + DAY), now).unwrap();
        own(&b, &me).await;
        let says = async |letter: Letter| {
            let e = letter.protect(&b).await.err().unwrap();
            assert_eq!(e.kind, ErrorKind::Crypto);
            format!("{} {}", e.message, e.detail.unwrap_or_default())
        };
        let only_signed = || Letter {
            encrypt: false,
            ..Letter::to(&[ANN], "x")
        };
        only_signed().protect(&b).await.unwrap();
        b.session.pass_time(2 * DAY);
        for letter in [Letter::to(&[ANN], "x"), only_signed()] {
            let said = says(letter).await;
            assert!(
                said.contains("Extend or replace it") && said.contains("expired"),
                "{said}"
            );
        }
        assert_eq!(
            crate::keys::autocrypt(&b.session, &identity(&b).await)
                .await
                .unwrap(),
            None
        );
        // Whoever wants neither can always write.
        assert_eq!(Letter::clear(&[ANN], "x").send(&b).await.len(), 1);
    });
}

/// One kind of encryption has to do for everybody.
#[test]
fn the_kind_that_works_for_everybody_is_taken() {
    run(async {
        let Some(pki) = Pki::new() else { return };
        let b = bench().await;
        trust_root(&b, &pki);
        for (name, email) in [("me", ME), ("ann", ANN), ("bob", BOB)] {
            pki.issue(&Request {
                name,
                email: Some(email),
                key: "P-256",
                ..Default::default()
            });
        }
        own(&b, &key(&b, ME)).await;
        own_certificate(&b, &pki, "me").await;
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Imported).await;
        for name in ["ann", "bob"] {
            paste(&b, &pki.dir.read(&format!("{name}.pem"))).await;
        }
        let kind = async |to: &[&str]| {
            let raw = Letter::to(to, "x").send(&b).await.remove(0).1;
            let o = opened(&b, raw).await;
            assert_eq!(
                o.security.signature,
                SignatureState::Trusted,
                "{:?}",
                o.security
            );
            o.security.scheme.unwrap()
        };
        assert_eq!(kind(&[ANN]).await, CryptoScheme::OpenPgp);
        assert_eq!(kind(&[ANN, BOB]).await, CryptoScheme::Smime);
        let mut wish = Letter::to(&[ANN, BOB], "x").wish(&b);
        wish.scheme = Some(CryptoScheme::OpenPgp);
        let content = Content {
            text: Some("x".into()),
            ..Content::default()
        }
        .into_entity()
        .await
        .unwrap();
        let me = identity(&b).await;
        let e = crate::keys::protect(&b.session, &me, content, wish)
            .await
            .err()
            .unwrap();
        assert!(e.detail.as_ref().unwrap().contains("other kind"), "{e:?}");

        // Nobody can write to these two together.
        known(&b, &key(&b, CARL), KeySource::Autocrypt).await;
        let e = Letter::to(&[BOB, CARL], "x")
            .protect(&b)
            .await
            .err()
            .unwrap();
        assert!(e.detail.as_ref().unwrap().contains("other kind"), "{e:?}");
    });
}

#[test]
fn a_draft_can_only_be_read_by_its_author() {
    run(async {
        let b = bench().await;
        let content = async || {
            Content {
                text: Some("Not yet".into()),
                ..Content::default()
            }
            .into_entity()
            .await
            .unwrap()
        };
        let me = identity(&b).await;
        assert!(
            protect_draft(&b.session, &me, content().await)
                .await
                .unwrap()
                .is_none()
        );
        own(&b, &key(&b, ME)).await;
        let me = identity(&b).await;
        let draft = protect_draft(&b.session, &me, content().await)
            .await
            .unwrap()
            .unwrap();
        let raw = message(ME, draft.to_bytes(u64::MAX).await.unwrap());
        assert!(!lossy(&raw).contains("Not yet"));
        let o = opened(&b, raw).await;
        assert_eq!(text(&o).trim(), "Not yet");
        assert_eq!(
            o.security.signature,
            SignatureState::None,
            "nobody has said yet that this is what they mean"
        );
        let Some(gpg) = Gpg::new() else { return };
        let draft = draft.to_bytes(u64::MAX).await.unwrap();
        assert_eq!(named_in(&gpg, &draft).len(), 1);
    });
}

/// A signature made when the message was written would look wrong once it is sent.
#[test]
fn a_message_that_is_sent_later_is_signed_for_that_time() {
    run(async {
        let b = bench().await;
        own(&b, &key(&b, ME)).await;
        let me = identity(&b).await;
        let at = b.session.now() + 3 * DAY;
        for encrypt in [false, true] {
            let mut wish = Letter {
                encrypt,
                ..Letter::to(&[ME], "x")
            }
            .wish(&b);
            wish.date = at;
            let content = Content {
                text: Some("x".into()),
                ..Content::default()
            }
            .into_entity()
            .await
            .unwrap();
            let mut copies = crate::keys::protect(&b.session, &me, content, wish)
                .await
                .unwrap();
            let copy = copies.next().await.unwrap().unwrap();
            let raw = message(ME, copy.content.to_bytes(u64::MAX).await.unwrap());
            let o = opened(&b, raw).await;
            assert_eq!(o.security.signed_at, Some(at), "{:?}", o.security);
        }
    });
}
