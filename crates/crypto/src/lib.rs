//! OpenPGP, S/MIME and the vault that protects local data.
//!
//! Pure functions over bytes: no network, files or database.

pub mod autocrypt;
mod choice;
pub mod pgp;
pub mod smime;
mod text;
pub mod vault;
pub mod wkd;

pub use choice::{Candidate, Choice, choose};

use pr_types::api::{CryptoScheme, Security, SignatureState};
use pr_types::{Error, Result, Timestamp};
use secrecy::SecretString;

/// Clocks disagree. A signature this far in the future is still taken at face value.
pub(crate) const CLOCK_SKEW: i64 = 24 * 3600;

/// SHA-1 signatures over messages count up to 2019-01-19, the date Thunderbird uses.
pub(crate) const SHA1_MESSAGES_UNTIL: i64 = 1_547_856_000;

/// For signatures with an algorithm that is not implemented. They are not called wrong, because people would
/// learn to ignore the warning about real forgeries.
pub(crate) const UNCHECKABLE: &str =
    "The signature was made with a method that Postrider does not know, so it cannot be checked.";

/// What checking a message showed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verdict {
    /// For the user interface. `encrypted` and `decrypted` say how the message arrived, `signature`
    /// what is known about the author.
    pub security: Security,
    /// When the message was signed, as the signer claims. Worth showing if it is far from the date
    /// of the message: someone may have sent an old message again.
    pub signed_at: Option<Timestamp>,
}

impl Verdict {
    pub(crate) fn invalid(scheme: CryptoScheme, problem: &str) -> Self {
        Self::bad(scheme, SignatureState::Invalid, problem)
    }

    /// For a signature that cannot be checked here.
    pub(crate) fn unknown(scheme: CryptoScheme, problem: &str) -> Self {
        Self::bad(scheme, SignatureState::UnknownKey, problem)
    }

    fn bad(scheme: CryptoScheme, signature: SignatureState, problem: &str) -> Self {
        let security = Security {
            scheme: Some(scheme),
            signature,
            problem: Some(problem.into()),
            ..Default::default()
        };
        Self {
            security,
            signed_at: None,
        }
    }

    /// How much a signature is worth. With several, one good one is enough: the others may be by
    /// people we do not know.
    pub(crate) fn rank(&self) -> u8 {
        match self.security.signature {
            SignatureState::Trusted => 4,
            SignatureState::Valid => 3,
            SignatureState::Mismatch => 2,
            SignatureState::Invalid => 1,
            SignatureState::UnknownKey | SignatureState::None => 0,
        }
    }

    /// For a message that is encrypted but could not be decrypted.
    pub fn unreadable(scheme: CryptoScheme, error: &Error) -> Self {
        let security = Security {
            scheme: Some(scheme),
            encrypted: true,
            problem: Some(error.message.clone()),
            ..Default::default()
        };
        Self {
            security,
            signed_at: None,
        }
    }

    /// For a signature that covers only a part of what is shown.
    pub fn for_a_part(self) -> Self {
        self.lowered(
            "Only a part of this message is protected. Anyone could have added or changed the rest.",
        )
    }

    /// Makes a good signature a [`Mismatch`](SignatureState::Mismatch) because of `problem`.
    pub(crate) fn lowered(mut self, problem: &str) -> Self {
        let security = &mut self.security;
        if matches!(
            security.signature,
            SignatureState::Trusted | SignatureState::Valid
        ) {
            security.signature = SignatureState::Mismatch;
        }
        security.problem.get_or_insert_with(|| problem.into());
        self
    }

    /// Adds what was found out about the content of an encrypted message, which is often signed on
    /// its own. Only for a signature that is the outermost layer of this content.
    pub fn with_content(mut self, content: Self) -> Self {
        if self.security.signature == SignatureState::None {
            self.security.signature = content.security.signature;
            self.security.signer = content.security.signer;
            self.security.fingerprint = content.security.fingerprint;
            self.security.problem = content.security.problem.or(self.security.problem);
            self.signed_at = content.signed_at;
        }
        self
    }
}

/// Stands for the content of a message where a value is printed. It must not end up in a log.
pub(crate) struct Hidden<'a>(pub &'a [u8]);

impl std::fmt::Debug for Hidden<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// What a file or a pasted text contained.
#[derive(Debug, Default)]
pub struct Import {
    /// OpenPGP keys.
    pub pgp: pgp::Import,
    /// Certificates.
    pub smime: smime::Import,
}

/// Reads keys and certificates of whatever kind: OpenPGP keys (armored or binary), certificates
/// (PEM, DER, PKCS #7) and PKCS #12 files.
///
/// A missing or wrong password is an [`ErrorKind::Auth`](pr_types::ErrorKind::Auth) error.
pub fn import(data: &[u8], password: Option<&SecretString>) -> Result<Import> {
    let has = |mark: &[u8]| data.windows(mark.len()).any(|w| w == mark);
    let armored = has(b"-----BEGIN PGP ");
    let pem = [
        &b"CERTIFICATE-----"[..],
        b"PRIVATE KEY-----",
        b"-----BEGIN PKCS",
        b"-----BEGIN CMS",
    ]
    .into_iter()
    .any(has);
    // Binary OpenPGP data starts with a byte above 127, and a certificate with that of a sequence. A text that has
    // keys further down can do the same.
    let binary = data.first().copied().filter(|_| !armored && !pem);
    let (key, certificate) = (binary.is_some_and(|b| b & 0x80 != 0), binary == Some(0x30));
    let mut found = Import::default();
    if !(armored || pem || key || certificate) {
        return Err(Error::invalid("This is neither a key nor a certificate."));
    }
    if armored || key {
        found.pgp = pgp::import(data, password)?;
    }
    if pem || certificate {
        found.smime = smime::import(data, password)?;
    }
    Ok(found)
}
