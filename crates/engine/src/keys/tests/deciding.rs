//! What the user has decided about keys stands, whatever arrives later.

use super::certificates::{detached, sign, world};
use super::world::*;
use crate::keys::learn;
use crate::testing::Bench;
use pr_crypto::pgp::SecretKey;
use pr_types::api::{KeySource, KeyTrust, SignatureState};

/// The last moment of some of the certificates here, long after anybody runs these tests, and the day after.
const SOONER: &str = "20400101000000Z";
const AFTERWARDS: i64 = 2_208_988_800 + DAY;

fn go_to(b: &Bench, time: i64) {
    b.session.pass_time(time - b.session.now());
}

/// Mail from this address arrives, signed with a certificate that an authority vouches for. It is read, and then
/// the certificate is here, too.
async fn signed_mail(b: &Bench, pki: &Pki, email: &str, name: &str) {
    let before = keys_of(b, email).await.len();
    let raw = message(
        email,
        detached(&pki.dir.read("entity"), &sign(pki, name, "entity", "")),
    );
    let o = opened(b, raw).await;
    assert_eq!(o.security.signature, SignatureState::Trusted);
    b.until("the certificate is known", async || {
        keys_of(b, email).await.len() == before + 1
    })
    .await;
}

/// The key that has expired is not replaced, and the user is told of the other one and can take it.
async fn left_to_the_user(b: &Bench, email: &str) {
    assert!(used(b, email).await.is_empty(), "{email}");
    let c = check(b, email).await;
    assert!(!c.pgp && !c.smime && !c.verified, "{c:?}");
    let note = c.note.unwrap();
    assert!(note.contains("expired"), "{note}");
    assert!(note.contains("nother key has turned up"), "{note}");
    let mut others = keys_of(b, email).await;
    others.retain(|k| k.issuer_trusted == Some(true) && k.expires > Some(AFTERWARDS));
    let [other] = &others[..] else {
        panic!("{others:?}")
    };
    trust(b, &other.fingerprint, KeyTrust::Verified).await;
    assert_eq!(used(b, email).await, [other.fingerprint.as_str()]);
    let c = check(b, email).await;
    assert!(c.smime && c.verified && c.note.is_none(), "{c:?}");
}

/// Whoever can read her mail for a moment gets a certificate for her address. The one that the user has imported
/// is from herself.
#[test]
fn an_authority_does_not_replace_a_certificate_that_was_imported() {
    run(async {
        let Some((b, pki)) = world(&[("ann", ANN)]).await else {
            return;
        };
        // Made by her company, which no authority knows.
        pki.issue(&Request {
            name: "company",
            email: Some(ANN),
            key: "P-256",
            issuer: "company",
            until: SOONER,
            ..Default::default()
        });
        paste(&b, &pki.dir.read("company.pem")).await;
        let imported = used(&b, ANN).await;
        assert_eq!(imported.len(), 1);
        assert_eq!(check(&b, ANN).await.note, None);

        signed_mail(&b, &pki, ANN, "ann").await;
        assert_eq!(used(&b, ANN).await, imported);
        let c = check(&b, ANN).await;
        assert!(c.smime && !c.verified, "{c:?}");
        let note = c.note.unwrap();
        assert!(note.starts_with("Another key has turned up"), "{note}");

        go_to(&b, AFTERWARDS);
        left_to_the_user(&b, ANN).await;
    });
}

/// Not even for those who use the other kind of encryption.
#[test]
fn an_authority_does_not_replace_a_key_that_was_imported() {
    run(async {
        let Some((b, pki)) = world(&[("ann", ANN)]).await else {
            return;
        };
        let now = b.session.now();
        let ann = SecretKey::generate(Some("Ann"), ANN, Some(now + DAY), now).unwrap();
        known(&b, &ann, KeySource::Imported).await;
        signed_mail(&b, &pki, ANN, "ann").await;
        assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
        let c = check(&b, ANN).await;
        assert!(c.pgp && !c.smime && !c.verified, "{c:?}");
        let note = c.note.unwrap();
        assert!(note.contains("an S/MIME certificate"), "{note}");
        assert!(!note.contains("nobody"), "an authority has: {note}");

        go_to(&b, AFTERWARDS);
        left_to_the_user(&b, ANN).await;
    });
}

/// That happens every year or two, and nobody should have to do anything for it. But whoever has decided about the
/// old one is asked about the new one.
#[test]
fn a_renewed_certificate_takes_over_if_the_user_never_decided_about_the_old_one() {
    run(async {
        let Some((b, pki)) = world(&[("new-ann", ANN), ("new-bob", BOB)]).await else {
            return;
        };
        for (name, email) in [("ann", ANN), ("bob", BOB)] {
            pki.issue(&Request {
                name,
                email: Some(email),
                key: "P-256",
                until: SOONER,
                ..Default::default()
            });
            signed_mail(&b, &pki, email, name).await;
        }
        let (anns, bobs) = (used(&b, ANN).await, used(&b, BOB).await);
        trust(&b, &bobs[0], KeyTrust::Verified).await;
        for (name, email, first) in [("new-ann", ANN, &anns), ("new-bob", BOB, &bobs)] {
            signed_mail(&b, &pki, email, name).await;
            assert_eq!(&used(&b, email).await, first, "it still works");
        }

        go_to(&b, AFTERWARDS);
        let now_used = used(&b, ANN).await;
        assert_eq!(now_used.len(), 1);
        assert_ne!(now_used, anns);
        let c = check(&b, ANN).await;
        assert!(c.smime && c.verified && c.note.is_none(), "{c:?}");
        left_to_the_user(&b, BOB).await;
    });
}

/// On another computer, the user has given their key a second address and written from there. When they use that
/// address here, they take the same key for it, although there is an older one.
#[test]
fn of_the_users_own_keys_the_one_of_their_identity_is_used() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let work = "me@example.net";
        let b = bench_of(work).await;
        let one = gpg.generate(&format!("Me <{work}>"), CURVE25519);
        let exported = || gpg.run(&["--armor", "--export-secret-keys", &one], b"");
        paste(&b, &exported()).await;
        assert_eq!(identity(&b).await.pgp_key.as_ref(), Some(&one));

        gpg.run(&["--quick-add-uid", &one, &format!("Me <{ME}>")], b"");
        let newer = pr_crypto::import(&exported(), None).unwrap().pgp.secret;
        b.session.pass_time(10);
        let mail = with_key(&b, ME, &newer[0], b.session.now());
        learn(&b.session, vec![mail]).await.unwrap();
        let older = key(&b, ME).to_armored(&PASSWORD.into()).unwrap();
        read_text(&b, &older, Some(PASSWORD)).await.unwrap();

        let mut who = identity(&b).await;
        assert_eq!(who.pgp_key.as_ref(), Some(&one));
        who.email = ME.into();
        b.session.store.save_identity(who).await.unwrap();
        assert_eq!(keys_of(&b, ME).await.len(), 2);
        assert_eq!(used(&b, ME).await, [one]);
    });
}
