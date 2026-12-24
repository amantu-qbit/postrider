//! Web Key Directory: asking a mail provider for the key of one of its users.
//!
//! The provider answers over HTTPS, so the key is as trustworthy as the provider, which can read
//! unencrypted mail anyway.

use crate::pgp::{PublicKey, import_within};
use crate::text;
use pr_types::{Error, Result, Timestamp};
use sha1::{Digest as _, Sha1};
use std::fmt::Write as _;

/// Longest answer that [`accept`] reads. No more has to be downloaded.
pub const MAX_ANSWER: usize = 1 << 20;

/// Signatures checked in an answer.
const MAX_CHECKS: u64 = 1000;

/// Where to ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    /// To be tried first.
    pub advanced: String,
    /// To be tried only if the host of the first address does not exist.
    pub direct: String,
}

/// The two addresses under which a provider may publish the key for `email`.
pub fn locations(email: &str) -> Result<Locations> {
    let invalid = || Error::invalid("This is not a valid email address.");
    let (local, domain) = text::split_email(email).ok_or_else(invalid)?;
    let domain = idna::domain_to_ascii_strict(domain).map_err(|_| invalid())?;
    // An address such as `x@[127.0.0.1]` or `x@localhost` has no provider to ask.
    if !domain.contains('.') || domain.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err(invalid());
    }
    // Only ASCII letters are folded, so that all programs compute the same.
    let hash = z_base_32(&Sha1::digest(local.to_ascii_lowercase()));
    let mut query = String::with_capacity(local.len());
    for byte in local.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            query.push(byte.into());
        } else {
            let _ = write!(query, "%{byte:02X}");
        }
    }
    Ok(Locations {
        advanced: format!(
            "https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/hu/{hash}?l={query}"
        ),
        direct: format!("https://{domain}/.well-known/openpgpkey/hu/{hash}?l={query}"),
    })
}

/// Reads the answer of the provider.
///
/// Only keys that carry the address are accepted, and only with this address, so a provider cannot
/// make claims about users of others. There can be several, for example a revoked one and its
/// successor.
pub fn accept(answer: &[u8], email: &str, now: Timestamp) -> Result<Vec<PublicKey>> {
    if answer.len() > MAX_ANSWER {
        return Err(Error::invalid(
            "The mail provider returned a key that is too large.",
        ));
    }
    let found = import_within(answer, None, MAX_CHECKS)?;
    let keys: Vec<_> = found
        .public
        .iter()
        .filter_map(|key| key.only_email(email, now))
        .collect();
    if keys.is_empty() {
        return Err(Error::invalid(
            "The mail provider returned a key that does not belong to this address.",
        ));
    }
    Ok(keys)
}

/// Base 32 with an alphabet that is easy to read aloud (by Phil Zimmermann, not the RFC 4648 one).
fn z_base_32(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";
    let mut out = String::with_capacity(data.len() * 8 / 5 + 1);
    let (mut buffer, mut bits) = (0u32, 0);
    for &byte in data {
        buffer = buffer << 8 | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[(buffer >> bits & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[(buffer << (5 - bits) & 31) as usize]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_base_32_examples() {
        // From the description of the encoding, for whole bytes.
        assert_eq!(z_base_32(b""), "");
        assert_eq!(z_base_32(&[0xf0, 0xbf, 0xc7]), "6n9hq");
        assert_eq!(z_base_32(&[0xd4, 0x7a, 0x04]), "4t7ye");
    }
}
