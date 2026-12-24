//! NTLM, version 2 of the response only ([MS-NLMP]).
//!
//! NTLM is old and weak against somebody who can listen or relay. Here it runs inside TLS with a
//! verified certificate, and compared with Basic it keeps the password from the server. What
//! hardens it is always on:
//!
//! * The first version of the response, which can be broken in hours, does not exist in this code.
//!   Neither does the LAN Manager response of the second.
//! * The integrity code (MIC) covers all three messages, so nobody can remove an option.
//! * The channel binding ties the exchange to the TLS connection where the server's certificate
//!   is known well enough; see [`binding_token`].
//!
//! Signing and sealing are of no use over HTTP and not negotiated, which also spares us RC4.
//!
//! [MS-NLMP]: https://learn.microsoft.com/openspecs/windows_protocols/ms-nlmp/

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use md4::Md4;
use md5::{Digest, Md5};
use pr_types::{Error, Result};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

const UNICODE: u32 = 0x0000_0001;
const TARGET_INFO: u32 = 0x0080_0000;
/// What Internet Explorer has sent since Windows 7: Unicode, the target's name, NTLM, always
/// sign, extended session security, a version, 128 and 56 bits. Servers with a minimum for session
/// security check for the last ones.
const OFFERED: u32 = 0xa208_8205;

/// 6.1.0, protocol revision 15. Servers only log it. Samba says the same.
const VERSION: [u8; 8] = [6, 1, 0, 0, 0, 0, 0, 15];

/// Names and values in the server's description of itself.
mod pair {
    pub const END: u16 = 0;
    pub const FLAGS: u16 = 6;
    pub const TIMESTAMP: u16 = 7;
    pub const TARGET_NAME: u16 = 9;
    pub const CHANNEL_BINDINGS: u16 = 10;
}
/// In [`pair::FLAGS`]: the third message contains an integrity code.
const HAS_INTEGRITY_CODE: u32 = 2;

/// The first message: which options we have.
pub(crate) struct Negotiate([u8; 40]);

/// The second message, from the server.
pub(crate) struct Challenge {
    message: Vec<u8>,
    flags: u32,
    nonce: [u8; 8],
    /// Pairs of a number and a value, without the end mark.
    target: Vec<(u16, Vec<u8>)>,
}

/// What makes every exchange different.
pub(crate) struct Fresh {
    pub nonce: [u8; 8],
    /// In units of 100 ns since 1601.
    pub time: u64,
}

/// Who signs in and where.
pub(crate) struct Identity<'a> {
    /// `DOMAIN\user`, `user@domain` or just `user`.
    pub username: &'a str,
    pub password: &'a str,
    pub host: &'a str,
    /// From [`binding_token`].
    pub binding: Option<[u8; 16]>,
}

impl Fresh {
    pub fn new() -> Self {
        // Seconds between 1601 and 1970.
        const EPOCH: u64 = 11_644_473_600;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let time = (now.as_secs() + EPOCH) * 10_000_000 + u64::from(now.subsec_nanos() / 100);
        Self {
            nonce: rand::random(),
            time,
        }
    }
}

impl Negotiate {
    pub fn new() -> Self {
        let mut message = [0; 40];
        message[..8].copy_from_slice(SIGNATURE);
        message[8] = 1;
        message[12..16].copy_from_slice(&OFFERED.to_le_bytes());
        // Domain and workstation, 16 bytes, stay empty: the server learns them later, if at all.
        message[32..].copy_from_slice(&VERSION);
        Self(message)
    }

    /// The value of the `Authorization` field.
    pub fn field(&self) -> String {
        format!("NTLM {}", STANDARD.encode(self.0))
    }

    /// The third message, as the value of the `Authorization` field.
    pub fn answer(
        &self,
        challenge: &Challenge,
        identity: &Identity<'_>,
        fresh: &Fresh,
    ) -> Zeroizing<String> {
        let message = self.authenticate(challenge, identity, fresh);
        let mut field = Zeroizing::new(String::with_capacity(message.len() * 4 / 3 + 16));
        field.push_str("NTLM ");
        STANDARD.encode_string(&message, &mut field);
        field
    }

    fn authenticate(
        &self,
        challenge: &Challenge,
        identity: &Identity<'_>,
        fresh: &Fresh,
    ) -> Vec<u8> {
        let (domain, user) = split_username(identity.username);
        let (timed, target) = challenge.answer_target(identity);
        let time = timed.unwrap_or(fresh.time);

        let key = response_key(user, domain, identity.password);
        let mut blob = Vec::with_capacity(32 + target.len());
        blob.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0]);
        blob.extend_from_slice(&time.to_le_bytes());
        blob.extend_from_slice(&fresh.nonce);
        blob.extend_from_slice(&[0; 4]);
        blob.extend_from_slice(&target);
        blob.extend_from_slice(&[0; 4]);
        let proof = hmac_md5(&*key, &[&challenge.nonce, &blob]);
        let session_key = Zeroizing::new(hmac_md5(&*key, &[&proof]));

        let response = [&proof[..], &blob].concat();
        // A server that knows the time does not look at the older kind of response.
        let old_response = match timed {
            Some(_) => vec![0; 24],
            None => {
                let mac = hmac_md5(&*key, &[&challenge.nonce, &fresh.nonce]);
                [&mac[..], &fresh.nonce].concat()
            }
        };

        const HEADER: usize = 88;
        let mut header = Vec::with_capacity(HEADER);
        let mut payload = Vec::new();
        header.extend_from_slice(SIGNATURE);
        header.extend_from_slice(&3u32.to_le_bytes());
        // The payload is in the order in which Windows writes it. Only the offsets count.
        let (domain, user) = (utf16(domain), utf16(user));
        let names = domain.len() + user.len();
        let mut place = |bytes: &[u8], offset: usize| {
            // Lengths are 16 bits. A server's description that long does not fit into a header
            // line, and names are cut where they are entered.
            let length = u16::try_from(bytes.len()).unwrap_or(u16::MAX).to_le_bytes();
            header.extend_from_slice(&length);
            header.extend_from_slice(&length);
            header.extend_from_slice(&((HEADER + offset) as u32).to_le_bytes());
        };
        place(&old_response, names);
        place(&response, names + old_response.len());
        place(&domain, 0);
        place(&user, domain.len());
        // No name for this computer: it is nobody's business. No session key either.
        place(&[], names);
        place(&[], names);
        header.extend_from_slice(&(challenge.flags & (OFFERED | TARGET_INFO)).to_le_bytes());
        header.extend_from_slice(&VERSION);
        header.extend_from_slice(&[0; 16]);
        for part in [&domain, &user, &old_response, &response] {
            payload.extend_from_slice(part);
        }

        let mut message = header;
        message.extend_from_slice(&payload);
        if timed.is_some() {
            let code = hmac_md5(&*session_key, &[&self.0, &challenge.message, &message]);
            if let Some(place) = message.get_mut(HEADER - 16..HEADER) {
                place.copy_from_slice(&code);
            }
        }
        message
    }
}

impl Challenge {
    /// Reads what follows `NTLM` in the `WWW-Authenticate` field.
    pub fn parse(field: &str) -> Result<Self> {
        let damaged = || Error::protocol("The server sent a damaged NTLM message");
        let message = STANDARD.decode(field.trim()).map_err(|_| damaged())?;
        let number = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(
                message.get(at..at + 4)?.try_into().ok()?,
            ))
        };
        if !message.starts_with(SIGNATURE) || number(8) != Some(2) {
            return Err(damaged());
        }
        let flags = number(20).ok_or_else(damaged)?;
        if flags & UNICODE == 0 {
            return Err(Error::unsupported(
                "The server offers only an outdated kind of NTLM",
            ));
        }
        let nonce = message
            .get(24..32)
            .and_then(|n| n.try_into().ok())
            .ok_or_else(damaged)?;
        let mut target = Vec::new();
        if flags & TARGET_INFO != 0 {
            let length = number(40).ok_or_else(damaged)? as usize & 0xffff;
            let start = number(44).ok_or_else(damaged)? as usize;
            let mut rest = start
                .checked_add(length)
                .and_then(|end| message.get(start..end))
                .ok_or_else(damaged)?;
            while let Some((header, after)) = rest.split_at_checked(4) {
                let id = u16::from_le_bytes([header[0], header[1]]);
                let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
                if id == pair::END {
                    break;
                }
                let (value, after) = after.split_at_checked(length).ok_or_else(damaged)?;
                target.push((id, value.to_vec()));
                rest = after;
            }
        }
        Ok(Self {
            flags,
            nonce,
            target,
            message,
        })
    }

    fn find(&self, id: u16) -> Option<&[u8]> {
        self.target
            .iter()
            .find(|(found, _)| *found == id)
            .map(|(_, value)| value.as_slice())
    }

    /// The server's time and its description with our additions, ready to be signed.
    fn answer_target(&self, identity: &Identity<'_>) -> (Option<u64>, Vec<u8>) {
        let time = self
            .find(pair::TIMESTAMP)
            .and_then(|t| t.try_into().ok())
            .map(u64::from_le_bytes);
        let mut target = Vec::new();
        let mut add = |id: u16, value: &[u8]| {
            target.extend_from_slice(&id.to_le_bytes());
            let length = u16::try_from(value.len()).unwrap_or(u16::MAX);
            target.extend_from_slice(&length.to_le_bytes());
            target.extend_from_slice(value);
        };
        const OURS: [u16; 3] = [pair::FLAGS, pair::TARGET_NAME, pair::CHANNEL_BINDINGS];
        for (id, value) in self.target.iter().filter(|(id, _)| !OURS.contains(id)) {
            add(*id, value);
        }
        if time.is_some() {
            let flags = self
                .find(pair::FLAGS)
                .and_then(|f| f.try_into().ok())
                .map_or(0, u32::from_le_bytes);
            add(pair::FLAGS, &(flags | HAS_INTEGRITY_CODE).to_le_bytes());
            // Zeros say "I know about channel bindings and have none", which is what the
            // specification asks for.
            add(
                pair::CHANNEL_BINDINGS,
                &identity.binding.unwrap_or_default(),
            );
            add(
                pair::TARGET_NAME,
                &utf16(&format!("HTTP/{}", identity.host)),
            );
        }
        add(pair::END, &[]);
        (time, target)
    }
}

/// Domain and user. In the form `user@domain` everything is the user and Windows finds the domain.
/// A plain name goes without a domain too: the server then looks in its own and in those it trusts.
fn split_username(username: &str) -> (&str, &str) {
    username.split_once('\\').unwrap_or(("", username))
}

/// `NTOWFv2`: what the response is made with instead of the password.
fn response_key(user: &str, domain: &str, password: &str) -> Zeroizing<[u8; 16]> {
    let password = Zeroizing::new(utf16(password));
    let hash = Zeroizing::new(<[u8; 16]>::from(Md4::digest(&*password)));
    Zeroizing::new(hmac_md5(&*hash, &[&utf16(&upper(user)), &utf16(domain)]))
}

/// Upper case as Windows has it: one character for one character. `ß` stays.
fn upper(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(one), None) => one,
                _ => c,
            }
        })
        .collect()
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    // HMAC takes keys of any length, so there is no error to handle.
    let Ok(mut mac) = Hmac::<Md5>::new_from_slice(key) else {
        return [0; 16];
    };
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The channel binding of type `tls-server-end-point` (RFC 5929) in the form NTLM uses.
///
/// `hash` is that of the server's certificate, made with the hash function of the certificate's own
/// signature, or with SHA-256 if that is MD5 or SHA-1. Windows calls the check "Extended
/// Protection". A wrong value is refused where a missing one is usually accepted, and it cannot be
/// tried out, since the refusal looks like a wrong password. So it is either right or left out.
pub(crate) fn binding_token(hash: &[u8]) -> [u8; 16] {
    const KIND: &[u8] = b"tls-server-end-point:";
    let mut md5 = Md5::new();
    // Four empty fields for network addresses.
    md5.update([0; 16]);
    md5.update(((KIND.len() + hash.len()) as u32).to_le_bytes());
    md5.update(KIND);
    md5.update(hash);
    md5.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    /// The common values of [MS-NLMP] 4.2.1 and the NTLMv2 results of 4.2.4.
    #[test]
    fn computes_what_the_specification_says() {
        let key = response_key("User", "Domain", "Password");
        assert_eq!(key[..], hex("0c868a403bfd7a93a3001ef22ef02e3f"));
        let server = hex("0123456789abcdef");
        let client = [0xaa; 8];
        let old = hmac_md5(&*key, &[&server, &client]);
        assert_eq!(old[..], hex("86c35097ac9cec102554764a57cccc19"));
        // "Domain" and "Server" as the target.
        let target =
            hex("02000c0044006f006d00610069006e00 01000c0053006500720076006500720000000000");
        let mut blob = hex("0101000000000000 0000000000000000");
        blob.extend([0xaa; 8]);
        blob.extend([0; 4]);
        blob.extend(&target);
        blob.extend([0; 4]);
        let proof = hmac_md5(&*key, &[&server, &blob]);
        assert_eq!(proof[..], hex("68cd0ab851e51c96aabc927bebef6a1c"));
        assert_eq!(
            hmac_md5(&*key, &[&proof])[..],
            hex("8de40ccadbc14a82f15cb0ad0de95ca3")
        );
    }

    /// The challenge of [MS-NLMP] 4.2.4.3, which has no timestamp.
    const CHALLENGE: &str = "4e544c4d53535000 02000000 0c000c0038000000 338a82e2 \
        0123456789abcdef 0000000000000000 2400240044000000 0600701700000 00f \
        53006500720076006500720002000c0044006f006d00610069006e0001000c005300650072007600650072\
        0000000000";

    #[test]
    fn answers_a_server_without_a_clock() {
        let challenge = Challenge::parse(&STANDARD.encode(hex(CHALLENGE))).unwrap();
        assert_eq!(challenge.nonce[..], hex("0123456789abcdef"));
        assert_eq!(challenge.target.len(), 2);
        let identity = Identity {
            username: "Domain\\User",
            password: "Password",
            host: "server",
            binding: None,
        };
        let fresh = Fresh {
            nonce: [0xaa; 8],
            time: 0,
        };
        let message = Negotiate::new().authenticate(&challenge, &identity, &fresh);
        let field = |at: usize| {
            let number = |at: usize| u32::from_le_bytes(message[at..at + 4].try_into().unwrap());
            let start = number(at + 4) as usize;
            &message[start..start + (number(at) & 0xffff) as usize]
        };
        assert_eq!(
            field(12),
            hex("86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa")
        );
        assert_eq!(field(20)[..16], hex("68cd0ab851e51c96aabc927bebef6a1c"));
        assert_eq!(field(28), utf16("Domain"));
        assert_eq!(field(36), utf16("User"));
        assert!(field(44).is_empty() && field(52).is_empty());
        // No clock, no integrity code.
        assert_eq!(message[72..88], [0; 16]);
    }

    /// Expected values made with pyspnego 0.13.
    #[test]
    fn binds_to_the_certificate() {
        let sha256: Vec<u8> = (0..32).collect();
        assert_eq!(
            binding_token(&sha256)[..],
            hex("8f1214c9c9cab8dc3bf866da9aba57a7")
        );
        let sha384: Vec<u8> = (0..48).collect();
        assert_eq!(
            binding_token(&sha384)[..],
            hex("97987e635e8710fe8eb4e56a60a0b621")
        );
    }

    #[test]
    fn takes_user_names_apart() {
        assert_eq!(split_username("CORP\\eva"), ("CORP", "eva"));
        assert_eq!(split_username("eva@corp.example"), ("", "eva@corp.example"));
        assert_eq!(split_username("eva"), ("", "eva"));
        assert_eq!(upper("straße éı"), "STRAßE ÉI");
    }

    #[test]
    fn survives_damaged_challenges() {
        let good = hex(CHALLENGE);
        for length in 0..good.len() {
            let _ = Challenge::parse(&STANDARD.encode(&good[..length]));
        }
        for at in 0..good.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                if let Ok(challenge) = Challenge::parse(&STANDARD.encode(bad)) {
                    let identity = Identity {
                        username: "a",
                        password: "b",
                        host: "c",
                        binding: None,
                    };
                    Negotiate::new().answer(&challenge, &identity, &Fresh::new());
                }
            }
        }
        assert!(Challenge::parse("not base64!").is_err());
    }
}
