//! Autocrypt Level 1: keys that travel along in message headers.
//!
//! Every message says which key its sender uses, so encryption needs no setup. That protects
//! against everyone who only reads along, but not against someone who changes messages on the way.
//! Keys learnt like this are therefore never verified.
//!
//! One rule differs from the specification: there, a new key replaces the old one silently. Here it
//! never replaces a key that is in use, see [`choose`](crate::choose).

pub use crate::choice::Standing;

use crate::pgp::{PublicKey, SecretKey, import_within};
use crate::text;
use base64::Engine as _;
use base64::engine::{
    DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD,
};
use pr_types::{Result, Timestamp};
use serde::{Deserialize, Serialize};

/// Longest header that is looked at. Keys have a few hundred bytes to a few kilobytes.
const MAX_HEADER: usize = 64 << 10;
/// Signatures checked per header. Usual are two, and every message can have a header.
const MAX_CHECKS: u64 = 200;

/// Some programs leave the padding out.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Someone who has sent messages without the header for this long has probably stopped using it.
const STALE: i64 = 35 * 86_400;

/// The content of an `Autocrypt` or `Autocrypt-Gossip` header.
#[derive(Debug, Clone)]
pub struct Header {
    /// The address the key is for.
    pub email: String,
    /// Reduced to what is needed to encrypt.
    pub key: PublicKey,
    /// The sender would like messages to be encrypted without being asked. Always `false` for
    /// gossip.
    pub prefer_encrypt: bool,
}

impl Header {
    /// The header to put into messages sent from `email` with the given key.
    pub fn new(email: &str, key: &SecretKey, prefer_encrypt: bool, now: Timestamp) -> Result<Self> {
        Ok(Self {
            email: email.trim().to_owned(),
            key: key.public().minimal(email, now)?,
            prefer_encrypt,
        })
    }

    /// The `Autocrypt-Gossip` header that tells the other recipients of an encrypted message about
    /// the key of one of them, so that everyone can reply to all. It belongs into the encrypted
    /// part, and must never be made for Bcc recipients.
    pub fn gossip(email: &str, key: &PublicKey, now: Timestamp) -> Result<Self> {
        Ok(Self {
            email: email.trim().to_owned(),
            key: key.minimal(email, now)?,
            prefer_encrypt: false,
        })
    }

    /// Reads the value of an `Autocrypt` header, folded or not. `None` if it does not count.
    ///
    /// `from` is the only address in the From header; for gossip, any address in To or Cc. Headers
    /// for other addresses do not count, and neither does any of them if a message has several for
    /// the right address.
    ///
    /// The key only has this address, whatever else its owner wrote into it: anybody can send a key
    /// under their own name that carries the address of somebody else. One without the address does
    /// not count.
    ///
    /// A hostile header can take some tenths of a second to refuse. A message has one at most, but
    /// any number of gossip headers: look at no more than there are recipients, up to a limit.
    pub fn parse(value: &str, from: &str, now: Timestamp) -> Option<Self> {
        if value.len() > MAX_HEADER {
            return None;
        }
        let (mut email, mut key, mut prefer_encrypt) = (None, None, false);
        for attribute in value.split(';') {
            // The key comes last. What follows belongs to a version of the format that is not ours.
            if key.is_some() {
                if attribute.trim().is_empty() {
                    continue;
                }
                return None;
            }
            let Some((name, value)) = attribute.split_once('=') else {
                if attribute.trim().is_empty() {
                    continue;
                }
                return None;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "addr" if email.is_none() => email = Some(value),
                "prefer-encrypt" => prefer_encrypt = value.eq_ignore_ascii_case("mutual"),
                "keydata" => {
                    let encoded: String = value.split_ascii_whitespace().collect();
                    key = Some(LENIENT.decode(encoded).ok()?);
                }
                name if name.starts_with('_') => {}
                _ => return None,
            }
        }
        let email = email?;
        let canonical = text::canonical_email(email)?;
        if text::canonical_email(from).as_ref() != Some(&canonical) {
            return None;
        }
        let mut found = import_within(&key?, None, MAX_CHECKS).ok()?;
        let key = found
            .public
            .pop()
            .filter(|_| found.public.is_empty() && found.secret.is_empty())?
            .only_email(&canonical, now)?;
        Some(Self {
            email: email.to_owned(),
            key,
            prefer_encrypt,
        })
    }

    /// The value of the header, folded.
    pub fn to_value(&self) -> String {
        let mut out = format!("addr={}; ", self.email);
        if self.prefer_encrypt {
            out.push_str("prefer-encrypt=mutual; ");
        }
        out.push_str("keydata=");
        let encoded = STANDARD.encode(self.key.to_bytes());
        let mut rest = encoded.as_str();
        while !rest.is_empty() {
            let (line, tail) = rest.split_at_checked(76).unwrap_or((rest, ""));
            out.push_str("\r\n ");
            out.push_str(line);
            rest = tail;
        }
        out
    }
}

/// When a message counts as sent: its date, unless that is missing or lies in the future.
pub fn effective_date(date: Option<Timestamp>, received: Timestamp) -> Timestamp {
    date.filter(|d| *d <= received).unwrap_or(received)
}

/// What is known about the use of Autocrypt by one address.
///
/// Keys are named by fingerprint. The keys themselves are kept with all others, and which of them
/// is used is decided by [`choose`](crate::choose).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Peer {
    /// Date of the newest message.
    pub last_seen: Option<Timestamp>,
    /// Date of the newest message with a key.
    pub key_seen: Option<Timestamp>,
    /// The key in that message.
    pub key: Option<String>,
    /// Whether that message asked for encryption.
    pub prefer_encrypt: bool,
    /// Date of the newest message in which somebody else told us about the key.
    pub gossip_seen: Option<Timestamp>,
    /// The key in that message.
    pub gossip_key: Option<String>,
}

/// What a message changed about a [`Peer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The message is older than what is known.
    Nothing,
    /// There was no key in the message, only the peer has to be saved.
    Dates,
    /// There is a key now, or a newer copy of the known key to merge with it.
    Key,
    /// The address now announces a key different from the one before. That is normal after buying a
    /// new computer and also what an attack looks like. The key is to be kept, but not used.
    OtherKey,
}

impl Peer {
    /// Takes note of a message from this address, with or without the header.
    ///
    /// Leave out messages with several senders, delivery reports and spam. `date` is the
    /// [`effective_date`].
    pub fn update(&mut self, header: Option<&Header>, date: Timestamp) -> Change {
        if self.key_seen.is_some_and(|seen| date < seen) {
            return Change::Nothing;
        }
        self.last_seen = self.last_seen.max(Some(date));
        let Some(header) = header else {
            return Change::Dates;
        };
        self.key_seen = Some(date);
        self.prefer_encrypt = header.prefer_encrypt;
        let new = header.key.fingerprint();
        let other = self.key.as_ref().is_some_and(|known| *known != new);
        self.key = Some(new);
        if other { Change::OtherKey } else { Change::Key }
    }

    /// Takes note of what the sender of an encrypted message said about this address, which must be
    /// in To or Cc.
    pub fn update_gossip(&mut self, header: &Header, date: Timestamp) -> Change {
        if self.gossip_seen.is_some_and(|seen| date < seen) {
            return Change::Nothing;
        }
        self.gossip_seen = Some(date);
        let new = header.key.fingerprint();
        let other = self.gossip_key.as_ref().is_some_and(|known| *known != new);
        self.gossip_key = Some(new);
        if other { Change::OtherKey } else { Change::Key }
    }

    /// Whether to encrypt to this address.
    ///
    /// `in_use` is the fingerprint of the key that would be used, if there is a usable one.
    pub fn recommend(
        &self,
        in_use: Option<&str>,
        we_prefer_encrypt: bool,
        reply_to_encrypted: bool,
    ) -> Recommendation {
        let Some(in_use) = in_use else {
            return Recommendation::Disable;
        };
        let stale = self
            .last_seen
            .zip(self.key_seen)
            .is_some_and(|(last, key)| last.saturating_sub(key) > STALE);
        let first = match &self.key {
            Some(announced) if stale || announced != in_use => Recommendation::Discourage,
            None if self.gossip_key.as_deref() == Some(in_use) => Recommendation::Discourage,
            _ => Recommendation::Available,
        };
        let agreed = first == Recommendation::Available && self.prefer_encrypt && we_prefer_encrypt;
        if reply_to_encrypted || agreed {
            Recommendation::Encrypt
        } else {
            first
        }
    }
}

/// Whether to encrypt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recommendation {
    /// Impossible: there is no key.
    Disable,
    /// Possible, but the recipient may not be able to read it.
    Discourage,
    /// Possible if the user wants it.
    Available,
    /// Should be done without asking.
    Encrypt,
}

impl Recommendation {
    /// The recommendation for a message to several recipients, not counting the sender.
    pub fn for_all(each: impl IntoIterator<Item = Self>) -> Self {
        // Among these four, the least favourable decides.
        let order = |r: &Self| match r {
            Self::Disable => 0,
            Self::Discourage => 1,
            Self::Available => 2,
            Self::Encrypt => 3,
        };
        each.into_iter().min_by_key(order).unwrap_or(Self::Disable)
    }
}
