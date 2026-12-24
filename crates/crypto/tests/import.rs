//! One import for everything a user may have at hand.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use pr_crypto::pgp::{self, Recipients, SecretKey};
use pr_crypto::{import, smime};
use pr_types::ErrorKind;
use pr_types::api::SignatureState;
use secrecy::SecretString;

/// Number of public keys, private keys, certificates and certificates with private key.
fn counts(data: &[u8], password: Option<&str>) -> [usize; 4] {
    let password = password.map(SecretString::from);
    let found = import(data, password.as_ref()).unwrap();
    [
        found.pgp.public.len(),
        found.pgp.secret.len(),
        found.smime.certificates.len(),
        found.smime.own.len(),
    ]
}

#[test]
fn recognises_what_it_is() {
    let ada = SecretKey::generate(Some("Ada"), "ada@example.org", None, NOW).unwrap();
    let public = ada.public().to_armored().unwrap();
    let secret = ada.to_armored(&"secret".into()).unwrap();
    assert_eq!(counts(public.as_bytes(), None), [1, 0, 0, 0]);
    assert_eq!(counts(&ada.public().to_bytes(), None), [1, 0, 0, 0]);
    assert_eq!(counts(secret.as_bytes(), Some("secret"))[1], 1);
    assert_eq!(counts(&ada.to_bytes().unwrap(), None)[1], 1);

    let pem = include_bytes!("fixtures/smime.pem");
    let own = smime::import(pem, None).unwrap().own;
    assert_eq!(counts(pem, None), [0, 0, 0, 2]);
    assert_eq!(
        counts(&own[0].to_pkcs12(&"secret".into()).unwrap(), Some("secret")),
        [0, 0, 0, 1]
    );
    assert_eq!(
        counts(include_bytes!("fixtures/smime-old.p12"), Some("secret")),
        [0, 0, 0, 1]
    );
    assert_eq!(
        counts(own[0].certificate().to_pem().as_bytes(), None),
        [0, 0, 1, 0]
    );
    assert_eq!(counts(&own[0].certificate().to_bytes(), None), [0, 0, 1, 0]);
    // Both in one text, as in a signature with two attachments copied by hand.
    let both = format!(
        "Hello,\n\n{public}\nand\n\n{}",
        own[0].certificate().to_pem()
    );
    assert_eq!(counts(both.as_bytes(), None), [1, 0, 1, 0]);
}

/// One bad entry does not spoil the rest, but the user has to be told about it.
#[test]
fn counts_what_it_leaves_out() {
    let ada = SecretKey::generate(Some("Ada"), "ada@example.org", None, NOW).unwrap();
    let good = ada.public().to_armored().unwrap();
    let block = |label: &str, data: &[u8]| {
        let data = STANDARD.encode(data);
        format!("-----BEGIN {label}-----\n\n{data}\n-----END {label}-----\n")
    };
    let bytes = ada.public().to_bytes();
    let half = block("PGP PUBLIC KEY BLOCK", &bytes[..100]);
    let pem = text(include_bytes!("fixtures/smime.pem"));
    // The example of RFC 8410, for an algorithm that nobody uses for mail.
    let ed25519 = "-----BEGIN PRIVATE KEY-----\n\
        MC4CAQAwBQYDK2VwBCIEINTuctv5E1hK1bbY8fdp+K06/nwoy/HU++CXqI9EdVhC\n\
        -----END PRIVATE KEY-----\n";
    let odd = block("CERTIFICATE", b"\x30\x03\x02\x01\x00");
    let skipped = |text: &str| {
        let found = import(text.as_bytes(), None).unwrap();
        assert!(!found.pgp.public.is_empty() || !found.smime.own.is_empty());
        (found.pgp.skipped, found.smime.skipped)
    };
    assert_eq!(skipped(&good), (0, 0));
    assert_eq!(skipped(&pem), (0, 0));
    assert_eq!(skipped(&(half.clone() + &good + &half)), (2, 0));
    assert_eq!(skipped(&(pem.clone() + ed25519)), (0, 1));
    assert_eq!(skipped(&(odd.clone() + ed25519 + &pem)), (0, 2));
    // With nothing else in the file, it is an error.
    for text in [half, odd, ed25519.to_owned()] {
        assert!(import(text.as_bytes(), None).is_err());
    }
}

#[test]
fn says_what_is_wrong() {
    let ada = SecretKey::generate(Some("Ada"), "ada@example.org", None, NOW).unwrap();
    let secret = ada.to_armored(&"secret".into()).unwrap();
    for file in [secret.as_bytes(), include_bytes!("fixtures/smime-old.p12")] {
        assert_eq!(import(file, None).unwrap_err().kind, ErrorKind::Auth);
        let error = import(file, Some(&"other".into())).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth);
        assert!(error.message.contains("wrong"), "{}", error.message);
    }
    for file in [
        &b""[..],
        b"hello",
        b"\0\0\0\0",
        b"\x30\x03abc",
        b"\xff\xd8\xff\xe0JFIF",
        b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----",
    ] {
        assert_eq!(
            import(file, None).unwrap_err().kind,
            ErrorKind::Invalid,
            "{file:?}"
        );
    }
}

/// Keys are saved with all kinds of editors, and people write all kinds of things above them.
#[test]
fn text_before_a_key() {
    let ada = SecretKey::generate(Some("Ada"), "ada@example.org", None, NOW).unwrap();
    let public = ada.public().to_armored().unwrap();
    let pem = include_bytes!("fixtures/smime.pem");
    let signature = pgp::sign_detached(b"x", &ada, NOW).unwrap().armored;
    let own = Recipients {
        own: ada.public(),
        others: &[],
    };
    let message = pgp::encrypt(b"y", &own, None, NOW).unwrap();
    let ctx = pgp::Context {
        secret: std::slice::from_ref(&ada),
        public: &|_| Vec::new(),
        from: None,
        now: NOW,
    };
    for before in [
        &b"\xef\xbb\xbf"[..],
        "Öffentlicher Schlüssel von Ada:\n\n".as_bytes(),
        "Ключ:\n".as_bytes(),
        b"\xd6ffentlicher Schl\xfcssel\n",
        b"0 keys\n",
        // These could be the beginning of a key.
        b"\x99\x01\n",
        b"\xc6\x33\n",
    ] {
        let after = |text: &[u8]| [before, text].concat();
        assert_eq!(counts(&after(public.as_bytes()), None), [1, 0, 0, 0]);
        assert_eq!(counts(&after(pem), None), [0, 0, 0, 2]);
        let verdict = pgp::verify_detached(b"x", &after(signature.as_bytes()), &ctx);
        assert_eq!(verdict.security.signature, SignatureState::Trusted);
        let decrypted = pgp::decrypt(&after(message.as_bytes()), &ctx).unwrap();
        assert_eq!(decrypted.data, b"y");
    }
}

/// The packets of a key, one by one. The numbers for their lengths have one or two bytes here.
fn packets(key: &[u8]) -> Vec<&[u8]> {
    let mut packets = Vec::new();
    let mut rest = key;
    while let [_, first, second, ..] = *rest {
        let len = match first {
            0..=191 => 2 + usize::from(first),
            _ => 3 + ((usize::from(first) - 192) << 8) + usize::from(second) + 192,
        };
        let (packet, after) = rest.split_at(len);
        packets.push(packet);
        rest = after;
    }
    packets
}

/// Whole key rings from GnuPG hold things that nobody else writes.
#[test]
fn rings_with_odd_things_in_them() {
    let [ada, bob] = ["Ada", "Bob"].map(|name| {
        let email = format!("{name}@example.org");
        let key = SecretKey::generate(Some(name), &email, None, NOW).unwrap();
        key.public().to_bytes()
    });
    let found = |parts: &[&[u8]]| {
        let found = import(&parts.concat(), None).unwrap().pgp;
        (found.public.len(), found.skipped)
    };
    // Version 5, in which GnuPG writes its Ed448 keys.
    let odd = b"\xc6\x0a\x05\0\0\0\0\x16\0\0\0\0\xcd\x03Eve";
    assert_eq!(found(&[&ada, &bob]), (2, 0));
    assert_eq!(found(&[&ada, odd, &bob]), (2, 1));
    assert_eq!(found(&[odd, &ada, odd, &bob, odd]), (2, 3));
    assert_eq!(import(odd, None).unwrap_err().kind, ErrorKind::Invalid);
    // Up to version 2.0 every packet has a note about trust behind it.
    let noted = |key: &[u8]| packets(key).join(&b"\xb0\x02\x06\0"[..]);
    let (ada, bob) = (noted(&ada), noted(&bob));
    assert_eq!(found(&[&ada, b"\xb0\x01\0", &bob, b"\xb0\x01\0"]), (2, 0));
    // The end is missing.
    assert_eq!(found(&[&ada, &bob[..bob.len() - 1]]), (1, 1));
}

/// A backup holds every version of a private key, because each can have something that the others lack.
#[test]
fn every_version_of_a_private_key() {
    let password = SecretString::from("secret");
    let old = SecretKey::generate(Some("Me"), "me@example.org", Some(NOW + DAY), NOW - DAY);
    let old = old.unwrap();
    let new = old.set_expiry(Some(NOW + 1000 * DAY), NOW).unwrap();
    let read = |keys: [&SecretKey; 2]| {
        let file = keys.map(|k| k.to_armored(&password).unwrap()).concat();
        import(file.as_bytes(), Some(&password)).unwrap().pgp.secret
    };
    for keys in [[&new, &old], [&old, &new]] {
        let found = read(keys);
        assert_eq!(found.len(), 2);
        let later = NOW + 2 * DAY;
        assert!(found.iter().any(|k| k.signing_problem(later).is_none()));
    }
    assert_eq!(read([&new, &new]).len(), 1);
}
