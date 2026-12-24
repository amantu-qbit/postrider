//! Which of the keys here to use for an address, and what the user should know about it.
//!
//! What speaks for each is put together here, see [`Known::standing`]; what follows from that is decided by
//! [`pr_crypto::choose`], for both kinds of keys together.

use super::lookup;
use super::ring::{self, Known};
use super::{canonical, identities};
use crate::session::Session;
use pr_crypto::autocrypt::Standing;
use pr_crypto::{Candidate, choose};
use pr_types::Result;
use pr_types::api::{
    CryptoScheme, Identity, Key, KeySource, KeyTrust, RecipientCheck, RecipientCheckReq,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What there is for an address.
#[derive(Clone)]
pub(super) struct Picks {
    /// The key to use, or why there is none, for the user. There is one of each kind only if as much speaks for
    /// the one as for the other.
    pub pgp: std::result::Result<Known, String>,
    pub smime: std::result::Result<Known, String>,
    /// The user or an authority vouches for them.
    pub verified: bool,
    pub note: Option<String>,
    /// Whether the provider of the address may know something better.
    ask: bool,
}

impl Picks {
    pub fn of(&self, scheme: CryptoScheme) -> &std::result::Result<Known, String> {
        match scheme {
            CryptoScheme::OpenPgp => &self.pgp,
            CryptoScheme::Smime => &self.smime,
        }
    }
}

/// `compose.check_recipients`
pub(super) async fn check(s: &Arc<Session>, req: RecipientCheckReq) -> Result<Vec<RecipientCheck>> {
    let emails: Vec<String> = req.emails.iter().map(|e| canonical(e)).collect();
    let picks = pick(s, &emails).await?;
    if req.lookup {
        let unknown = req.emails.iter().zip(&picks).filter(|(_, p)| p.ask);
        lookup::behind(s, unknown.map(|(e, _)| e.trim().to_owned()));
    }
    let answer = |(email, picks): (String, Picks)| RecipientCheck {
        email,
        pgp: picks.pgp.is_ok(),
        smime: picks.smime.is_ok(),
        verified: picks.verified,
        note: picks.note,
    };
    Ok(req.emails.into_iter().zip(picks).map(answer).collect())
}

/// Choose the keys for these addresses, which are [`canonical`]. One round to the store for all.
pub(super) async fn pick(s: &Arc<Session>, emails: &[String]) -> Result<Vec<Picks>> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }
    let known = ring::examine(s, s.store.keys_for(emails.to_vec()).await?).await?;
    let by_email = Index::new(&known, Mine::new(&identities(s).await?));
    Ok(emails.iter().map(|e| by_email.pick(e)).collect())
}

/// What belongs to the user.
struct Mine {
    addresses: HashSet<String>,
    /// Fingerprints that the user chose for an address of their own.
    chosen: HashSet<String>,
}

impl Mine {
    fn new(identities: &[Identity]) -> Self {
        let chosen = |i: &Identity| [i.pgp_key.clone(), i.smime_cert.clone()];
        Self {
            addresses: identities.iter().map(|i| canonical(&i.email)).collect(),
            chosen: identities.iter().flat_map(chosen).flatten().collect(),
        }
    }

    /// A private key alone does not say whose it is: it can come from a file somebody has sent.
    fn has(&self, key: &Key) -> bool {
        let is_for_me = || key.emails.iter().any(|e| self.addresses.contains(e));
        key.private && (self.chosen.contains(&key.fingerprint) || is_for_me())
    }
}

/// Keys by address.
struct Index<'a> {
    keys: HashMap<&'a str, Vec<&'a Known>>,
    mine: Mine,
}

impl<'a> Index<'a> {
    fn new(known: &'a [Known], mine: Mine) -> Self {
        let mut keys: HashMap<&str, Vec<&Known>> = HashMap::new();
        for k in known {
            for n in &k.stored.names {
                keys.entry(n.email.as_str()).or_default().push(k);
            }
        }
        Self { keys, mine }
    }

    fn pick(&self, email: &str) -> Picks {
        let is_mine = self.mine.addresses.contains(email);
        let known = self.keys.get(email).map(Vec::as_slice).unwrap_or_default();
        let standing = |k: &&'a Known| Some((k.standing(email, is_mine)?, *k));
        let mut known: Vec<(Standing, &Known)> = known.iter().filter_map(standing).collect();
        // In the order in which they turned up. Of the user's own keys the latest is taken, unless an
        // identity says otherwise.
        known.sort_by_key(|(_, k)| {
            let chosen = self.mine.chosen.contains(&k.stored.key.fingerprint);
            (chosen, k.stored.name(email).map(|n| n.turn))
        });
        let candidate = |(standing, k): &(Standing, &Known)| Candidate {
            scheme: k.stored.key.scheme,
            standing: *standing,
            problem: k.facts.problem.clone(),
            only_signs: k.facts.only_signs,
        };
        let choice = choose(&known.iter().map(candidate).collect::<Vec<_>>());
        let verified = choice.is_verified();
        let key = |place: std::result::Result<usize, String>| {
            let found = place.map(|n| known.get(n).map(|(_, k)| (*k).clone()));
            found.and_then(|k| k.ok_or_else(String::new))
        };
        let (pgp, smime) = (key(choice.pgp), key(choice.smime));
        // Not if there is a certificate that somebody vouches for: it may be there to keep the provider out.
        let is_settled = choice.standing.is_some_and(|s| match s {
            Standing::Hearsay => false,
            _ => pgp.is_ok() || s.is_backed(),
        });
        Picks {
            ask: !is_mine && !is_settled,
            pgp,
            smime,
            verified,
            note: choice.note,
        }
    }
}

/// These keys as the interface shows them, all that is missing in the store filled in.
pub(super) async fn describe(s: &Arc<Session>, keys: Vec<Known>) -> Result<Vec<Key>> {
    let mut emails: Vec<String> = keys
        .iter()
        .flat_map(|k| k.stored.key.emails.iter().cloned())
        .collect();
    emails.sort();
    emails.dedup();
    let used: HashSet<String> = pick(s, &emails)
        .await?
        .into_iter()
        .flat_map(|p| [p.pgp, p.smime])
        .flatten()
        .map(|k| k.stored.key.fingerprint)
        .collect();
    let mine = Mine::new(&identities(s).await?);
    let fill_in = |k: Known| {
        let (mut trust, mut source) = (k.trust(), k.stored.key.source);
        if mine.has(&k.stored.key) && trust != KeyTrust::Rejected {
            (trust, source) = (KeyTrust::Verified, KeySource::Own);
        }
        Key {
            trust,
            source,
            issuer_trusted: k.facts.vouched,
            in_use: used.contains(&k.stored.key.fingerprint),
            ..k.stored.key
        }
    };
    Ok(keys.into_iter().map(fill_in).collect())
}

/// Whether a key belongs to the user themselves.
pub(super) async fn is_mine(s: &Session, key: &Key) -> Result<bool> {
    Ok(key.private && Mine::new(&identities(s).await?).has(key))
}

/// The keys with these fingerprints, as the interface shows them. Those that are gone are left out.
pub(super) async fn described(s: &Arc<Session>, fingerprints: &[String]) -> Result<Vec<Key>> {
    let mut stored = Vec::new();
    for f in fingerprints {
        stored.extend(ring::find(s, f).await?);
    }
    describe(s, ring::examine(s, stored).await?).await
}
