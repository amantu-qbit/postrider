//! Signing and encrypting what is sent.
//!
//! Whether everybody can read the message is settled before anything is encrypted, so that either all
//! copies can be made or none (O5). They are made one after the other, because each is as large as the
//! message: whoever asks for them can store one before asking for the next.

use super::recipients::{Picks, pick};
use super::ring::{self, Known, Own, Public};
use super::{canonical, tidied};
use crate::compute::compute;
use crate::session::Session;
use crate::writing::Spool;
use bytes::Bytes;
use pr_crypto::autocrypt::Header;
use pr_crypto::pgp::{self, PublicKey, SecretKey};
use pr_crypto::smime::{self, Certificate, OwnCertificate};
use pr_mime::{Entity, SmimeKind};
use pr_store::StoredKey;
use pr_types::api::{CryptoScheme, Identity};
use pr_types::{Error, ErrorKind, MessageSource, Result, Timestamp};
use std::collections::{HashSet, VecDeque};
use std::io::Write as _;
use std::sync::Arc;
use tokio_util::io::SyncIoBridge;

/// Only OpenPGP can encrypt piece by piece. Everything else has the message in memory, up to three
/// times, and hardly any server takes one that is larger.
const LARGEST: u64 = 64 << 20;

/// How a message is to leave.
pub(crate) struct Wish {
    /// `None` takes the one that works for everybody, and OpenPGP if both do.
    pub scheme: Option<CryptoScheme>,
    pub sign: bool,
    pub encrypt: bool,
    /// Addresses.
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    /// What the message says in `Date`. The signature is made for the same time, or other programs
    /// would doubt it, and the keys have to be good then.
    pub date: Timestamp,
}

/// A message for some of the recipients.
pub(crate) struct Protected {
    /// Who gets it. All copies together are for everybody, once.
    pub recipients: Vec<String>,
    pub content: Entity,
}

/// The copies of a message. Without encryption there is one for everybody. With it, there is one for To
/// and Cc, and one for each hidden recipient, since a copy names the keys that open it (O4).
pub(crate) struct Copies {
    s: Arc<Session>,
    how: Arc<How>,
    left: VecDeque<Group>,
}

/// Who gets the same copy.
struct Group {
    recipients: Vec<String>,
    /// Places in the list of keys.
    keys: Vec<usize>,
}

enum How {
    /// Nothing is encrypted.
    Ready(Entity),
    Pgp {
        content: Entity,
        mine: Mine,
        sign: bool,
        keys: Vec<PublicKey>,
    },
    Smime {
        /// Signed already, if it should be: with S/MIME, a signature does not name the recipients.
        content: Bytes,
        mine: Mine,
        keys: Vec<Certificate>,
    },
}

impl Copies {
    /// Make the next one. `None` if there are no more. Can be repeated after an error.
    pub async fn next(&mut self) -> Result<Option<Protected>> {
        let Some(group) = self.left.front() else {
            return Ok(None);
        };
        let content = encrypted(&self.s, &self.how, &group.keys)
            .await
            .map_err(tidied)?;
        Ok(self.left.pop_front().map(|g| Protected {
            recipients: g.recipients,
            content,
        }))
    }
}

/// See [`super::protect`].
pub(super) async fn protect(
    s: &Arc<Session>,
    me: &Identity,
    content: Entity,
    wish: Wish,
) -> Result<Copies> {
    let (shown, hidden) = recipients(&wish);
    let everybody: Vec<String> = shown.iter().chain(&hidden).cloned().collect();
    if everybody.is_empty() {
        return Err(Error::invalid("The message has no recipient"));
    }
    let at = wish.date.max(s.now());
    let schemes = match wish.scheme {
        Some(scheme) => vec![scheme],
        None => vec![CryptoScheme::OpenPgp, CryptoScheme::Smime],
    };
    if !wish.encrypt {
        let content = if wish.sign {
            signed(s, me, content, &schemes, at).await?
        } else {
            content
        };
        return Ok(Copies {
            s: s.clone(),
            how: Arc::new(How::Ready(content)),
            left: [Group {
                recipients: everybody,
                keys: Vec::new(),
            }]
            .into(),
        });
    }

    let names: Vec<String> = everybody.iter().map(|e| canonical(e)).collect();
    let picks = pick(s, &names).await?;
    let mut in_the_way: Option<(usize, Error)> = None;
    for scheme in schemes {
        let result = keys(s, me, scheme, wish.sign, &everybody, &picks, at).await;
        match result {
            Ok((mine, keys)) => {
                let how = prepared(content, mine, keys, wish.sign, &shown).await?;
                let count = shown.len();
                let first = Group {
                    recipients: shown,
                    keys: (0..count).collect(),
                };
                let others = hidden.into_iter().enumerate().map(|(n, e)| Group {
                    recipients: vec![e],
                    keys: vec![count + n],
                });
                let first = Some(first).filter(|c| !c.recipients.is_empty());
                return Ok(Copies {
                    s: s.clone(),
                    how: Arc::new(how),
                    left: first.into_iter().chain(others).collect(),
                });
            }
            Err((_, e)) if e.kind != ErrorKind::Crypto => return Err(e),
            // The scheme that fits best is the one to say something about.
            Err((n, e)) => {
                if in_the_way.as_ref().is_none_or(|(least, _)| n < *least) {
                    in_the_way = Some((n, e));
                }
            }
        }
    }
    Err(in_the_way.map_or_else(
        || Error::crypto("The message cannot be encrypted"),
        |(_, e)| e,
    ))
}

/// See [`super::protect_draft`].
pub(super) async fn protect_draft(
    s: &Arc<Session>,
    me: &Identity,
    content: Entity,
) -> Result<Option<Entity>> {
    for scheme in [CryptoScheme::OpenPgp, CryptoScheme::Smime] {
        match Mine::find(s, me, scheme, false, true, s.now()).await {
            Ok(mine) => {
                let how = prepared(content, mine, Vec::new(), false, &[]).await?;
                return Ok(Some(encrypted(s, &Arc::new(how), &[]).await?));
            }
            Err(e) if e.kind == ErrorKind::Crypto => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// See [`super::autocrypt`].
pub(super) async fn autocrypt(s: &Arc<Session>, me: &Identity) -> Result<Option<String>> {
    let Some(fingerprint) = &me.pgp_key else {
        return Ok(None);
    };
    let Some(stored) = ring::find(s, fingerprint).await? else {
        return Ok(None);
    };
    let (email, now) = (me.email.clone(), s.now());
    let prefer_encrypt = me.encrypt_when_possible;
    let value = compute(move || {
        let key = PublicKey::from_bytes(&stored.public)?;
        let header = Header::gossip(&email, &key, now)?;
        let header = Header {
            prefer_encrypt,
            ..header
        };
        Ok::<_, Error>(header.to_value())
    });
    match value.await? {
        Ok(value) => Ok(Some(value)),
        // It has expired or does not name this address, and would only confuse others.
        Err(e) if matches!(e.kind, ErrorKind::Crypto | ErrorKind::Invalid) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Everybody once: those that all others see, and the hidden ones.
fn recipients(wish: &Wish) -> (Vec<String>, Vec<String>) {
    let mut seen = HashSet::new();
    let mut new = |list: &[String]| -> Vec<String> {
        let trimmed = list.iter().map(|e| e.trim().to_owned());
        trimmed.filter(|e| seen.insert(canonical(e))).collect()
    };
    let mut shown = new(&wish.to);
    shown.append(&mut new(&wish.cc));
    (shown, new(&wish.bcc))
}

/// The key of the sender. Whatever can be said against it has been said.
struct Mine {
    own: Arc<Own>,
    fingerprint: String,
    public: Public,
    at: Timestamp,
}

impl Mine {
    async fn find(
        s: &Arc<Session>,
        me: &Identity,
        scheme: CryptoScheme,
        sign: bool,
        encrypt: bool,
        at: Timestamp,
    ) -> Result<Self> {
        let (entry, missing) = match scheme {
            CryptoScheme::OpenPgp => (
                &me.pgp_key,
                "There is no key for this sender yet. Generate or import one in the settings.",
            ),
            CryptoScheme::Smime => (
                &me.smime_cert,
                "There is no certificate for this sender yet. Import one in the settings.",
            ),
        };
        let stored = match entry {
            Some(fingerprint) => ring::find(s, fingerprint).await?,
            None => None,
        };
        let stored = stored.ok_or_else(|| Error::crypto(missing))?;
        let own = ring::own(s).await?;
        compute(move || Self::check(stored, own, sign, encrypt, at)).await?
    }

    fn check(
        stored: StoredKey,
        own: Arc<Own>,
        sign: bool,
        encrypt: bool,
        at: Timestamp,
    ) -> Result<Self> {
        let mine = Self {
            own,
            public: Public::read(&stored)?,
            fingerprint: stored.key.fingerprint,
            at,
        };
        let not_here = || Some("Its private part is not on this device.".to_owned());
        let cannot_sign = || match &mine.public {
            // A revocation can have come from elsewhere, and then the private key does not know of it.
            Public::Pgp(_) if stored.key.revoked => Some("The key was revoked.".to_owned()),
            Public::Pgp(_) => mine.pgp().map_or_else(not_here, |k| k.signing_problem(at)),
            Public::Smime(_) => mine
                .smime()
                .map_or_else(not_here, |c| c.signing_problem(at)),
        };
        let cannot_encrypt = || mine.public.encryption_problem(at);
        let problem = encrypt.then(cannot_encrypt).flatten();
        match problem.or_else(|| sign.then(cannot_sign).flatten()) {
            Some(problem) => Err(Error::crypto(
                "The key of this sender cannot be used. Extend or replace it in the settings.",
            )
            .with_detail(problem)),
            None => Ok(mine),
        }
    }

    fn pgp(&self) -> Option<&SecretKey> {
        self.own.signer(&self.fingerprint, self.at)
    }
    fn smime(&self) -> Option<&OwnCertificate> {
        self.own.certificate(&self.fingerprint)
    }
}

/// The keys of the sender and of everybody else, in the order of `everybody`. An error comes with the
/// number of those who are in the way.
async fn keys(
    s: &Arc<Session>,
    me: &Identity,
    scheme: CryptoScheme,
    sign: bool,
    everybody: &[String],
    picks: &[Picks],
    at: Timestamp,
) -> std::result::Result<(Mine, Vec<Public>), (usize, Error)> {
    let mine = Mine::find(s, me, scheme, sign, true, at).await;
    // If the sender has a key that does not work, that is what they want to know.
    let has_one = match scheme {
        CryptoScheme::OpenPgp => me.pgp_key.is_some(),
        CryptoScheme::Smime => me.smime_cert.is_some(),
    };
    let mine = mine.map_err(|e| (usize::MAX - usize::from(has_one), e))?;
    let chosen: Vec<_> = picks.iter().map(|p| p.of(scheme).clone()).collect();
    let read = move || -> Vec<std::result::Result<Public, String>> {
        let one = |pick: std::result::Result<Known, String>| {
            let key = Public::read(&pick?.stored).map_err(|e| e.message)?;
            match key.encryption_problem(at) {
                Some(problem) => Err(problem),
                None => Ok(key),
            }
        };
        chosen.into_iter().map(one).collect()
    };
    let read = compute(read).await.map_err(|e| (0, e))?;
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    for (who, key) in everybody.iter().zip(read) {
        match key {
            Ok(key) => found.push(key),
            Err(why) => problems.push(format!("{who}: {why}")),
        }
    }
    if problems.is_empty() {
        return Ok((mine, found));
    }
    let e = Error::crypto(
        "This message cannot be encrypted to everybody. Remove those who are named here, ask them for \
         their key, or send it without encryption.",
    );
    Err((problems.len(), e.with_detail(problems.join(" "))))
}

/// Everything that is the same for all copies. `shown` belong to the first of the keys.
async fn prepared(
    content: Entity,
    mine: Mine,
    keys: Vec<Public>,
    sign: bool,
    shown: &[String],
) -> Result<How> {
    let (mut pgp, mut certificates) = (Vec::new(), Vec::new());
    for key in keys {
        match key {
            Public::Pgp(k) => pgp.push(*k),
            Public::Smime(c) => certificates.push(*c),
        }
    }
    if matches!(mine.public, Public::Smime(_)) {
        // Not the opaque form, which would encode everything once more and make it a third larger.
        let (content, mine) = if sign {
            signed_with(content, mine).await?
        } else {
            (content, mine)
        };
        return Ok(How::Smime {
            content: in_memory(&content).await?,
            mine,
            keys: certificates,
        });
    }
    let (content, pgp, mine) = with_gossip(content, pgp, mine, shown).await?;
    Ok(How::Pgp {
        content,
        mine,
        sign,
        keys: pgp,
    })
}

/// Tell all recipients the keys of the others, so that they can answer to everybody. Hidden ones are
/// not mentioned.
async fn with_gossip(
    content: Entity,
    keys: Vec<PublicKey>,
    mine: Mine,
    shown: &[String],
) -> Result<(Entity, Vec<PublicKey>, Mine)> {
    if shown.len() < 2 {
        return Ok((content, keys, mine));
    }
    let shown = shown.to_vec();
    let work = move || {
        // The key of the sender is in the Autocrypt header.
        let others = shown
            .iter()
            .zip(&keys)
            .filter(|(_, k)| k.fingerprint() != mine.fingerprint);
        // The user may have assigned a key to an address that it does not name.
        let values = others.filter_map(|(email, key)| Header::gossip(email, key, mine.at).ok());
        let values: Vec<String> = values.map(|h| h.to_value()).collect();
        (values, keys, mine)
    };
    let (values, keys, mine) = compute(work).await?;
    Ok((content.with_gossip(&values)?, keys, mine))
}

/// One copy, for the sender and those whose keys are in these places.
async fn encrypted(s: &Arc<Session>, how: &Arc<How>, wanted: &[usize]) -> Result<Entity> {
    let reader = match &**how {
        How::Ready(content) => return Ok(content.clone()),
        How::Pgp { content, .. } => Some(content.open().await?),
        How::Smime { .. } => None,
    };
    let (how, wanted, mut out) = (how.clone(), wanted.to_vec(), Spool::new(s));
    let work = move || match (&*how, reader) {
        (
            How::Pgp {
                mine, sign, keys, ..
            },
            Some(reader),
        ) => {
            let Public::Pgp(own) = &mine.public else {
                return Err(Error::internal("This is not an OpenPGP key"));
            };
            let to = pgp::Recipients {
                own,
                others: &chosen(keys, &wanted)?,
            };
            let sign = mine.pgp().filter(|_| *sign);
            let mut reader = SyncIoBridge::new(reader);
            let done = pgp::encrypt_to(&mut reader, &to, sign, mine.at, &mut out);
            out.check()?;
            done.map(|()| (out, None))
        }
        (
            How::Smime {
                content,
                mine,
                keys,
            },
            _,
        ) => {
            let Public::Smime(own) = &mine.public else {
                return Err(Error::internal("This is not a certificate"));
            };
            let to = smime::Recipients {
                own,
                others: &chosen(keys, &wanted)?,
            };
            let e = smime::encrypt(content, &to, mine.at)?;
            let kind = match e.smime_type {
                "authEnveloped-data" => SmimeKind::AuthEnveloped,
                _ => SmimeKind::Enveloped,
            };
            let done = out.write_all(&e.der);
            out.check()?;
            done?;
            Ok((out, Some(kind)))
        }
        _ => Err(Error::internal("Nothing was to be encrypted")),
    };
    let (out, kind) = compute(work).await??;
    let copy = out.finish().await?;
    Ok(match kind {
        Some(kind) => Entity::smime(kind, copy),
        None => Entity::encrypted_pgp(copy),
    })
}

fn chosen<'a, T>(keys: &'a [T], wanted: &[usize]) -> Result<Vec<&'a T>> {
    let found: Option<Vec<&T>> = wanted.iter().map(|n| keys.get(*n)).collect();
    found.ok_or_else(|| Error::internal("The key of a recipient is missing"))
}

/// Sign with the first of the schemes for which there is a key.
async fn signed(
    s: &Arc<Session>,
    me: &Identity,
    content: Entity,
    schemes: &[CryptoScheme],
    at: Timestamp,
) -> Result<Entity> {
    let mut problem = None;
    for scheme in schemes {
        match Mine::find(s, me, *scheme, true, false, at).await {
            Ok(mine) => return Ok(signed_with(content, mine).await?.0),
            Err(e) if e.kind == ErrorKind::Crypto => {
                problem.get_or_insert(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(problem.unwrap_or_else(|| Error::crypto("There is no key for this sender yet")))
}

async fn signed_with(content: Entity, mine: Mine) -> Result<(Entity, Mine)> {
    let data = in_memory(&content).await?;
    let work = move || {
        let missing = || Error::crypto("The private key of this sender is not on this device");
        let signed = match &mine.public {
            Public::Pgp(_) => {
                let d = pgp::sign_detached(&data, mine.pgp().ok_or_else(missing)?, mine.at)?;
                content.signed_pgp(&d.armored, d.micalg)
            }
            Public::Smime(_) => {
                let d = smime::sign_detached(&data, mine.smime().ok_or_else(missing)?, mine.at)?;
                content.signed_smime(d.der, d.micalg)
            }
        };
        Ok((signed, mine))
    };
    compute(work).await?
}

async fn in_memory(content: &Entity) -> Result<Bytes> {
    if content.len() > LARGEST {
        return Err(Error::invalid(
            "This message is too large to be signed or encrypted this way. Send large files as links.",
        ));
    }
    content.to_bytes(LARGEST).await
}
