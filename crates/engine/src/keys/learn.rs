//! Keys that come along with mail: in `Autocrypt` headers, inside encrypted messages about the other
//! recipients, and as the certificates of S/MIME signatures.
//!
//! None of them is verified, and none replaces another: which key is used is decided when it is needed,
//! see [`recipients`](super::recipients). Each counts only for the address it was sent for, and what others
//! say about an address only until its owner says something.

use super::ring::{self, New, Public, change, save, tell};
use super::{canonical, identities};
use crate::compute::compute;
use crate::session::Session;
use pr_crypto::autocrypt::{Header, Peer, effective_date};
use pr_crypto::smime::Certificate;
use pr_store::{Origin, StoredKey};
use pr_types::api::{KeySource, KeyTrust};
use pr_types::{Error, ErrorKind, MessageHeaders, Result, Timestamp};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most headers about other recipients that are looked at in one message.
const MAX_GOSSIP: usize = 200;
/// `pr-crypto` does not read longer ones.
const LONGEST: usize = 64 << 10;

/// How long reading the keys of one batch of messages may take. Usual is a millisecond for each, but a
/// header can be made to take a hundred times longer. Whatever is left out comes again with the next
/// message, or when this one is read again.
const TIME: Duration = Duration::from_secs(if cfg!(test) { 20 } else { 2 });

/// Keys kept for one address that arrived from there. In the course of years people have a few; whoever sends
/// more wants to fill the store.
const MOST: usize = 16;
/// The same for those that others say belong to the address. Only the first is used, and not for long.
const MOST_HEARSAY: usize = 4;

/// What a message that was opened brought along.
#[derive(Default)]
pub(super) struct Learned {
    pub certificate: Option<Certificate>,
    /// Values of `Autocrypt-Gossip` headers.
    pub gossip: Vec<String>,
}

/// Somebody says that this is the key for an address.
struct Claim {
    email: String,
    /// Of the header.
    value: String,
    date: Timestamp,
    /// By the sender of a message about another recipient, rather than about themselves.
    gossip: bool,
}

pub(super) async fn learn(s: &Arc<Session>, mail: Vec<(MessageHeaders, Timestamp)>) -> Result<()> {
    let now = s.now();
    let claim = |(headers, received): (MessageHeaders, Timestamp)| {
        let value = headers.autocrypt.as_ref()?;
        let [from] = &headers.from[..] else {
            return None;
        };
        if is_doubtful(&headers) {
            return None;
        }
        Some(Claim {
            email: canonical(&from.email),
            value: value.clone(),
            date: effective_date(headers.date, received.min(now)),
            gossip: false,
        })
    };
    let claims: Vec<_> = mail.into_iter().filter_map(claim).collect();
    remember(s, claims).await
}

/// Whether the sender may not be who the message says, or writes about the message of somebody else.
/// Anybody can add such a line about the check of the sender, but a lie only keeps us from learning.
fn is_doubtful(headers: &MessageHeaders) -> bool {
    let failed = |line: &String| {
        let line: String = line.split_whitespace().collect();
        line.to_ascii_lowercase().contains("dmarc=fail")
    };
    headers.content_type.as_deref() == Some("multipart/report")
        || headers.authentication_results.iter().any(failed)
}

/// Store what was learned from a message that somebody reads. They do not have to wait for it.
pub(super) fn from_message(s: &Arc<Session>, headers: &MessageHeaders, learned: Learned) {
    let Learned {
        certificate,
        gossip,
    } = learned;
    if (certificate.is_none() && gossip.is_empty()) || is_doubtful(headers) {
        return;
    }
    let from = headers
        .from
        .first()
        .map(|a| canonical(&a.email))
        .unwrap_or_default();
    let mut others: Vec<String> = headers
        .to
        .iter()
        .chain(&headers.cc)
        .map(|a| canonical(&a.email))
        .collect();
    others.retain(|e| *e != from);
    let date = effective_date(headers.date, s.now());
    let me = s.clone();
    s.tasks.spawn(async move {
        let work = async {
            if let Some(c) = certificate {
                let s = me.clone();
                change(&me, async move {
                    let public = Public::Smime(Box::new(c));
                    if take_in(&s, &from, public, KeySource::Message, Origin::Owner).await? {
                        tell(&s);
                    }
                    Ok(())
                })
                .await?;
            }
            if gossip.is_empty() {
                return Ok(());
            }
            let own = identities(&me).await?;
            others.retain(|e| own.iter().all(|i| canonical(&i.email) != *e));
            let claim = |value: String| {
                let email = claimed(&value).filter(|e| others.contains(e))?;
                Some(Claim {
                    email,
                    value,
                    date,
                    gossip: true,
                })
            };
            remember(&me, gossip.into_iter().filter_map(claim).collect()).await
        };
        if let Err(error) = work.await {
            tracing::warn!(%error, "keys that came with a message were not stored");
        }
    });
}

/// The `Autocrypt-Gossip` headers of what was in an encryption.
pub(super) fn gossip(entity: &[u8]) -> Vec<String> {
    const NAME: &[u8] = b"autocrypt-gossip:";
    let mut found: Vec<String> = Vec::new();
    let mut inside = false;
    for line in entity.split_inclusive(|b| *b == b'\n') {
        let text = line.trim_ascii();
        if matches!(line, b"\n" | b"\r\n") {
            break;
        }
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            // One that is too long is not read anyway.
            if let Some(value) = found.last_mut().filter(|v| inside && v.len() <= LONGEST) {
                value.push_str(&String::from_utf8_lossy(text));
            }
            continue;
        }
        let value = text
            .split_at_checked(NAME.len())
            .filter(|(name, _)| name.eq_ignore_ascii_case(NAME));
        inside = value.is_some() && found.len() < MAX_GOSSIP;
        if let Some((_, value)) = value.filter(|_| inside) {
            found.push(String::from_utf8_lossy(value.trim_ascii()).into_owned());
        }
    }
    found
}

/// The address a header is for, according to itself.
fn claimed(value: &str) -> Option<String> {
    let attributes = value.split(';').filter_map(|a| a.split_once('='));
    let (_, email) = attributes
        .into_iter()
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("addr"))?;
    Some(canonical(email))
}

async fn remember(s: &Arc<Session>, mut claims: Vec<Claim>) -> Result<()> {
    if claims.is_empty() {
        return Ok(());
    }
    // The first key seen for an address is the one that is used.
    claims.sort_by_key(|c| c.date);
    let me = s.clone();
    change(s, async move {
        let mut changed = false;
        let result = weigh(&me, claims, &mut changed).await;
        if changed {
            tell(&me);
        }
        result
    })
    .await
}

async fn weigh(s: &Arc<Session>, claims: Vec<Claim>, changed: &mut bool) -> Result<()> {
    let mut emails: Vec<String> = claims.iter().map(|c| c.email.clone()).collect();
    emails.sort();
    emails.dedup();
    let states = s.store.autocrypt_peers(emails.clone()).await?;
    let read = |state: Option<String>| {
        let state = state.and_then(|s| serde_json::from_str(&s).ok());
        state.unwrap_or_default()
    };
    let states = states.into_iter().map(read);
    let mut peers: BTreeMap<String, Peer> = emails.into_iter().zip(states).collect();
    let before = peers.clone();

    let mut headers = Headers::default();
    for claim in claims {
        let Some(peer) = peers.get_mut(&claim.email) else {
            continue;
        };
        // The same message can come again, and an older one after a newer.
        let seen = if claim.gossip {
            peer.gossip_seen
        } else {
            peer.key_seen
        };
        if seen.is_some_and(|seen| claim.date <= seen) {
            continue;
        }
        let Some((header, is_new)) = headers.read(s, &claim.email, claim.value).await else {
            continue;
        };
        if claim.gossip {
            peer.update_gossip(header, claim.date);
        } else {
            peer.update(Some(header), claim.date);
        }
        if !is_new {
            continue;
        }
        let key = Public::Pgp(Box::new(header.key.clone()));
        let origin = if claim.gossip {
            Origin::Hearsay
        } else {
            Origin::Owner
        };
        match take_in(s, &claim.email, key, KeySource::Autocrypt, origin).await {
            Ok(new) => *changed |= new,
            // One odd key must not keep the others from being learned.
            Err(error) if matches!(error.kind, ErrorKind::Crypto | ErrorKind::Invalid) => {
                tracing::warn!(%error, "a key that came with mail was not stored");
            }
            Err(e) => return Err(e),
        }
    }
    for (email, peer) in peers {
        if before.get(&email) != Some(&peer) {
            let state = serde_json::to_string(&peer)
                .map_err(|_| Error::internal("What is known about a key cannot be written"))?;
            s.store.set_autocrypt_peer(&email, &state).await?;
        }
    }
    Ok(())
}

/// The headers of a batch, each read once: whoever writes often sends the same key again and again.
#[derive(Default)]
struct Headers {
    known: HashMap<(String, String), Option<Header>>,
    spent: Duration,
}

impl Headers {
    /// The header with this value, and whether it is there for the first time. `None` if it does not
    /// count, or if there is no time left.
    async fn read(&mut self, s: &Session, email: &str, value: String) -> Option<(&Header, bool)> {
        let name = (email.to_owned(), value);
        let is_new = !self.known.contains_key(&name);
        if is_new {
            if self.spent > TIME {
                return None;
            }
            let ((email, value), now) = (name.clone(), s.now());
            let read = move || {
                let start = Instant::now();
                (Header::parse(&value, &email, now), start.elapsed())
            };
            let (header, time) = compute(read).await.unwrap_or((None, TIME));
            self.known.insert(name.clone(), header);
            self.spent += time;
        }
        let header = self.known.get(&name)?.as_ref()?;
        Some((header, is_new))
    }
}

/// Store a key for an address that nobody has asked for, unless there are too many already. Returns whether
/// anything is different now. Only as part of a [`change`].
pub(super) async fn take_in(
    s: &Arc<Session>,
    email: &str,
    public: Public,
    source: KeySource,
    origin: Origin,
) -> Result<bool> {
    let fingerprint = public.fingerprint();
    let known = s.store.keys_for(vec![email.to_owned()]).await?;
    let came = |k: &StoredKey| k.name(email).map(|n| n.origin);
    let is_known = known
        .iter()
        .any(|k| k.key.fingerprint == fingerprint && came(k).is_some_and(|o| o <= origin));
    if !is_known {
        let same = || {
            let undecided = |k: &&StoredKey| k.key.trust == KeyTrust::Unverified;
            known
                .iter()
                .filter(undecided)
                .filter(|k| came(k) == Some(origin))
        };
        let most = match origin {
            Origin::Hearsay => MOST_HEARSAY,
            _ => MOST,
        };
        if same().count() >= most {
            let now = s.now();
            // Nothing is lost with one that has expired, unless it is also here for another reason.
            let is_over = |k: &&StoredKey| {
                k.key.expires.is_some_and(|e| e <= now) && k.names.len() == 1 && !k.key.private
            };
            let Some(old) = same().find(is_over) else {
                return Ok(false);
            };
            ring::remove(s, &old.key.fingerprint).await?;
        }
    }
    save(
        s,
        New {
            public,
            private: None,
            source,
            arrived: Some((email.to_owned(), origin)),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gossip_is_read_from_the_header_only() {
        let entity = b"Content-Type: text/plain\r\nautocrypt-GOSSIP: addr=a@example.org; keydata=\r\n AAAA\r\n\tBBBB\r\n \r\n CCCC\r\n\
            Subject: folded\r\n and not ours\r\nAutocrypt-Gossip: addr=b@example.org; keydata=DDDD\r\n\r\n\
            Autocrypt-Gossip: addr=c@example.org; keydata=EEEE\r\n";
        let found = gossip(entity);
        assert_eq!(
            found,
            [
                "addr=a@example.org; keydata=AAAABBBBCCCC",
                "addr=b@example.org; keydata=DDDD"
            ]
        );
        assert!(gossip(b"").is_empty() && gossip(b"\r\nAutocrypt-Gossip: addr=x").is_empty());
        let many = b"Autocrypt-Gossip: addr=a@example.org\n".repeat(500);
        assert_eq!(gossip(&many).len(), MAX_GOSSIP);
        assert_eq!(
            claimed(" Addr = Ann@Example.ORG ; keydata=x").as_deref(),
            Some("ann@example.org")
        );
    }

    #[test]
    fn a_failed_check_of_the_sender_is_recognised() {
        let with = |line: &str| MessageHeaders {
            authentication_results: vec![line.into()],
            ..Default::default()
        };
        assert!(is_doubtful(&with(
            "mx.example.com; spf=pass; DMARC = Fail (p=none)"
        )));
        assert!(!is_doubtful(&with("mx.example.com; dmarc=pass; dkim=fail")));
        let report = MessageHeaders {
            content_type: Some("multipart/report".into()),
            ..Default::default()
        };
        assert!(is_doubtful(&report) && !is_doubtful(&MessageHeaders::default()));
    }
}
