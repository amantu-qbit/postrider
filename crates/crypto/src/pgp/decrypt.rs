//! Reading encrypted and signed messages.
//!
//! Only two kinds of encrypted data are accepted: with a modification detection code (what almost
//! everyone sends) and with authenticated encryption. The first kind is read twice, once to check
//! the code and once to read the message, so that not even the parser sees changed data and memory
//! use does not depend on the size.

use super::armor;
use super::key::is_present;
use super::packets::{Body, Header, tag};
use super::sign::{Hashing, MAX_SIGNATURES, best, invalid, judge, read_signature};
use super::{Context, SecretKey};
use crate::{Hidden, Verdict};
use pgp::composed::PlainSessionKey;
use pgp::crypto::aead::{self, AeadAlgorithm, ChunkSize};
use pgp::crypto::sym::{self, SymmetricKeyAlgorithm};
use pgp::packet::{
    Decompressor, OnePassSignature, OpsVersionSpecific, PublicKeyEncryptedSessionKey, Signature,
};
use pgp::types::{
    DecryptionKey, EskType, Fingerprint, KeyDetails, Password, PkeskVersion, Seipdv1ReadMode,
};
use pr_types::api::{CryptoScheme, Security};
use pr_types::{Error, Result};
use std::io::{self, BufRead, Read, Write};

/// Most recipients of a message, and the longest entry for one.
const MAX_RECIPIENTS: usize = 4096;
const MAX_RECIPIENT_LEN: usize = 8 << 10;
/// Attempts to open the message with a private key. Hidden recipients take one for each
/// combination of recipient and key.
const MAX_ATTEMPTS: usize = 256;
/// Different session keys tried. More than one only appears by accident or on purpose.
const MAX_SESSION_KEYS: usize = 4;

const MAX_COMPRESSION_LAYERS: u8 = 2;
/// Compressed messages may always expand to this size, beyond it only by the factor below, and
/// never beyond the last limit.
const FREE_EXPANSION: u64 = 32 << 20;
const MAX_EXPANSION: u64 = 100;
const MAX_EXPANDED: u64 = 256 << 20;

/// A decrypted message.
pub struct Decrypted {
    /// What was encrypted: a MIME entity for PGP/MIME, plain text for inline PGP.
    pub data: Vec<u8>,
    /// What is known about the message, the signature inside the encryption included.
    pub verdict: Verdict,
}

impl std::fmt::Debug for Decrypted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decrypted")
            .field("data", &Hidden(&self.data))
            .field("verdict", &self.verdict)
            .finish()
    }
}

/// Decrypts a message, armored or binary, and checks its signatures. See [`decrypt_to`].
pub fn decrypt(message: &[u8], ctx: &Context<'_>) -> Result<Decrypted> {
    let mut data = Vec::new();
    let verdict = decrypt_to(message, ctx, &mut data)?;
    Ok(Decrypted { data, verdict })
}

/// Decrypts a message to `out`, using little memory whatever its size.
///
/// What was written must be thrown away if this fails: a message may turn out to be cut off only at
/// its end. A bad signature is not a failure but part of the verdict. Messages that are only
/// signed, or not even that, are read as well; the verdict says what they are.
pub fn decrypt_to(message: &[u8], ctx: &Context<'_>, out: &mut dyn Write) -> Result<Verdict> {
    let mut src = Source::find(message)?;
    let start = src.clone();
    let mut recipients = Vec::new();
    let mut password = false;
    let mut encrypted = false;
    loop {
        let header = next(&mut src).map_err(|_| damaged())?;
        match header.tag {
            tag::PKESK if recipients.len() < MAX_RECIPIENTS => {
                encrypted = true;
                let body = Body::new(&mut src, header)
                    .collect(MAX_RECIPIENT_LEN)
                    .map_err(|_| damaged())?;
                // Recipients with keys of an unknown kind do not concern us.
                let header = header.for_rpgp().map_err(|_| damaged())?;
                recipients.extend(PublicKeyEncryptedSessionKey::try_from_reader(
                    header,
                    &body[..],
                ));
            }
            tag::SKESK => {
                encrypted = true;
                password = true;
                Body::new(&mut src, header).skip().map_err(|_| damaged())?;
            }
            tag::SEIPD | tag::GNUPG_AEAD => {
                return open(header, src, &recipients, password, message.len(), ctx, out);
            }
            tag::SED => {
                return Err(Error::crypto(
                    "The message was not opened: it is encrypted without protection against changes, so someone could \
                     have altered it to read its content.",
                ));
            }
            _ if encrypted => return Err(damaged()),
            _ => break,
        }
    }
    let mut walk = Walk::new(ctx, message.len(), false);
    walk.message(&mut { start }, out).map_err(Error::from)
}

fn open(
    header: Header,
    start: Source<'_>,
    recipients: &[PublicKeyEncryptedSessionKey],
    password: bool,
    size: usize,
    ctx: &Context<'_>,
    out: &mut dyn Write,
) -> Result<Verdict> {
    let keys = session_keys(recipients, ctx.secret);
    let keys = match keys {
        Some(keys) => keys,
        None if password && recipients.is_empty() => {
            return Err(Error::crypto(
                "The message is protected by a password instead of a key, which Postrider cannot open.",
            ));
        }
        None => {
            return Err(Error::crypto(
                "The message is encrypted, but not to any of your keys.",
            ));
        }
    };
    for key in &keys {
        // Find out whether this is the right key, and whether the data is unchanged as far as that
        // can be known in advance.
        let mut src = start.clone();
        let Ok(mut layer) = Layer::new(header, &mut src, key) else {
            continue;
        };
        if layer.check().is_err() {
            continue;
        }
        drop(layer);

        let mut src = start.clone();
        let mut layer = Layer::new(header, &mut src, key).map_err(Error::from)?;
        let outdated = layer.outdated;
        let mut walk = Walk::new(ctx, size, true);
        let mut verdict = walk.message(&mut layer.reader, out)?;
        drop(layer);
        end(&mut src)?;
        if outdated && verdict.security.problem.is_none() {
            verdict.security.problem =
                Some("The sender used an outdated kind of encryption.".into());
        }
        return Ok(verdict);
    }
    // Deliberately the same whether the key or the data did not fit.
    Err(damaged())
}

/// The session keys that our private keys get out of the message. `None` if it names none of our
/// keys and has no hidden recipients either.
fn session_keys(
    recipients: &[PublicKeyEncryptedSessionKey],
    secret: &[SecretKey],
) -> Option<Vec<PlainSessionKey>> {
    let mut parts: Vec<&dyn DecryptionKey> = Vec::new();
    for key in secret.iter().map(|k| &k.key) {
        parts.extend(
            key.secret_subkeys
                .iter()
                .filter(|s| is_present(s.key.secret_params()))
                .map(|s| &s.key as &dyn DecryptionKey),
        );
        if is_present(key.primary_key.secret_params()) {
            parts.push(&key.primary_key);
        }
    }
    parts.retain(|p| p.algorithm().can_encrypt());

    let mut found: Vec<PlainSessionKey> = Vec::new();
    let mut concerned = false;
    let mut attempts = 0;
    // First those that name a key of ours, then those that name nobody.
    for hidden in [false, true] {
        for recipient in recipients {
            let named = |key: &dyn DecryptionKey| match recipient.version() {
                PkeskVersion::V3 => recipient.id().is_ok_and(|id| {
                    if hidden {
                        id.is_wildcard()
                    } else {
                        *id == key.legacy_key_id()
                    }
                }),
                PkeskVersion::V6 => recipient.fingerprint().is_ok_and(|f| match f {
                    Some(f) => !hidden && *f == key.fingerprint(),
                    None => hidden,
                }),
                PkeskVersion::Other(_) => false,
            };
            let kind = if recipient.version() == PkeskVersion::V6 {
                EskType::V6
            } else {
                EskType::V3_4
            };
            for key in &parts {
                if !named(*key) || recipient.algorithm().ok() != Some(key.algorithm()) {
                    continue;
                }
                concerned = true;
                attempts += 1;
                if attempts > MAX_ATTEMPTS || found.len() >= MAX_SESSION_KEYS {
                    return Some(found);
                }
                let Ok(values) = recipient.values() else {
                    continue;
                };
                if let Ok(Ok(key)) = key.decrypt(&Password::empty(), values, kind)
                    && !found.contains(&key)
                {
                    found.push(key);
                }
            }
        }
    }
    concerned.then_some(found)
}

/// The decrypted content of the outermost packet.
struct Layer<'s> {
    reader: Box<dyn BufRead + 's>,
    /// Changes only show at the end.
    checked_late: bool,
    /// Encrypted with a cipher that nobody should use any more.
    outdated: bool,
}

impl<'s> Layer<'s> {
    fn new(header: Header, src: &'s mut dyn BufRead, key: &PlainSessionKey) -> Result<Self, Fail> {
        let mut body = Body::new(src, header);
        let [version] = body.array()?;
        let fits = |alg: SymmetricKeyAlgorithm, key: &[u8]| {
            // rPGP would accept keys that are too long in one of its modes.
            if alg.key_size() != 0 && key.len() == alg.key_size() {
                Ok(())
            } else {
                Err(Fail::Damaged)
            }
        };
        let damaged = |_| Fail::Damaged;
        match (header.tag, version, key) {
            (tag::SEIPD, 1, PlainSessionKey::V3_4 { sym_alg, key }) => {
                fits(*sym_alg, key.as_ref())?;
                use SymmetricKeyAlgorithm as Cipher;
                let outdated = matches!(
                    sym_alg,
                    Cipher::IDEA | Cipher::TripleDES | Cipher::CAST5 | Cipher::Blowfish
                );
                let reader = sym::StreamDecryptor::new(
                    *sym_alg,
                    true,
                    Seipdv1ReadMode::Streaming,
                    key.as_ref(),
                    body,
                );
                Ok(Self {
                    reader: Box::new(reader.map_err(damaged)?),
                    checked_late: true,
                    outdated,
                })
            }
            (tag::SEIPD, 2, PlainSessionKey::V6 { key }) => {
                let [alg, mode, chunk] = body.array()?;
                let salt: [u8; 32] = body.array()?;
                let alg = SymmetricKeyAlgorithm::from(alg);
                fits(alg, key.as_ref())?;
                let chunk = ChunkSize::try_from(chunk).map_err(|_| Fail::Damaged)?;
                let reader = aead::StreamDecryptor::new_rfc9580(
                    alg,
                    mode.into(),
                    chunk,
                    &salt,
                    key.as_ref(),
                    body,
                );
                Ok(Self {
                    reader: Box::new(reader.map_err(|_| Fail::Damaged)?),
                    checked_late: false,
                    outdated: false,
                })
            }
            (tag::GNUPG_AEAD, 1, PlainSessionKey::V3_4 { sym_alg, key }) => {
                let [alg, mode, chunk] = body.array()?;
                let alg = SymmetricKeyAlgorithm::from(alg);
                fits(alg, key.as_ref())?;
                let mode = AeadAlgorithm::from(mode);
                let chunk = ChunkSize::try_from(chunk).map_err(|_| Fail::Damaged)?;
                let mut iv = [0; 16];
                let iv = mode
                    .iv_size()
                    .and_then(|n| iv.get_mut(..n))
                    .ok_or(Fail::Damaged)?;
                body.read_exact(iv)?;
                if alg != *sym_alg {
                    return Err(Fail::Damaged);
                }
                let reader =
                    aead::StreamDecryptor::new_gnupg(alg, mode, chunk, key.as_ref(), iv, body);
                Ok(Self {
                    reader: Box::new(reader.map_err(|_| Fail::Damaged)?),
                    checked_late: false,
                    outdated: false,
                })
            }
            _ => Err(Fail::Damaged),
        }
    }

    /// Reads as much as is needed before any of the content may be used.
    fn check(&mut self) -> io::Result<()> {
        loop {
            let n = self.reader.fill_buf()?.len();
            if n == 0 || !self.checked_late {
                return Ok(());
            }
            self.reader.consume(n);
        }
    }
}

/// Reads the packets of a message that is not (or no longer) encrypted.
struct Walk<'c, 'k> {
    ctx: &'c Context<'k>,
    /// Our keys, if the message was encrypted.
    ours: Option<Vec<Fingerprint>>,
    layers: u8,
    /// Longest decompressed content.
    limit: u64,
}

impl<'c, 'k> Walk<'c, 'k> {
    fn new(ctx: &'c Context<'k>, size: usize, encrypted: bool) -> Self {
        let ours = encrypted.then(|| {
            let all = ctx.secret.iter().map(|k| &k.key);
            all.flat_map(|k| {
                std::iter::once(k.primary_key.fingerprint())
                    .chain(k.secret_subkeys.iter().map(|s| s.key.fingerprint()))
            })
            .collect()
        });
        let limit = (size as u64)
            .saturating_mul(MAX_EXPANSION)
            .clamp(FREE_EXPANSION, MAX_EXPANDED);
        Self {
            ctx,
            ours,
            layers: 0,
            limit,
        }
    }

    fn message(&mut self, src: &mut dyn BufRead, out: &mut dyn Write) -> Result<Verdict, Fail> {
        // Signatures announced before the data and following it, in reverse order.
        let mut announced: Vec<(Option<OnePassSignature>, Option<Hashing>)> = Vec::new();
        // Signatures of the old kind, which precede the data.
        let mut leading: Vec<(Option<Signature>, Option<Hashing>)> = Vec::new();
        let literal = loop {
            let header = next(src)?;
            let count = announced.len() + leading.len();
            match header.tag {
                tag::ONE_PASS if leading.is_empty() && count < MAX_SIGNATURES => {
                    let body = Body::new(src, header).collect(1024)?;
                    let ops = OnePassSignature::try_from_reader(header.for_rpgp()?, &body[..]).ok();
                    let hashing = ops.as_ref().and_then(|ops| {
                        let salt = match ops.version_specific() {
                            OpsVersionSpecific::V6 { salt, .. } => Some(&salt[..]),
                            _ => None,
                        };
                        Hashing::new(ops.hash_algorithm(), salt, ops.typ())
                    });
                    announced.push((ops, hashing));
                }
                tag::SIGNATURE if announced.is_empty() && count < MAX_SIGNATURES => {
                    let sig = read_signature(src, header)?;
                    let hashing = Hashing::for_signature(&sig);
                    leading.push((Some(sig), hashing));
                }
                // Signatures around compressed data are allowed on paper, but programs disagree on
                // what they cover, so nobody makes them.
                tag::COMPRESSED if count == 0 && self.layers < MAX_COMPRESSION_LAYERS => {
                    self.layers += 1;
                    let mut body = Body::new(src, header);
                    let verdict = self.compressed(&mut body, out)?;
                    body.skip()?;
                    end(src)?;
                    return Ok(verdict);
                }
                tag::LITERAL => break header,
                _ => return Err(Fail::Damaged),
            }
        };

        let hashing = announced
            .iter_mut()
            .map(|(_, h)| h)
            .chain(leading.iter_mut().map(|(_, h)| h))
            .flatten();
        copy_literal(Body::new(src, literal), hashing, out)?;

        let mut verdicts = Vec::new();
        for (ops, hashing) in announced.into_iter().rev() {
            let header = next(src)?;
            if header.tag != tag::SIGNATURE {
                return Err(Fail::Damaged);
            }
            let sig = read_signature(src, header)?;
            let hashing = hashing.filter(|_| ops.is_some_and(|ops| ops.matches(&sig)));
            verdicts.push(judge(&sig, hashing, self.ctx, self.ours.as_deref()));
        }
        end(src)?;
        verdicts.extend(leading.into_iter().map(|(sig, hashing)| match sig {
            Some(sig) => judge(&sig, hashing, self.ctx, self.ours.as_deref()),
            None => invalid("The signature is damaged and cannot be checked."),
        }));
        let verdict = best(verdicts);
        let encrypted = self.ours.is_some();
        let security = Security {
            scheme: Some(CryptoScheme::OpenPgp),
            encrypted,
            decrypted: encrypted,
            ..verdict.security
        };
        Ok(Verdict {
            security,
            ..verdict
        })
    }

    fn compressed(&mut self, body: &mut Body<'_>, out: &mut dyn Write) -> Result<Verdict, Fail> {
        let [algorithm] = body.array()?;
        let inner =
            Decompressor::from_algorithm(algorithm.into(), body).map_err(|_| Fail::Damaged)?;
        let limit = self.limit;
        self.message(&mut Limited { inner, left: limit }, out)
    }
}

/// Copies the content of a literal data packet.
fn copy_literal<'h>(
    mut body: Body<'_>,
    hashing: impl Iterator<Item = &'h mut Hashing>,
    out: &mut dyn Write,
) -> Result<(), Fail> {
    // File name and date are not covered by signatures, so they are of no use.
    let [_format, name_len] = body.array()?;
    let mut ignored = [0; 255 + 4];
    let ignored = ignored
        .get_mut(..usize::from(name_len) + 4)
        .ok_or(Fail::Damaged)?;
    body.read_exact(ignored)?;
    let mut hashing: Vec<_> = hashing.collect();
    loop {
        let data = body.fill_buf()?;
        if data.is_empty() {
            return Ok(());
        }
        hashing.iter_mut().for_each(|h| h.update(data));
        out.write_all(data).map_err(|_| Fail::Output)?;
        let n = data.len();
        body.consume(n);
    }
}

/// The next packet that means something.
fn next(src: &mut dyn BufRead) -> io::Result<Header> {
    loop {
        let header = Header::read(src)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        if !header.is_ignorable() {
            return Ok(header);
        }
        Body::new(src, header).skip()?;
    }
}

/// Makes sure that nothing follows. This also is what notices missing chunks at the end of
/// authenticated encryption.
fn end(src: &mut dyn BufRead) -> Result<(), Fail> {
    while let Some(header) = Header::read(src)? {
        if !header.is_ignorable() {
            return Err(Fail::Damaged);
        }
        Body::new(src, header).skip()?;
    }
    Ok(())
}

/// Stops decompression bombs.
struct Limited<R> {
    inner: R,
    left: u64,
}

impl<R: BufRead> BufRead for Limited<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let data = self.inner.fill_buf()?;
        if self.left == 0 && !data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                "decompressed data is too large",
            ));
        }
        let n = data
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        Ok(data.get(..n).unwrap_or_default())
    }

    fn consume(&mut self, n: usize) {
        self.left = self.left.saturating_sub(n as u64);
        self.inner.consume(n);
    }
}

impl<R: BufRead> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

/// The bytes of a message, wherever they come from. A clone continues from the same position.
#[derive(Clone)]
enum Source<'a> {
    Binary(&'a [u8]),
    Armored(armor::Decoder<'a>),
}

impl<'a> Source<'a> {
    fn find(message: &'a [u8]) -> Result<Self> {
        match armor::form(message) {
            armor::Form::Binary => Ok(Self::Binary(message)),
            armor::Form::Armored(block) if block.kind == armor::Kind::Message => {
                Ok(Self::Armored(armor::Decoder::new(block.body)))
            }
            armor::Form::Truncated => Err(Error::crypto(
                "The message is incomplete: its end is missing.",
            )),
            _ => Err(Error::crypto("The message contains no OpenPGP data.")),
        }
    }
}

impl BufRead for Source<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        match self {
            Self::Binary(data) => data.fill_buf(),
            Self::Armored(decoder) => decoder.fill_buf(),
        }
    }

    fn consume(&mut self, n: usize) {
        match self {
            Self::Binary(data) => data.consume(n),
            Self::Armored(decoder) => decoder.consume(n),
        }
    }
}

impl Read for Source<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

/// Why a message cannot be read.
enum Fail {
    Damaged,
    TooLarge,
    /// The caller could not take the data.
    Output,
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::QuotaExceeded {
            Self::TooLarge
        } else {
            Self::Damaged
        }
    }
}

impl From<Fail> for Error {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Damaged => damaged(),
            Fail::TooLarge => {
                Self::crypto("The message was not opened: it would expand to an enormous size.")
            }
            Fail::Output => Self::storage("The decrypted message could not be saved."),
        }
    }
}

fn damaged() -> Error {
    Error::crypto(
        "The message could not be opened. It is damaged, was changed on the way or is meant for someone else.",
    )
}
