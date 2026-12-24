//! Damaged and hostile input must give an error, never a panic or an endless loop.
//!
//! The changes are random but the same in each run. `PR_FUZZ_ROUNDS` sets how many are tried for
//! each sample.

mod common;

use common::*;
use pr_crypto::autocrypt::Header;
use pr_crypto::pgp::{self, Context, PublicKey, Recipients, SecretKey};
use pr_crypto::{smime, wkd};
use pr_types::api::{KeySource, KeyTrust};
use std::time::{Duration, Instant};

/// xorshift64*
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutate(data: &mut Vec<u8>, random: &mut Random) {
    for _ in 0..1 + random.below(4) {
        let at = random.below(data.len());
        let len = 1 + random.below(40);
        match random.below(8) {
            _ if data.is_empty() => data.push(random.next() as u8),
            0 => data[at] ^= 1 << random.below(8),
            1 => data[at] = random.next() as u8,
            // Values that lengths and counts are sensitive to.
            2 => {
                data[at] = [0, 1, 0x7f, 0x80, 0x84, 0xbf, 0xc0, 0xe0, 0xfe, 0xff][random.below(10)]
            }
            3 => data.truncate(at),
            4 => drop(data.drain(at..(at + len).min(data.len()))),
            5 => {
                let piece = data[at..(at + len).min(data.len())].to_vec();
                let to = random.below(data.len());
                data.splice(to..to, piece);
            }
            6 => data.insert(at, random.next() as u8),
            _ => {
                let end = (at + len).min(data.len());
                data[at..end].fill(0xff);
            }
        }
    }
}

/// Runs `check` on changed versions of each sample, and on all of its beginnings if it is short.
///
/// `check` tells whether it could make sense of the data. If it never can, nothing is tested here
/// but the first lines of a parser.
fn fuzz(name: &str, samples: &[&[u8]], check: impl Fn(&[u8]) -> bool) {
    let rounds = std::env::var("PR_FUZZ_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(300);
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let timed = |data: &[u8]| {
        let start = Instant::now();
        let sense = check(data);
        let took = start.elapsed();
        assert!(
            took < Duration::from_secs(10),
            "took {took:?} for {}",
            data.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        sense
    };
    for (n, sample) in samples.iter().enumerate() {
        assert!(timed(sample), "{name} {n}: the original is not readable");
        for end in 0..sample.len().min(400) {
            timed(&sample[..end]);
        }
        let mut readable = 0;
        for _ in 0..rounds {
            let mut data = sample.to_vec();
            mutate(&mut data, &mut random);
            readable += usize::from(timed(&data));
        }
        println!("{name} {n}: {readable} of {rounds} still readable");
    }
}

fn dearmor(text: &str) -> Vec<u8> {
    use std::io::Read as _;
    let mut out = Vec::new();
    ::pgp::armor::Dearmor::new(text.as_bytes())
        .read_to_end(&mut out)
        .unwrap();
    out
}

fn ada() -> SecretKey {
    SecretKey::generate(Some("Ada"), "ada@example.org", None, NOW - DAY).unwrap()
}

#[test]
fn openpgp_messages() {
    let ada = ada();
    let to = Recipients {
        own: ada.public(),
        others: &[],
    };
    let encrypted = pgp::encrypt(b"Hello, world. Hello, world.", &to, Some(&ada), NOW).unwrap();
    // Changes in the encrypted data are all caught by the same check. What the parser does with
    // the content is only seen if it is not encrypted.
    use ::pgp::composed::{Deserializable as _, MessageBuilder, SignedSecretKey};
    let raw = SignedSecretKey::from_bytes(&ada.to_bytes().unwrap()[..]).unwrap();
    let mut signed = MessageBuilder::from_bytes("name", &b"Hello, world. Hello, world."[..]);
    signed.compression(::pgp::types::CompressionAlgorithm::ZIP);
    signed.sign(
        &raw.primary_key,
        ::pgp::types::Password::empty(),
        ::pgp::crypto::hash::HashAlgorithm::Sha256,
    );
    let signed = signed.to_vec(&mut rand::rng()).unwrap();
    let inline = pgp::sign_inline("- Hello\nworld", &ada, NOW).unwrap();
    let detached = pgp::sign_detached(b"x", &ada, NOW).unwrap().armored;

    let own = [ada];
    let context = Context {
        secret: &own,
        public: &|_| vec![],
        from: Some("ada@example.org"),
        now: NOW,
    };
    fuzz(
        "message",
        &[&dearmor(&encrypted), encrypted.as_bytes(), &signed],
        |data| pgp::decrypt(data, &context).is_ok(),
    );
    fuzz(
        "inline",
        &[encrypted.as_bytes(), inline.as_bytes()],
        |data| pgp::read_inline(data, &context).is_some(),
    );
    fuzz(
        "signature",
        &[&dearmor(&detached), detached.as_bytes()],
        |data| {
            pgp::verify_detached(b"x", data, &context)
                .security
                .fingerprint
                .is_some()
        },
    );
}

#[test]
fn openpgp_keys() {
    let ada = ada();
    let rsa = include_bytes!("fixtures/rsa-2014.sec.asc");
    let use_all = |keys: &[PublicKey]| {
        for key in keys {
            key.describe(KeyTrust::Unverified, KeySource::Message, NOW);
            key.encryption_problem(NOW);
            let _ = key.minimal("ada@example.org", NOW);
            let _ = key.merge(key);
            assert!(PublicKey::from_bytes(&key.to_bytes()).is_ok());
        }
    };
    fuzz(
        "public key",
        &[
            &ada.public().to_bytes(),
            ada.public().to_armored().unwrap().as_bytes(),
        ],
        |data| {
            let found = pgp::import(data, None)
                .map(|f| f.public)
                .unwrap_or_default();
            use_all(&found);
            let _ = wkd::accept(data, "ada@example.org", NOW);
            !found.is_empty()
        },
    );
    fuzz("private key", &[&ada.to_bytes().unwrap(), rsa], |data| {
        let found = pgp::import(data, None)
            .map(|f| f.secret)
            .unwrap_or_default();
        for key in &found {
            key.describe(NOW);
            let _ = pgp::sign_detached(b"x", key, NOW);
        }
        !found.is_empty()
    });
    let header = Header::new("ada@example.org", &ada, true, NOW)
        .unwrap()
        .to_value();
    fuzz("header", &[header.as_bytes()], |data| {
        Header::parse(&String::from_utf8_lossy(data), "ada@example.org", NOW).is_some()
    });
}

const SMIME: &[u8] = include_bytes!("fixtures/smime.pem");

fn roots() -> smime::Roots {
    use rustls_pki_types::{CertificateDer, pem::PemObject as _};
    smime::Roots::new([
        CertificateDer::from_pem_slice(include_bytes!("fixtures/smime-root.pem")).unwrap(),
    ])
}

#[test]
fn smime_messages() {
    let own = smime::import(SMIME, None).unwrap().own;
    let (ada, bob) = (&own[0], &own[1]);
    let roots = roots();
    let context = smime::Context {
        own: &own,
        known: &[],
        roots: &roots,
        from: Some("ada@example.org"),
        now: NOW,
    };
    let text = b"Content-Type: text/plain\r\n\r\nHello, world.\r\n";
    let encrypt = |others: &[&smime::Certificate]| {
        smime::encrypt(
            text,
            &smime::Recipients {
                own: bob.certificate(),
                others,
            },
            NOW,
        )
        .unwrap()
        .der
    };
    let (newer, older) = (encrypt(&[]), encrypt(&[ada.certificate()]));
    assert_ne!(newer.len(), older.len());
    let opaque = smime::sign_opaque(text, ada, NOW).unwrap();
    let samples: [&[u8]; 5] = [
        &newer,
        &older,
        &opaque,
        include_bytes!("fixtures/smime-signed.ber"),
        include_bytes!("fixtures/smime-encrypted.ber"),
    ];
    fuzz("S/MIME message", &samples, |data| {
        smime::open(data, &context).is_ok()
    });
    let detached = smime::sign_detached(text, ada, NOW).unwrap().der;
    fuzz("S/MIME signature", &[&detached], |data| {
        smime::verify_detached(text, data, &context)
            .verdict
            .security
            .fingerprint
            .is_some()
    });
}

#[test]
fn smime_files() {
    let own = smime::import(SMIME, None).unwrap().own;
    let roots = roots();
    let password = "secret".into();
    let file = include_bytes!("fixtures/smime-old.p12");
    let start = SMIME.windows(10).position(|w| w == b"-----BEGIN").unwrap();
    fuzz("PKCS #12", &[file, &SMIME[start..]], |data| {
        let Ok(found) = smime::import(data, Some(&password)) else {
            return false;
        };
        for own in &found.own {
            own.describe();
            assert!(smime::OwnCertificate::from_bytes(&own.to_bytes().unwrap()).is_ok());
        }
        !found.own.is_empty()
    });
    fuzz("own certificate", &[&own[1].to_bytes().unwrap()], |data| {
        smime::OwnCertificate::from_bytes(data).is_ok()
    });
    fuzz(
        "certificate",
        &[
            &own[0].certificate().to_bytes(),
            &own[1].certificate().to_bytes(),
        ],
        |data| {
            let Ok(cert) = smime::Certificate::from_bytes(data) else {
                return false;
            };
            cert.describe(KeyTrust::Unverified, KeySource::Message);
            let _ = cert.check(&roots, NOW);
            let _ = cert.encryption_problem(NOW);
            let _ = smime::encrypt(
                b"x",
                &smime::Recipients {
                    own: &cert,
                    others: &[],
                },
                NOW,
            );
            assert_eq!(
                smime::Certificate::from_bytes(&cert.to_bytes()).unwrap(),
                cert
            );
            true
        },
    );
}
