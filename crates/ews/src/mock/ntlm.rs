//! The server's side of NTLM as [MS-NLMP] 3.2.5.1 describes it, written after the document and not
//! after the client.
//!
//! What a domain controller lets pass but no careful client should do is an error here: an old kind
//! of response, no integrity code, or a description of the server that is not the one it gave.
//!
//! [MS-NLMP]: https://learn.microsoft.com/openspecs/windows_protocols/ms-nlmp/

use hmac::{Hmac, KeyInit, Mac};
use md4::{Digest, Md4};
use md5::Md5;

const SIGNATURE: &[u8] = b"NTLMSSP\0";

mod flag {
    pub const UNICODE: u32 = 0x0000_0001;
    pub const REQUEST_TARGET: u32 = 0x0000_0004;
    pub const LM_KEY: u32 = 0x0000_0080;
    pub const NTLM: u32 = 0x0000_0200;
    pub const ANONYMOUS: u32 = 0x0000_0800;
    pub const ALWAYS_SIGN: u32 = 0x0000_8000;
    pub const TARGET_IS_DOMAIN: u32 = 0x0001_0000;
    pub const EXTENDED_SECURITY: u32 = 0x0008_0000;
    pub const TARGET_INFO: u32 = 0x0080_0000;
    pub const VERSION: u32 = 0x0200_0000;
    pub const KEY_128: u32 = 0x2000_0000;
    pub const KEY_56: u32 = 0x8000_0000;
}

/// Whether the server wants to know through which TLS connection the client came.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Protection {
    /// It does not care.
    #[default]
    Off,
    /// A binding has to be this one, but may be missing. The value is the hash of the certificate.
    Allowed(Vec<u8>),
    /// It has to be there and to be this one.
    Required(Vec<u8>),
}

/// Why nobody was signed in.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The password is not that of the user.
    Password,
    /// The client is not where it says.
    Binding,
    /// No client should send this.
    Violation(String),
}

fn violation<T>(text: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::Violation(text.into()))
}

/// A handshake after the server's message.
pub(super) struct Handshake {
    first: Vec<u8>,
    /// The second message.
    pub challenge: Vec<u8>,
    nonce: [u8; 8],
    info: Vec<(u16, Vec<u8>)>,
}

/// The third message.
pub(super) struct Answer<'a> {
    message: &'a [u8],
    pub domain: String,
    pub user: String,
    lm: &'a [u8],
    nt: &'a [u8],
}

fn unicode(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn text(bytes: &[u8]) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16(&units).ok().filter(|_| rest.is_empty())
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut mac = Hmac::<Md5>::new_from_slice(key).expect("any length is a key");
    parts.iter().for_each(|part| mac.update(part));
    mac.finalize().into_bytes().into()
}

fn number(message: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        message.get(at..at + 4)?.try_into().ok()?,
    ))
}

/// What the length and the offset at this place refer to.
fn field(message: &[u8], at: usize) -> Option<&[u8]> {
    let length = usize::try_from(number(message, at)? & 0xffff).ok()?;
    let start = usize::try_from(number(message, at + 4)?).ok()?;
    message.get(start..start.checked_add(length)?)
}

fn pairs(mut data: &[u8]) -> Option<Vec<(u16, Vec<u8>)>> {
    let mut all = Vec::new();
    loop {
        let (head, rest) = data.split_at_checked(4)?;
        let id = u16::from_le_bytes([head[0], head[1]]);
        let (value, rest) =
            rest.split_at_checked(usize::from(u16::from_le_bytes([head[2], head[3]])))?;
        if id == 0 {
            return Some(all);
        }
        all.push((id, value.to_vec()));
        data = rest;
    }
}

impl Handshake {
    /// Answers the first message. `time` is in units of 100 ns since 1601.
    pub fn begin(
        first: &[u8],
        domain: &str,
        computer: &str,
        nonce: [u8; 8],
        time: u64,
    ) -> Result<Self, Refusal> {
        if first.len() < 32 || !first.starts_with(SIGNATURE) || number(first, 8) != Some(1) {
            return violation("this is not a first message of NTLM");
        }
        let flags = number(first, 12).unwrap_or_default();
        let wanted = flag::UNICODE
            | flag::REQUEST_TARGET
            | flag::NTLM
            | flag::ALWAYS_SIGN
            | flag::EXTENDED_SECURITY
            | flag::KEY_128;
        if flags & wanted != wanted || flags & (flag::LM_KEY | flag::ANONYMOUS) != 0 {
            return violation(format!("these options are too weak: {flags:#x}"));
        }
        let dns = domain.to_lowercase() + ".example";
        let info = vec![
            (2, unicode(domain)),
            (1, unicode(computer)),
            (4, unicode(&dns)),
            (3, unicode(&format!("{}.{dns}", computer.to_lowercase()))),
            (5, unicode(&dns)),
            (7, time.to_le_bytes().to_vec()),
        ];
        let mut described = Vec::new();
        let end = (0u16, Vec::new());
        for (id, value) in info.iter().chain([&end]) {
            described.extend(id.to_le_bytes());
            described.extend(u16::try_from(value.len()).unwrap_or_default().to_le_bytes());
            described.extend(value);
        }
        let name = unicode(domain);
        let place = |bytes: &[u8], offset: usize| {
            let length = u16::try_from(bytes.len()).unwrap_or_default().to_le_bytes();
            [
                &length[..],
                &length,
                &u32::try_from(offset).unwrap_or_default().to_le_bytes(),
            ]
            .concat()
        };
        let flags = wanted
            | flag::TARGET_IS_DOMAIN
            | flag::TARGET_INFO
            | flag::VERSION
            | flags & flag::KEY_56;
        let challenge = [
            SIGNATURE,
            &2u32.to_le_bytes(),
            &place(&name, 56),
            &flags.to_le_bytes(),
            &nonce,
            &[0; 8],
            &place(&described, 56 + name.len()),
            &[10, 0, 0x7c, 0x4f, 0, 0, 0, 15],
            &name,
            &described,
        ];
        Ok(Self {
            first: first.to_vec(),
            challenge: challenge.concat(),
            nonce,
            info,
        })
    }

    /// Reads the third message.
    pub fn answer(message: &[u8]) -> Result<Answer<'_>, Refusal> {
        let read = || {
            (message.starts_with(SIGNATURE) && number(message, 8)? == 3).then_some(())?;
            Some(Answer {
                message,
                lm: field(message, 12)?,
                nt: field(message, 20)?,
                domain: text(field(message, 28)?)?,
                user: text(field(message, 36)?)?,
            })
        };
        read().ok_or_else(|| Refusal::Violation("this is not a third message of NTLM".into()))
    }

    /// Whether the user knows the password. `host` is the name in the address that the client used.
    pub fn verify(
        &self,
        answer: &Answer<'_>,
        password: &str,
        host: &str,
        protection: &Protection,
    ) -> Result<(), Refusal> {
        if answer.nt.len() < 48 {
            return violation("the response is of the first version");
        }
        let (proof, rest) = answer.nt.split_at(16);
        let owner = unicode(&(answer.user.to_uppercase() + &answer.domain));
        let key = mac(&Md4::digest(unicode(password)), &[&owner]);
        if mac(&key, &[&self.nonce, rest]) != proof {
            return Err(Refusal::Password);
        }

        // From here on the client knows the password, and has done everything else right or not.
        if rest[..2] != [1, 1] {
            return violation("the response is not of version 1");
        }
        let Some(info) = pairs(&rest[28..]) else {
            return violation("the description of the server is damaged");
        };
        let of = |id: u16| {
            info.iter()
                .find(|(i, _)| *i == id)
                .map(|(_, value)| value.as_slice())
        };
        let ours: Vec<_> = info
            .iter()
            .filter(|(id, _)| !matches!(id, 6 | 9 | 10))
            .cloned()
            .collect();
        if ours != self.info {
            return violation("the client describes another server");
        }
        if self
            .info
            .iter()
            .any(|(id, time)| *id == 7 && rest[8..16] != time[..])
        {
            return violation("the response is not of the time of the server");
        }
        if answer.lm != [0; 24] {
            return violation("there is a response for LAN Manager");
        }
        if of(6).is_none_or(|flags| flags.len() != 4 || flags[0] & 2 == 0) {
            return violation("the client does not announce an integrity code");
        }
        let session = mac(&key, &[proof]);
        let (before, after) = answer.message.split_at(72);
        let (code, after) = after.split_at(16);
        if mac(
            &session,
            &[&self.first, &self.challenge, before, &[0; 16], after],
        ) != code
        {
            return violation("the integrity code is wrong");
        }
        if of(9) != Some(&unicode(&format!("HTTP/{host}"))) {
            return violation("the client wants to go to another server");
        }
        let binding = of(10).filter(|binding| *binding != [0; 16]);
        let expected = |hash: &[u8]| {
            let data = [b"tls-server-end-point:", hash].concat();
            let length = u32::try_from(data.len()).unwrap_or_default().to_le_bytes();
            Md5::digest([&[0; 16][..], &length, &data].concat())
        };
        match (protection, binding) {
            (Protection::Off, _) | (Protection::Allowed(_), None) => Ok(()),
            (Protection::Required(_), None) => Err(Refusal::Binding),
            (Protection::Allowed(hash) | Protection::Required(hash), Some(binding)) => {
                if binding == &expected(hash)[..] {
                    Ok(())
                } else {
                    Err(Refusal::Binding)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }

    /// The complete third message of [MS-NLMP] 4.2.4.3, answered to the nonce of 4.2.1.
    #[test]
    fn understands_the_example_of_the_specification() {
        let message = hex(
            "4e544c4d53535000 03000000 180018006c000000 5400540084000000 0c000c0048000000 0800080054000000 \
             100010005c000000 10001000d8000000 358288e2 0501280a0000000f \
             44006f006d00610069006e00 5500730065007200 43004f004d0050005500540045005200 \
             86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa \
             68cd0ab851e51c96aabc927bebef6a1c 0101000000000000 0000000000000000 aaaaaaaaaaaaaaaa 00000000 \
             02000c0044006f006d00610069006e00 01000c005300650072007600650072000000000000000000 \
             c5dad2544fc9799094ce1ce90bc9d03e",
        );
        let info = vec![(2, unicode("Domain")), (1, unicode("Server"))];
        let nonce = hex("0123456789abcdef").try_into().unwrap();
        let handshake = Handshake {
            first: Vec::new(),
            challenge: Vec::new(),
            nonce,
            info,
        };
        let answer = Handshake::answer(&message).unwrap();
        assert_eq!(
            (answer.domain.as_str(), answer.user.as_str()),
            ("Domain", "User")
        );
        let verdict = |password| handshake.verify(&answer, password, "server", &Protection::Off);
        assert_eq!(verdict("password"), Err(Refusal::Password));
        // The proof is right. What we find missing in it is what the example does not have.
        assert_eq!(
            verdict("Password"),
            Err(Refusal::Violation(
                "there is a response for LAN Manager".into()
            ))
        );
    }

    #[test]
    fn endures_damaged_messages() {
        let handshake = |first: &[u8]| Handshake::begin(first, "CORP", "MAIL", [7; 8], 1);
        assert!(handshake(b"").is_err());
        assert!(handshake(&[0; 40]).is_err());
        let weak = [
            SIGNATURE,
            &1u32.to_le_bytes(),
            &0x207u32.to_le_bytes(),
            &[0; 24],
        ]
        .concat();
        assert!(handshake(&weak).is_err());
        for length in 0..100 {
            let mut message = vec![0xff; length];
            for (at, byte) in SIGNATURE.iter().chain(&3u32.to_le_bytes()).enumerate() {
                if let Some(place) = message.get_mut(at) {
                    *place = *byte;
                }
            }
            assert!(Handshake::answer(&message).is_err());
        }
    }
}
