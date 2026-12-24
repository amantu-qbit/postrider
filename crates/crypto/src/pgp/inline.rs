//! PGP inside plain text, from the time before PGP/MIME.
//!
//! The protected part can sit anywhere in the text: below a mailing list header, above a footer,
//! or next to a forged paragraph. What is protected and what is not is therefore kept apart.

use super::decrypt::decrypt;
use super::key::{SecretKey, hash_for};
use super::sign::{Hashing, best, invalid, judge, read_signatures, sign};
use super::{Context, armor};
use crate::{Hidden, Verdict};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::SignatureType;
use pr_types::api::{CryptoScheme, SignatureState};
use pr_types::{Error, Result, Timestamp};
use std::fmt::Write as _;

/// Most blocks looked at in one text. The rest is treated as text.
const MAX_BLOCKS: usize = 8;

/// A text taken apart.
#[derive(Debug, Clone)]
pub struct Inline {
    /// The pieces in the order of the text. Armor and other markup are gone.
    pub segments: Vec<Segment>,
    /// For the message as a whole. Never good unless all of it is one protected piece.
    pub verdict: Verdict,
}

/// A piece of the text. The bytes are in the character set of the message unless stated otherwise.
#[derive(Clone, PartialEq)]
pub enum Segment {
    /// Text outside any protection. Anyone can have added it.
    Loose(Vec<u8>),
    /// Text that was signed, encrypted or both.
    Protected {
        /// The text without the marks that the signature required.
        data: Vec<u8>,
        /// Character set, if the sender stated it. Decrypted text is otherwise most likely UTF-8.
        charset: Option<String>,
        /// What is known about this piece alone.
        verdict: Verdict,
    },
    /// An encrypted message among other text, ready for [`decrypt`]. It was left closed and should
    /// be offered like an attachment: hiding somebody else's encrypted mail in a harmless one is a
    /// known way to have it decrypted and quoted back.
    Closed(Vec<u8>),
}

impl std::fmt::Debug for Segment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Loose(data) => f.debug_tuple("Loose").field(&Hidden(data)).finish(),
            Self::Protected { data, verdict, .. } => f
                .debug_struct("Protected")
                .field("data", &Hidden(data))
                .field("verdict", verdict)
                .finish_non_exhaustive(),
            Self::Closed(data) => f.debug_tuple("Closed").field(&Hidden(data)).finish(),
        }
    }
}

/// Checks the PGP blocks in the text of a message, and decrypts it if all of it is one encrypted
/// block. `None` if there are no blocks.
///
/// `text` must be as it was sent: after undoing base64 or quoted-printable, but before converting
/// the character set, because signatures cover the original bytes.
pub fn read_inline(text: &[u8], ctx: &Context<'_>) -> Option<Inline> {
    let mut segments = Vec::new();
    let mut rest = text;
    let mut loose = 0;
    for _ in 0..MAX_BLOCKS {
        let after = rest.get(loose..).unwrap_or_default();
        let Some(Ok(block)) = armor::find(after) else {
            break;
        };
        let (end, segment) = match block.kind {
            armor::Kind::Message => (
                block.end,
                Segment::Closed(
                    after
                        .get(block.start..block.end)
                        .unwrap_or_default()
                        .to_vec(),
                ),
            ),
            armor::Kind::Cleartext => match signed(&block, ctx) {
                Some((len, segment)) => (block.end + len, segment),
                None => break,
            },
            // Keys and lone signatures in the text are left as they are.
            _ => {
                loose += block.end;
                continue;
            }
        };
        push_loose(
            &mut segments,
            rest.get(..loose + block.start).unwrap_or_default(),
        );
        segments.push(segment);
        rest = after.get(end..).unwrap_or_default();
        loose = 0;
    }
    if segments.is_empty() {
        return None;
    }
    push_loose(&mut segments, rest);
    if let [Segment::Closed(message)] = &segments[..] {
        let segment = match decrypt(message, ctx) {
            Ok(d) => {
                let charset = armor::find(message)
                    .and_then(Result::ok)
                    .and_then(|b| b.charset)
                    .map(Into::into);
                Segment::Protected {
                    data: d.data,
                    charset,
                    verdict: d.verdict,
                }
            }
            Err(e) => {
                let verdict = Verdict::unreadable(CryptoScheme::OpenPgp, &e);
                return Some(Inline { segments, verdict });
            }
        };
        segments = vec![segment];
    }
    let verdict = combine(&segments);
    Some(Inline { segments, verdict })
}

/// White space around a block means nothing and is not worth a warning.
fn push_loose(segments: &mut Vec<Segment>, text: &[u8]) {
    if !text.trim_ascii().is_empty() {
        segments.push(Segment::Loose(text.to_vec()));
    }
}

/// Checks a signed text. Also returns the length of text and signature together. `None` if there
/// is no signature after all.
fn signed(block: &armor::Block<'_>, ctx: &Context<'_>) -> Option<(usize, Segment)> {
    // The signature begins at the first line that says so. Such a line in the text itself would
    // have been escaped with a dash.
    let mut text_end = 0;
    for line in block.body.split_inclusive(|&b| b == b'\n') {
        if line.trim_ascii_end() == b"-----BEGIN PGP SIGNATURE-----" {
            break;
        }
        text_end += line.len();
    }
    let (text, signature) = block.body.split_at_checked(text_end)?;
    let found = armor::find(signature)?.ok()?;
    let text = canonical(text.strip_suffix(b"\n").unwrap_or(text), Dashes::Remove);

    let signatures = read_signatures(signature.get(..found.end)?).unwrap_or_default();
    let verdict = if signatures.is_empty() {
        invalid("The signature is damaged and cannot be checked.")
    } else {
        best(signatures.iter().map(|sig| {
            let mut hashing = Hashing::for_signature(sig);
            if let Some(h) = &mut hashing {
                h.update(&text);
            }
            judge(sig, hashing, ctx, None)
        }))
    };
    // Shown is exactly what the signature covers, so nobody can hide a difference in white space.
    Some((
        text_end + found.end,
        Segment::Protected {
            data: text,
            charset: block.charset.map(Into::into),
            verdict,
        },
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum Dashes {
    Keep,
    Remove,
}

/// The form of a text that is signed: CRLF between lines, no white space at their ends.
fn canonical(text: &[u8], dashes: Dashes) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + text.len() / 32);
    for (n, line) in text.split(|&b| b == b'\n').enumerate() {
        if n > 0 {
            out.extend_from_slice(b"\r\n");
        }
        let line = if dashes == Dashes::Remove {
            line.strip_prefix(b"- ").unwrap_or(line)
        } else {
            line
        };
        let end = line
            .iter()
            .rposition(|b| !matches!(b, b' ' | b'\t' | b'\r'))
            .map_or(0, |n| n + 1);
        out.extend_from_slice(line.get(..end).unwrap_or_default());
    }
    out
}

/// Signs a plain text so that it stays readable for everybody. White space at the ends of lines is
/// removed. The result has CRLF and must be sent unchanged as UTF-8.
///
/// PGP/MIME is better in every other respect and can also protect attachments.
pub fn sign_inline(text: &str, key: &SecretKey, now: Timestamp) -> Result<String> {
    let signer = key.signer(now).map_err(Error::crypto)?;
    let hash = match hash_for(signer) {
        HashAlgorithm::Sha256 => "SHA256",
        HashAlgorithm::Sha384 => "SHA384",
        _ => "SHA512",
    };
    let text = canonical(text.trim_end().as_bytes(), Dashes::Keep);
    let signature = sign(&text, SignatureType::Text, signer, now)?;
    let text = String::from_utf8(text).map_err(super::key::internal)?;
    let mut out = String::with_capacity(text.len() + text.len() / 32 + 1024);
    let _ = write!(
        out,
        "-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: {hash}\r\n\r\n"
    );
    for line in text.split("\r\n") {
        // Mail systems of old change lines that begin with "From".
        if line.starts_with('-') || line.starts_with("From ") {
            out.push_str("- ");
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(&signature);
    Ok(out)
}

/// The verdict on a text of several parts: that on the weakest.
fn combine(segments: &[Segment]) -> Verdict {
    let strength = |v: &Verdict| match v.security.signature {
        SignatureState::Invalid => 0,
        SignatureState::UnknownKey => 1,
        SignatureState::None => 2,
        SignatureState::Mismatch => 3,
        SignatureState::Valid => 4,
        SignatureState::Trusted => 5,
    };
    let verdicts = || {
        segments.iter().filter_map(|s| {
            if let Segment::Protected { verdict, .. } = s {
                Some(verdict)
            } else {
                None
            }
        })
    };
    let Some(weakest) = verdicts().min_by_key(|v| strength(v)).cloned() else {
        // Only encrypted blocks among other text. The message as a whole has no protection.
        return Verdict::default();
    };
    match segments {
        [_] => weakest,
        // Even if all of them are by the same person: Eve can put an old answer of Ada's below a
        // question that Ada once answered differently.
        _ if verdicts().count() == segments.len() => weakest.lowered(
            "This message consists of several signed texts. Anyone could have put them together.",
        ),
        _ => weakest.for_a_part(),
    }
}
