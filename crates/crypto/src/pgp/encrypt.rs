//! Writing encrypted messages.

use super::armor::CrlfWriter;
use super::key::{PublicKey, SecretKey, hash_for, internal, signature_by};
use super::policy::{Part, View};
use pgp::composed::{ArmorOptions, MessageBuilder, SubpacketConfig};
use pgp::crypto::aead::{AeadAlgorithm, ChunkSize};
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{SignatureType, SubpacketData};
use pgp::types::{CompressionAlgorithm, KeyDetails, Password};
use pr_types::{Error, Result, Timestamp};
use std::io::{Read, Write};

/// Messages shorter than this are not compressed. For them the size could tell an observer
/// something about the content, and there is little to gain. Attachments, however, grow by a third
/// in MIME, which compression takes back, and providers limit the size.
const COMPRESS_FROM: usize = 64 << 10;

/// Who can read a message.
///
/// The message names the keys of everybody who can read it. Bcc recipients must therefore get a
/// message of their own: encrypt once for To and Cc, and once more for each of them, with nobody
/// else in `others`. OpenPGP could leave the names out instead, but everyone would still see how
/// many hidden recipients there are, and not every program can read such messages.
#[derive(Debug, Clone, Copy)]
pub struct Recipients<'a> {
    /// The key of the sender. Always included: without it the sent copy would be unreadable.
    pub own: &'a PublicKey,
    /// The keys of everybody else. The sender may be among them.
    pub others: &'a [&'a PublicKey],
}

/// Encrypts `data`, usually a complete MIME entity, and signs it if a key is given.
///
/// Returns armored text with CRLF, the body of the `application/octet-stream` part of
/// `multipart/encrypted` (RFC 3156). Fails if it cannot be encrypted to every single recipient.
pub fn encrypt(
    data: &[u8],
    to: &Recipients<'_>,
    sign: Option<&SecretKey>,
    now: Timestamp,
) -> Result<String> {
    let mut out = Vec::with_capacity(data.len() / 2 * 3 + 4096);
    encrypt_to(&mut &*data, to, sign, now, &mut out)?;
    String::from_utf8(out).map_err(internal)
}

/// Like [`encrypt`], but reads and writes piece by piece so that memory use does not depend on the
/// size.
// Not generic: everything below it, ten ciphers included, would be compiled for each type.
pub fn encrypt_to(
    data: &mut dyn Read,
    to: &Recipients<'_>,
    sign: Option<&SecretKey>,
    now: Timestamp,
    out: &mut dyn Write,
) -> Result<()> {
    let mut keys: Vec<(View<'_>, Part<'_>)> = Vec::new();
    for cert in std::iter::once(&to.own).chain(to.others) {
        if keys
            .iter()
            .any(|(v, _)| v.cert.primary_key.fingerprint() == cert.cert.primary_key.fingerprint())
        {
            continue;
        }
        let view = cert.view(now);
        let key = view.encryption_key(now).map_err(|problem| {
            let name = cert.fingerprint();
            let end = name.get(name.len().saturating_sub(8)..).unwrap_or_default();
            Error::crypto(format!(
                "The message was not encrypted. With the key {end} there is a problem: {problem}."
            ))
        })?;
        keys.push((view, key));
    }

    let mut start = Vec::new();
    data.take(COMPRESS_FROM as u64)
        .read_to_end(&mut start)
        .map_err(|_| unreadable())?;
    let large = start.len() >= COMPRESS_FROM;
    let mut rng = rand::rng();
    let mut builder = MessageBuilder::from_reader("", start.chain(data));

    // The compression every program knows. Whoever states preferences without it does not want it.
    let compression = CompressionAlgorithm::ZIP;
    let wanted = keys.iter().all(|(v, _)| {
        let preferences = v
            .main
            .map(|s| s.preferred_compression_algs())
            .unwrap_or_default();
        preferences.is_empty() || preferences.contains(&compression)
    });
    if large && wanted {
        builder.compression(compression);
    }

    if let Some(key) = sign {
        let signer = key.signer(now).map_err(Error::crypto)?;
        // Naming the recipients inside the signature keeps one of them from passing the signed
        // content on as if it had been written to someone else.
        let named = keys.iter().map(|(v, _)| v.cert.primary_key.fingerprint());
        let config = signature_by(
            signer,
            SignatureType::Binary,
            now,
            named.map(SubpacketData::IntendedRecipientFingerprint),
        )?;
        let subpackets = SubpacketConfig::UserDefined {
            hashed: config.hashed_subpackets,
            unhashed: config.unhashed_subpackets,
        };
        builder.sign_with_subpackets(signer, Password::empty(), hash_for(signer), subpackets);
    }

    // Both kinds of encryption are safe. The newer one is only used if everybody announces it.
    let modern = keys.iter().all(|(v, _)| {
        v.main
            .and_then(|s| s.features())
            .is_some_and(|f| f.seipd_v2())
    });
    let options = ArmorOptions {
        headers: None,
        include_checksum: !modern,
    };
    let out = CrlfWriter(out);
    macro_rules! finish {
        ($builder:expr) => {{
            let mut builder = $builder;
            for (_, key) in &keys {
                let result = match key {
                    Part::Primary(k) => builder.encrypt_to_key(&mut rng, k),
                    Part::Subkey(k) => builder.encrypt_to_key(&mut rng, k),
                };
                result.map_err(internal)?;
            }
            builder.to_armored_writer(&mut rng, options, out)
        }};
    }
    let result = if modern {
        finish!(builder.seipd_v2(
            &mut rng,
            SymmetricKeyAlgorithm::AES256,
            AeadAlgorithm::Ocb,
            ChunkSize::C256KiB
        ))
    } else {
        finish!(builder.seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256))
    };
    // Everything that depends on keys has succeeded by now.
    result.map_err(|_| unreadable())
}

fn unreadable() -> Error {
    Error::storage("The message could not be read or written while encrypting it.")
}
