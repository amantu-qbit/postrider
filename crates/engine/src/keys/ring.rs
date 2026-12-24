//! The keys on this device: the user's own, ready for use, and what is worth knowing about the others.
//!
//! Public keys stay in the store and are read when they are needed. What takes longer to find out about
//! them, because signatures have to be checked for it, is kept as [`Facts`].

use super::authorities;
use crate::compute::compute;
use crate::session::Session;
use pr_crypto::autocrypt::Standing;
use pr_crypto::pgp::{PublicKey, SecretKey};
use pr_crypto::smime::{Certificate, OwnCertificate, Roots};
use pr_store::{KeyName, Origin, StoredKey};
use pr_types::api::{AppEvent, CryptoScheme, Key, KeySource, KeyTrust};
use pr_types::{Error, ErrorKind, Result, Timestamp};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

/// The user's private keys without passwords. Wiped when nobody uses them any more.
#[derive(Default)]
pub(super) struct Own {
    /// Several of the same key follow each other, the last one stored first. See [`versions`].
    pub pgp: Vec<SecretKey>,
    pub smime: Vec<OwnCertificate>,
}

impl Own {
    /// The key to sign with, preferably a version of it that can.
    pub fn signer(&self, fingerprint: &str, now: Timestamp) -> Option<&SecretKey> {
        let mut all = self.pgp.iter().filter(|k| k.fingerprint() == fingerprint);
        let first = all.clone().next();
        all.find(|k| k.signing_problem(now).is_none()).or(first)
    }
    pub fn certificate(&self, fingerprint: &str) -> Option<&OwnCertificate> {
        self.smime.iter().find(|c| c.fingerprint() == fingerprint)
    }
}

/// What reading a key showed.
#[derive(Clone)]
pub(super) struct Facts {
    /// Why nothing can be encrypted to it now.
    pub problem: Option<String>,
    /// It was never meant for anything but signatures.
    pub only_signs: bool,
    /// Whether an authority vouches for a certificate.
    pub vouched: Option<bool>,
    /// Good from this moment until before that one.
    from: Timestamp,
    until: Timestamp,
}

impl Facts {
    /// Authorities can expire, too, but nobody is surprised if that is noticed a day later.
    const AGE: i64 = 86_400;

    /// `roots` are loaded once they are needed.
    fn find(s: &Session, key: &Key, public: Result<Public>, roots: &mut Option<Roots>) -> Self {
        let now = s.now();
        let changes = [
            Some(key.created),
            key.expires,
            Some(now.saturating_add(Self::AGE)),
        ];
        let mut facts = Self {
            problem: None,
            only_signs: false,
            vouched: None,
            from: now,
            until: changes
                .into_iter()
                .flatten()
                .filter(|t| *t > now)
                .min()
                .unwrap_or(now),
        };
        // Of one that has expired, it still matters who issued it and what for.
        let last = key.expires.map_or(now, |e| e.saturating_sub(1).min(now));
        let last = last.max(key.created);
        match public {
            Ok(public) => {
                facts.problem = public.encryption_problem(now);
                if facts.problem.is_some() {
                    let problem = public.encryption_problem(last);
                    facts.only_signs = problem.is_some_and(|p| is_about_use(&p));
                }
                if let Public::Smime(c) = public {
                    let roots = roots.get_or_insert_with(|| authorities::load(s));
                    facts.vouched = Some(c.check(roots, last).is_ok());
                }
            }
            Err(e) => facts.problem = Some(e.message),
        }
        facts
    }
    fn holds(&self, now: Timestamp) -> bool {
        self.from <= now && now < self.until
    }
}

/// Whether this problem of a key is that it was made for something else than encryption. `pr-crypto` says so
/// in words only.
fn is_about_use(problem: &str) -> bool {
    ["can only be used to sign", "may not be used to encrypt"]
        .iter()
        .any(|text| problem.contains(text))
}

/// A public key of either kind.
#[derive(Clone)]
pub(super) enum Public {
    Pgp(Box<PublicKey>),
    Smime(Box<Certificate>),
}

impl Public {
    pub fn read(stored: &StoredKey) -> Result<Self> {
        Ok(match stored.key.scheme {
            CryptoScheme::OpenPgp => Self::Pgp(Box::new(PublicKey::from_bytes(&stored.public)?)),
            CryptoScheme::Smime => Self::Smime(Box::new(Certificate::from_bytes(&stored.public)?)),
        })
    }
    pub fn fingerprint(&self) -> String {
        match self {
            Self::Pgp(k) => k.fingerprint(),
            Self::Smime(c) => c.fingerprint(),
        }
    }
    /// Why nothing can be encrypted to it at this time.
    pub fn encryption_problem(&self, at: Timestamp) -> Option<String> {
        match self {
            Self::Pgp(k) => k.encryption_problem(at),
            Self::Smime(c) => c.encryption_problem(at),
        }
    }
    fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Pgp(k) => k.to_bytes(),
            Self::Smime(c) => c.to_bytes(),
        }
    }
    fn describe(&self, trust: KeyTrust, source: KeySource, now: Timestamp) -> Key {
        match self {
            Self::Pgp(k) => k.describe(trust, source, now),
            Self::Smime(c) => c.describe(trust, source),
        }
    }
    /// This one with whatever the older one knows in addition.
    fn merged(self, older: Self) -> Result<Self> {
        Ok(match (self, older) {
            (Self::Pgp(new), Self::Pgp(old)) => Self::Pgp(Box::new(old.merge(&new)?)),
            // A certificate never changes, but the ones above it are missing in some messages, and without
            // them nobody could tell that an authority vouches for it.
            (Self::Smime(new), Self::Smime(old)) => {
                let length = |c: &Certificate| c.to_pem().matches("-----BEGIN").count();
                Self::Smime(if length(&new) >= length(&old) {
                    new
                } else {
                    old
                })
            }
            (new, _) => new,
        })
    }
}

/// A key from the store, with what reading it showed.
#[derive(Clone)]
pub(super) struct Known {
    pub stored: StoredKey,
    pub facts: Facts,
}

impl Known {
    /// What speaks for it as a key of this address. `None` if only the key itself says so: anybody can write
    /// any address into their key.
    pub fn standing(&self, email: &str, is_mine: bool) -> Option<Standing> {
        let (key, name) = (&self.stored.key, self.stored.name(email)?);
        let vouched = self.facts.vouched == Some(true);
        let claimed = match name.origin {
            Origin::User if vouched => Some(Standing::Verified),
            Origin::User => Some(Standing::Imported),
            _ if vouched => Some(Standing::Vouched),
            Origin::Owner => Some(Standing::Sent),
            Origin::Hearsay => Some(Standing::Hearsay),
            Origin::Itself => None,
        };
        match key.trust {
            KeyTrust::Rejected => claimed.map(|_| Standing::Rejected),
            _ if key.private && is_mine => Some(Standing::Own),
            _ if name.verified => Some(Standing::Verified),
            _ => claimed,
        }
    }

    /// For the interface, which knows only one answer for all addresses of a key. If it has got another one
    /// since the user verified it, they have to look again.
    pub fn trust(&self) -> KeyTrust {
        match self.stored.key.trust {
            KeyTrust::Rejected => KeyTrust::Rejected,
            _ if self.facts.vouched == Some(true) => KeyTrust::Verified,
            KeyTrust::Verified if self.stored.names.iter().all(|n| n.verified) => {
                KeyTrust::Verified
            }
            _ => KeyTrust::Unverified,
        }
    }
    pub fn is(&self, scheme: CryptoScheme) -> bool {
        self.stored.key.scheme == scheme
    }
}

/// How far the user trusts a key when somebody uses it from this address.
pub(super) fn trust_from(key: &StoredKey, email: &str) -> KeyTrust {
    match key.key.trust {
        KeyTrust::Rejected => KeyTrust::Rejected,
        _ if key.name(email).is_some_and(|n| n.verified) => KeyTrust::Verified,
        _ => KeyTrust::Unverified,
    }
}

/// What this module keeps in memory.
#[derive(Default)]
pub(super) struct Ring {
    held: Mutex<Held>,
    /// Reading a key, adding what is new and writing it back is not one step for the store.
    changing: tokio::sync::Mutex<()>,
    loading: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Held {
    own: Option<Arc<Own>>,
    facts: HashMap<String, Facts>,
    /// How often keys have changed: what was read before a change must not be kept after it.
    changes: u64,
}

impl Ring {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn forget(&self) {
        *self.held() = Held::default();
    }
}

/// The user's private keys, unlocked and parsed. They stay in memory until the data is closed, since
/// asking for them again and again would only teach the user to type a password without thinking.
pub(super) async fn own(s: &Arc<Session>) -> Result<Arc<Own>> {
    let _one = s.keys.ring.loading.lock().await;
    let changes = {
        let held = s.keys.ring.held();
        if let Some(own) = &held.own {
            return Ok(own.clone());
        }
        held.changes
    };
    let mut stored = Vec::new();
    for k in s.store.keys().await?.into_iter().filter(|k| k.key.private) {
        if let Some(private) = s.store.private_key(&k.key.fingerprint).await? {
            stored.push((k.key.scheme, private));
        }
    }
    let parse = move || {
        let mut own = Own::default();
        for (scheme, private) in stored {
            let damaged = match scheme {
                CryptoScheme::OpenPgp => versions(&private).map(|v| own.pgp.extend(v)).is_err(),
                CryptoScheme::Smime => OwnCertificate::from_bytes(&private)
                    .map(|c| own.smime.push(c))
                    .is_err(),
            };
            if damaged {
                tracing::warn!("a private key in the store cannot be read");
            }
        }
        Arc::new(own)
    };
    let own = compute(parse).await?;
    let mut held = s.keys.ring.held();
    if held.changes == changes && !s.tasks.stopping() {
        held.own = Some(own.clone());
    }
    Ok(own)
}

/// The private part of an OpenPGP key as it is stored: one or more versions of it, each after its length.
///
/// Files with the same key can have different private parts: people keep the main one elsewhere, and add
/// subkeys later. None of them may get lost, or mail encrypted to it could not be read any more.
pub(super) fn versions(stored: &[u8]) -> Result<Vec<SecretKey>> {
    let damaged = || Error::storage("A private key in the store is damaged");
    let (mut all, mut rest) = (Vec::new(), stored);
    while !rest.is_empty() {
        let (length, more) = rest.split_first_chunk().ok_or_else(damaged)?;
        let length = usize::try_from(u32::from_be_bytes(*length)).map_err(|_| damaged())?;
        let (one, more) = more.split_at_checked(length).ok_or_else(damaged)?;
        all.push(SecretKey::from_bytes(one)?);
        rest = more;
    }
    Ok(all)
}

/// The reverse of [`versions`], without those that say the same.
pub(super) fn stored_form(versions: &[SecretKey]) -> Result<Zeroizing<Vec<u8>>> {
    let mut all: Vec<Zeroizing<Vec<u8>>> = Vec::new();
    for v in versions {
        let bytes = v.to_bytes()?;
        if !all.contains(&bytes) {
            all.push(bytes);
        }
    }
    // Enough room from the start: growing would leave copies behind.
    let mut out = Zeroizing::new(Vec::with_capacity(all.iter().map(|b| b.len() + 4).sum()));
    for bytes in all {
        let length =
            u32::try_from(bytes.len()).map_err(|_| Error::invalid("This key is too large"))?;
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

/// The facts about these keys, most of them from memory.
pub(super) async fn examine(s: &Arc<Session>, keys: Vec<StoredKey>) -> Result<Vec<Known>> {
    let now = s.now();
    let (facts, changes) = {
        let held = s.keys.ring.held();
        let known = |k: &StoredKey| {
            held.facts
                .get(&k.key.fingerprint)
                .filter(|f| f.holds(now))
                .cloned()
        };
        (keys.iter().map(known).collect::<Vec<_>>(), held.changes)
    };
    let complete = facts.iter().all(Option::is_some);
    let me = s.clone();
    let work = move || {
        let mut roots = None;
        let pairs = keys.into_iter().zip(facts);
        let known = pairs.map(|(stored, facts)| {
            let facts = facts.unwrap_or_else(|| {
                Facts::find(&me, &stored.key, Public::read(&stored), &mut roots)
            });
            Known { stored, facts }
        });
        known.collect::<Vec<_>>()
    };
    if complete {
        return Ok(work());
    }
    let known = compute(work).await?;
    let mut held = s.keys.ring.held();
    if held.changes == changes {
        held.facts.extend(
            known
                .iter()
                .map(|k| (k.stored.key.fingerprint.clone(), k.facts.clone())),
        );
    }
    Ok(known)
}

/// The OpenPGP keys that a signature may mean with this id, and how far the user trusts each when it is used
/// from this address. For the thread on which the signature is checked: waits for the store and computes in
/// place.
pub(super) fn by_id(
    s: &Session,
    store: &Handle,
    id: &str,
    from: &str,
) -> Vec<(PublicKey, KeyTrust)> {
    let Ok(stored) = store.block_on(s.store.keys_by_id(id)) else {
        return Vec::new();
    };
    let pgp = stored
        .into_iter()
        .filter(|k| k.key.scheme == CryptoScheme::OpenPgp);
    pgp.filter_map(|k| Some((PublicKey::from_bytes(&k.public).ok()?, trust_from(&k, from))))
        .collect()
}

/// Changes to keys happen one after the other and to the end, even if whoever asked for one has lost
/// interest. `work` must not call this again.
pub(super) async fn change<T: Send + 'static>(
    s: &Arc<Session>,
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    let (tell, told) = oneshot::channel();
    let me = s.clone();
    s.tasks.finish(async move {
        let _one = me.keys.ring.changing.lock().await;
        let _ = tell.send(work.await);
    });
    told.await
        .unwrap_or_else(|_| Err(Error::cancelled("Postrider is about to end")))
}

/// A key to be stored.
pub(super) struct New {
    pub public: Public,
    /// From [`stored_form`] or [`OwnCertificate::to_bytes`].
    pub private: Option<Zeroizing<Vec<u8>>>,
    /// `Own` if the user has just made it here.
    pub source: KeySource,
    /// If it arrived by itself: for which address, and how. Whatever other addresses it names do not count.
    /// The user means all of them.
    pub arrived: Option<(String, Origin)>,
}

/// Store a key, or add to a known one what is new about it. Returns whether there was anything. Only as
/// part of a [`change`].
pub(super) async fn save(s: &Arc<Session>, new: New) -> Result<bool> {
    let New {
        public,
        private,
        source,
        arrived,
    } = new;
    let fingerprint = public.fingerprint();
    let old = find(s, &fingerprint).await?;
    let (me, has_private, is_new) = (s.clone(), private.is_some(), source == KeySource::Own);
    let work = move || {
        let now = me.now();
        let public = match &old {
            Some(old) => public.merged(Public::read(old)?)?,
            None => public,
        };
        let trust = if is_new {
            KeyTrust::Verified
        } else {
            KeyTrust::Unverified
        };
        let key = public.describe(trust, source, now);
        let name = |email: &String| KeyName {
            email: email.clone(),
            origin: match &arrived {
                None => Origin::User,
                Some((claimed, origin)) if claimed == email => *origin,
                Some(_) => Origin::Itself,
            },
            first_seen: now,
            verified: is_new,
            turn: 0,
        };
        let stored = StoredKey {
            names: key.emails.iter().map(name).collect(),
            key,
            public: public.to_bytes(),
            key_ids: match &public {
                Public::Pgp(k) => k.key_ids(),
                Public::Smime(_) => Vec::new(),
            },
        };
        // What a certificate is worth is found out when somebody wants to know.
        let facts = matches!(public, Public::Pgp(_))
            .then(|| Facts::find(&me, &stored.key, Ok(public), &mut None));
        Ok::<_, Error>((stored, facts))
    };
    let (stored, facts) = compute(work).await??;
    if !s.store.save_key(stored, private).await? {
        return Ok(false);
    }
    let mut held = s.keys.ring.held();
    held.changes += 1;
    match facts {
        Some(facts) => held.facts.insert(fingerprint, facts),
        None => held.facts.remove(&fingerprint),
    };
    if has_private {
        held.own = None;
    }
    Ok(true)
}

/// Delete a key with its private part, which also takes it out of the identities. Only as part of a
/// [`change`].
pub(super) async fn remove(s: &Arc<Session>, fingerprint: &str) -> Result<()> {
    s.store.delete_key(fingerprint).await?;
    let mut held = s.keys.ring.held();
    held.changes += 1;
    held.facts.remove(fingerprint);
    held.own = None;
    Ok(())
}

/// The key with this fingerprint, if it is here.
pub(super) async fn find(s: &Arc<Session>, fingerprint: &str) -> Result<Option<StoredKey>> {
    match s.store.key(fingerprint).await {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Tell the interface that keys have changed.
pub(super) fn tell(s: &Session) {
    s.send(AppEvent::KeysChanged);
}
