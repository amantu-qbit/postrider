//! What the user does with keys.

use super::world::*;
use crate::keys::ring::{New, Public, change, save};
use crate::keys::{self, delete, export, generate, import, list, revoke, set_expiry, set_trust};
use crate::testing::Bench;
use pr_store::Origin;
use pr_types::api::{
    AppEvent, ExportKeyReq, GenerateKeyReq, ImportKeyReq, Key, KeyExpiryReq, KeyRef, KeySource,
    KeyTrust, RevokeKeyReq, RevokeReason, SetTrustReq, SignatureState,
};
use pr_types::{ErrorKind, IdentityId, Result};

async fn new_key(b: &Bench) -> Result<Key> {
    let identity_id = identity(b).await.id;
    generate(
        &b.session,
        GenerateKeyReq {
            identity_id,
            expires_days: None,
        },
    )
    .await
}

#[test]
fn a_new_key_belongs_to_its_identity() {
    run(async {
        let mut b = bench().await;
        let req = GenerateKeyReq {
            identity_id: identity(&b).await.id,
            expires_days: Some(30),
        };
        let first = generate(&b.session, req).await.unwrap();
        keys_changed(&mut b).await;
        b.event("accounts changed", |e| {
            matches!(e, AppEvent::AccountsChanged).then_some(())
        })
        .await;
        assert_eq!(
            (first.emails.as_slice(), first.private, first.in_use),
            (&[ME.to_owned()][..], true, true)
        );
        assert_eq!(
            (first.source, first.trust),
            (KeySource::Own, KeyTrust::Verified)
        );
        assert!(first.expires.unwrap().abs_diff(b.session.now() + 30 * DAY) < 60);
        assert_eq!(
            identity(&b).await.pgp_key.as_ref(),
            Some(&first.fingerprint)
        );

        // Another one takes its place, and the old one still opens old mail.
        let second = new_key(&b).await.unwrap();
        assert_eq!(second.expires, None);
        assert_eq!(
            identity(&b).await.pgp_key.as_ref(),
            Some(&second.fingerprint)
        );
        let all = list(&b.session).await.unwrap();
        let in_use: Vec<_> = all
            .iter()
            .filter(|k| k.in_use)
            .map(|k| &k.fingerprint)
            .collect();
        assert_eq!((all.len(), in_use), (2, vec![&second.fingerprint]));

        let gone = GenerateKeyReq {
            identity_id: IdentityId(99),
            expires_days: None,
        };
        assert_eq!(kind(generate(&b.session, gone).await), ErrorKind::NotFound);
    });
}

/// Mail sent elsewhere from the same address could not be read there any more.
#[test]
fn no_second_key_if_another_program_has_made_one() {
    run(async {
        let b = bench().await;
        let other = key(&b, ME);
        known(&b, &other, KeySource::Autocrypt).await;
        let e = new_key(&b).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        assert!(e.message.contains("import it here"), "{}", e.message);
        assert!(
            list(&b.session).await.unwrap().iter().all(|k| !k.private),
            "nothing was made"
        );

        // Imported, it is the one that is used.
        let armored = other.to_armored(&PASSWORD.into()).unwrap();
        let done = read_text(&b, &armored, Some(PASSWORD)).await.unwrap();
        assert!(done.keys[0].private && done.keys[0].in_use);
        assert_eq!(identity(&b).await.pgp_key, Some(other.fingerprint()));

        // Or the user says that it is not theirs.
        let b = bench().await;
        known(&b, &other, KeySource::Autocrypt).await;
        trust(&b, &other.fingerprint(), KeyTrust::Rejected).await;
        new_key(&b).await.unwrap();

        // What anybody can say does not keep the user from having one.
        let b = bench().await;
        let new = New {
            public: Public::Pgp(Box::new(other.public().clone())),
            private: None,
            source: KeySource::Autocrypt,
            arrived: Some((ME.into(), Origin::Hearsay)),
        };
        let me = b.session.clone();
        change(&b.session, async move { save(&me, new).await })
            .await
            .unwrap();
        assert_eq!(used(&b, ME).await, [other.fingerprint()]);
        let mine = new_key(&b).await.unwrap();
        assert_eq!(used(&b, ME).await, [mine.fingerprint]);
    });
}

#[test]
fn the_user_decides_whom_to_trust() {
    run(async {
        let mut b = bench().await;
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Autocrypt).await;
        let set = async |fingerprint: String, trust| {
            set_trust(&b.session, SetTrustReq { fingerprint, trust }).await
        };
        for trust in [KeyTrust::Verified, KeyTrust::Rejected, KeyTrust::Unverified] {
            set(ann.fingerprint(), trust).await.unwrap();
            let k = keys_of(&b, ANN).await.remove(0);
            assert_eq!((k.trust, k.in_use), (trust, trust != KeyTrust::Rejected));
        }
        assert_eq!(
            kind(set("00".into(), KeyTrust::Verified).await),
            ErrorKind::NotFound
        );
        let mine = new_key(&b).await.unwrap();
        assert_eq!(
            kind(set(mine.fingerprint, KeyTrust::Rejected).await),
            ErrorKind::Invalid
        );
        keys_changed(&mut b).await;
    });
}

#[test]
fn a_deleted_key_is_gone_everywhere() {
    run(async {
        let mut b = bench().await;
        let mine = new_key(&b).await.unwrap();
        let sealed = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        assert!(opened(&b, sealed.clone()).await.security.decrypted);
        while !quiet(&mut b).await {}
        for _ in 0..2 {
            delete(
                &b.session,
                KeyRef {
                    fingerprint: mine.fingerprint.clone(),
                },
            )
            .await
            .unwrap();
            keys_changed(&mut b).await;
        }
        assert!(list(&b.session).await.unwrap().is_empty());
        assert_eq!(identity(&b).await.pgp_key, None);
        assert!(
            !opened(&b, sealed).await.security.decrypted,
            "it is not even in memory"
        );
    });
}

#[test]
fn an_expired_key_can_be_extended() {
    run(async {
        let b = bench().await;
        let mine = new_key(&b).await.unwrap();
        let set = async |expires| {
            set_expiry(
                &b.session,
                KeyExpiryReq {
                    fingerprint: mine.fingerprint.clone(),
                    expires,
                },
            )
            .await
        };
        let soon = b.session.now() + DAY;
        assert_eq!(set(Some(soon)).await.unwrap().expires, Some(soon));
        b.session.pass_time(2 * DAY);
        assert!(!keys_of(&b, ME).await[0].in_use);
        assert!(Letter::to(&[ME], "x").protect(&b).await.is_err());
        let later = b.session.now() + 700 * DAY;
        let k = set(Some(later)).await.unwrap();
        assert_eq!((k.expires, k.in_use, k.private), (Some(later), true, true));
        assert_eq!(set(None).await.unwrap().expires, None);
        assert!(set(Some(b.session.now() - DAY)).await.is_err());
        let sealed = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        assert_eq!(
            opened(&b, sealed).await.security.signature,
            SignatureState::Trusted
        );

        // Not somebody else's.
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Imported).await;
        let req = KeyExpiryReq {
            fingerprint: ann.fingerprint(),
            expires: None,
        };
        assert_eq!(kind(set_expiry(&b.session, req).await), ErrorKind::Invalid);
    });
}

#[test]
fn a_revoked_key_reads_old_mail_and_nothing_else() {
    run(async {
        let b = bench().await;
        let mine = new_key(&b).await.unwrap();
        let sealed = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        let req = RevokeKeyReq {
            fingerprint: mine.fingerprint.clone(),
            reason: RevokeReason::Compromised,
        };
        let k = revoke(&b.session, req.clone()).await.unwrap();
        assert!(k.revoked && k.private && !k.in_use);
        assert_eq!(identity(&b).await.pgp_key, None);
        assert_eq!(text(&opened(&b, sealed).await).trim(), "x");
        assert_eq!(
            kind(Letter::to(&[ME], "x").protect(&b).await),
            ErrorKind::Crypto
        );

        // Others learn of it from the file.
        let req = ExportKeyReq {
            fingerprint: k.fingerprint.clone(),
            private: false,
            password: None,
            path: None,
        };
        let public = export(&b.session, req).await.unwrap().data.unwrap();
        let other = bench().await;
        let there = read_text(&other, &public, None).await.unwrap();
        assert!(there.keys[0].revoked && !there.keys[0].in_use);
        if let Some(gpg) = Gpg::new() {
            gpg.import(public.as_bytes());
            let listing = lossy(&gpg.run(&["--with-colons", "--list-keys"], b""));
            assert!(listing.contains("pub:r:"), "{listing}");
        }

        let next = new_key(&b).await.unwrap();
        assert!(next.in_use);
        assert_eq!(identity(&b).await.pgp_key, Some(next.fingerprint));
    });
}

#[test]
fn keys_survive_a_restart_and_are_wiped_from_memory() {
    run(async {
        let mut b = bench().await;
        let mine = new_key(&b).await.unwrap();
        let sealed = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        let old = b.session.clone();
        // Locking the interface changes nothing for the work behind it.
        old.shut(true);
        assert!(opened(&b, sealed.clone()).await.security.decrypted);
        b.restart().await;
        assert!(!opened_with(&old, &sealed).await, "nothing is left of them");
        assert_eq!(text(&opened(&b, sealed).await).trim(), "x");
        assert_eq!(keys_of(&b, ME).await[0].fingerprint, mine.fingerprint);
    });
}

async fn opened_with(s: &std::sync::Arc<crate::session::Session>, raw: &[u8]) -> bool {
    let parsed = pr_mime::parse_message(raw);
    keys::open(
        s,
        &parsed.headers,
        raw.to_vec().into(),
        &parsed.protection.unwrap(),
        true,
    )
    .await
    .security
    .decrypted
}

#[test]
fn two_changes_at_once() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let ann = key(&b, ANN);
        let versions: Vec<_> = (1..=6)
            .map(|n| {
                ann.set_expiry(Some(now + n * DAY), now - 100 + n)
                    .unwrap()
                    .public()
                    .to_armored()
                    .unwrap()
            })
            .collect();
        let reading = |text: String| {
            let s = b.session.clone();
            tokio::spawn(async move {
                import(
                    &s,
                    ImportKeyReq {
                        text: Some(text.into()),
                        path: None,
                        password: None,
                    },
                )
                .await
            })
        };
        let all: Vec<_> = versions.into_iter().map(reading).collect();
        let (one, two) = tokio::join!(new_key(&b), new_key(&b));
        assert_ne!(one.unwrap().fingerprint, two.unwrap().fingerprint);
        for t in all {
            t.await.unwrap().unwrap();
        }
        assert_eq!(
            keys_of(&b, ANN).await[0].expires,
            Some(now + 6 * DAY),
            "nobody's addition was lost"
        );
        assert_eq!(keys_of(&b, ME).await.iter().filter(|k| k.in_use).count(), 1);
    });
}

/// Some people have a key that they only sign with. That is no reason not to encrypt to their other one.
#[test]
fn a_key_that_was_made_for_signatures_only_is_not_in_the_way() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let b = bench().await;
        let only_signs = "Key-Type: EDDSA; Key-Curve: ed25519; Key-Usage: sign; Expire-Date: 0";
        let signs = gpg.generate(&format!("Ann <{ANN}>"), only_signs);
        paste(&b, &gpg.run(&["--armor", "--export", &signs], b"")).await;
        trust(&b, &signs, KeyTrust::Verified).await;
        let c = check(&b, ANN).await;
        assert!(!c.pgp && c.note.unwrap().contains("only be used to sign"));

        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Autocrypt).await;
        assert_eq!(used(&b, ANN).await, [ann.fingerprint()]);
        assert_eq!(check(&b, ANN).await.note, None);
    });
}
