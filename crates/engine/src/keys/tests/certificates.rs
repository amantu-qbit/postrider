//! S/MIME, with OpenSSL as the other side.

use super::world::*;
use crate::keys::{Opened, Show, check_recipients, import};
use crate::testing::Bench;
use pr_crypto::smime::{self, Certificate, Recipients};
use pr_types::Secret;
use pr_types::api::{
    CryptoScheme, ImportKeyReq, KeySource, KeyTrust, RecipientCheckReq, SignatureState,
};

/// People with certificates of an authority that is trusted here, and with files for OpenSSL.
pub(super) async fn world(people: &[(&str, &str)]) -> Option<(Bench, Pki)> {
    let pki = Pki::new()?;
    let b = bench().await;
    *b.session.keys.authority.lock().unwrap() = vec![pki.der("root")];
    for (name, email) in people {
        pki.issue(&Request {
            name,
            email: Some(email),
            key: "P-256",
            ..Default::default()
        });
    }
    pki.dir.write("entity", plain("See you at noon."));
    pki.dir.write("other", plain("See you at nine."));
    Some((b, pki))
}

/// Import a file of OpenSSL with a private key.
pub(super) async fn with_key(b: &Bench, pki: &Pki, name: &str) {
    let file = pki.dir.path().join(format!("{name}.p12"));
    b.session.paths.allow(file.clone());
    let password = Some(Secret::from(super::programs::pki::PASSWORD));
    let req = ImportKeyReq {
        text: None,
        path: Some(file.to_str().unwrap().into()),
        password,
    };
    assert_eq!(import(&b.session, req).await.unwrap().skipped, 0);
}

fn base64(der: &[u8]) -> String {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    text.as_bytes()
        .chunks(76)
        .map(|l| lossy(l) + "\r\n")
        .collect()
}

fn cms(der: &[u8], kind: &str) -> Vec<u8> {
    let head = format!(
        "Content-Type: application/pkcs7-mime; smime-type={kind}; name=smime.p7m\r\nContent-Transfer-Encoding: base64\r\n\r\n"
    );
    (head + &base64(der)).into_bytes()
}

pub(super) fn detached(entity: &[u8], der: &[u8]) -> Vec<u8> {
    let signature = format!("Content-Transfer-Encoding: base64\r\n\r\n{}", base64(der));
    signed(entity, "application/pkcs7-signature", "sha-256", signature)
}

pub(super) fn sign(pki: &Pki, name: &str, file: &str, options: &str) -> Vec<u8> {
    let command = format!(
        "cms -sign -binary -in {file} -signer {name}.pem -inkey {name}.key -certfile mail-ca.pem -outform DER {options}"
    );
    pki.run(&command, b"")
}

#[test]
fn signed_by_somebody_an_authority_vouches_for() {
    run(async {
        let Some((mut b, pki)) = world(&[("ann", ANN), ("bob", BOB)]).await else {
            return;
        };
        let der = sign(&pki, "ann", "entity", "");
        let raw = message(ANN, detached(&pki.dir.read("entity"), &der));
        let o = opened(&b, raw.clone()).await;
        assert!(matches!(o.show, Show::Message));
        assert_eq!(
            (o.security.scheme, o.security.signature),
            (Some(CryptoScheme::Smime), SignatureState::Trusted)
        );
        assert_eq!((o.security.encrypted, o.security.problem), (false, None));
        assert!(o.security.signed_at.is_some());

        // Now Ann can be answered.
        keys_changed(&mut b).await;
        let known = keys_of(&b, ANN).await;
        assert_eq!(
            (known.len(), known[0].source, known[0].trust),
            (1, KeySource::Message, KeyTrust::Verified)
        );
        assert_eq!(
            (known[0].issuer_trusted, known[0].in_use),
            (Some(true), true)
        );
        let check = check_recipients(
            &b.session,
            RecipientCheckReq {
                emails: vec![ANN.into()],
                lookup: false,
            },
        )
        .await
        .unwrap();
        assert!(check[0].smime && check[0].verified && !check[0].pgp);
        opened(&b, raw).await;
        assert!(quiet(&mut b).await, "nothing new");

        let opaque = message(
            ANN,
            cms(&sign(&pki, "ann", "entity", "-nodetach"), "signed-data"),
        );
        let o = opened(&b, opaque).await;
        assert_eq!(
            (text(&o).trim(), o.security.signature),
            ("See you at noon.", SignatureState::Trusted)
        );
        assert!(!o.security.encrypted && !o.security.decrypted);

        let changed = message(ANN, detached(&pki.dir.read("other"), &der));
        assert_eq!(
            opened(&b, changed).await.security.signature,
            SignatureState::Invalid
        );
        while !quiet(&mut b).await {}
        let bobs = message(
            ANN,
            detached(&pki.dir.read("entity"), &sign(&pki, "bob", "entity", "")),
        );
        assert_eq!(
            opened(&b, bobs).await.security.signature,
            SignatureState::Mismatch
        );
        assert!(
            quiet(&mut b).await && keys_of(&b, BOB).await.is_empty(),
            "nothing is learned from that"
        );
    });
}

#[test]
fn signed_by_somebody_nobody_vouches_for() {
    run(async {
        let Some((mut b, pki)) = world(&[("ann", ANN)]).await else {
            return;
        };
        b.session.keys.authority.lock().unwrap().clear();
        let raw = message(
            ANN,
            detached(&pki.dir.read("entity"), &sign(&pki, "ann", "entity", "")),
        );
        let first = opened(&b, raw.clone()).await.security;
        assert_eq!(first.signature, SignatureState::Valid, "{first:?}");
        keys_changed(&mut b).await;
        let known = keys_of(&b, ANN).await.remove(0);
        assert_eq!(
            (known.trust, known.issuer_trusted),
            (KeyTrust::Unverified, Some(false))
        );
        // The user has compared the fingerprints.
        trust(&b, &known.fingerprint, KeyTrust::Verified).await;
        assert_eq!(
            opened(&b, raw.clone()).await.security.signature,
            SignatureState::Trusted
        );
        trust(&b, &known.fingerprint, KeyTrust::Rejected).await;
        assert_eq!(
            opened(&b, raw).await.security.signature,
            SignatureState::UnknownKey
        );
        assert!(!keys_of(&b, ANN).await[0].in_use);
    });
}

#[test]
fn encrypted_by_openssl() {
    run(async {
        let Some((b, pki)) = world(&[("me", ME), ("ann", ANN)]).await else {
            return;
        };
        let seal = |file: &str, options: &str| {
            pki.run(
                &format!("cms -encrypt -binary -in {file} -outform DER {options} me.pem"),
                b"",
            )
        };
        let sealed = message(ANN, cms(&seal("entity", "-aes-256-cbc"), "enveloped-data"));
        let o = opened(&b, sealed.clone()).await;
        assert!(o.security.encrypted && !o.security.decrypted && matches!(o.show, Show::Message));
        assert!(o.security.problem.unwrap().contains("import it"));

        with_key(&b, &pki, "me").await;
        let o = opened(&b, sealed).await;
        assert_eq!(
            (text(&o).trim(), o.security.signature),
            ("See you at noon.", SignatureState::None)
        );
        assert!(o.security.encrypted && o.security.decrypted);

        // Signed, and then encrypted, in both forms.
        let der = sign(&pki, "ann", "entity", "");
        pki.dir
            .write("detached", detached(&pki.dir.read("entity"), &der));
        pki.dir.write(
            "opaque",
            cms(&sign(&pki, "ann", "entity", "-nodetach"), "signed-data"),
        );
        for (file, options) in [("detached", "-aes-128-cbc"), ("opaque", "-aes-256-gcm")] {
            let o = opened(
                &b,
                message(ANN, cms(&seal(file, options), "enveloped-data")),
            )
            .await;
            assert_eq!(
                (text(&o).trim(), o.security.signature),
                ("See you at noon.", SignatureState::Trusted),
                "{file}"
            );
            assert!(o.security.decrypted && o.security.signed_at.is_some());
        }

        // Encrypted twice: the inner one is an attachment, even if its label says something else.
        for label in ["enveloped-data", "signed-data"] {
            pki.dir
                .write("twice", cms(&seal("entity", "-aes-128-cbc"), label));
            let o = opened(
                &b,
                message(ANN, cms(&seal("twice", "-aes-128-cbc"), "enveloped-data")),
            )
            .await;
            let Show::Entity(shown) = &o.show else {
                panic!()
            };
            assert_eq!(shown[..], pki.dir.read("twice"));
        }
    });
}

#[test]
fn certificates_that_have_expired_or_are_for_something_else() {
    run(async {
        let Some((mut b, pki)) = world(&[]).await else {
            return;
        };
        let until = "20250601000000Z";
        pki.issue(&Request {
            name: "old",
            email: Some(ANN),
            key: "P-256",
            until,
            ..Default::default()
        });
        let raw = message(
            ANN,
            detached(&pki.dir.read("entity"), &sign(&pki, "old", "entity", "")),
        );
        let o = opened(&b, raw).await;
        assert_ne!(
            o.security.signature,
            SignatureState::Trusted,
            "{:?}",
            o.security
        );
        assert!(o.security.problem.is_some());
        let import_it = async |name: &str| {
            // Without the one in the middle nobody can tell who vouches for it.
            let both = [
                pki.dir.read(&format!("{name}.pem")),
                pki.dir.read("mail-ca.pem"),
            ]
            .concat();
            let req = ImportKeyReq {
                text: Some(Secret::from(lossy(&both))),
                path: None,
                password: None,
            };
            import(&b.session, req).await.unwrap()
        };
        let old = import_it("old").await;
        // It is still worth knowing who had issued it.
        assert_eq!(
            (old.keys[0].issuer_trusted, old.keys[0].in_use),
            (Some(true), false)
        );
        let check = async || {
            let req = RecipientCheckReq {
                emails: vec![ANN.into()],
                lookup: false,
            };
            check_recipients(&b.session, req).await.unwrap().remove(0)
        };
        let c = check().await;
        assert!(
            !c.smime && c.note.as_ref().unwrap().contains("expired"),
            "{c:?}"
        );
        // Its successor is enough.
        pki.issue(&Request {
            name: "new",
            email: Some(ANN),
            key: "P-256",
            ..Default::default()
        });
        import_it("new").await;
        let c = check().await;
        assert!(c.smime && c.verified, "{c:?}");
        keys_changed(&mut b).await;
    });
}

#[test]
fn damaged_messages_say_what_to_do() {
    run(async {
        let Some((b, pki)) = world(&[("me", ME), ("ann", ANN)]).await else {
            return;
        };
        with_key(&b, &pki, "me").await;
        let me = Certificate::from_bytes(&pki.der("me")).unwrap();
        let der = smime::encrypt(
            &plain("x"),
            &Recipients {
                own: &me,
                others: &[],
            },
            b.session.now(),
        )
        .unwrap()
        .der;
        let check = |o: &Opened, encrypted: bool| {
            assert!(
                matches!(o.show, Show::Message) && !o.security.decrypted,
                "{:?}",
                o.security
            );
            assert_eq!(o.security.encrypted, encrypted);
            let problem = o.security.problem.as_ref().unwrap();
            assert!(
                problem.contains("damaged") && problem.contains("Ask the sender to send it again"),
                "{problem}"
            );
        };
        let mut changed = der.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        for der in [&changed[..], &der[..der.len() / 2], b"nonsense", b""] {
            check(
                &opened(&b, message(ANN, cms(der, "enveloped-data"))).await,
                true,
            );
        }
        let signed = sign(&pki, "ann", "entity", "-nodetach");
        let o = opened(
            &b,
            message(ANN, cms(&signed[..signed.len() / 2], "signed-data")),
        )
        .await;
        assert_eq!(o.security.signature, SignatureState::Invalid);
        check(&o, false);
        let o = opened(&b, message(ANN, detached(&plain("x"), b"nonsense"))).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Invalid,
            "{:?}",
            o.security
        );
    });
}

pub(super) fn trust_root(b: &Bench, pki: &Pki) {
    *b.session.keys.authority.lock().unwrap() = vec![pki.der("root")];
}

pub(super) async fn own_certificate(b: &Bench, pki: &Pki, name: &str) {
    let file = pki.dir.path().join(format!("{name}.p12"));
    b.session.paths.allow(file.clone());
    let path = Some(file.to_str().unwrap().to_owned());
    let password = Some(Secret::from(super::programs::pki::PASSWORD.to_owned()));
    let done = import(
        &b.session,
        ImportKeyReq {
            text: None,
            path,
            password,
        },
    )
    .await
    .unwrap();
    assert!(done.keys.iter().any(|k| k.private));
    assert_eq!(
        identity(b).await.smime_cert.as_ref(),
        Some(&done.keys.iter().find(|k| k.private).unwrap().fingerprint)
    );
}
