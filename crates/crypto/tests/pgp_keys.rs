//! What a key may be used for, and what an attacker cannot make it say.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use pgp::composed::{Deserializable as _, SignedPublicKey, SignedPublicSubKey, SignedSecretKey};
use pgp::crypto::aead::AeadAlgorithm;
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::public_key::PublicKeyAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{
    KeyFlags, PacketHeader, RevocationCode, Signature, SignatureConfig, SignatureType, Subpacket,
    SubpacketData, UserId,
};
use pgp::ser::Serialize as _;
use pgp::types::{
    ExpirationDuration, KeyDetails as _, KeyVersion, PacketHeaderVersion, PacketLength, Password,
    S2kParams, SignatureBytes, SignedUser, StringToKey, Tag, Timestamp as PgpTime,
};
use pr_crypto::pgp::{self as ours, Context, PublicKey, Recipients, RevocationReason, SecretKey};
use pr_types::ErrorKind;
use pr_types::api::{Key, KeySource, KeyTrust, Security, SignatureState};
use secrecy::SecretString;
use std::num::NonZero;

const MADE: i64 = NOW - 300 * DAY;

fn key(name: &str) -> SecretKey {
    SecretKey::generate(
        Some(name),
        &format!("{}@example.org", name.to_lowercase()),
        None,
        MADE,
    )
    .unwrap()
}

fn raw(key: &SecretKey) -> SignedSecretKey {
    SignedSecretKey::from_bytes(&key.to_bytes().unwrap()[..]).unwrap()
}

fn public(key: &SignedPublicKey) -> PublicKey {
    PublicKey::from_bytes(&key.to_bytes().unwrap()).unwrap()
}

fn info(key: &PublicKey) -> Key {
    key.describe(KeyTrust::Unverified, KeySource::Imported, NOW)
}

/// A configuration for a signature by the primary key with any content.
fn config(
    by: &SignedSecretKey,
    typ: SignatureType,
    hash: HashAlgorithm,
    made: i64,
    extra: Vec<SubpacketData>,
) -> SignatureConfig {
    let mut config = SignatureConfig::v4(typ, by.primary_key.algorithm(), hash);
    let time =
        SubpacketData::SignatureCreationTime(PgpTime::from_secs(u32::try_from(made).unwrap()));
    let issuer = SubpacketData::IssuerFingerprint(by.primary_key.fingerprint());
    config.hashed_subpackets = [time, issuer]
        .into_iter()
        .chain(extra)
        .map(|d| Subpacket::regular(d).unwrap())
        .collect();
    config
}

fn certify(
    by: &SignedSecretKey,
    about: &SignedSecretKey,
    id: &UserId,
    hash: HashAlgorithm,
    made: i64,
) -> Signature {
    config(by, SignatureType::CertPositive, hash, made, vec![])
        .sign_certification(
            &by.primary_key,
            about.primary_key.public_key(),
            &Password::empty(),
            Tag::UserId,
            id,
        )
        .unwrap()
}

fn verify(data: &[u8], signature: &[u8], signer: &PublicKey) -> Security {
    let lookup = |_: &str| vec![(signer.clone(), KeyTrust::Verified)];
    ours::verify_detached(
        data,
        signature,
        &Context {
            secret: &[],
            public: &lookup,
            from: None,
            now: NOW,
        },
    )
    .security
}

#[test]
fn a_new_key_says_what_it_should() {
    let ada = SecretKey::generate(
        Some("Ada Lovelace"),
        "Ada@Example.org",
        Some(NOW + 10 * DAY),
        NOW,
    )
    .unwrap();
    let info = ada.describe(NOW);
    assert_eq!(info.user_ids, ["Ada Lovelace <Ada@Example.org>"]);
    assert_eq!(info.emails, ["ada@example.org"]);
    assert_eq!(
        (info.created, info.expires, info.revoked, info.private),
        (NOW, Some(NOW + 10 * DAY), false, true)
    );
    assert_eq!(
        (info.algorithm.as_str(), info.trust, info.source),
        ("Ed25519, Curve25519", KeyTrust::Verified, KeySource::Own)
    );
    assert_eq!(info.fingerprint.len(), 40);
    assert!(
        info.fingerprint
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
    );
    assert_eq!(ada.public().key_ids()[0], info.fingerprint[24..]);
    // Two keys never share anything.
    let other = SecretKey::generate(Some("Ada Lovelace"), "Ada@Example.org", None, NOW).unwrap();
    assert!(
        ada.public()
            .key_ids()
            .iter()
            .all(|id| !other.public().key_ids().contains(id))
    );

    // Storing and reading back changes nothing.
    let stored = SecretKey::from_bytes(&ada.to_bytes().unwrap()).unwrap();
    assert_eq!(*stored.to_bytes().unwrap(), *ada.to_bytes().unwrap());
    let stored = PublicKey::from_bytes(&ada.public().to_bytes()).unwrap();
    assert_eq!(stored.to_bytes(), ada.public().to_bytes());
    let stored = PublicKey::from_bytes(ada.public().to_armored().unwrap().as_bytes()).unwrap();
    assert_eq!(stored.to_bytes(), ada.public().to_bytes());
    // rPGP's stricter check, which demands that every signature is valid.
    SignedPublicKey::from_bytes(&stored.to_bytes()[..])
        .unwrap()
        .verify_bindings()
        .unwrap();
}

#[test]
fn names_cannot_pose_as_addresses() {
    let id = |name, email| {
        SecretKey::generate(Some(name), email, None, NOW)
            .map(|k| k.describe(NOW))
            .unwrap()
    };
    let evil = id("Ada <ada@example.org>\r\n", "eve@example.net");
    assert_eq!(evil.user_ids, ["Ada ada@example.org <eve@example.net>"]);
    assert_eq!(evil.emails, ["eve@example.net"]);
    assert_eq!(id("  ", "eve@example.net").user_ids, ["<eve@example.net>"]);
    assert_eq!(
        id("J\u{fc}rgen", "eve@b\u{fc}cher.example").emails,
        ["eve@b\u{fc}cher.example"]
    );
    for bad in [
        "",
        "eve",
        "eve@",
        "@example.net",
        "a b@example.net",
        "eve@example.net>",
        "eve@x\r\ny",
    ] {
        assert_eq!(
            SecretKey::generate(None, bad, None, NOW).unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
}

#[test]
fn private_material_is_never_printed() {
    let ada = key("Ada");
    let bytes = ada.to_bytes().unwrap();
    let printed = format!(
        "{ada:?} {:?} {:?}",
        ada.public(),
        ours::import(&bytes, None).unwrap()
    );
    assert!(
        printed.len() < 400 && printed.contains(&ada.fingerprint()),
        "{printed}"
    );
}

#[test]
fn expiry() {
    let ada = SecretKey::generate(None, "ada@example.org", Some(NOW), MADE).unwrap();
    assert_eq!(ada.public().encryption_problem(NOW - 1), None);
    assert_eq!(
        ada.public().encryption_problem(NOW).as_deref(),
        Some("The key expired on 2026-12-01.")
    );
    assert_eq!(
        ada.signing_problem(NOW).as_deref(),
        Some("Your key expired on 2026-12-01. Extend it to keep using it.")
    );
    let to = Recipients {
        own: ada.public(),
        others: &[],
    };
    assert!(ours::encrypt(b"x", &to, None, NOW).is_err());
    assert!(
        ours::sign_detached(b"x", &ada, NOW).is_err() && ours::sign_inline("x", &ada, NOW).is_err()
    );

    // Signed in time stays valid, signed too late never was.
    let early = ours::sign_detached(b"x", &ada, NOW - DAY).unwrap().armored;
    assert_eq!(
        verify(b"x", early.as_bytes(), ada.public()).signature,
        SignatureState::Trusted
    );
    let longer = ada.set_expiry(Some(NOW + DAY), NOW).unwrap();
    let late = ours::sign_detached(b"x", &longer, NOW).unwrap().armored;
    assert_eq!(
        verify(b"x", late.as_bytes(), longer.public()).signature,
        SignatureState::Trusted
    );
    let with_old_copy = verify(b"x", late.as_bytes(), ada.public());
    assert_eq!(with_old_copy.signature, SignatureState::Invalid);
    assert_eq!(
        with_old_copy.problem.as_deref(),
        Some("The key had expired on 2026-12-01 when this was signed.")
    );

    // Old messages can be read for ever.
    let message = ours::encrypt(b"x", &to, Some(&ada), NOW - 1).unwrap();
    let own = [ada.clone()];
    let context = Context {
        secret: &own,
        public: &|_| vec![],
        from: None,
        now: NOW + 9000 * DAY,
    };
    let read = ours::decrypt(message.as_bytes(), &context).unwrap();
    assert_eq!(
        (read.data.as_slice(), read.verdict.security.signature),
        (&b"x"[..], SignatureState::Trusted)
    );

    // Shortening works as well, as soon as others get to know it.
    let shorter = longer.set_expiry(Some(NOW + 3600), NOW + 1).unwrap();
    let merged = shorter.public().merge(longer.public()).unwrap();
    assert_eq!(info(&merged).expires, Some(NOW + 3600));
    assert_eq!(
        info(
            &longer
                .set_expiry(None, NOW + 1)
                .unwrap()
                .public()
                .merge(longer.public())
                .unwrap()
        )
        .expires,
        None
    );

    for bad in [NOW, NOW - DAY, NOW + (1 << 33), i64::MAX] {
        assert_eq!(
            ada.set_expiry(Some(bad), NOW).unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad}"
        );
    }
    for bad in [-1, i64::MIN, 1 << 32] {
        assert_eq!(
            SecretKey::generate(None, "ada@example.org", None, bad)
                .unwrap_err()
                .kind,
            ErrorKind::Invalid,
            "{bad}"
        );
    }
}

/// Some programs state the expiry in a signature on the key itself, some in the ones on the user
/// ids, and some in both. GnuPG is the judge of what counts if they disagree.
#[test]
fn statements_that_disagree_about_the_expiry() {
    let gpg = Gpg::new();
    let (past, later) = (Some(NOW - 10 * DAY), Some(NOW + 4000 * DAY));
    let (first, second) = (MADE, MADE + DAY);
    for (direct, user, expected) in [
        ((first, past), (second, None), past),
        ((first, past), (second, later), past),
        ((first, later), (second, past), later),
        ((second, None), (first, past), past),
        ((second, later), (first, past), later),
        ((second, past), (first, later), past),
        ((second, None), (first, None), None),
    ] {
        let own = raw(&key("Ada"));
        let (primary, none) = (&own.primary_key, Password::empty());
        let says = |typ, (made, end): (i64, Option<i64>)| {
            let mut flags = KeyFlags::default();
            flags.set_certify(true);
            flags.set_sign(true);
            let duration = |end| NonZero::new(u32::try_from(end - MADE).unwrap()).unwrap();
            let end = end.map(|end| ExpirationDuration::from_secs(duration(end)));
            let packets = [SubpacketData::KeyFlags(flags)]
                .into_iter()
                .chain(end.map(SubpacketData::KeyExpirationTime));
            config(&own, typ, HashAlgorithm::Sha256, made, packets.collect())
        };
        let id = own.details.users[0].id.clone();
        let mut cert = own.clone();
        cert.details.direct_signatures = vec![
            says(SignatureType::Key, direct)
                .sign_key(primary, &none, primary.public_key())
                .unwrap(),
        ];
        cert.details.users[0].signatures = vec![
            says(SignatureType::CertPositive, user)
                .sign_certification(primary, primary.public_key(), &none, Tag::UserId, &id)
                .unwrap(),
        ];
        let ada = SecretKey::from_bytes(&cert.to_bytes().unwrap()).unwrap();
        // For ever, or to a date that differs from both.
        let changed = [None, Some(NOW + 50 * DAY)].map(|end| {
            let changed = ada.set_expiry(end, NOW).unwrap();
            (changed.public().clone(), end)
        });
        let copy = (ada.public().clone(), expected);
        for (key, expected) in [copy].iter().chain(&changed) {
            let case = format!("{direct:?} {user:?}");
            assert_eq!(info(key).expires, *expected, "{case}");
            let expired = key.encryption_problem(NOW).is_some();
            assert_eq!(expired, *expected == past, "{case}");
            if !expired {
                // What Autocrypt sends along must not say anything else.
                let small = key.minimal("ada@example.org", NOW).unwrap();
                assert_eq!(info(&small).expires, *expected, "{case}");
            }
            let Some(gpg) = &gpg else { continue };
            gpg.import(&key.to_bytes());
            let list = gpg.run(&["--list-keys", "--with-colons", &key.fingerprint()], b"");
            let list = text(&list);
            let line = list.lines().find(|l| l.starts_with("pub:")).unwrap();
            let theirs = line.split(':').nth(6).unwrap().parse().ok();
            assert_eq!(theirs, *expected, "{case}: {line}");
        }
    }
}

#[test]
fn revocation() {
    let ada = key("Ada");
    let early = ours::sign_detached(b"x", &ada, NOW - 20 * DAY)
        .unwrap()
        .armored;
    let late = ours::sign_detached(b"x", &ada, NOW - 5 * DAY)
        .unwrap()
        .armored;
    let day = NOW - 10 * DAY;
    for reason in [
        RevocationReason::Replaced,
        RevocationReason::Retired,
        RevocationReason::Compromised,
    ] {
        let revoked = ada.revoke(reason, day).unwrap();
        assert!(info(revoked.public()).revoked);
        assert_eq!(
            revoked.public().encryption_problem(NOW).as_deref(),
            Some("The key was revoked by its owner on 2026-11-21.")
        );
        assert_eq!(
            revoked.signing_problem(NOW).as_deref(),
            Some("Your key was revoked on 2026-11-21.")
        );
        assert!(revoked.set_expiry(None, NOW).is_err());
        let bob = key("Bob");
        let to = Recipients {
            own: bob.public(),
            others: &[revoked.public()],
        };
        let error = ours::encrypt(b"x", &to, None, NOW).unwrap_err();
        assert!(
            error.kind == ErrorKind::Crypto && error.message.contains("revoked"),
            "{error}"
        );

        // Who loses control over a key cannot say when exactly, so nothing it signed counts.
        let stolen = reason == RevocationReason::Compromised;
        let state = |signature: &str| verify(b"x", signature.as_bytes(), revoked.public());
        assert_eq!(
            state(&early).signature,
            if stolen {
                SignatureState::Invalid
            } else {
                SignatureState::Trusted
            },
            "{reason:?}"
        );
        let state = state(&late);
        assert_eq!(state.signature, SignatureState::Invalid);
        assert!(state.problem.unwrap().contains(if stolen {
            "may have been stolen"
        } else {
            "already withdrawn"
        }));

        // A copy without the revocation cannot undo it, in whatever order they arrive.
        for merged in [
            revoked.public().merge(ada.public()).unwrap(),
            ada.public().merge(revoked.public()).unwrap(),
        ] {
            assert!(info(&merged).revoked);
        }
        // Reading still works.
        let message = ours::encrypt(
            b"x",
            &Recipients {
                own: ada.public(),
                others: &[],
            },
            None,
            NOW,
        )
        .unwrap();
        let own = [SecretKey::from_bytes(&revoked.to_bytes().unwrap()).unwrap()];
        let context = Context {
            secret: &own,
            public: &|_| vec![],
            from: None,
            now: NOW,
        };
        assert_eq!(
            ours::decrypt(message.as_bytes(), &context).unwrap().data,
            b"x"
        );
    }
    // A later soft revocation does not weaken an earlier hard one.
    let both = ada
        .revoke(RevocationReason::Compromised, day)
        .unwrap()
        .revoke(RevocationReason::Replaced, NOW)
        .unwrap();
    assert_eq!(
        verify(b"x", early.as_bytes(), both.public()).signature,
        SignatureState::Invalid
    );
}

/// Whoever steals a key can sign with it, but must not talk the revocation away.
#[test]
fn a_thief_cannot_weaken_a_revocation() {
    let ada = key("Ada");
    let revoked = ada
        .revoke(RevocationReason::Compromised, NOW - 10 * DAY)
        .unwrap();
    let thief = raw(&ada);
    let mut stolen = thief.to_public_key();
    let reason = SubpacketData::RevocationReason(RevocationCode::KeySuperseded, vec![].into());
    // Mild ones, dated decades ahead, so that whatever is signed until then would count.
    for i in 0..40 {
        let made = NOW + 25_000 * DAY + i;
        let mild = config(
            &thief,
            SignatureType::KeyRevocation,
            HashAlgorithm::Sha256,
            made,
            vec![reason.clone()],
        )
        .sign_key(
            &thief.primary_key,
            &Password::empty(),
            thief.primary_key.public_key(),
        )
        .unwrap();
        stolen.details.revocation_signatures.push(mild);
    }
    let forged = ours::sign_detached(b"Pay Eve", &ada, NOW).unwrap().armored;
    let mild = public(&stolen);
    assert_eq!(
        verify(b"Pay Eve", forged.as_bytes(), &mild).signature,
        SignatureState::Trusted,
        "a revocation from the future does not count yet"
    );

    let mut together = stolen.clone();
    let hard = SignedPublicKey::from_bytes(&revoked.public().to_bytes()[..]).unwrap();
    together
        .details
        .revocation_signatures
        .extend(hard.details.revocation_signatures);
    for merged in [
        revoked.public().merge(&mild).unwrap(),
        mild.merge(revoked.public()).unwrap(),
        public(&together),
    ] {
        let state = verify(b"Pay Eve", forged.as_bytes(), &merged);
        assert_eq!(state.signature, SignatureState::Invalid);
        assert!(state.problem.unwrap().contains("may have been stolen"));
    }
}

#[test]
fn a_revocation_by_someone_else_means_nothing() {
    let (ada, eve) = (key("Ada"), key("Eve"));
    let mut cert = raw(&ada).to_public_key();
    let by_eve = raw(&eve);
    let reason = vec![SubpacketData::RevocationReason(
        RevocationCode::KeyCompromised,
        vec![].into(),
    )];
    let mut forged = config(
        &by_eve,
        SignatureType::KeyRevocation,
        HashAlgorithm::Sha256,
        NOW,
        reason,
    );
    // Eve signs, but the signature names Ada.
    forged.hashed_subpackets[1] = Subpacket::regular(SubpacketData::IssuerFingerprint(
        cert.primary_key.fingerprint(),
    ))
    .unwrap();
    let forged = forged
        .sign_key(&by_eve.primary_key, &Password::empty(), &cert.primary_key)
        .unwrap();
    cert.details.revocation_signatures.push(forged);
    assert!(!info(&public(&cert)).revoked);
    assert_eq!(public(&cert).to_bytes(), ada.public().to_bytes());
}

#[test]
fn user_ids_need_the_signature_of_the_owner() {
    let (ada, eve) = (raw(&key("Ada")), raw(&key("Eve")));
    let id = |s: &str| UserId::from_str(Default::default(), s).unwrap();
    let mut cert = ada.to_public_key();
    let original = cert.to_bytes().unwrap();
    let bank = id("Bank <bank@example.com>");
    // Not signed at all, signed by someone else, signed by Ada but for another name.
    cert.details.users.push(SignedUser {
        id: bank.clone(),
        signatures: vec![],
    });
    cert.details.users.push(SignedUser {
        id: bank.clone(),
        signatures: vec![certify(&eve, &ada, &bank, HashAlgorithm::Sha256, NOW)],
    });
    let other = certify(
        &ada,
        &ada,
        &id("Ada <ada@example.org>"),
        HashAlgorithm::Sha256,
        NOW,
    );
    cert.details.users.push(SignedUser {
        id: bank,
        signatures: vec![other],
    });
    // Certifications by others are not kept either. Anyone could add a million of them.
    let first = cert.details.users[0].id.clone();
    let certification = certify(&eve, &ada, &first, HashAlgorithm::Sha256, NOW);
    cert.details.users[0]
        .signatures
        .extend(vec![certification; 1000]);
    let read = public(&cert);
    assert_eq!(info(&read).user_ids, ["Ada <ada@example.org>"]);
    assert!(!read.has_email("bank@example.com", NOW));
    assert_eq!(read.to_bytes(), original);

    // Without any signature by its owner a key is nothing.
    cert.details.users[0].signatures.clear();
    let error = PublicKey::from_bytes(&cert.to_bytes().unwrap()).unwrap_err();
    assert_eq!(
        error.message,
        "The key is not signed by its owner and cannot be trusted."
    );
}

#[test]
fn a_user_id_can_come_back_and_go_again() {
    let own = raw(&key("Ada"));
    let mut cert = own.to_public_key();
    let id = cert.details.users[0].id.clone();
    let withdraw = |made| {
        config(
            &own,
            SignatureType::CertRevocation,
            HashAlgorithm::Sha256,
            made,
            vec![],
        )
        .sign_certification(
            &own.primary_key,
            own.primary_key.public_key(),
            &Password::empty(),
            Tag::UserId,
            &id,
        )
        .unwrap()
    };
    let again = |made| certify(&own, &own, &id, HashAlgorithm::Sha256, made);
    let steps = [
        (withdraw(MADE + DAY), false),
        (again(MADE + 2 * DAY), true),
        (withdraw(MADE + 3 * DAY), false),
        (again(MADE + 4 * DAY), true),
    ];
    for (statement, valid) in steps {
        cert.details.users[0].signatures.push(statement);
        assert_eq!(public(&cert).has_email("ada@example.org", NOW), valid);
    }
}

#[test]
fn a_signing_subkey_has_to_agree() {
    let ada = key("Ada");
    let own = raw(&ada);
    // Bob's signing key, which Eve adopts as a subkey of hers to claim what Bob signs.
    let bob = raw(&key("Bob"));
    let bobs = bob.primary_key.public_key();
    let subkey = pgp::packet::PublicSubkey::new(
        KeyVersion::V4,
        PublicKeyAlgorithm::EdDSALegacy,
        bobs.created_at(),
        None,
        bobs.public_params().clone(),
    )
    .unwrap();
    let mut flags = KeyFlags::default();
    flags.set_sign(true);
    let binding = |embedded: Option<Signature>| {
        let mut extra = vec![SubpacketData::KeyFlags(flags.clone())];
        extra.extend(embedded.map(|s| SubpacketData::EmbeddedSignature(Box::new(s))));
        config(
            &own,
            SignatureType::SubkeyBinding,
            HashAlgorithm::Sha256,
            NOW,
            extra,
        )
        .sign_subkey_binding(
            &own.primary_key,
            own.primary_key.public_key(),
            &Password::empty(),
            &subkey,
        )
        .unwrap()
    };
    let signature = special(&bob, b"x");
    let mut cert = own.to_public_key();
    cert.public_subkeys.push(SignedPublicSubKey {
        key: subkey.clone(),
        signatures: vec![binding(None)],
    });
    let state = verify(b"x", &signature, &public(&cert));
    assert_eq!(state.signature, SignatureState::Invalid, "{state:?}");
    assert_eq!(
        state.problem.as_deref(),
        Some("The key that made this signature may not be used for messages.")
    );

    // With Bob's consent it counts.
    let consent = config(
        &bob,
        SignatureType::KeyBinding,
        HashAlgorithm::Sha256,
        NOW,
        vec![],
    )
    .sign_primary_key_binding(
        &bob.primary_key,
        &subkey,
        &Password::empty(),
        own.primary_key.public_key(),
    );
    cert.public_subkeys[1].signatures = vec![binding(Some(consent.unwrap()))];
    assert_eq!(
        verify(b"x", &signature, &public(&cert)).signature,
        SignatureState::Trusted
    );
    // Consent to somebody else does not.
    let consent = config(
        &bob,
        SignatureType::KeyBinding,
        HashAlgorithm::Sha256,
        NOW,
        vec![],
    )
    .sign_primary_key_binding(&bob.primary_key, &subkey, &Password::empty(), bobs);
    cert.public_subkeys[1].signatures = vec![binding(Some(consent.unwrap()))];
    assert_eq!(
        verify(b"x", &signature, &public(&cert)).signature,
        SignatureState::Invalid
    );
}

/// Whoever hands a key over can double a part of it. A revocation reaches all of them.
#[test]
fn a_second_copy_does_not_outlive_its_revocation() {
    let ada = raw(&key("Ada"));
    let whole = ada.to_public_key();
    let mut doubled = whole.clone();
    doubled.public_subkeys.push(whole.public_subkeys[0].clone());
    doubled.details.users.push(whole.details.users[0].clone());
    let mut later = whole.clone();
    let revoke = |typ| config(&ada, typ, HashAlgorithm::Sha256, NOW - DAY, vec![]);
    let (primary, password) = (&ada.primary_key, Password::empty());
    let withdrawn = revoke(SignatureType::SubkeyRevocation).sign_subkey_binding(
        primary,
        primary.public_key(),
        &password,
        &whole.public_subkeys[0].key,
    );
    later.public_subkeys[0].signatures.push(withdrawn.unwrap());
    let withdrawn = revoke(SignatureType::CertRevocation).sign_certification(
        primary,
        primary.public_key(),
        &password,
        Tag::UserId,
        &whole.details.users[0].id,
    );
    later.details.users[0].signatures.push(withdrawn.unwrap());
    let (doubled, later) = (public(&doubled), public(&later));
    assert!(doubled.encryption_problem(NOW).is_none());
    assert!(later.encryption_problem(NOW).is_some() && !later.has_email("ada@example.org", NOW));
    for merged in [doubled.merge(&later), later.merge(&doubled)] {
        let merged = merged.unwrap();
        assert!(merged.encryption_problem(NOW).is_some());
        assert!(!merged.has_email("ada@example.org", NOW));
    }
    // Nothing of the second copy is left.
    let once = public(&whole).to_bytes().len();
    assert_eq!(doubled.to_bytes().len(), once);
}

/// The consent of a signing subkey stands outside of what is signed. Whoever hands over the first copy of a key can
/// cut it out or put something else in its place, and the next good copy has to repair that.
#[test]
fn a_complete_copy_repairs_a_mutilated_one() {
    let Some(gpg) = Gpg::new() else { return };
    let id = gpg.generate("Ada <ada@example.org>", CURVE25519);
    let add = [
        "--passphrase",
        "",
        "--quick-add-key",
        &id,
        "ed25519",
        "sign",
    ];
    gpg.run(&add, b"");
    let whole = SignedPublicKey::from_bytes(&gpg.run(&["--export", &id], b"")[..]).unwrap();
    let consents = |sig: &Signature| {
        sig.config()
            .unwrap()
            .unhashed_subpackets()
            .position(|p| matches!(p.data, SubpacketData::EmbeddedSignature(_)))
    };
    let mutilated = |false_consent: bool| {
        let mut key = whole.clone();
        let mut found = 0;
        for sig in key
            .public_subkeys
            .iter_mut()
            .flat_map(|s| &mut s.signatures)
        {
            let Some(n) = consents(sig) else { continue };
            found += 1;
            let mut config = sig.config().unwrap().clone();
            let SubpacketData::EmbeddedSignature(genuine) =
                config.unhashed_subpackets.remove(n).data
            else {
                unreachable!()
            };
            if false_consent {
                let hash = genuine.signed_hash_value().unwrap();
                let SignatureBytes::Mpis(mut value) = genuine.signature().unwrap().clone() else {
                    unreachable!()
                };
                value.reverse();
                let value = SignatureBytes::Mpis(value);
                let forged = Signature::from_config(genuine.config().unwrap().clone(), hash, value);
                let data = SubpacketData::EmbeddedSignature(Box::new(forged.unwrap()));
                config
                    .unhashed_subpackets
                    .push(Subpacket::regular(data).unwrap());
            }
            let (hash, value) = (sig.signed_hash_value().unwrap(), sig.signature().unwrap());
            // The header is one of the old format as GnuPG writes it, with room for a short length.
            let new = Signature::from_config(config, hash, value.clone()).unwrap();
            let len = PacketLength::Fixed(u32::try_from(new.write_len()).unwrap());
            let header =
                PacketHeader::from_parts(PacketHeaderVersion::Old, Tag::Signature, len).unwrap();
            let body = new.to_bytes().unwrap();
            *sig = Signature::try_from_reader(header, &body[..]).unwrap();
        }
        assert_eq!(found, 1);
        public(&key)
    };
    // GnuPG takes the newest subkey that can sign.
    let signature = gpg.run(&["--detach-sign"], b"x");
    let now = pki::clock();
    let verify = |signer: &PublicKey| {
        let lookup = |_: &str| vec![(signer.clone(), KeyTrust::Verified)];
        let ctx = Context {
            secret: &[],
            public: &lookup,
            from: None,
            now,
        };
        ours::verify_detached(b"x", &signature, &ctx)
            .security
            .signature
    };
    let whole = public(&whole);
    assert_eq!(verify(&whole), SignatureState::Trusted);
    for false_consent in [false, true] {
        let bad = mutilated(false_consent);
        assert_eq!(verify(&bad), SignatureState::Invalid);
        for repaired in [bad.merge(&whole), whole.merge(&bad)] {
            assert_eq!(verify(&repaired.unwrap()), SignatureState::Trusted);
        }
    }
}

/// Many people get new subkeys every year and let the old ones run out. A new date for the key is not for those:
/// whoever has an old one could use it again.
#[test]
fn a_new_date_is_not_for_retired_subkeys() {
    let Some(gpg) = Gpg::new() else { return };
    let at = |year: u32, args: &[&str]| {
        let time = format!("{year}0101T000000");
        let first = ["--faked-system-time", &time, "--passphrase", ""];
        text(&gpg.run(&[&first, args].concat(), b""))
    };
    let user = "Ada <ada@example.org>";
    at(
        2023,
        &["--quick-generate-key", user, "ed25519", "cert", "5y"],
    );
    let listing = at(2023, &["--with-colons", "--list-keys"]);
    let line = listing.lines().find(|l| l.starts_with("fpr:")).unwrap();
    let id = line.split(':').nth(9).unwrap();
    for year in 2023..=2026 {
        at(year, &["--quick-add-key", id, "ed25519", "sign", "1y"]);
        at(year, &["--quick-add-key", id, "cv25519", "encr", "1y"]);
    }
    let exported = gpg.run(&["--export-secret-keys", id], b"");
    let key = ours::import(&exported, None).unwrap().secret.remove(0);
    // What GnuPG thinks about the subkeys in a year when the present ones would have run out, too.
    let valid = |key: &SecretKey, year| {
        let gpg = Gpg::new().unwrap();
        gpg.import(&key.public().to_bytes());
        let time = format!("{year}0201T000000");
        let args = ["--faked-system-time", &time, "--with-colons", "--list-keys"];
        let listing = text(&gpg.run(&args, b""));
        let subkeys = listing.lines().filter(|l| l.starts_with("sub:"));
        let mut kinds: Vec<String> = subkeys
            .filter(|l| !l.starts_with("sub:e:"))
            .map(|l| l.split(':').nth(11).unwrap().to_owned())
            .collect();
        kinds.sort();
        kinds
    };
    assert!(valid(&key, 2027).is_empty());
    // While the last ones are in use, and long after they ran out together with the key.
    for (now, year) in [(NOW, 2028), (NOW + 600 * DAY, 2029)] {
        let new = key.set_expiry(Some(now + 700 * DAY), now).unwrap();
        assert_eq!(valid(&new, year), ["e", "s"], "{year}");
        assert_eq!(new.signing_problem(now), None);
        assert_eq!(new.public().encryption_problem(now), None);
    }
    // The first of them is with a thief.
    let new = key.set_expiry(Some(NOW + 700 * DAY), NOW).unwrap();
    let stolen = &raw(&new).secret_subkeys[0].key;
    let mut config = SignatureConfig::v4(
        SignatureType::Binary,
        stolen.algorithm(),
        HashAlgorithm::Sha256,
    );
    let time = PgpTime::from_secs(u32::try_from(NOW).unwrap());
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::SignatureCreationTime(time)).unwrap(),
        Subpacket::regular(SubpacketData::IssuerFingerprint(stolen.fingerprint())).unwrap(),
    ];
    let signature = config.sign(stolen, &Password::empty(), &b"x"[..]).unwrap();
    let mut bytes = Vec::new();
    pgp::packet::PacketTrait::to_writer_with_header(&signature, &mut bytes).unwrap();
    let security = verify(b"x", &bytes, new.public());
    assert_eq!(security.signature, SignatureState::Invalid);
    assert!(security.problem.unwrap().contains("expired"));
}

fn special(by: &SignedSecretKey, data: &[u8]) -> Vec<u8> {
    let config = config(
        by,
        SignatureType::Binary,
        HashAlgorithm::Sha256,
        NOW,
        vec![],
    );
    let mut out = Vec::new();
    let signature = config
        .sign(&by.primary_key, &Password::empty(), data)
        .unwrap();
    pgp::packet::PacketTrait::to_writer_with_header(&signature, &mut out).unwrap();
    out
}

#[test]
fn signatures_by_a_key_for_another_purpose() {
    // A primary key that may only certify.
    let ada = raw(&key("Ada"));
    let mut cert = ada.to_public_key();
    let mut flags = KeyFlags::default();
    flags.set_certify(true);
    let id = cert.details.users[0].id.clone();
    cert.details.users[0].signatures = vec![
        config(
            &ada,
            SignatureType::CertPositive,
            HashAlgorithm::Sha256,
            NOW,
            vec![SubpacketData::KeyFlags(flags)],
        )
        .sign_certification(
            &ada.primary_key,
            ada.primary_key.public_key(),
            &Password::empty(),
            Tag::UserId,
            &id,
        )
        .unwrap(),
    ];
    assert_eq!(
        verify(b"x", &special(&ada, b"x"), &public(&cert)).signature,
        SignatureState::Invalid
    );
    // Such a signature over a user id is no signature over a message.
    let certification = &cert.details.users[0].signatures[0];
    let mut packet = Vec::new();
    pgp::packet::PacketTrait::to_writer_with_header(certification, &mut packet).unwrap();
    let state = verify(b"x", &packet, &public(&cert));
    assert_eq!(
        state.problem.as_deref(),
        Some("The signature was not made for a message.")
    );
}

#[test]
fn importing_several_things_at_once() {
    let (ada, bob) = (key("Ada"), key("Bob"));
    let text = format!(
        "Here is my key:\n{}\nand Bob's, twice\n{}{}\nBye",
        ada.public().to_armored().unwrap(),
        bob.public().to_armored().unwrap(),
        bob.public().to_armored().unwrap().replace('\n', "\r\n"),
    );
    let found = ours::import(text.as_bytes(), None).unwrap();
    assert_eq!(
        found
            .public
            .iter()
            .map(PublicKey::fingerprint)
            .collect::<Vec<_>>(),
        [ada.fingerprint(), bob.fingerprint()]
    );
    assert!(found.secret.is_empty());

    let password = SecretString::from("x");
    let text = [
        ada.to_armored(&password).unwrap(),
        bob.public().to_armored().unwrap(),
    ]
    .concat();
    assert_eq!(
        ours::import(text.as_bytes(), None).unwrap_err().kind,
        ErrorKind::Auth
    );
    let found = ours::import(text.as_bytes(), Some(&password)).unwrap();
    assert_eq!((found.secret.len(), found.public.len()), (1, 1));
    assert_eq!(
        ada.to_armored(&SecretString::from("")).unwrap_err().kind,
        ErrorKind::Invalid
    );

    let binary = [ada.public().to_bytes(), bob.public().to_bytes()].concat();
    assert_eq!(ours::import(&binary, None).unwrap().public.len(), 2);
    assert!(
        PublicKey::from_bytes(&binary).is_err()
            && SecretKey::from_bytes(&ada.public().to_bytes()).is_err()
    );

    // The password matters more than another key that cannot be read, wherever that is.
    let half = STANDARD.encode(&bob.public().to_bytes()[..100]);
    let half = format!(
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\n{half}\n-----END PGP PUBLIC KEY BLOCK-----\n"
    );
    let locked = ada.to_armored(&password).unwrap();
    for text in [half.clone() + &locked, locked.clone() + &half] {
        let error = ours::import(text.as_bytes(), None).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth, "{error}");
        let found = ours::import(text.as_bytes(), Some(&password)).unwrap();
        assert_eq!((found.secret.len(), found.public.len()), (1, 0));
    }
    let other = bob.to_armored(&SecretString::from("y")).unwrap();
    for text in [other.clone() + &locked, locked + &other] {
        let error = ours::import(text.as_bytes(), Some(&password)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth);
        assert!(error.message.contains("only some"), "{error}");
    }

    for bad in [
        &b""[..],
        b"no key here",
        b"\x99",
        b"\x99\x01\x0d\x04",
        &binary[..40],
        b"-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nAAAA\n",
    ] {
        assert_eq!(
            ours::import(bad, None).unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
    let huge = vec![b' '; 17 << 20];
    assert_eq!(
        ours::import(&huge, None).unwrap_err().message,
        "The key file is too large."
    );
}

/// The file says how much work it takes to try a password.
#[test]
fn passwords_that_take_too_long() {
    const SALT: [u8; 16] = *b"0123456789abcdef";
    let mut key = raw(&key("Ada"));
    let lock = || S2kParams::Aead {
        sym_alg: SymmetricKeyAlgorithm::AES256,
        aead_mode: AeadAlgorithm::Ocb,
        s2k: StringToKey::Argon2 {
            salt: SALT,
            t: 1,
            p: 1,
            m_enc: 3,
        },
        nonce: vec![1; 15].into(),
    };
    let password = Password::from("x");
    key.primary_key
        .set_password_with_s2k(&password, lock())
        .unwrap();
    key.secret_subkeys[0]
        .key
        .set_password_with_s2k(&password, lock())
        .unwrap();
    let bytes = key.to_bytes().unwrap();
    let open = |passes, memory| {
        let mut bytes = bytes.clone();
        let mut parts = 0;
        for at in 0..bytes.len() - SALT.len() {
            if bytes[at..].starts_with(&SALT) {
                (bytes[at + 16], bytes[at + 18]) = (passes, memory);
                parts += 1;
            }
        }
        assert_eq!(parts, 2);
        ours::import(&bytes, Some(&SecretString::from("x")))
    };
    assert_eq!(open(1, 3).unwrap().secret.len(), 1);
    // It is protected in this way, just not as well as it now says.
    assert_eq!(open(2, 4).unwrap_err().kind, ErrorKind::Auth);
    for (passes, memory, reason) in [
        (1, 21, "cannot open"),
        (1, 31, "cannot open"),
        (32, 20, "too long"),
        // One part alone would be fine.
        (9, 20, "too long"),
    ] {
        let error = open(passes, memory).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.message.contains(reason), "{error}");
    }
}

#[test]
fn a_key_generated_elsewhere_with_everything_in_one() {
    // Old style: one RSA key for all purposes. Made with GnuPG for these tests, so that RSA has one
    // that does not need gpg.
    let file = include_bytes!("fixtures/rsa-2014.sec.asc");
    let old = ours::import(file, None).unwrap().secret.pop().unwrap();
    let info = old.describe(NOW);
    assert_eq!(info.algorithm, "RSA 2048");
    assert_eq!(old.public().encryption_problem(NOW), None);
    let to = Recipients {
        own: old.public(),
        others: &[],
    };
    let message = ours::encrypt(b"x", &to, Some(&old), NOW).unwrap();
    let own = [old];
    let context = Context {
        secret: &own,
        public: &|_| vec![],
        from: None,
        now: NOW,
    };
    let read = ours::decrypt(message.as_bytes(), &context).unwrap();
    assert_eq!(
        (read.data.as_slice(), read.verdict.security.signature),
        (&b"x"[..], SignatureState::Trusted)
    );
}

#[test]
fn self_signatures_with_sha1_have_an_end() {
    let file = include_bytes!("fixtures/rsa-2014.sec.asc");
    let old = ours::import(file, None).unwrap().secret.pop().unwrap();
    let own = raw(&old);
    let mut cert = own.to_public_key();
    let id = cert.details.users[0].id.clone();
    for (hash, made, counts) in [
        (HashAlgorithm::Sha1, 1_600_000_000, true),
        (HashAlgorithm::Sha1, 1_710_000_000, false),
        (HashAlgorithm::Md5, 1_420_000_000, false),
        (HashAlgorithm::Sha256, 1_710_000_000, true),
    ] {
        cert.details.users[0].signatures = vec![certify(&own, &own, &id, hash, made)];
        assert_eq!(
            !info(&public(&cert)).emails.is_empty(),
            counts,
            "{hash} {made}"
        );
    }
}

#[test]
fn merging() {
    let (ada, bob) = (key("Ada"), key("Bob"));
    assert_eq!(
        ada.public().merge(bob.public()).unwrap_err().kind,
        ErrorKind::Invalid
    );
    let same = ada.public().merge(ada.public()).unwrap();
    assert_eq!(same.to_bytes(), ada.public().to_bytes());
    // Copies that differ only in what is not signed do not pile up.
    let mut cert = raw(&ada).to_public_key();
    let note = Subpacket::regular(SubpacketData::PolicyURI("x".repeat(1000))).unwrap();
    cert.details.users[0].signatures[0]
        .unhashed_subpacket_push(note)
        .unwrap();
    let merged = ada.public().merge(&public(&cert)).unwrap();
    assert_eq!(merged.to_bytes(), ada.public().to_bytes());
}

#[test]
fn minimal_keys() {
    let ada = key("Ada").set_expiry(Some(NOW + DAY), NOW - DAY).unwrap();
    let small = ada.public().minimal("ADA@example.org", NOW).unwrap();
    assert_eq!(
        (small.fingerprint(), small.encryption_problem(NOW)),
        (ada.fingerprint(), None)
    );
    assert_eq!(info(&small).expires, Some(NOW + DAY));
    assert!(small.to_bytes().len() < 600, "{}", small.to_bytes().len());
    assert!(ada.public().minimal("bob@example.org", NOW).is_err());
    assert!(
        ada.public()
            .minimal("ada@example.org", NOW + 2 * DAY)
            .is_err()
    );
}
