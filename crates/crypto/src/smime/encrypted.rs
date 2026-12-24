//! Encryption: `application/pkcs7-mime` with `enveloped-data` or `authEnveloped-data`.

use super::asn1::{
    self, BIT_STRING, Element, Malformed, OCTET_STRING, Reader, Res, SEQUENCE, SET, context,
    context_constructed,
};
use super::cert::{Certificate, Id, OwnCertificate};
use super::cipher::{Cipher, TAG_LEN};
use super::keys::{
    EC, Hash, PrivatePart, PublicPart, RSA, agree_once, derive, read_mask, with_hash,
};
use super::pkcs12::DATA;
use super::signed::{self, SIGNED_DATA};
use super::{Context, Opened};
use crate::Verdict;
use aes::cipher::block_padding::NoPadding;
use aes::cipher::{BlockModeDecrypt as _, KeyInit as _, KeyIvInit as _};
use aes_kw::{KwAes128, KwAes192, KwAes256};
use pr_types::api::{CryptoScheme, Security};
use pr_types::{Error, Result, Timestamp};
use rand::Rng as _;
use rsa::Oaep;
use x509_cert::der::asn1::ObjectIdentifier;
use zeroize::Zeroizing;

/// Most recipients looked at in one message.
const MAX_RECIPIENTS: usize = 4096;
/// Most attempts to decrypt one message. Each costs about as much as reading it once.
const MAX_ATTEMPTS: usize = 64;

const fn id(text: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(text)
}

const ENVELOPED_DATA: ObjectIdentifier = id("1.2.840.113549.1.7.3");
const AUTH_ENVELOPED_DATA: ObjectIdentifier = id("1.2.840.113549.1.9.16.1.23");
const COMPRESSED_DATA: ObjectIdentifier = id("1.2.840.113549.1.9.16.1.9");
const UNKNOWN_METHOD: &str = "The message is encrypted with a method that Postrider does not know.";

const RSA_OAEP: ObjectIdentifier = id("1.2.840.113549.1.1.7");
const AES128_WRAP: ObjectIdentifier = id("2.16.840.1.101.3.4.1.5");
const AES192_WRAP: ObjectIdentifier = id("2.16.840.1.101.3.4.1.25");
const AES256_WRAP: ObjectIdentifier = id("2.16.840.1.101.3.4.1.45");
const TRIPLE_DES_WRAP: ObjectIdentifier = id("1.2.840.113549.1.9.16.3.6");

/// Ways to agree on a key, with the hash that derives it. The variants with a cofactor are the same
/// thing for the curves we know.
const AGREEMENTS: [(ObjectIdentifier, Hash); 8] = [
    (id("1.3.132.1.11.1"), Hash::Sha256),
    (id("1.3.132.1.11.2"), Hash::Sha384),
    (id("1.3.132.1.11.3"), Hash::Sha512),
    (id("1.3.133.16.840.63.0.2"), Hash::Sha1),
    (id("1.3.132.1.14.1"), Hash::Sha256),
    (id("1.3.132.1.14.2"), Hash::Sha384),
    (id("1.3.132.1.14.3"), Hash::Sha512),
    (id("1.3.133.16.840.63.0.3"), Hash::Sha1),
];

/// Who can read a message.
///
/// The message names the certificates of everybody who can read it. Bcc recipients must therefore
/// get a message of their own: encrypt once for To and Cc, and once more for each of them, with
/// nobody else in `others`.
#[derive(Debug, Clone, Copy)]
pub struct Recipients<'a> {
    /// The certificate of the sender. Always included: without it the sent copy would be unreadable.
    pub own: &'a Certificate,
    /// The certificates of everybody else. The sender may be among them.
    pub others: &'a [&'a Certificate],
}

/// An encrypted message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encrypted {
    /// Body of the `application/pkcs7-mime` message, before it is encoded.
    pub der: Vec<u8>,
    /// Value of the `smime-type` parameter.
    pub smime_type: &'static str,
}

/// Encrypts `data`, a complete MIME entity. Sign it before if it should be signed.
///
/// Uses AES-256-GCM, which notices every change, if the programs of all recipients announced that
/// they read it, else AES-256-CBC. Fails if it cannot be encrypted to every single recipient.
pub fn encrypt(data: &[u8], to: &Recipients<'_>, now: Timestamp) -> Result<Encrypted> {
    let modern = to.others.iter().all(|cert| cert.modern);
    let mut key = Zeroizing::new([0; 32]);
    rand::rng().fill_bytes(&mut *key);

    let mut done: Vec<&Certificate> = Vec::new();
    let mut infos = Vec::new();
    for cert in std::iter::once(&to.own).chain(to.others) {
        if done.contains(cert) {
            continue;
        }
        let info = match cert.unfit_to_encrypt(now) {
            Some(problem) => Err(problem),
            None => recipient(cert, &key).ok_or_else(|| "has a key that does not work".into()),
        };
        infos.push(info.map_err(|problem| {
            let name = cert.fingerprint();
            let end = name.get(name.len().saturating_sub(8)..).unwrap_or_default();
            Error::crypto(format!(
                "The message was not encrypted. The certificate {end} {problem}."
            ))
        })?);
        done.push(cert);
    }

    let cipher = Cipher::aes256(modern);
    // Version 0 stands for messages that only have recipients with RSA keys.
    let version = if modern || infos.iter().all(|info| info.first() == Some(&SEQUENCE)) {
        0
    } else {
        2
    };
    let before = [asn1::number(version), asn1::set(infos)].concat();
    // Holds the place of the tag, which is not known yet.
    let after = if modern {
        asn1::octets(&[0; TAG_LEN])
    } else {
        Vec::new()
    };
    let content = [asn1::oid(DATA), cipher.algorithm()].concat();
    let kind = asn1::oid(if modern {
        AUTH_ENVELOPED_DATA
    } else {
        ENVELOPED_DATA
    });
    let len = cipher.encrypted_len(data.len());
    let (head, mut tail) = asn1::around(
        len,
        &[
            (SEQUENCE, &kind, &[]),
            (context_constructed(0), &[], &[]),
            (SEQUENCE, &before, &after),
            (SEQUENCE, &content, &[]),
            (context(0), &[], &[]),
        ],
    );
    let mut der = Vec::with_capacity(head.len() + len + tail.len());
    der.extend_from_slice(&head);
    der.extend_from_slice(data);
    let failed = || Error::internal("Encrypting failed unexpectedly.");
    let tag = cipher
        .encrypt(&key, &mut der, head.len())
        .ok_or_else(failed)?;
    let start = tail.len().checked_sub(tag.len()).ok_or_else(failed)?;
    tail.get_mut(start..)
        .ok_or_else(failed)?
        .copy_from_slice(&tag);
    der.extend_from_slice(&tail);
    Ok(Encrypted {
        der,
        smime_type: if modern {
            "authEnveloped-data"
        } else {
            "enveloped-data"
        },
    })
}

/// `RecipientInfo`: the key of the message, encrypted to one certificate.
fn recipient(cert: &Certificate, key: &[u8; 32]) -> Option<Vec<u8>> {
    if let PublicPart::Rsa(rsa) = &cert.facts.key {
        // OAEP would be better, but many programs cannot read it.
        let encrypted = rsa.pkcs1v15_encrypt_with_rng(&mut rand::rng(), key).ok()?;
        let algorithm = asn1::algorithm(RSA, &[asn1::NULL, 0]);
        return Some(asn1::sequence(&[
            &asn1::number(0),
            &cert.id(),
            &algorithm,
            &asn1::octets(&encrypted),
        ]));
    }
    let (_, hash) = cert.facts.key.curve()?;
    let (point, secret) = agree_once(&cert.facts.key)?;
    let (scheme, _) = AGREEMENTS.iter().find(|(_, h)| *h == hash)?;
    let wrap = asn1::algorithm(AES256_WRAP, &[]);
    let wrapping = derive(hash, &secret, &shared_info(&wrap, None, 32), 32);
    let mut buffer = [0; 40];
    let wrapped = KwAes256::new_from_slice(&wrapping)
        .ok()?
        .wrap_key(key, &mut buffer)
        .ok()?;
    let point = asn1::element(BIT_STRING, &[&[0], &point]);
    let originator = asn1::element(context_constructed(1), &[&asn1::algorithm(EC, &[]), &point]);
    let keys = asn1::sequence(&[&asn1::sequence(&[&cert.id(), &asn1::octets(wrapped)])]);
    Some(asn1::element(
        context_constructed(1),
        &[
            &asn1::number(3),
            &asn1::element(context_constructed(0), &[&originator]),
            &asn1::algorithm(*scheme, &wrap),
            &keys,
        ],
    ))
}

/// `ECC-CMS-SharedInfo` (RFC 5753), which ties a derived key to its use.
fn shared_info(wrap: &[u8], extra: Option<&[u8]>, key_len: usize) -> Vec<u8> {
    let extra = extra
        .map(|extra| asn1::element(context_constructed(0), &[&asn1::octets(extra)]))
        .unwrap_or_default();
    let bits = (key_len as u32 * 8).to_be_bytes();
    asn1::sequence(&[
        wrap,
        &extra,
        &asn1::element(context_constructed(2), &[&asn1::octets(&bits)]),
    ])
}

/// Opens an `application/pkcs7-mime` message: decrypts it, or takes the content out of a signed one
/// and checks the signature.
///
/// What was encrypted is usually signed on its own inside, see [`Verdict::with_content`].
///
/// Most programs encrypt without protection against changes, so somebody on the way can alter such
/// a message, although not read it. What keeps this from becoming a leak is that nothing in a
/// decrypted message is ever loaded from the network.
pub fn open(message: &[u8], ctx: &Context<'_>) -> Result<Opened> {
    let damaged = |_| Error::crypto("The message is damaged and cannot be opened.");
    let mut outer = Reader::new(message).sequence().map_err(damaged)?;
    let authenticated = match outer.oid().map_err(damaged)? {
        SIGNED_DATA => return signed::open(message, ctx),
        ENVELOPED_DATA => false,
        AUTH_ENVELOPED_DATA => true,
        COMPRESSED_DATA => {
            return Err(Error::unsupported(
                "The message is compressed in a way that Postrider cannot open.",
            ));
        }
        _ => {
            return Err(Error::unsupported(
                "The message has an unknown kind of S/MIME content.",
            ));
        }
    };
    let enveloped = Enveloped::read(outer, authenticated).map_err(damaged)?;
    if enveloped.kind != DATA {
        return Err(Error::unsupported(
            "The message contains something other than mail.",
        ));
    }
    let Some(cipher) = enveloped
        .cipher
        .as_ref()
        .filter(|c| c.is_authenticated() == authenticated)
    else {
        return Err(Error::unsupported(UNKNOWN_METHOD));
    };

    let mut search = Search {
        enveloped: &enveloped,
        cipher,
        own: ctx.own,
        attempts: 0,
        outcome: Outcome::NotForUs,
    };
    let mut recipients = enveloped.recipients;
    for _ in 0..MAX_RECIPIENTS {
        let Ok(info) = recipients.next() else { break };
        // One that makes no sense must not keep us from finding ours.
        let _ = match info.tag {
            SEQUENCE => search.transported(info.reader()),
            KEY_AGREEMENT => search.agreed(info.reader()),
            // A secret or password that was agreed on in some other way.
            _ => Ok(()),
        };
        if search.is_over() {
            break;
        }
    }
    let data = match search.outcome {
        Outcome::Opened(data) => data,
        // Why it failed must not become known to the sender, who could learn the content by sending
        // many variants. So there is one answer for a key that does not fit, bad padding and the
        // rest.
        Outcome::Failed => {
            return Err(Error::crypto(
                "The message could not be opened. It is damaged, was changed on the way or is meant for someone else.",
            ));
        }
        Outcome::Unknown => return Err(Error::unsupported(UNKNOWN_METHOD)),
        Outcome::NotForUs => {
            return Err(Error::crypto(
                "The message is encrypted, but not to any of your certificates.",
            ));
        }
    };
    let problem = cipher
        .is_outdated()
        .then(|| "The sender used an outdated kind of encryption.".into());
    let security = Security {
        scheme: Some(CryptoScheme::Smime),
        encrypted: true,
        problem,
        ..Default::default()
    };
    Ok(Opened {
        data,
        verdict: Verdict {
            security,
            signed_at: None,
        },
        certificate: None,
    })
}

/// `EnvelopedData` or `AuthEnvelopedData`
struct Enveloped<'a> {
    recipients: Reader<'a>,
    kind: ObjectIdentifier,
    cipher: Option<Cipher>,
    content: Element<'a>,
    /// What is authenticated along with the content.
    header: Vec<u8>,
    tag: &'a [u8],
}

type Key = Zeroizing<Vec<u8>>;

impl<'a> Enveloped<'a> {
    fn read(mut outer: Reader<'a>, authenticated: bool) -> Res<Self> {
        let mut fields = outer.take(context_constructed(0))?.reader().sequence()?;
        fields.number()?;
        fields.optional(context_constructed(0))?;
        let recipients = fields.take(SET)?.reader();
        let mut content = fields.sequence()?;
        let kind = content.oid()?;
        let cipher = Cipher::read(content.sequence()?)?;
        let content = content.string(context(0))?;
        let (mut header, mut tag) = (Vec::new(), &[][..]);
        if authenticated {
            if let Some(attributes) = fields.optional(context_constructed(1))? {
                header = Element {
                    tag: SET,
                    ..attributes
                }
                .to_der()?;
            }
            tag = fields.take(OCTET_STRING)?.content;
        }
        Ok(Self {
            recipients,
            kind,
            cipher,
            content,
            header,
            tag,
        })
    }

    fn decrypt(&self, cipher: &Cipher, key: &[u8]) -> Option<Vec<u8>> {
        let mut data = Vec::with_capacity(self.content.content.len());
        self.content
            .pieces(&mut |piece| data.extend_from_slice(piece))
            .ok()?;
        cipher.decrypt(key, &mut data, &self.header, self.tag)?;
        Some(data)
    }
}

const KEY_AGREEMENT: u8 = context_constructed(1);

/// Who one entry is for.
fn recipient_id(fields: &mut Reader<'_>) -> Res<Id> {
    if let Some(key) = fields.optional(context(0))? {
        return Ok(Id::Key(key.content.to_vec()));
    }
    if let Some(key) = fields.optional(context_constructed(0))? {
        return Ok(Id::Key(key.reader().take(OCTET_STRING)?.content.to_vec()));
    }
    Id::issued(fields.sequence()?)
}

/// How far the search for a key got. Later is better.
enum Outcome {
    NotForUs,
    /// It is for us, but in a way we do not know.
    Unknown,
    Failed,
    Opened(Vec<u8>),
}

/// Looks for a private key that opens a message.
struct Search<'a> {
    enveloped: &'a Enveloped<'a>,
    cipher: &'a Cipher,
    own: &'a [OwnCertificate],
    attempts: usize,
    outcome: Outcome,
}

/// The method to encrypt the key is not known.
struct Unknown;

impl From<Malformed> for Unknown {
    fn from(_: Malformed) -> Self {
        Self
    }
}

impl<'a> Search<'a> {
    fn is_over(&self) -> bool {
        matches!(self.outcome, Outcome::Opened(_)) || self.attempts >= MAX_ATTEMPTS
    }

    /// Those of our certificates that an entry means.
    fn named(&self, id: &Id) -> impl Iterator<Item = &'a OwnCertificate> + use<'a> {
        let named: Vec<_> = self
            .own
            .iter()
            .filter(|own| own.cert.facts.is(id))
            .collect();
        named.into_iter()
    }

    fn attempt(&mut self, key: Result<Option<Key>, Unknown>) {
        if self.is_over() {
            return;
        }
        self.attempts += 1;
        let data = match key {
            Ok(key) => key.and_then(|key| self.enveloped.decrypt(self.cipher, &key)),
            Err(Unknown) => {
                if matches!(self.outcome, Outcome::NotForUs) {
                    self.outcome = Outcome::Unknown;
                }
                return;
            }
        };
        self.outcome = data.map_or(Outcome::Failed, Outcome::Opened);
    }

    /// `KeyTransRecipientInfo`: the key is encrypted with RSA.
    fn transported(&mut self, mut fields: Reader<'_>) -> Res<()> {
        fields.number()?;
        let id = recipient_id(&mut fields)?;
        let algorithm = fields.sequence()?;
        let encrypted = fields.string(OCTET_STRING)?.octets()?;
        for own in self.named(&id) {
            self.attempt(match &own.key {
                PrivatePart::Rsa(key) => rsa_decrypt(key, algorithm, &encrypted),
                _ => Err(Unknown),
            });
        }
        Ok(())
    }

    /// `KeyAgreeRecipientInfo`: the key is encrypted with one that both sides can compute.
    fn agreed(&mut self, mut fields: Reader<'_>) -> Res<()> {
        fields.number()?;
        let originator = fields.take(context_constructed(0))?.reader();
        let extra = match fields.optional(context_constructed(1))? {
            Some(field) => Some(field.reader().string(OCTET_STRING)?.octets()?),
            None => None,
        };
        let agreement = Agreement::read(originator, extra.as_deref(), fields.sequence()?);
        let mut keys = fields.sequence()?;
        for _ in 0..MAX_RECIPIENTS {
            if keys.is_empty() {
                break;
            }
            let mut entry = keys.sequence()?;
            let id = recipient_id(&mut entry)?;
            let wrapped = entry.string(OCTET_STRING)?.octets()?;
            for own in self.named(&id) {
                self.attempt(match &agreement {
                    Ok(agreement) => Ok(agreement.unwrap(&own.key, &wrapped)),
                    Err(Unknown) => Err(Unknown),
                });
            }
        }
        Ok(())
    }
}

fn rsa_decrypt(
    key: &rsa::PrivateKey,
    mut algorithm: Reader<'_>,
    encrypted: &[u8],
) -> Result<Option<Key>, Unknown> {
    let mut rng = rand::rng();
    let id = algorithm.oid()?;
    if id == RSA {
        // With bad padding this returns random bytes, which leads to the same error as any other
        // wrong key.
        return Ok(key
            .pkcs1v15_decrypt_with_rng(&mut rng, encrypted)
            .ok()
            .map(Zeroizing::new));
    }
    if id != RSA_OAEP {
        return Err(Unknown);
    }
    let (mut hash, mut mask, mut label) = (Some(Hash::Sha1), Some(Hash::Sha1), Vec::new());
    if let Some(parameters) = algorithm.optional(SEQUENCE)? {
        let mut parameters = parameters.reader();
        if let Some(field) = parameters.optional(context_constructed(0))? {
            hash = Hash::from_id(field.reader().sequence()?.oid()?);
        }
        if let Some(field) = parameters.optional(context_constructed(1))? {
            mask = read_mask(field.reader())?;
        }
        if let Some(field) = parameters.optional(context_constructed(2))? {
            let mut source = field.reader().sequence()?;
            source.oid()?;
            label = source.take(OCTET_STRING)?.content.to_vec();
        }
    }
    let (Some(hash), Some(mask)) = (hash, mask) else {
        return Err(Unknown);
    };
    let decrypted = with_hash!(hash, D => with_hash!(mask, M => {
        let padding = Oaep::<D, M>::new_with_mgf_hash_and_label(label);
        key.decrypt_blinded(&mut rng, padding, encrypted)
    }));
    Ok(decrypted.ok().map(Zeroizing::new))
}

/// How the sender and a recipient arrive at a common key.
struct Agreement<'a> {
    /// The fresh key of the sender.
    point: &'a [u8],
    hash: Hash,
    info: Vec<u8>,
    wrap: Wrap,
}

#[derive(Clone, Copy)]
enum Wrap {
    /// With the length of the key in bytes.
    Aes(usize),
    TripleDes,
}

impl<'a> Agreement<'a> {
    fn read(
        mut originator: Reader<'a>,
        extra: Option<&[u8]>,
        mut algorithm: Reader<'_>,
    ) -> Result<Self, Unknown> {
        // The other forms name a certificate of the sender instead of a fresh key.
        let mut key = originator.take(context_constructed(1))?.reader();
        key.sequence()?;
        let point = key.take(BIT_STRING)?.bits()?;
        let scheme = algorithm.oid()?;
        let (_, hash) = AGREEMENTS
            .iter()
            .find(|(known, _)| *known == scheme)
            .ok_or(Unknown)?;
        let wrapping = algorithm.take(SEQUENCE)?;
        let (wrap, len) = match wrapping.reader().oid()? {
            AES128_WRAP => (Wrap::Aes(16), 16),
            AES192_WRAP => (Wrap::Aes(24), 24),
            AES256_WRAP => (Wrap::Aes(32), 32),
            TRIPLE_DES_WRAP => (Wrap::TripleDes, 24),
            _ => return Err(Unknown),
        };
        Ok(Self {
            point,
            hash: *hash,
            info: shared_info(&wrapping.to_der()?, extra, len),
            wrap,
        })
    }

    /// The key of the message, if `ours` is the private key it is meant for.
    fn unwrap(&self, ours: &PrivatePart, wrapped: &[u8]) -> Option<Key> {
        let secret = ours.agree(self.point)?;
        let len = match self.wrap {
            Wrap::Aes(len) => len,
            Wrap::TripleDes => {
                return unwrap_triple_des(&derive(self.hash, &secret, &self.info, 24), wrapped);
            }
        };
        let key = derive(self.hash, &secret, &self.info, len);
        let mut out = Zeroizing::new(vec![
            0;
            wrapped
                .len()
                .checked_sub(8)
                .filter(|len| (1..=128).contains(len))?
        ]);
        match len {
            16 => KwAes128::new_from_slice(&key)
                .ok()?
                .unwrap_key(wrapped, &mut out)
                .ok()?,
            24 => KwAes192::new_from_slice(&key)
                .ok()?
                .unwrap_key(wrapped, &mut out)
                .ok()?,
            _ => KwAes256::new_from_slice(&key)
                .ok()?
                .unwrap_key(wrapped, &mut out)
                .ok()?,
        };
        Some(out)
    }
}

/// The key wrap of RFC 3217, for messages from the time before AES.
fn unwrap_triple_des(key: &[u8], wrapped: &[u8]) -> Option<Key> {
    const IV: [u8; 8] = [0x4a, 0xdd, 0xa2, 0x2c, 0x79, 0xe8, 0x21, 0x05];
    let mut data = Zeroizing::new(<[u8; 40]>::try_from(wrapped).ok()?);
    let decrypt = |iv: &[u8], data: &mut [u8]| {
        let cipher = cbc::Decryptor::<des::TdesEde3>::new_from_slices(key, iv).ok()?;
        cipher.decrypt_padded::<NoPadding>(data).ok().map(|_| ())
    };
    decrypt(&IV, &mut *data)?;
    data.reverse();
    let (iv, rest) = data.split_first_chunk_mut::<8>()?;
    decrypt(iv, rest)?;
    let (key, check) = rest.split_at_checked(24)?;
    Hash::Sha1
        .of(key)
        .starts_with(check)
        .then(|| Zeroizing::new(key.to_vec()))
}
