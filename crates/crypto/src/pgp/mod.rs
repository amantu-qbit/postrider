//! OpenPGP for mail: keys, PGP/MIME (RFC 3156) and inline PGP.
//!
//! Built on rPGP for packets and algorithms. What rPGP leaves to its users is here: which
//! signatures, keys and algorithms count, limits on hostile input, and what to tell people.

mod armor;
mod decrypt;
mod ecdsa;
mod encrypt;
mod inline;
mod key;
mod packets;
mod policy;
mod sign;

pub use decrypt::{Decrypted, decrypt, decrypt_to};
pub use encrypt::{Recipients, encrypt, encrypt_to};
pub use inline::{Inline, Segment, read_inline, sign_inline};
pub(crate) use key::import_within;
pub use key::{Import, PublicKey, RevocationReason, SecretKey, import};
pub(crate) use sign::crlf;
pub use sign::{Detached, sign_detached, verify_detached};

use pr_types::Timestamp;
use pr_types::api::KeyTrust;

/// What is needed to read a message.
pub struct Context<'a> {
    /// All private keys of the user. Signatures made by them count as trusted.
    pub secret: &'a [SecretKey],
    /// Finds the public keys that have the given key id, as listed by [`PublicKey::key_ids`], and
    /// how far the user trusts each.
    pub public: &'a dyn Fn(&str) -> Vec<(PublicKey, KeyTrust)>,
    /// Address of the sender. A genuine signature by the key of someone else is a mismatch. `None`
    /// only where there is no sender, such as for files.
    pub from: Option<&'a str>,
    /// The present. Keys and signatures have dates that are compared with it.
    pub now: Timestamp,
}
