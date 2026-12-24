//! Messages that must not be accepted, and what is said about them. Needs no other program.

mod common;

use common::*;
use pgp::composed::{ArmorOptions, MessageBuilder};
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{
    PublicKeyEncryptedSessionKey, SignatureConfig, SignatureType, Subpacket, SubpacketData,
};
use pgp::types::{CompressionAlgorithm, KeyDetails as _, Password, Timestamp as PgpTime};
use pr_crypto::Verdict;
use pr_crypto::pgp::{self as ours, Context, PublicKey, Recipients, SecretKey, Segment};
use pr_types::api::{KeyTrust, SignatureState};
use pr_types::{ErrorKind, Result};
use std::io::Read as _;

const DAMAGED: &str = "The message could not be opened. It is damaged, was changed on the way or is meant for someone else.";

fn key(name: &str) -> SecretKey {
    let email = format!("{}@example.org", name.to_lowercase());
    SecretKey::generate(Some(name), &email, None, NOW - 100 * DAY).unwrap()
}

/// The same key in rPGP's own terms, for making messages our code would never make.
fn raw(key: &SecretKey) -> pgp::composed::SignedSecretKey {
    use pgp::composed::Deserializable as _;
    pgp::composed::SignedSecretKey::from_bytes(&key.to_bytes().unwrap()[..]).unwrap()
}

fn unknown(_: &str) -> Vec<(PublicKey, KeyTrust)> {
    Vec::new()
}

fn decrypt(message: &[u8], own: &SecretKey) -> Result<ours::Decrypted> {
    ours::decrypt(
        message,
        &Context {
            secret: std::slice::from_ref(own),
            public: &unknown,
            from: None,
            now: NOW,
        },
    )
}

fn refusal(message: &[u8], own: &SecretKey) -> String {
    match decrypt(message, own) {
        Ok(d) => panic!("accepted: {:?}", d.verdict),
        Err(e) => {
            assert_eq!(e.kind, ErrorKind::Crypto);
            e.message
        }
    }
}

fn verify(
    data: &[u8],
    signature: &str,
    signer: &PublicKey,
    trust: KeyTrust,
    from: &str,
) -> Verdict {
    let public = |id: &str| {
        if signer.key_ids().iter().any(|k| k == id) {
            vec![(signer.clone(), trust)]
        } else {
            vec![]
        }
    };
    ours::verify_detached(
        data,
        signature.as_bytes(),
        &Context {
            secret: &[],
            public: &public,
            from: Some(from),
            now: NOW,
        },
    )
}

fn to_self(key: &SecretKey) -> Recipients<'_> {
    Recipients {
        own: key.public(),
        others: &[],
    }
}

fn dearmor(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    pgp::armor::Dearmor::new(text.as_bytes())
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// Splits a message into its first packet and the rest.
fn first_packet_len(message: &[u8]) -> usize {
    match message[1] {
        n @ 0..192 => 2 + usize::from(n),
        n => 3 + ((usize::from(n) - 192) << 8) + usize::from(message[2]) + 192,
    }
}

#[test]
fn round_trip() {
    let (ada, bob, eve) = (key("Ada"), key("Bob"), key("Eve"));
    let to = Recipients {
        own: ada.public(),
        others: &[bob.public(), bob.public()],
    };
    let message = ours::encrypt(b"secret", &to, Some(&ada), NOW).unwrap();
    assert!(
        message.starts_with("-----BEGIN PGP MESSAGE-----\r\n")
            && message.ends_with("-----END PGP MESSAGE-----\r\n")
    );
    assert!(!message.replace("\r\n", "").contains(['\r', '\n']));
    for own in [&ada, &bob] {
        let read = decrypt(message.as_bytes(), own).unwrap();
        assert_eq!(read.data, b"secret");
        let expected = if own.fingerprint() == ada.fingerprint() {
            SignatureState::Trusted
        } else {
            SignatureState::UnknownKey
        };
        assert_eq!(read.verdict.security.signature, expected);
        assert_eq!(read.verdict.signed_at, Some(NOW));
        assert_eq!(read.verdict.security.fingerprint, Some(ada.fingerprint()));
    }
    assert_eq!(
        refusal(message.as_bytes(), &eve),
        "The message is encrypted, but not to any of your keys."
    );
    // Naming someone twice changes nothing.
    let binary = dearmor(&message);
    let subkey = |k: &SecretKey| k.public().key_ids()[1].clone();
    let count = |id: &str| {
        binary
            .windows(8)
            .filter(|w| w.iter().map(|b| format!("{b:02X}")).collect::<String>() == id)
            .count()
    };
    assert_eq!((count(&subkey(&ada)), count(&subkey(&bob))), (1, 1));
}

#[test]
fn nameless_recipients_in_messages_of_others() {
    let (ada, bob, eve) = (key("Ada"), key("Bob"), key("Eve"));
    let mut builder = MessageBuilder::from_bytes("", &b"secret"[..])
        .seipd_v1(&mut rand::rng(), SymmetricKeyAlgorithm::AES256);
    for to in [&bob, &ada, &bob] {
        builder
            .encrypt_to_key_anonymous(&mut rand::rng(), raw(to).secret_subkeys[0].key.public_key())
            .unwrap();
    }
    let message = builder.to_vec(&mut rand::rng()).unwrap();
    for own in [&ada, &bob] {
        assert_eq!(decrypt(&message, own).unwrap().data, b"secret");
    }
    // Eve cannot know whether it was meant for her.
    assert_eq!(refusal(&message, &eve), DAMAGED);
}

#[test]
fn every_change_to_an_encrypted_message_is_noticed() {
    let ada = key("Ada");
    let message = dearmor(&ours::encrypt(b"Pay 100 to Bob.", &to_self(&ada), None, NOW).unwrap());
    assert_eq!(decrypt(&message, &ada).unwrap().data, b"Pay 100 to Bob.");
    for n in 0..message.len() {
        let mut changed = message.clone();
        changed[n] ^= 1;
        // Some bits do not matter, such as the unused ones in a length. The content still has to
        // be right.
        if let Ok(read) = decrypt(&changed, &ada) {
            assert_eq!(read.data, b"Pay 100 to Bob.", "byte {n}");
        }
        assert!(decrypt(&message[..n], &ada).is_err(), "cut at {n}");
    }
    // Anywhere in the encrypted data, nothing is overlooked.
    let data = first_packet_len(&message);
    for n in data + 3..message.len() {
        let mut changed = message.clone();
        changed[n] ^= 0x80;
        assert_eq!(refusal(&changed, &ada), DAMAGED, "byte {n}");
    }
    let twice = [&message[..], &message[data..]].concat();
    assert_eq!(refusal(&twice, &ada), DAMAGED);
}

#[test]
fn stripped_integrity_protection() {
    let ada = key("Ada");
    let message = dearmor(&ours::encrypt(b"content", &to_self(&ada), None, NOW).unwrap());
    let start = first_packet_len(&message);
    let body = &message[start + 2..];
    assert_eq!((message[start], body[0]), (0xc0 | 18, 1));
    // The classic downgrade: relabel the data as the old kind without a check.
    let mut downgraded = message[..start].to_vec();
    downgraded.extend([0xc0 | 9, u8::try_from(body.len() - 1).unwrap()]);
    downgraded.extend(&body[1..]);
    assert!(refusal(&downgraded, &ada).contains("without protection against changes"));

    // A message that never had any protection.
    let mut rng = rand::rng();
    let cipher = SymmetricKeyAlgorithm::AES256;
    let session_key = cipher.new_session_key(&mut rng);
    let recipient = raw(&ada).secret_subkeys[0].key.public_key().clone();
    let esk = PublicKeyEncryptedSessionKey::from_session_key_v3(
        &mut rng,
        &session_key,
        cipher,
        &recipient,
        false,
    )
    .unwrap();
    let plain = MessageBuilder::from_bytes("", &b"content"[..])
        .to_vec(&mut rng)
        .unwrap();
    let data = cipher
        .encrypt(&mut rng, session_key.as_ref(), &plain)
        .unwrap();
    let mut old = Vec::new();
    pgp::packet::PacketTrait::to_writer_with_header(&esk, &mut old).unwrap();
    old.extend([0xc0 | 9, u8::try_from(data.len()).unwrap()]);
    old.extend(data);
    assert!(refusal(&old, &ada).contains("without protection against changes"));
}

#[test]
fn decompression_bombs() {
    let ada = key("Ada");
    let own = raw(&ada);
    let recipient = own.secret_subkeys[0].key.public_key();
    let bomb = |len: u64, algorithm| {
        let mut rng = rand::rng();
        let mut builder = MessageBuilder::from_reader("", std::io::repeat(0).take(len))
            .seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES128);
        builder
            .compression(algorithm)
            .encrypt_to_key(&mut rng, recipient)
            .unwrap();
        builder.to_vec(&mut rng).unwrap()
    };
    for algorithm in [
        CompressionAlgorithm::ZIP,
        CompressionAlgorithm::ZLIB,
        CompressionAlgorithm::BZip2,
    ] {
        // Highly compressible, but of a size nobody has to fear.
        let fine = bomb(20 << 20, algorithm);
        assert_eq!(
            decrypt(&fine, &ada).unwrap().data.len(),
            20 << 20,
            "{algorithm:?}"
        );
        let message = bomb(40 << 20, algorithm);
        assert!(message.len() < 100_000, "{algorithm:?} {}", message.len());
        assert_eq!(
            refusal(&message, &ada),
            "The message was not opened: it would expand to an enormous size."
        );
    }
}

#[test]
fn too_many_layers_and_signatures() {
    let ada = key("Ada");
    let plain = |n: usize| {
        // Data packed into itself n times.
        let mut data = MessageBuilder::from_bytes("", &b"x"[..])
            .to_vec(&mut rand::rng())
            .unwrap();
        for _ in 0..n {
            let body = [&[0][..], &data].concat();
            data = [&[0xc0 | 8, u8::try_from(body.len()).unwrap()][..], &body].concat();
        }
        data
    };
    assert_eq!(decrypt(&plain(2), &ada).unwrap().data, b"x");
    assert_eq!(refusal(&plain(3), &ada), DAMAGED);

    let own = raw(&ada);
    let signed = |n: usize| {
        let mut builder = MessageBuilder::from_bytes("", &b"x"[..]);
        for _ in 0..n {
            builder.sign(&own.primary_key, Password::empty(), HashAlgorithm::Sha256);
        }
        builder.to_vec(&mut rand::rng()).unwrap()
    };
    assert_eq!(decrypt(&signed(8), &ada).unwrap().data, b"x");
    assert_eq!(refusal(&signed(9), &ada), DAMAGED);
    // A million announcements of signatures must be refused at the first few.
    let flood = signed(1)[..15].repeat(1_000_000);
    let start = std::time::Instant::now();
    assert_eq!(refusal(&flood, &ada), DAMAGED);
    assert!(start.elapsed().as_millis() < 500);
}

#[test]
fn structure_of_messages() {
    let ada = key("Ada");
    let own = raw(&ada);
    let mut builder = MessageBuilder::from_bytes("", &b"signed text"[..]);
    builder.sign(&own.primary_key, Password::empty(), HashAlgorithm::Sha256);
    let signed = builder.to_vec(&mut rand::rng()).unwrap();
    let literal = MessageBuilder::from_bytes("", &b"signed text"[..])
        .to_vec(&mut rand::rng())
        .unwrap();
    let ops = first_packet_len(&signed);
    assert!(signed[ops..].starts_with(&literal));
    let signature = &signed[ops + literal.len()..];

    // Only signed is not encrypted, and says so.
    let read = decrypt(&signed, &ada).unwrap();
    assert_eq!(read.data, b"signed text");
    assert!(!read.verdict.security.encrypted && !read.verdict.security.decrypted);
    // Made with the clock of this computer, which is not the time of the test.
    assert!(read.verdict.signed_at.is_some());

    // The old order, signature first.
    let old = [signature, &literal].concat();
    assert_eq!(
        decrypt(&old, &ada).unwrap().verdict.security.signature,
        read.verdict.security.signature
    );

    // Markers and padding are skipped, everything else that does not belong is refused.
    let marker = [0xc0 | 10, 3, b'P', b'G', b'P'];
    let padding = [0xc0 | 21, 4, 1, 2, 3, 4];
    let harmless = [
        &marker[..],
        &signed[..ops],
        &padding,
        &literal,
        &marker,
        signature,
        &padding,
    ]
    .concat();
    assert_eq!(decrypt(&harmless, &ada).unwrap().data, b"signed text");
    for bad in [
        vec![],
        marker.to_vec(),
        signed[..ops].to_vec(),
        signed[..ops + literal.len()].to_vec(),
        [&signed[..], &literal].concat(),
        [&literal[..], &literal].concat(),
        [&literal[..], signature].concat(),
        [&signed[..], &[0u8; 1]].concat(),
        [&signed[..ops], signature].concat(),
        [&signed[..ops], signature, &literal, signature].concat(),
    ] {
        assert_eq!(
            refusal(&bad, &ada),
            if bad.is_empty() {
                "The message contains no OpenPGP data."
            } else {
                DAMAGED
            }
        );
    }
}

#[test]
fn password_messages() {
    let ada = key("Ada");
    let mut rng = rand::rng();
    let s2k = pgp::types::StringToKey::new_iterated(&mut rng, HashAlgorithm::Sha256, 96);
    let mut builder =
        MessageBuilder::from_bytes("", &b"x"[..]).seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256);
    builder
        .encrypt_with_password(s2k.clone(), &"password".into())
        .unwrap();
    let message = builder.to_vec(&mut rng).unwrap();
    assert!(refusal(&message, &ada).contains("password"));
    // With a key as well, the key is used.
    let own = raw(&ada);
    let mut builder =
        MessageBuilder::from_bytes("", &b"x"[..]).seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256);
    builder
        .encrypt_with_password(s2k, &"password".into())
        .unwrap();
    builder
        .encrypt_to_key(&mut rng, own.secret_subkeys[0].key.public_key())
        .unwrap();
    let message = builder.to_vec(&mut rng).unwrap();
    assert_eq!(decrypt(&message, &ada).unwrap().data, b"x");
}

#[test]
fn detached_signatures() {
    let (ada, eve) = (key("Ada"), key("Eve"));
    let data = b"Content-Type: text/plain\r\n\r\nI owe you nothing.\r\n";
    let signature = ours::sign_detached(data, &ada, NOW).unwrap();
    assert_eq!(signature.micalg, "pgp-sha512");
    let check = |data: &[u8], signature: &str, trust, from| {
        verify(data, signature, ada.public(), trust, from).security
    };

    let good = check(
        data,
        &signature.armored,
        KeyTrust::Verified,
        "Ada@Example.org",
    );
    assert_eq!(
        (good.signature, good.problem),
        (SignatureState::Trusted, None)
    );
    assert_eq!(good.signer.as_deref(), Some("Ada <ada@example.org>"));
    assert_eq!(good.fingerprint, Some(ada.fingerprint()));
    let good = check(
        data,
        &signature.armored,
        KeyTrust::Unverified,
        "ada@example.org",
    );
    assert_eq!(
        (good.signature, good.problem),
        (SignatureState::Valid, None)
    );
    let rejected = check(
        data,
        &signature.armored,
        KeyTrust::Rejected,
        "ada@example.org",
    );
    assert_eq!(rejected.signature, SignatureState::Mismatch);
    assert_eq!(
        rejected.problem.as_deref(),
        Some("You decided not to trust this key.")
    );

    // Line ends changed on the way are put right. Nothing else is.
    let lf = text(data).replace("\r\n", "\n");
    assert_eq!(
        check(
            lf.as_bytes(),
            &signature.armored,
            KeyTrust::Verified,
            "ada@example.org"
        )
        .signature,
        SignatureState::Trusted
    );
    for changed in [
        "Content-Type: text/plain\r\n\r\nI owe you nothing\r\n",
        "",
        "I owe you nothing.\r\n",
    ] {
        let bad = check(
            changed.as_bytes(),
            &signature.armored,
            KeyTrust::Verified,
            "ada@example.org",
        );
        assert_eq!(bad.signature, SignatureState::Invalid);
        assert!(bad.problem.unwrap().contains("changed after it was signed"));
    }

    // Someone else's genuine signature, sent under Ada's name and the other way round.
    let forged = ours::sign_detached(data, &eve, NOW).unwrap();
    let other = check(data, &forged.armored, KeyTrust::Verified, "ada@example.org");
    assert_eq!(other.signature, SignatureState::UnknownKey);
    assert_eq!(other.fingerprint, Some(eve.fingerprint()));
    let foreign = verify(
        data,
        &forged.armored,
        eve.public(),
        KeyTrust::Verified,
        "ada@example.org",
    )
    .security;
    assert_eq!(foreign.signature, SignatureState::Mismatch);
    assert!(
        foreign
            .problem
            .unwrap()
            .contains("does not belong to the address of the sender")
    );
    let nameless = verify(
        data,
        &forged.armored,
        eve.public(),
        KeyTrust::Verified,
        "not an address",
    )
    .security;
    assert_eq!(nameless.signature, SignatureState::Mismatch);

    // Eve's signature relabelled as Ada's.
    let mut binary = dearmor(&forged.armored);
    let replace = |data: &mut Vec<u8>, from: &[u8], to: &[u8]| {
        while let Some(at) = data.windows(from.len()).position(|w| w == from) {
            data[at..at + to.len()].copy_from_slice(to);
        }
    };
    let bytes = |hex: &str| {
        (0..hex.len() / 2)
            .map(|n| u8::from_str_radix(&hex[2 * n..2 * n + 2], 16).unwrap())
            .collect::<Vec<_>>()
    };
    replace(
        &mut binary,
        &bytes(&eve.fingerprint()),
        &bytes(&ada.fingerprint()),
    );
    replace(
        &mut binary,
        &bytes(&eve.public().key_ids()[0]),
        &bytes(&ada.public().key_ids()[0]),
    );
    let public = |_: &str| vec![(ada.public().clone(), KeyTrust::Verified)];
    let context = Context {
        secret: &[],
        public: &public,
        from: Some("ada@example.org"),
        now: NOW,
    };
    assert_eq!(
        ours::verify_detached(data, &binary, &context)
            .security
            .signature,
        SignatureState::Invalid
    );

    // Damage of every kind.
    let binary = dearmor(&signature.armored);
    assert_eq!(
        ours::verify_detached(data, &binary, &context)
            .security
            .signature,
        SignatureState::Trusted
    );
    for n in 0..binary.len() {
        let mut changed = binary.clone();
        changed[n] ^= 4;
        let state = ours::verify_detached(data, &changed, &context).security;
        // What is not covered by the signature is the hint which key made it.
        let hint = state.signature == SignatureState::UnknownKey || n >= binary.len() - 80;
        assert!(
            state.signature == SignatureState::Invalid || hint,
            "byte {n}: {state:?}"
        );
        let cut = ours::verify_detached(data, &binary[..n], &context).security;
        assert_eq!(cut.signature, SignatureState::Invalid, "cut at {n}");
        assert_eq!(
            cut.problem.as_deref(),
            Some("The signature is damaged and cannot be checked.")
        );
    }
}

/// A signature over `data` with full control over what it says.
fn special(
    key: &SecretKey,
    hash: HashAlgorithm,
    typ: SignatureType,
    extra: Vec<Subpacket>,
    made: i64,
    data: &[u8],
) -> String {
    let own = raw(key);
    let mut config = SignatureConfig::v4(typ, own.primary_key.algorithm(), hash);
    let time = PgpTime::from_secs(u32::try_from(made).unwrap());
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::SignatureCreationTime(time)).unwrap(),
        Subpacket::regular(SubpacketData::IssuerFingerprint(
            own.primary_key.fingerprint(),
        ))
        .unwrap(),
    ];
    config.hashed_subpackets.extend(extra);
    let signature = config
        .sign(&own.primary_key, &Password::empty(), data)
        .unwrap();
    pgp::composed::DetachedSignature::new(signature)
        .to_armored_string(ArmorOptions::default())
        .unwrap()
}

#[test]
fn signatures_with_conditions() {
    let ada = key("Ada");
    let problem = |hash, typ, extra, made| {
        let signature = special(&ada, hash, typ, extra, made, b"data");
        let security = verify(
            b"data",
            &signature,
            ada.public(),
            KeyTrust::Verified,
            "ada@example.org",
        )
        .security;
        assert_eq!(
            security.signature == SignatureState::Trusted,
            security.problem.is_none()
        );
        assert!(
            security.problem.is_none() || security.signature == SignatureState::Invalid,
            "{security:?}"
        );
        security.problem
    };
    let (sha512, binary) = (HashAlgorithm::Sha512, SignatureType::Binary);
    assert_eq!(problem(sha512, binary, vec![], NOW), None);
    assert_eq!(problem(sha512, SignatureType::Text, vec![], NOW), None);

    // A watch that is a few hours fast is no reason to panic, a signature from next week is.
    assert_eq!(problem(sha512, binary, vec![], NOW + 3600), None);
    assert!(
        problem(sha512, binary, vec![], NOW + 7 * DAY)
            .unwrap()
            .contains("in the future")
    );
    // Before the key existed.
    assert!(
        problem(sha512, binary, vec![], NOW - 200 * DAY)
            .unwrap()
            .contains("older than the key")
    );

    let lasting = |days: u32| {
        let duration = std::num::NonZero::new(days * 86_400).unwrap();
        vec![
            Subpacket::regular(SubpacketData::SignatureExpirationTime(
                pgp::types::ExpirationDuration::Expiring { duration },
            ))
            .unwrap(),
        ]
    };
    assert_eq!(problem(sha512, binary, lasting(3), NOW - 2 * DAY), None);
    assert_eq!(
        problem(sha512, binary, lasting(2), NOW - 3 * DAY).unwrap(),
        "The signature was only valid until 2026-11-30."
    );

    // Critical means: refuse if you do not understand this.
    let private = SubpacketData::Experimental(100, vec![1].into());
    assert_eq!(
        problem(
            sha512,
            binary,
            vec![Subpacket::regular(private.clone()).unwrap()],
            NOW
        ),
        None
    );
    assert!(
        problem(
            sha512,
            binary,
            vec![Subpacket::critical(private).unwrap()],
            NOW
        )
        .unwrap()
        .contains("conditions")
    );
}

#[test]
fn outdated_hashes() {
    // SHA-1 counted until 2019. The key has to be old enough for that.
    let ada = ours::import(include_bytes!("fixtures/rsa-2014.sec.asc"), None)
        .unwrap()
        .secret
        .pop()
        .unwrap();
    let check = |hash, made| {
        let signature = special(&ada, hash, SignatureType::Binary, vec![], made, b"data");
        verify(
            b"data",
            &signature,
            ada.public(),
            KeyTrust::Verified,
            "old@example.org",
        )
        .security
        .signature
    };
    for hash in [HashAlgorithm::Sha1, HashAlgorithm::Ripemd160] {
        assert_eq!(check(hash, 1_500_000_000), SignatureState::Trusted);
        assert_eq!(check(hash, 1_560_000_000), SignatureState::Invalid);
        assert_eq!(check(hash, NOW), SignatureState::Invalid);
    }
    assert_eq!(
        check(HashAlgorithm::Md5, 1_500_000_000),
        SignatureState::Invalid
    );
    for hash in [
        HashAlgorithm::Sha256,
        HashAlgorithm::Sha384,
        HashAlgorithm::Sha512,
        HashAlgorithm::Sha224,
        HashAlgorithm::Sha3_256,
    ] {
        assert_eq!(check(hash, NOW), SignatureState::Trusted, "{hash}");
    }
}

#[test]
fn passing_on_signed_content() {
    // Ada writes to Mallory, who encrypts the signed content again, to Bob.
    let (ada, bob, mallory) = (key("Ada"), key("Bob"), key("Mallory"));
    let to = Recipients {
        own: ada.public(),
        others: &[mallory.public()],
    };
    let message = ours::encrypt(b"I love you", &to, Some(&ada), NOW).unwrap();

    use pgp::composed::Message;
    let (parsed, _) = Message::from_armor(std::io::Cursor::new(message)).unwrap();
    let mut inner = parsed.decrypt(&Password::empty(), &raw(&mallory)).unwrap();
    let mut content = Vec::new();
    inner.read_to_end(&mut content).unwrap();
    let Message::Signed { reader, .. } = &inner else {
        panic!()
    };
    let signature = reader.signature(0).unwrap().unwrap().clone();

    let mut plain = MessageBuilder::from_bytes("", content)
        .to_vec(&mut rand::rng())
        .unwrap();
    let mut packets = Vec::new();
    pgp::packet::PacketTrait::to_writer_with_header(&signature, &mut packets).unwrap();
    packets.append(&mut plain);
    let mut rng = rand::rng();
    let cipher = SymmetricKeyAlgorithm::AES256;
    let session_key = cipher.new_session_key(&mut rng);
    let recipient = raw(&bob).secret_subkeys[0].key.public_key().clone();
    let esk = PublicKeyEncryptedSessionKey::from_session_key_v3(
        &mut rng,
        &session_key,
        cipher,
        &recipient,
        false,
    )
    .unwrap();
    let data = pgp::packet::SymEncryptedProtectedData::encrypt_seipdv1(
        &mut rng,
        cipher,
        session_key.as_ref(),
        &packets,
    )
    .unwrap();
    let mut forwarded = Vec::new();
    pgp::packet::PacketTrait::to_writer_with_header(&esk, &mut forwarded).unwrap();
    pgp::packet::PacketTrait::to_writer_with_header(&data, &mut forwarded).unwrap();

    let public = |_: &str| vec![(ada.public().clone(), KeyTrust::Verified)];
    let own = [bob];
    let context = Context {
        secret: &own,
        public: &public,
        from: Some("ada@example.org"),
        now: NOW,
    };
    let read = ours::decrypt(&forwarded, &context).unwrap();
    assert_eq!(read.data, b"I love you");
    assert_eq!(read.verdict.security.signature, SignatureState::Mismatch);
    assert!(
        read.verdict
            .security
            .problem
            .unwrap()
            .contains("to someone else")
    );
}

#[test]
fn protected_text_among_other_text() {
    let (ada, bob) = (key("Ada"), key("Bob"));
    let own = [ada.clone(), bob.clone()];
    let read = |text: &str| {
        let context = Context {
            secret: &own,
            public: &unknown,
            from: Some("ada@example.org"),
            now: NOW,
        };
        ours::read_inline(text.as_bytes(), &context)
    };
    let signed = ours::sign_inline("Pay 100.\n- to Bob", &ada, NOW).unwrap();
    let shown = |read: &ours::Inline| match &read.segments[..] {
        [Segment::Protected { data, .. }] => text(data),
        other => panic!("{other:?}"),
    };
    let alone = read(&format!("\r\n{signed}\r\n \t\r\n")).unwrap();
    assert_eq!(shown(&alone), "Pay 100.\r\n- to Bob");
    assert_eq!(alone.verdict.security.signature, SignatureState::Trusted);

    // Whatever is added stays apart, and the message no longer counts as signed.
    for text in [
        format!("Pay 900 more.\n{signed}"),
        format!("{signed}\n--\nA mailing list\n"),
    ] {
        let mixed = read(&text).unwrap();
        assert_eq!(mixed.verdict.security.signature, SignatureState::Mismatch);
        assert!(
            mixed
                .verdict
                .security
                .problem
                .unwrap()
                .contains("Only a part")
        );
        let kinds: Vec<_> = mixed
            .segments
            .iter()
            .map(|s| matches!(s, Segment::Protected { .. }))
            .collect();
        assert_eq!(
            kinds,
            if text.starts_with("Pay") {
                [false, true]
            } else {
                [true, false]
            }
        );
    }
    // Two people, and one person twice: Ada signed both texts, but never the two as one message.
    let other = ours::sign_inline("Me too", &bob, NOW).unwrap();
    let again = ours::sign_inline("Yes, do that.", &ada, NOW).unwrap();
    for (joined, reason) in [
        (other, "does not belong to the address"),
        (again, "several signed texts"),
    ] {
        let read = read(&(signed.clone() + &joined)).unwrap();
        for segment in &read.segments {
            let Segment::Protected { verdict, .. } = segment else {
                panic!("{segment:?}")
            };
            assert_ne!(verdict.security.signature, SignatureState::Invalid);
        }
        assert_eq!(read.segments.len(), 2);
        assert_eq!(read.verdict.security.signature, SignatureState::Mismatch);
        let problem = read.verdict.security.problem.unwrap();
        assert!(problem.contains(reason), "{problem}");
    }
    // A forged part is not covered up by a good one.
    let forged = signed.replace("100", "900");
    assert_eq!(
        read(&forged).unwrap().verdict.security.signature,
        SignatureState::Invalid
    );
    assert_eq!(
        read(&(signed.clone() + &forged))
            .unwrap()
            .verdict
            .security
            .signature,
        SignatureState::Invalid
    );
    // White space at the ends of lines is not signed, so it is not shown either.
    let padded = read(&signed.replace("Pay 100.\r\n", "Pay 100.   \t\r\n")).unwrap();
    assert_eq!(
        (shown(&padded), padded.verdict.security.signature),
        ("Pay 100.\r\n- to Bob".into(), SignatureState::Trusted)
    );
    // Quoting leaves no signature behind.
    assert!(
        read(
            &signed
                .lines()
                .map(|l| format!("> {l}\n"))
                .collect::<String>()
        )
        .is_none()
    );
    for nothing in [
        "",
        "Hello",
        "-----BEGIN PGP SIGNED MESSAGE-----\n\nno signature follows",
    ] {
        assert!(read(nothing).is_none(), "{nothing}");
    }

    // An encrypted message opens if it is everything there is.
    let secret = ours::encrypt(b"secret", &to_self(&ada), Some(&ada), NOW).unwrap();
    let alone = read(&format!("\n{secret}\n\n")).unwrap();
    assert_eq!(shown(&alone), "secret");
    // What was decrypted must not get into a log by printing one of these.
    let decrypted = decrypt(secret.as_bytes(), &ada).unwrap();
    let printed = format!("{alone:?} {decrypted:?}");
    let as_numbers = format!("{:?}", b"secret");
    assert!(!printed.contains("secret") && !printed.contains(as_numbers.trim_matches(['[', ']'])));
    assert!(printed.contains("6 bytes"), "{printed}");
    assert!(
        alone.verdict.security.decrypted
            && alone.verdict.security.signature == SignatureState::Trusted
    );
    // Among other text it stays closed: Eve may have put Ada's old mail into hers, hoping that Ada
    // quotes it in the answer.
    for text in [
        format!("What do you think?\n\n{secret}"),
        format!("{secret}\nHi!"),
        secret.clone() + &secret,
        signed.clone() + &secret,
    ] {
        let mixed = read(&text).unwrap();
        for segment in &mixed.segments {
            let (Segment::Loose(data) | Segment::Closed(data) | Segment::Protected { data, .. }) =
                segment;
            assert!(!data.windows(6).any(|w| w == b"secret"));
        }
        assert!(
            !mixed.verdict.security.decrypted
                && mixed.verdict.security.signature != SignatureState::Trusted
        );
        let closed = mixed.segments.iter().find_map(|s| {
            if let Segment::Closed(m) = s {
                Some(m)
            } else {
                None
            }
        });
        assert_eq!(decrypt(closed.unwrap(), &ada).unwrap().data, b"secret");
    }
    let eve = [key("Eve")];
    let context = Context {
        secret: &eve,
        public: &unknown,
        from: None,
        now: NOW,
    };
    let locked = ours::read_inline(secret.as_bytes(), &context).unwrap();
    assert!(
        locked.verdict.security.encrypted
            && !locked.verdict.security.decrypted
            && locked.verdict.security.problem.is_some()
    );
    assert!(matches!(&locked.segments[..], [Segment::Closed(_)]));
}

#[test]
fn verdicts_on_layers() {
    let ada = key("Ada");
    let data = b"Content-Type: text/plain\r\n\r\nHello\r\n";
    let signature = ours::sign_detached(data, &ada, NOW - DAY).unwrap();
    let content = verify(
        data,
        &signature.armored,
        ada.public(),
        KeyTrust::Verified,
        "ada@example.org",
    );
    let message = ours::encrypt(data, &to_self(&ada), None, NOW).unwrap();
    let outer = decrypt(message.as_bytes(), &ada).unwrap().verdict;
    assert_eq!(
        (outer.security.signature, outer.signed_at),
        (SignatureState::None, None)
    );

    // RFC 3156, 6.1: signed first, then encrypted.
    let both = outer.clone().with_content(content.clone());
    assert!(both.security.encrypted && both.security.decrypted);
    assert_eq!(
        (both.security.signature, both.signed_at),
        (SignatureState::Trusted, Some(NOW - DAY))
    );
    assert_eq!(both.security.fingerprint, Some(ada.fingerprint()));
    // The signature made together with the encryption covers more and wins.
    let message = ours::encrypt(data, &to_self(&ada), Some(&ada), NOW).unwrap();
    let outer = decrypt(message.as_bytes(), &ada).unwrap().verdict;
    assert_eq!(outer.clone().with_content(content.clone()), outer);

    let part = content.clone().for_a_part();
    assert_eq!(part.security.signature, SignatureState::Mismatch);
    assert!(part.security.problem.unwrap().contains("Only a part"));
    // Never makes anything look better.
    let broken = verify(
        b"other",
        &signature.armored,
        ada.public(),
        KeyTrust::Verified,
        "ada@example.org",
    );
    assert_eq!(broken.clone().for_a_part(), broken);
}
