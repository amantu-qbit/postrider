//! The vault against vectors made with libsodium and OpenSSL (through PyNaCl and cryptography),
//! plus every way a stored value can be damaged or misused.

use pr_crypto::vault::{MasterKey, SecretId, WrappedKey, purpose};
use pr_types::ErrorKind;
use secrecy::SecretString;

/// The key 00 01 02 … 1f wrapped with [`PASSPHRASE`] by libsodium.
const WRAPPED: &str = r#"{"v": 1, "kdf": "argon2id", "m": 65536, "t": 3, "p": 1, "salt": "QEFCQ0RFRkdISUpLTE1OTw==", "nonce": "gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaX", "key": "e/JnI8+008/ydX5XoXa8shW4nNs6umTcRqup6ALb9L4kmUf48WfnK6TYh5YliRub", "check": "Krno2rcovko="}"#;
const PASSPHRASE: &str = "correct horse battery stäple";

const SEALED: &str = "01808182838485868788898a8b8c8d8e8f9091929394959697a51e1c81bd2c6f801378e0b03345a6e940bdd26770ea2c";
const ID: SecretId<'static> = SecretId {
    owner: "account:17",
    name: "imap-password",
};

fn master() -> MasterKey {
    let bytes: Vec<u8> = (0..32).collect();
    MasterKey::from_bytes(&bytes).unwrap()
}

fn pass(s: &str) -> SecretString {
    SecretString::from(s)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn derived_keys_match_openssl() {
    let expected = [
        (
            purpose::DB,
            "9ecd706b3a63c1a4e1f0f28f8cfeb5e0eb7c00a3c41b4846fe21628ea5a70888",
        ),
        (
            purpose::FILES,
            "7f7b76931dee6f8dbb0d97fa7e4985998e44890137793e8878b001f2a0d0dcaa",
        ),
        (
            purpose::SECRETS,
            "26cd96d82f338f92479da3977883ce40b64462dde71141fe29e56c265898285b",
        ),
        (
            purpose::URLS,
            "924e9b26ac08db6964165f61e03a17cc5dd80901a17d0ec88759b5add550abe9",
        ),
    ];
    for (purpose, key) in expected {
        assert_eq!(hex(master().derive(purpose).expose()), key, "{purpose}");
    }
}

#[test]
fn opens_what_libsodium_wrapped() {
    let key = WrappedKey::from_text(WRAPPED)
        .unwrap()
        .unwrap(&pass(PASSPHRASE))
        .unwrap();
    assert_eq!(key.expose(), master().expose());
}

#[test]
fn opens_what_libsodium_sealed() {
    let opened = master().sealer().open(ID, &unhex(SEALED)).unwrap();
    assert_eq!(&opened[..], b"hunter2");
}

#[test]
fn passphrase_round_trip_and_change() {
    let key = MasterKey::generate();
    let first = key.wrap(&pass("one")).unwrap();
    let stored = first.to_text();
    assert!(!stored.contains("one"));

    let second = WrappedKey::from_text(&stored)
        .unwrap()
        .change_passphrase(&pass("one"), &pass("two"))
        .unwrap();
    assert_eq!(second.unwrap(&pass("two")).unwrap().expose(), key.expose());
    assert_eq!(
        second.unwrap(&pass("one")).unwrap_err().kind,
        ErrorKind::Auth
    );
    assert_eq!(
        second
            .change_passphrase(&pass("one"), &pass("three"))
            .unwrap_err()
            .kind,
        ErrorKind::Auth
    );
    // Salt and nonce are fresh, or two installations with one passphrase would share a key.
    let (a, b) = (first.to_text(), second.to_text());
    for field in ["salt", "nonce", "key"] {
        let value = |t: &str| serde_json::from_str::<serde_json::Value>(t).unwrap()[field].clone();
        assert_ne!(value(&a), value(&b), "{field}");
    }
}

#[test]
fn an_empty_passphrase_is_refused() {
    assert_eq!(
        MasterKey::generate().wrap(&pass("")).unwrap_err().kind,
        ErrorKind::Invalid
    );
}

#[test]
fn damage_is_not_reported_as_a_wrong_passphrase() {
    let mut json: serde_json::Value = serde_json::from_str(WRAPPED).unwrap();
    let good = json.clone();
    let mut try_with = |field: &str, value: serde_json::Value| {
        json = good.clone();
        json[field] = value;
        WrappedKey::from_text(&json.to_string()).unwrap_err().kind
    };
    assert_eq!(
        try_with("salt", "QUFCQ0RFRkdISUpLTE1OTw==".into()),
        ErrorKind::Storage
    );
    assert_eq!(try_with("salt", "QUFC".into()), ErrorKind::Storage);
    assert_eq!(try_with("nonce", "not base64!".into()), ErrorKind::Storage);
    assert_eq!(try_with("key", "".into()), ErrorKind::Storage);
    assert_eq!(try_with("t", 4.into()), ErrorKind::Storage);
    // Parameters that would exhaust memory or time are refused before anything is allocated.
    assert_eq!(try_with("m", 4_000_000_000u32.into()), ErrorKind::Storage);
    assert_eq!(try_with("m", 0.into()), ErrorKind::Storage);
    assert_eq!(try_with("t", 4_000_000_000u32.into()), ErrorKind::Storage);
    assert_eq!(try_with("p", 0.into()), ErrorKind::Storage);
    // A later format is not damage.
    assert_eq!(try_with("v", 2.into()), ErrorKind::Unsupported);
    assert_eq!(try_with("kdf", "argon3".into()), ErrorKind::Unsupported);

    assert_eq!(
        WrappedKey::from_text("").unwrap_err().kind,
        ErrorKind::Storage
    );
    assert_eq!(
        WrappedKey::from_text(&WRAPPED[..80]).unwrap_err().kind,
        ErrorKind::Storage
    );
}

#[test]
fn a_sealed_value_opens_only_in_its_own_place() {
    let sealer = master().sealer();
    let sealed = sealer.seal(ID, b"hunter2").unwrap();
    assert_eq!(&sealer.open(ID, &sealed).unwrap()[..], b"hunter2");
    assert_ne!(
        sealed,
        sealer.seal(ID, b"hunter2").unwrap(),
        "nonces must be fresh"
    );

    let elsewhere = [
        SecretId {
            owner: "account:18",
            ..ID
        },
        SecretId {
            name: "smtp-password",
            ..ID
        },
        SecretId {
            owner: "account:17i",
            name: "map-password",
        },
        SecretId {
            owner: ID.name,
            name: ID.owner,
        },
    ];
    for id in elsewhere {
        assert_eq!(
            sealer.open(id, &sealed).unwrap_err().kind,
            ErrorKind::Storage,
            "{id:?}"
        );
    }
    assert!(MasterKey::generate().sealer().open(ID, &sealed).is_err());
}

#[test]
fn every_changed_or_missing_byte_is_noticed() {
    let sealer = master().sealer();
    let sealed = sealer.seal(ID, b"hunter2").unwrap();
    for i in 0..sealed.len() {
        let mut bad = sealed.clone();
        bad[i] ^= 1;
        assert!(sealer.open(ID, &bad).is_err(), "byte {i}");
        assert!(sealer.open(ID, &sealed[..i]).is_err(), "length {i}");
    }
    let mut longer = sealed.clone();
    longer.push(0);
    assert!(sealer.open(ID, &longer).is_err());
}

#[test]
fn empty_and_large_secrets() {
    let sealer = master().sealer();
    assert!(
        sealer
            .open(ID, &sealer.seal(ID, b"").unwrap())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sealer
            .seal(ID, &vec![0; 16 * 1024 * 1024 + 1])
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
}

#[test]
fn debug_output_and_errors_hold_no_secrets() {
    let key = master();
    let secret = hex(key.expose());
    for text in [
        format!("{key:?}"),
        format!("{:?}", key.derive("db")),
        format!("{:?}", key.sealer()),
    ] {
        assert!(
            !text.contains(&secret) && !text.contains("26cd96") && !text.contains("[0, 1"),
            "{text}"
        );
        assert!(text.contains(".."), "{text}");
    }
    assert!(
        MasterKey::from_bytes(&[7; 31])
            .unwrap_err()
            .message
            .contains("length")
    );
}
