//! Opening messages: what is in the encryption, and who signed it.
//!
//! What a signature proves is decided by `pr-crypto`. Decided here is which layers of a message count:
//! the outermost, and a signature directly inside the encryption. Anything deeper is somebody else's
//! message, and to decrypt that in place would be a way to have it quoted back to whoever sent it.

use super::learn::{self, Learned};
use super::ring::{self, Known, Own};
use super::{Opened, Show, authorities, canonical, identities};
use crate::compute::compute;
use crate::session::Session;
use bytes::Bytes;
use pr_crypto::autocrypt::Standing;
use pr_crypto::pgp::{self, PublicKey, SecretKey};
use pr_crypto::smime::{self, Certificate, Checked, Roots};
use pr_crypto::{Verdict, pgp::Segment};
use pr_mime::Protection;
use pr_store::StoredKey;
use pr_types::api::{CryptoScheme, KeyTrust, Security, SignatureState};
use pr_types::{Error, MessageHeaders, Result, Timestamp};
use std::cell::{OnceCell, RefCell};
use std::sync::Arc;
use tokio::runtime::Handle;

pub(super) async fn open(
    s: &Arc<Session>,
    headers: &MessageHeaders,
    raw: Bytes,
    protection: &Protection,
    learn: bool,
) -> Opened {
    let result = match Reader::new(s, headers).await {
        Ok(reader) => {
            let protection = protection.clone();
            compute(move || reader.read(&raw, &protection)).await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok((opened, learned)) => {
            if learn {
                learn::from_message(s, headers, learned);
            }
            opened
        }
        Err(e) => Opened {
            show: Show::Message,
            security: interrupted(protection, &e),
        },
    }
}

/// Not the message is to blame, but we were unable to look at it.
fn interrupted(protection: &Protection, e: &Error) -> Security {
    let (scheme, encrypted) = match protection {
        Protection::Signed { scheme, .. } => (*scheme, false),
        Protection::Encrypted { .. } => (CryptoScheme::OpenPgp, true),
        Protection::Smime { kind, .. } => (CryptoScheme::Smime, !is_only_signed(kind.as_deref())),
        Protection::InlinePgp { encrypted, .. } => (CryptoScheme::OpenPgp, *encrypted),
    };
    Security {
        scheme: Some(scheme),
        encrypted,
        signature: if encrypted {
            SignatureState::None
        } else {
            SignatureState::UnknownKey
        },
        problem: Some(e.message.clone()),
        ..Security::default()
    }
}

/// By `smime-type`. Without one it is usually encrypted.
fn is_only_signed(kind: Option<&str>) -> bool {
    matches!(kind, Some("signed-data" | "certs-only" | "compressed-data"))
}
fn is_encrypted(kind: Option<&str>) -> bool {
    matches!(kind, Some("enveloped-data" | "authenveloped-data"))
}

/// Everything that is needed to read a message, for a thread on which nobody can be asked for more.
struct Reader {
    session: Arc<Session>,
    store: Handle,
    own: Arc<Own>,
    /// The address in From. Without one it is empty and belongs to no key.
    from: String,
    /// There are other addresses in From.
    several: bool,
    /// The keys and certificates known for this address.
    sender: Vec<StoredKey>,
    /// Fingerprints of those whose private part is here although they are not the user's, nor verified.
    borrowed: Vec<String>,
    now: Timestamp,
    // Made of the above when they are needed.
    keys: OnceCell<Vec<(PublicKey, KeyTrust)>>,
    certificates: OnceCell<Vec<(Certificate, KeyTrust)>>,
    roots: OnceCell<Roots>,
    /// Fingerprints of keys that the user rejected.
    rejected: RefCell<Vec<String>>,
}

/// A message without its outermost layer.
struct Layer {
    show: Show,
    verdict: Verdict,
    /// From the signature, if it is good.
    certificate: Option<Certificate>,
}

impl Layer {
    fn new(show: Show, verdict: Verdict) -> Self {
        Self {
            show,
            verdict,
            certificate: None,
        }
    }
    /// It cannot be read, and here is why.
    fn closed(scheme: CryptoScheme, e: &Error) -> Self {
        Self::new(Show::Message, Verdict::unreadable(scheme, e))
    }
}

impl Reader {
    async fn new(s: &Arc<Session>, headers: &MessageHeaders) -> Result<Self> {
        let mut from: Vec<String> = headers.from.iter().map(|a| canonical(&a.email)).collect();
        from.dedup();
        let several = from.len() > 1;
        let from = from.into_iter().next().unwrap_or_default();
        let sender = s.store.keys_for(vec![from.clone()]).await?;
        let rejected = sender.iter().filter(|k| k.key.trust == KeyTrust::Rejected);
        let rejected = RefCell::new(rejected.map(|k| k.key.fingerprint.clone()).collect());
        let borrowed = borrowed(s, &sender, &from).await?;
        Ok(Self {
            session: s.clone(),
            store: Handle::current(),
            own: ring::own(s).await?,
            from,
            several,
            sender,
            borrowed,
            now: s.now(),
            keys: OnceCell::new(),
            certificates: OnceCell::new(),
            roots: OnceCell::new(),
            rejected,
        })
    }

    fn read(&self, raw: &[u8], protection: &Protection) -> (Opened, Learned) {
        let layer = match protection {
            Protection::Signed {
                scheme,
                signed,
                signature,
                whole,
                ..
            } => {
                let Checked {
                    verdict,
                    certificate,
                } = self.check(raw, *scheme, signed, signature);
                let verdict = if *whole {
                    verdict
                } else {
                    verdict.for_a_part()
                };
                Layer {
                    show: Show::Message,
                    verdict,
                    certificate,
                }
            }
            Protection::Encrypted { data } => {
                let message = pr_mime::part_bytes(raw, data).ok_or_else(damaged);
                match message.and_then(|m| self.pgp(&self.own.pgp, |ctx| pgp::decrypt(&m, ctx))) {
                    Ok(d) => self.content(d.data, d.verdict),
                    Err(e) => Layer::closed(CryptoScheme::OpenPgp, &e),
                }
            }
            Protection::Smime { data, kind } => self.smime(raw, data, kind.as_deref()),
            Protection::InlinePgp {
                part,
                encrypted,
                whole,
            } => self.inline(raw, part, *encrypted, *whole),
        };
        self.judge(layer)
    }

    /// A signature next to what it covers.
    fn check(&self, raw: &[u8], scheme: CryptoScheme, signed: &str, signature: &str) -> Checked {
        let parts = pr_mime::part_raw(raw, signed).zip(pr_mime::part_bytes(raw, signature));
        let Some((data, signature)) = parts else {
            let problem = "The signature is damaged and cannot be checked.";
            return Checked {
                verdict: invalid(scheme, problem),
                certificate: None,
            };
        };
        match scheme {
            CryptoScheme::OpenPgp => {
                let verdict = self.pgp(&self.own.pgp, |ctx| {
                    pgp::verify_detached(data, &signature, ctx)
                });
                Checked {
                    verdict,
                    certificate: None,
                }
            }
            CryptoScheme::Smime => smime::verify_detached(data, &signature, &self.certificates()),
        }
    }

    /// `application/pkcs7-mime` can be anything.
    fn smime(&self, raw: &[u8], part: &str, kind: Option<&str>) -> Layer {
        let message = pr_mime::part_bytes(raw, part).ok_or_else(damaged);
        match message.and_then(|m| smime::open(&m, &self.certificates())) {
            Ok(o) if o.verdict.security.encrypted => self.content(o.data, o.verdict),
            Ok(o) => Layer {
                show: Show::Entity(o.data.into()),
                verdict: o.verdict,
                certificate: o.certificate,
            },
            // A bundle of certificates says so, and nothing is wrong with it.
            Err(e) if e.kind == pr_types::ErrorKind::Invalid => {
                let mut verdict = Verdict::unreadable(CryptoScheme::Smime, &e);
                verdict.security.encrypted = false;
                Layer::new(Show::Message, verdict)
            }
            Err(e) if is_only_signed(kind) => {
                Layer::new(Show::Message, invalid(CryptoScheme::Smime, &e.message))
            }
            Err(e) => Layer::closed(CryptoScheme::Smime, &e),
        }
    }

    /// What was in the encryption. It may be signed on its own.
    fn content(&self, data: Vec<u8>, verdict: Verdict) -> Layer {
        let data = Bytes::from(data);
        let kind = pr_mime::parse_headers(&data).content_type;
        let kind = kind.as_deref().unwrap_or_default();
        let may_be_signed = matches!(
            kind,
            "multipart/signed" | "application/pkcs7-mime" | "application/x-pkcs7-mime"
        );
        if verdict.security.signature != SignatureState::None || !may_be_signed {
            return Layer::new(Show::Entity(data), verdict);
        }
        match pr_mime::parse_message(&data).protection {
            Some(Protection::Signed {
                scheme,
                signed,
                signature,
                whole: true,
                ..
            }) => {
                let inner = self.check(&data, scheme, &signed, &signature);
                // Exactly what the signature covers, and nothing that somebody put around it.
                let shown = pr_mime::part_raw(&data, &signed).map(|part| data.slice_ref(part));
                Layer {
                    show: Show::Entity(shown.unwrap_or(data)),
                    verdict: verdict.with_content(inner.verdict),
                    certificate: inner.certificate,
                }
            }
            Some(Protection::Smime { data: part, kind }) if !is_encrypted(kind.as_deref()) => {
                match self.smime(&data, &part, kind.as_deref()) {
                    Layer {
                        show: show @ Show::Entity(_),
                        verdict: inner,
                        certificate,
                    } if !inner.security.encrypted => Layer {
                        show,
                        verdict: verdict.with_content(inner),
                        certificate,
                    },
                    // Encrypted once more without saying so, or damaged: an attachment.
                    _ => Layer::new(Show::Entity(data), verdict),
                }
            }
            _ => Layer::new(Show::Entity(data), verdict),
        }
    }

    /// OpenPGP blocks in the text.
    fn inline(&self, raw: &[u8], part: &str, encrypted: bool, whole: bool) -> Layer {
        let text = pr_mime::part_bytes(raw, part).unwrap_or_default();
        // Without a key a block among other text stays closed.
        let secret = if whole { &self.own.pgp[..] } else { &[] };
        let Some(inline) = self.pgp(secret, |ctx| pgp::read_inline(&text, ctx)) else {
            return if encrypted {
                Layer::closed(CryptoScheme::OpenPgp, &damaged())
            } else {
                Layer::new(
                    Show::Message,
                    invalid(
                        CryptoScheme::OpenPgp,
                        "The signature is damaged and cannot be checked.",
                    ),
                )
            };
        };
        let mut verdict = inline.verdict;
        if encrypted && whole {
            if !verdict.security.decrypted {
                return Layer::new(Show::Message, verdict);
            }
        } else if inline
            .segments
            .iter()
            .any(|s| matches!(s, Segment::Closed(_)))
        {
            verdict.security.encrypted = false;
            verdict.security.problem =
                Some("A part of this message is encrypted. You can open it on its own.".into());
        }
        // Whoever only sees the text would take attachments for signed as well.
        let alone = whole && pr_mime::parse_message(raw).parts.len() == 1;
        Layer::new(
            Show::Pieces {
                part: part.to_owned(),
                pieces: inline.segments,
            },
            if alone { verdict } else { verdict.for_a_part() },
        )
    }

    /// What all of this means for the user, and what can be learned from it.
    fn judge(&self, layer: Layer) -> (Opened, Learned) {
        let Layer {
            show,
            verdict,
            certificate,
        } = layer;
        let mut security = verdict.security;
        security.signed_at = verdict.signed_at;
        security.decrypted = security.encrypted && !matches!(show, Show::Message);
        let good = |security: &Security| {
            matches!(
                security.signature,
                SignatureState::Trusted | SignatureState::Valid
            )
        };
        if self.several && good(&security) {
            security.signature = SignatureState::Mismatch;
            security.problem =
                Some("The message names several senders, and only one of them signed it.".into());
        }
        // To someone who rejected a key, a signature made with it says nothing at all.
        if security.signature == SignatureState::Mismatch
            && security
                .fingerprint
                .as_ref()
                .is_some_and(|f| self.rejected.borrow().contains(f))
        {
            security.signature = SignatureState::UnknownKey;
        }
        // `pr-crypto` takes every private key for the user's own and trusts it.
        if security.signature == SignatureState::Trusted
            && security
                .fingerprint
                .as_ref()
                .is_some_and(|f| self.borrowed.contains(f))
        {
            security.signature = SignatureState::Valid;
        }
        security.problem = security.problem.map(advised);

        let mut learned = Learned::default();
        if good(&security) {
            learned.certificate = certificate;
            // Outside of an encryption, and without a signature, anybody could have written it.
            if let (Show::Entity(data), true) = (&show, security.decrypted) {
                learned.gossip = learn::gossip(data);
            }
        }
        (Opened { show, security }, learned)
    }

    fn pgp<T>(&self, secret: &[SecretKey], work: impl FnOnce(&pgp::Context<'_>) -> T) -> T {
        let public = |id: &str| {
            let of_sender = self.keys.get_or_init(|| {
                let keys = self
                    .sender
                    .iter()
                    .filter(|k| k.key.scheme == CryptoScheme::OpenPgp);
                let trust = |k| ring::trust_from(k, &self.from);
                keys.filter_map(|k| Some((PublicKey::from_bytes(&k.public).ok()?, trust(k))))
                    .collect()
            });
            let named = of_sender
                .iter()
                .filter(|(k, _)| k.key_ids().iter().any(|i| i == id));
            let mut found: Vec<_> = named.cloned().collect();
            if found.is_empty() {
                found = ring::by_id(&self.session, &self.store, id, &self.from);
                let rejected = found
                    .iter()
                    .filter(|(_, trust)| *trust == KeyTrust::Rejected);
                self.rejected
                    .borrow_mut()
                    .extend(rejected.map(|(k, _)| k.fingerprint()));
            }
            found
        };
        work(&pgp::Context {
            secret,
            public: &public,
            from: Some(&self.from),
            now: self.now,
        })
    }

    fn certificates(&self) -> smime::Context<'_> {
        let known = self.certificates.get_or_init(|| {
            let all = self
                .sender
                .iter()
                .filter(|k| k.key.scheme == CryptoScheme::Smime);
            let trust = |k| ring::trust_from(k, &self.from);
            all.filter_map(|k| Some((Certificate::from_bytes(&k.public).ok()?, trust(k))))
                .collect()
        });
        smime::Context {
            own: &self.own.smime,
            known,
            roots: self.roots.get_or_init(|| authorities::load(&self.session)),
            from: Some(&self.from),
            now: self.now,
        }
    }
}

/// See [`Reader::borrowed`]. Costs nothing unless there is such a key.
async fn borrowed(s: &Arc<Session>, sender: &[StoredKey], from: &str) -> Result<Vec<String>> {
    let private: Vec<_> = sender.iter().filter(|k| k.key.private).cloned().collect();
    if private.is_empty() {
        return Ok(Vec::new());
    }
    let is_mine = identities(s)
        .await?
        .iter()
        .any(|i| canonical(&i.email) == from);
    let vouched = |k: &Known| k.standing(from, is_mine).is_some_and(Standing::is_verified);
    let mut known = ring::examine(s, private).await?;
    known.retain(|k| !vouched(k));
    Ok(known
        .into_iter()
        .map(|k| k.stored.key.fingerprint)
        .collect())
}

fn damaged() -> Error {
    Error::crypto("The message is damaged and cannot be opened.")
}

fn invalid(scheme: CryptoScheme, problem: &str) -> Verdict {
    let security = Security {
        scheme: Some(scheme),
        signature: SignatureState::Invalid,
        problem: Some(problem.into()),
        ..Security::default()
    };
    Verdict {
        security,
        signed_at: None,
    }
}

/// What `pr-crypto` says about a problem, and what the user can do about it. Recognised by the text,
/// since its errors are all of one kind. The first that fits counts.
const ADVICE: [(&str, &str); 14] = [
    (
        "not to any of your ",
        "If you can read it in another program or on another device, export the private key there and import it in the settings.",
    ),
    (
        "protected by a password instead",
        "Ask the sender to encrypt it to your key.",
    ),
    (
        "without protection against changes",
        "Ask the sender to update their program and to send it again.",
    ),
    ("damaged", "Ask the sender to send it again."),
    ("its end is missing", "Ask the sender to send it again."),
    (
        "contains no OpenPGP data",
        "Ask the sender to send it again.",
    ),
    (
        "that Postrider cannot open",
        "Another mail program may be able to.",
    ),
    (
        "does not know, so it cannot be checked",
        "Another mail program may be able to.",
    ),
    (
        "that Postrider does not know",
        "Another mail program may be able to open it.",
    ),
    (
        "The key of the signer is not known",
        "Import the key of the sender to check the signature.",
    ),
    (
        "The certificate of the signer is not known",
        "Ask the sender to send it along, or import it to check the signature.",
    ),
    (
        "does not belong to the address of the sender",
        "Ask the sender in another way whether the message is theirs.",
    ),
    (
        "was changed after it was signed",
        "Mailing lists do that when they add a line of their own. If it matters, ask the sender in another way whether the message is theirs.",
    ),
    (
        "an outdated method that can be forged",
        "Ask the sender to update their program.",
    ),
];

fn advised(problem: String) -> String {
    match ADVICE.iter().find(|(text, _)| problem.contains(text)) {
        Some((_, advice)) => format!("{problem} {advice}"),
        None => problem,
    }
}
