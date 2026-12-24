//! Autocrypt and Web Key Directory.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use pgp::composed::{Deserializable as _, SignedPublicKey};
use pgp::packet::{Signature, UserId};
use pgp::ser::Serialize as _;
use pgp::types::{Mpi, PacketHeaderVersion, SignatureBytes, SignedUser};
use pr_crypto::autocrypt::{Change, Header, Peer, Recommendation, effective_date};
use pr_crypto::pgp::{RevocationReason, SecretKey};
use pr_crypto::wkd;
use pr_types::api::{KeySource, KeyTrust};
use std::process::Command;

fn key(name: &str) -> SecretKey {
    SecretKey::generate(
        Some(name),
        &format!("{}@example.org", name.to_lowercase()),
        None,
        NOW,
    )
    .unwrap()
}

#[test]
fn header_round_trip() {
    let ada = key("Ada");
    let value = Header::new("ada@example.org", &ada, true, NOW)
        .unwrap()
        .to_value();
    assert!(value.starts_with("addr=ada@example.org; prefer-encrypt=mutual; keydata=\r\n "));
    assert!(
        value.split("\r\n").all(|l| l.len() <= 77) && value.len() < 1000,
        "{}",
        value.len()
    );
    for value in [
        value.clone(),
        value.replace("\r\n", ""),
        value.replace("\r\n ", " \r\n\t"),
    ] {
        let header = Header::parse(&value, "Ada@Example.org", NOW).unwrap();
        assert_eq!(
            (header.email.as_str(), header.prefer_encrypt),
            ("ada@example.org", true)
        );
        assert_eq!(header.key.fingerprint(), ada.fingerprint());
        assert_eq!(header.key.encryption_problem(NOW), None);
    }
    let gossip = Header::gossip("ada@example.org", ada.public(), NOW)
        .unwrap()
        .to_value();
    assert!(!gossip.contains("prefer-encrypt"));
    assert!(
        !Header::parse(&gossip, "ada@example.org", NOW)
            .unwrap()
            .prefer_encrypt
    );
    // Useless keys are not announced.
    let revoked = ada.revoke(RevocationReason::Retired, NOW).unwrap();
    assert!(Header::new("ada@example.org", &revoked, true, NOW).is_err());
    assert!(Header::new("other@example.org", &ada, true, NOW).is_err());
}

#[test]
fn header_rules() {
    let ada = key("Ada");
    let good = Header::new("ada@example.org", &ada, false, NOW)
        .unwrap()
        .to_value();
    let data = good.split_once("keydata=").unwrap().1;
    let parse = |value: String| Header::parse(&value, "ada@example.org", NOW);
    assert!(parse(format!("addr=ada@example.org; keydata={data}")).is_some());
    assert!(
        parse(format!(
            " ADDR = ada@example.org ;Prefer-Encrypt=Mutual;KeyData={data};"
        ))
        .unwrap()
        .prefer_encrypt
    );
    // Other values of the preference mean no preference.
    assert!(
        !parse(format!(
            "addr=ada@example.org; prefer-encrypt=yes; keydata={data}"
        ))
        .unwrap()
        .prefer_encrypt
    );
    // Unknown attributes count unless they start with an underscore.
    assert!(parse(format!("addr=ada@example.org; _hint=1; keydata={data}")).is_some());
    for bad in [
        format!("addr=ada@example.org; hint=1; keydata={data}"),
        format!("addr=eve@example.org; keydata={data}"),
        format!("keydata={data}"),
        format!("addr=ada@example.org; keydata={data}; later=1"),
        format!("addr=ada@example.org; junk; keydata={data}"),
        "addr=ada@example.org".into(),
        "addr=ada@example.org; keydata=".into(),
        "addr=ada@example.org; keydata=AAAA".into(),
        "addr=ada@example.org; keydata=*".into(),
        format!("addr=ada@example.org; keydata={data}{data}"),
        format!("addr=ada@example.org; keydata={}", "A".repeat(100_000)),
        String::new(),
    ] {
        assert!(parse(bad.clone()).is_none(), "{:.80}", bad);
    }
}

/// A key says whatever its owner wrote into it, and the header only that they use it for one address.
#[test]
fn a_header_is_about_one_address() {
    let Some(gpg) = Gpg::new() else { return };
    let id = gpg.generate("Eve <eve@example.org>", CURVE25519);
    gpg.run(&["--quick-add-uid", &id, "Ada <ada@example.org>"], b"");
    let key = gpg.run(&["--export", &id], b"");
    let value = |email: &str, key: &[u8]| format!("addr={email}; keydata={}", STANDARD.encode(key));
    for email in ["eve@example.org", "ada@example.org"] {
        let header = Header::parse(&value(email, &key), email, NOW).unwrap();
        let shown = header
            .key
            .describe(KeyTrust::Unverified, KeySource::Autocrypt, NOW);
        assert_eq!(shown.emails, [email]);
        assert_eq!(header.key.encryption_problem(NOW), None);
    }
    let mallory = "mallory@example.org";
    assert!(Header::parse(&value(mallory, &key), mallory, NOW).is_none());
}

#[test]
fn headers_of_other_programs() {
    // From a message by another implementation of Autocrypt; base64 is broken differently.
    let value = include_str!("fixtures/autocrypt-other.txt");
    let header = Header::parse(value.trim(), "alice@autocrypt.example", NOW).unwrap();
    assert!(header.prefer_encrypt);
    assert_eq!(
        header.key.fingerprint(),
        "EB85BB5FA33A75E15E944E63F231550C4F47E38E"
    );
    assert!(header.key.has_email("alice@autocrypt.example", NOW));
}

#[test]
fn what_is_remembered() {
    let (first, second) = (key("Ada"), key("Ada"));
    let header = |k: &SecretKey, prefer| Header::new("ada@example.org", k, prefer, NOW).unwrap();
    let mut peer = Peer::default();
    assert_eq!(peer.update(None, 100), Change::Dates);
    assert_eq!(peer.update(Some(&header(&first, true)), 200), Change::Key);
    assert_eq!(
        (peer.last_seen, peer.key_seen, peer.prefer_encrypt),
        (Some(200), Some(200), true)
    );
    // Mail does not arrive in order. Old messages change nothing.
    assert_eq!(
        peer.update(Some(&header(&second, false)), 150),
        Change::Nothing
    );
    assert_eq!(peer.key, Some(first.fingerprint()));
    // Without a header only the date moves, and never back.
    assert_eq!(peer.update(None, 300), Change::Dates);
    assert_eq!(peer.update(Some(&header(&first, true)), 250), Change::Key);
    assert_eq!((peer.last_seen, peer.key_seen), (Some(300), Some(250)));
    assert_eq!(
        peer.update(Some(&header(&second, false)), 400),
        Change::OtherKey
    );
    assert_eq!(
        (peer.key.clone(), peer.prefer_encrypt),
        (Some(second.fingerprint()), false)
    );

    assert_eq!(peer.update_gossip(&header(&first, true), 50), Change::Key);
    assert_eq!(
        peer.update_gossip(&header(&second, true), 40),
        Change::Nothing
    );
    assert_eq!(peer.gossip_key, Some(first.fingerprint()));
    assert_eq!(peer.key, Some(second.fingerprint()));

    // It is stored as JSON, and old versions stay readable.
    let stored: Peer = serde_json::from_str(&serde_json::to_string(&peer).unwrap()).unwrap();
    assert_eq!(stored, peer);
    assert_eq!(serde_json::from_str::<Peer>("{}").unwrap(), Peer::default());

    assert_eq!(effective_date(Some(5), 10), 5);
    assert_eq!(effective_date(Some(15), 10), 10);
    assert_eq!(effective_date(None, 10), 10);
}

#[test]
fn recommendations() {
    use Recommendation::*;
    let peer = Peer {
        last_seen: Some(100),
        key_seen: Some(100),
        key: Some("K".into()),
        prefer_encrypt: true,
        ..Default::default()
    };
    assert_eq!(peer.recommend(Some("K"), true, false), Encrypt);
    assert_eq!(peer.recommend(Some("K"), false, false), Available);
    assert_eq!(peer.recommend(Some("K"), false, true), Encrypt);
    assert_eq!(peer.recommend(None, true, true), Disable);
    // They announce another key than the one in use, so they may not be able to read it.
    assert_eq!(peer.recommend(Some("L"), true, false), Discourage);
    assert_eq!(peer.recommend(Some("L"), true, true), Encrypt);
    // 35 days without the header.
    let quiet = Peer {
        last_seen: Some(100 + 35 * DAY),
        ..peer.clone()
    };
    assert_eq!(quiet.recommend(Some("K"), true, false), Encrypt);
    let gone = Peer {
        last_seen: Some(101 + 35 * DAY),
        ..peer
    };
    assert_eq!(gone.recommend(Some("K"), true, false), Discourage);
    assert_eq!(gone.recommend(Some("K"), true, true), Encrypt);
    // Known from others only, or from elsewhere altogether.
    let hearsay = Peer {
        gossip_key: Some("G".into()),
        ..Default::default()
    };
    assert_eq!(hearsay.recommend(Some("G"), true, false), Discourage);
    assert_eq!(Peer::default().recommend(Some("I"), true, false), Available);

    assert_eq!(Recommendation::for_all([Encrypt, Encrypt]), Encrypt);
    assert_eq!(Recommendation::for_all([Encrypt, Available]), Available);
    assert_eq!(
        Recommendation::for_all([Encrypt, Discourage, Available]),
        Discourage
    );
    assert_eq!(
        Recommendation::for_all([Encrypt, Disable, Discourage]),
        Disable
    );
    assert_eq!(Recommendation::for_all([]), Disable);
}

#[test]
fn wkd_locations() {
    // The example of the specification.
    let at = wkd::locations("Joe.Doe@Example.ORG").unwrap();
    assert_eq!(
        at.advanced,
        "https://openpgpkey.example.org/.well-known/openpgpkey/example.org/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe.Doe"
    );
    assert_eq!(
        at.direct,
        "https://example.org/.well-known/openpgpkey/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe.Doe"
    );
    // Printed by gpg-wks-client 2.4.4.
    for (email, hash) in [
        (
            "A.Very+Long_Name-With.Everything@sub.example.org",
            "zawyfoa3ajh7hjm311efofpmrzpqziro",
        ),
        ("x@example.org", "n85k5dsffewajk7k9i6dswmfyphfaed1"),
    ] {
        assert!(
            wkd::locations(email)
                .unwrap()
                .direct
                .contains(&format!("/hu/{hash}?l=")),
            "{email}"
        );
    }
    let odd = wkd::locations("a+b&c=d/../e@b\u{fc}cher.example").unwrap();
    assert!(
        odd.direct
            .starts_with("https://xn--bcher-kva.example/.well-known/openpgpkey/hu/")
    );
    assert!(
        odd.direct.ends_with("?l=a%2Bb%26c%3Dd%2F..%2Fe"),
        "{}",
        odd.direct
    );
    for bad in [
        "",
        "x",
        "x@localhost",
        "x@127.0.0.1",
        "x@[127.0.0.1]",
        "x@a.example/path",
        "x@a.example:80",
        "x@a_b.example#",
        "x@ex ample.org",
        "x@y@.org",
    ] {
        assert!(
            wkd::locations(bad).is_err(),
            "{bad}: {:?}",
            wkd::locations(bad)
        );
    }
}

#[test]
fn wkd_locations_agree_with_gnupg() {
    let tool = [
        "gpg-wks-client",
        "/usr/lib/gnupg/gpg-wks-client",
        "/usr/libexec/gpg-wks-client",
    ];
    let Some(tool) = tool
        .into_iter()
        .find(|t| Command::new(t).arg("--version").output().is_ok())
    else {
        eprintln!("skipped: gpg-wks-client is not installed");
        return;
    };
    for email in [
        "joe.doe@example.org",
        "A.Very+Long_Name-With.Everything@sub.example.org",
        "x@example.org",
        "J\u{fc}rgen@example.org",
    ] {
        let out = Command::new(tool)
            .args(["--print-wkd-hash", email])
            .output()
            .unwrap();
        let hash = text(&out.stdout);
        let hash = hash.split_whitespace().next().unwrap_or_default();
        assert!(
            !hash.is_empty()
                && wkd::locations(email)
                    .unwrap()
                    .direct
                    .contains(&format!("/hu/{hash}?l=")),
            "{email} {hash}"
        );
    }
}

#[test]
fn wkd_answers() {
    let ada = key("Ada");
    let old = key("Ada").revoke(RevocationReason::Replaced, NOW).unwrap();
    let both = [old.public().to_bytes(), ada.public().to_bytes()].concat();
    let found = wkd::accept(&both, "ada@example.org", NOW).unwrap();
    assert_eq!(found.len(), 2);
    assert!(
        found[0].encryption_problem(NOW).is_some() && found[1].encryption_problem(NOW).is_none()
    );
    assert_eq!(
        wkd::accept(
            ada.public().to_armored().unwrap().as_bytes(),
            "Ada@example.org",
            NOW
        )
        .unwrap()
        .len(),
        1
    );
    let error = wkd::accept(&ada.public().to_bytes(), "bob@example.org", NOW).unwrap_err();
    assert_eq!(
        error.message,
        "The mail provider returned a key that does not belong to this address."
    );
    for bad in [&b"<html>Not found</html>"[..], b"", b"\x99\x01"] {
        assert!(wkd::accept(bad, "ada@example.org", NOW).is_err());
    }

    // Names at other domains are dropped.
    let Some(gpg) = Gpg::new() else { return };
    let id = gpg.generate("Bob <bob@example.org>", CURVE25519);
    gpg.run(&["--quick-add-uid", &id, "Boss <boss@example.com>"], b"");
    let found = wkd::accept(&gpg.run(&["--export", &id], b""), "bob@example.org", NOW).unwrap();
    assert!(
        found[0].has_email("bob@example.org", NOW) && !found[0].has_email("boss@example.com", NOW)
    );
}

/// Each signature has to be checked, and there is room for thousands. Nobody asked for these keys.
#[test]
fn keys_full_of_signatures() {
    let ada = SignedPublicKey::from_bytes(&key("Ada").public().to_bytes()[..]).unwrap();
    // Apart from the first, none of them is genuine, and no two are the same.
    let with = |users: usize, signatures: usize| {
        let mut key = ada.clone();
        let genuine = key.details.users.remove(0);
        let forged = |n: usize| {
            let genuine = &genuine.signatures[0];
            let hash = genuine.signed_hash_value().unwrap();
            let n = u32::try_from(n + 1).unwrap().to_be_bytes();
            let forged = match genuine.signature().unwrap() {
                SignatureBytes::Native(value) => {
                    SignatureBytes::Native([&n[..], &value[n.len()..]].concat().into())
                }
                SignatureBytes::Mpis(values) => {
                    let mut values = values.clone();
                    values[0] = Mpi::from_slice(&[&[1][..], &n, &[1; 27]].concat());
                    SignatureBytes::Mpis(values)
                }
            };
            Signature::from_config(genuine.config().unwrap().clone(), hash, forged).unwrap()
        };
        key.details.users = (0..users)
            .map(|user| {
                let count = signatures - usize::from(user == 0);
                let forged = (0..count).map(|n| forged(user * signatures + n));
                if user == 0 {
                    let mut first = genuine.clone();
                    first.signatures.extend(forged);
                    return first;
                }
                let id = UserId::from_str(PacketHeaderVersion::New, format!("Ada {user}")).unwrap();
                SignedUser::new(id, forged.collect())
            })
            .collect();
        key.to_bytes().unwrap()
    };
    let ask = |answer: &[u8]| wkd::accept(answer, "ada@example.org", NOW);
    assert_eq!(ask(&with(5, 100)).unwrap().len(), 1);
    let error = ask(&with(10, 120)).unwrap_err();
    assert!(error.message.contains("more signatures"), "{error}");
    let error = ask(&vec![b' '; wkd::MAX_ANSWER + 1]).unwrap_err();
    assert!(error.message.contains("too large"), "{error}");

    let read = |key: &[u8]| {
        let value = format!("addr=ada@example.org; keydata={}", STANDARD.encode(key));
        Header::parse(&value, "ada@example.org", NOW)
    };
    assert!(read(&with(1, 100)).is_some());
    assert!(read(&with(2, 120)).is_none());
}
