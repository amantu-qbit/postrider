//! The client side of SCRAM (RFC 5802, RFC 7677).

use super::BASE64;
use aws_lc_rs::{digest, hmac, pbkdf2, rand};
use base64::Engine as _;
use icu_normalizer::ComposingNormalizerBorrowed;
use pr_types::{Error, Result};
use std::{borrow::Cow, num::NonZeroU32};
use zeroize::Zeroizing;

/// The least the standards allow. With fewer rounds, whoever obtains the messages could try out
/// passwords quickly.
const MIN_ITERATIONS: u32 = 4096;
/// Servers use thousands, rarely a few hundred thousand. The work happens here, so a hostile
/// server must not be able to ask for any amount. This many took 0.17 s on a CPU with 2.3 GHz.
const MAX_ITERATIONS: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hash {
    Sha1,
    Sha256,
}

impl Hash {
    fn hmac(self) -> hmac::Algorithm {
        match self {
            Self::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hmac::HMAC_SHA256,
        }
    }

    fn digest(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => &digest::SHA256,
        }
    }

    fn pbkdf2(self) -> pbkdf2::Algorithm {
        match self {
            Self::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
            Self::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChannelBinding {
    /// This connection has none.
    Unavailable,
    /// This connection has one, but the server did not offer to use it.
    NotOffered,
    /// Part of the exchange, as `tls-exporter`.
    Used([u8; 32]),
}

impl ChannelBinding {
    fn header(self) -> &'static str {
        match self {
            Self::Unavailable => "n,,",
            Self::NotOffered => "y,,",
            Self::Used(_) => "p=tls-exporter,,",
        }
    }
}

pub(super) struct Scram {
    hash: Hash,
    binding: ChannelBinding,
    nonce: String,
    /// The first message without the header, which is part of what gets signed.
    first: String,
    step: Step,
}

enum Step {
    Start,
    WaitingForSalt,
    WaitingForProof(hmac::Tag),
    Verified,
}

impl Scram {
    pub(super) fn new(hash: Hash, username: &str, binding: ChannelBinding, nonce: String) -> Self {
        let first = format!("n={},r={nonce}", escape(&prepare(username)));
        Self {
            hash,
            binding,
            nonce,
            first,
            step: Step::Start,
        }
    }

    pub(super) fn started(&self) -> bool {
        !matches!(self.step, Step::Start)
    }

    pub(super) fn verified(&self) -> bool {
        matches!(self.step, Step::Verified)
    }

    pub(super) fn respond(
        &mut self,
        challenge: &[u8],
        password: &str,
    ) -> Result<Zeroizing<Vec<u8>>> {
        match &self.step {
            Step::Start => {
                self.step = Step::WaitingForSalt;
                Ok(Zeroizing::new(
                    format!("{}{}", self.binding.header(), self.first).into_bytes(),
                ))
            }
            Step::WaitingForSalt => {
                let (answer, expected) = self.prove(challenge, password)?;
                self.step = Step::WaitingForProof(expected);
                Ok(Zeroizing::new(answer.into_bytes()))
            }
            Step::WaitingForProof(expected) => {
                let message = std::str::from_utf8(challenge).map_err(|_| malformed())?;
                if let Some(error) = message.strip_prefix("e=") {
                    return Err(refusal(error));
                }
                let first = message.split(',').next().unwrap_or_default();
                let proof = first
                    .strip_prefix("v=")
                    .and_then(|v| BASE64.decode(v).ok())
                    .ok_or_else(malformed)?;
                aws_lc_rs::constant_time::verify_slices_are_equal(&proof, expected.as_ref())
                    .map_err(|_| impostor())?;
                self.step = Step::Verified;
                Ok(Zeroizing::default())
            }
            Step::Verified => Err(malformed()),
        }
    }

    /// The answer to the server's first message, and the signature its last one has to contain.
    fn prove(&self, challenge: &[u8], password: &str) -> Result<(String, hmac::Tag)> {
        let challenge = std::str::from_utf8(challenge).map_err(|_| malformed())?;
        if let Some(error) = challenge.strip_prefix("e=") {
            return Err(refusal(error));
        }
        let mut fields = challenge.split(',');
        let mut field = |name: &str| {
            fields
                .next()
                .and_then(|f| f.strip_prefix(name))
                .ok_or_else(malformed)
        };
        // A message starting with `m=` demands an extension. None is known, and it fails here.
        let nonce = field("r=")?;
        let salt = BASE64.decode(field("s=")?).map_err(|_| malformed())?;
        let iterations: u32 = field("i=")?.parse().map_err(|_| malformed())?;

        // Without its own part, a server could replay an exchange it has overheard.
        let added = nonce.strip_prefix(&*self.nonce).unwrap_or_default();
        if added.is_empty() || !added.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(malformed());
        }
        if salt.is_empty() || iterations < MIN_ITERATIONS {
            return Err(Error::protocol(
                "The server protects the password too weakly for this sign-in method",
            ));
        }
        if iterations > MAX_ITERATIONS {
            return Err(Error::protocol(
                "The server demands an unreasonable amount of work to sign in",
            ));
        }
        let rounds = NonZeroU32::new(iterations).ok_or_else(malformed)?;

        let header = self.binding.header().as_bytes();
        let bound = match &self.binding {
            ChannelBinding::Used(value) => BASE64.encode([header, value].concat()),
            _ => BASE64.encode(header),
        };
        let unproven = format!("c={bound},r={nonce}");
        let signed = format!("{},{challenge},{unproven}", self.first);

        let mut salted = Zeroizing::new(vec![0; self.hash.digest().output_len()]);
        pbkdf2::derive(
            self.hash.pbkdf2(),
            rounds,
            &salt,
            prepare(password).as_bytes(),
            &mut salted,
        );
        let salted = hmac::Key::new(self.hash.hmac(), &salted);
        let client_key = hmac::sign(&salted, b"Client Key");
        let stored_key = digest::digest(self.hash.digest(), client_key.as_ref());
        let signature = hmac::sign(
            &hmac::Key::new(self.hash.hmac(), stored_key.as_ref()),
            signed.as_bytes(),
        );
        let proof: Vec<u8> = client_key
            .as_ref()
            .iter()
            .zip(signature.as_ref())
            .map(|(k, s)| k ^ s)
            .collect();
        let server_key = hmac::sign(&salted, b"Server Key");
        let expected = hmac::sign(
            &hmac::Key::new(self.hash.hmac(), server_key.as_ref()),
            signed.as_bytes(),
        );
        Ok((format!("{unproven},p={}", BASE64.encode(proof)), expected))
    }
}

/// 144 random bits. Base64 has no comma, which would end the field.
pub(super) fn nonce() -> Result<String> {
    let mut bytes = [0; 18];
    rand::fill(&mut bytes).map_err(|_| Error::internal("No random numbers available"))?;
    Ok(BASE64.encode(bytes))
}

/// Comma and equals sign separate the fields of a message.
pub(super) fn escape(name: &str) -> String {
    name.replace('=', "=3D").replace(',', "=2C")
}

/// The server and the standard may have different ideas of the bytes these consist of.
pub(super) fn is_ambiguous(username: &str, password: &str) -> bool {
    *prepare(username) != username || *prepare(password) != password
}

/// SASLprep (RFC 4013) as far as it changes a string: some characters are left out, all kinds of
/// spaces become one, and the rest is normalised with NFKC.
///
/// Its prohibitions are not enforced. A server that follows the standard has never accepted such
/// a password to begin with, and with one that does not it works.
fn prepare(s: &str) -> Zeroizing<String> {
    if s.is_ascii() {
        return Zeroizing::new(s.to_owned());
    }
    let mut mapped = Zeroizing::new(String::with_capacity(s.len()));
    mapped.extend(s.chars().filter_map(|c| match c {
        '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200b}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => {
            Some(' ')
        }
        '\u{ad}'
        | '\u{34f}'
        | '\u{1806}'
        | '\u{180b}'..='\u{180d}'
        | '\u{200c}'
        | '\u{200d}'
        | '\u{2060}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}' => None,
        c => Some(c),
    }));
    let normal = match ComposingNormalizerBorrowed::new_nfkc().normalize(&mapped) {
        Cow::Owned(normal) => Some(normal),
        Cow::Borrowed(_) => None,
    };
    normal.map_or(mapped, Zeroizing::new)
}

fn malformed() -> Error {
    Error::protocol("The server sent an unexpected message while signing in")
}

pub(super) fn impostor() -> Error {
    Error::protocol(
        "The server could not prove that it knows the password. It may not be the real one",
    )
}

/// The error codes of RFC 5802, section 7.
fn refusal(code: &str) -> Error {
    let code = code.split(',').next().unwrap_or_default();
    let error = match code {
        "channel-bindings-dont-match" | "server-does-support-channel-binding" => Error::protocol(
            "The server sees a different encrypted connection than this computer. Someone may be listening in",
        ),
        "channel-binding-not-supported" | "unsupported-channel-binding-type" => {
            Error::unsupported("The server does not support the kind of sign-in it offered")
        }
        "other-error" | "no-resources" => {
            Error::network("The server had a problem while signing in")
        }
        _ => Error::auth("The server did not accept the user name or password"),
    };
    error.with_detail(code)
}
