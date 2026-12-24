//! Asking the mail provider of a recipient for their key (Web Key Directory).
//!
//! That happens when the user is about to write to somebody and wants encryption, never because of a message
//! that came in (X3). The provider learns that somebody is interested in one of its addresses, which is why
//! the settings can turn it off, but nothing about who that is.

use super::canonical;
use super::learn::take_in;
use super::recipients::described;
use super::ring::{Public, change, tell};
use crate::compute::compute;
use crate::session::Session;
use bytes::Bytes;
use pr_crypto::pgp::PublicKey;
use pr_crypto::wkd;
use pr_store::Origin;
use pr_types::api::{Key, KeySource, LookupKeyReq};
use pr_types::{Error, ErrorKind, Result, Timestamp};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Semaphore;

/// How long one of the two places of a provider may take to answer. Somebody waits with a message.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const AT_ONCE: usize = 4;
/// Addresses that wait for their turn. A message to more people than that will hardly be encrypted.
const WAITING: usize = 200;
/// Keys taken from one answer: usually one, or an old one and its successor.
const MOST: usize = 4;

/// When to ask again after an answer, whatever it was.
const ANSWERED: i64 = 86_400;
/// When to ask again after a failure, in seconds.
const FAILED: i64 = 600;

pub(super) struct Lookups {
    state: Mutex<State>,
    slots: Semaphore,
    /// Tests answer themselves.
    #[cfg(test)]
    pub instead: Mutex<Option<tests::Fetch>>,
}

#[derive(Default)]
struct State {
    /// Addresses that are not asked for before this time.
    again: HashMap<String, Timestamp>,
    running: HashSet<String>,
}

impl Default for Lookups {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            slots: Semaphore::new(AT_ONCE),
            #[cfg(test)]
            instead: Mutex::default(),
        }
    }
}

impl Lookups {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn forget(&self) {
        *self.state() = State::default();
    }
    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.state().running.is_empty()
    }
}

/// Removes an address from those that are being asked for, also if the task was dropped.
struct Running(Arc<Session>, String);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.keys.lookups.state().running.remove(&self.1);
    }
}

/// Look up keys for these addresses, unless that was done lately or the user does not want it. Returns
/// at once; [`KeysChanged`](pr_types::api::AppEvent::KeysChanged) says if there is something new.
pub(super) fn behind(s: &Arc<Session>, emails: impl IntoIterator<Item = String>) {
    if !s.settings().key_lookup {
        return;
    }
    let now = s.now();
    let mut state = s.keys.lookups.state();
    state.again.retain(|_, until| *until > now);
    for email in emails {
        let name = canonical(&email);
        if !has_provider(&name) || state.again.contains_key(&name) || state.running.len() >= WAITING
        {
            continue;
        }
        if !state.running.insert(name.clone()) {
            continue;
        }
        let me = s.clone();
        s.tasks.spawn(async move {
            let running = Running(me, name);
            let me = &running.0;
            if let Ok(_slot) = me.keys.lookups.slots.acquire().await
                && let Err(e) = look_up(me, &email).await
                && !is_a_no(&e)
            {
                tracing::debug!(kind = ?e.kind, "a key could not be looked up");
            }
        });
    }
}

/// `keys.lookup`
pub(super) async fn now(s: &Arc<Session>, req: LookupKeyReq) -> Result<Vec<Key>> {
    let email = req.email.trim();
    wkd::locations(email)?;
    match look_up(s, email).await {
        Ok(found) => described(s, &found).await,
        Err(e) if is_a_no(&e) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The provider has no key for this address, or nothing that could be used as one.
fn is_a_no(e: &Error) -> bool {
    matches!(e.kind, ErrorKind::NotFound | ErrorKind::Invalid)
}

/// Ask for the keys of an address and store them. Returns their fingerprints.
async fn look_up(s: &Arc<Session>, email: &str) -> Result<Vec<String>> {
    let answer = ask(s, email).await;
    let wait = match &answer {
        Err(e) if !is_a_no(e) => FAILED,
        _ => ANSWERED,
    };
    s.keys
        .lookups
        .state()
        .again
        .insert(canonical(email), s.now().saturating_add(wait));
    let mut keys = answer?;
    keys.truncate(MOST);
    let found = keys.iter().map(PublicKey::fingerprint).collect();
    let (me, email) = (s.clone(), canonical(email));
    change(s, async move {
        let mut changed = false;
        let mut result = Ok(());
        for key in keys {
            let key = Public::Pgp(Box::new(key));
            match take_in(&me, &email, key, KeySource::Wkd, Origin::Owner).await {
                Ok(new) => changed |= new,
                Err(e) => result = Err(e),
            }
        }
        if changed {
            tell(&me);
        }
        result
    })
    .await?;
    Ok(found)
}

async fn ask(s: &Session, email: &str) -> Result<Vec<PublicKey>> {
    let places = wkd::locations(email)?;
    let answer = match fetch(s, &places.advanced).await {
        // Most likely there is no such host, and only then the other place counts: a provider that has one
        // and knows no key there means it.
        Err(e) if e.kind == ErrorKind::Network => fetch(s, &places.direct).await,
        answer => answer,
    }?;
    let (email, now) = (email.to_owned(), s.now());
    let keys = compute(move || wkd::accept(&answer, &email, now)).await?;
    // Whatever is wrong with it, asking again soon would not help.
    keys.map_err(|e| Error::invalid(e.message))
}

async fn fetch(s: &Session, url: &str) -> Result<Bytes> {
    #[cfg(test)]
    let instead = s.keys.lookups.instead.lock().unwrap().clone();
    let answer = async {
        #[cfg(test)]
        if let Some(instead) = instead {
            return instead(url.to_owned()).await;
        }
        s.net().fetch_public(url, wkd::MAX_ANSWER).await
    };
    match tokio::time::timeout(PATIENCE, answer).await {
        Ok(answer) => answer,
        Err(_) => Err(Error::new(
            ErrorKind::Timeout,
            "The mail provider does not answer. Try again later.",
        )),
    }
}

/// Whether there is a provider on the internet that could be asked. Names from inside a company or a home
/// must not be told to anybody else.
fn has_provider(email: &str) -> bool {
    // Public endings, but not of names that a mail provider has.
    const OTHERS: [&str; 2] = ["arpa", "onion"];
    let is_public = |domain: psl::Domain<'_>| {
        let ending = domain.suffix();
        ending.is_known() && OTHERS.iter().all(|other| ending != *other)
    };
    let domain = email.rsplit('@').next().unwrap_or_default();
    // Directly below an ending like `co.uk` or `github.io`, anybody can get the name `openpgpkey`, which is
    // asked first, and could answer for all others.
    wkd::locations(email).is_ok() && psl::domain(domain.as_bytes()).is_some_and(is_public)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::pin::Pin;

    pub type Fetch =
        Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Bytes>> + Send>> + Send + Sync>;

    #[test]
    fn only_public_domains_have_a_provider() {
        for good in [
            "a@example.org",
            "a@mail.example.co.uk",
            "ä@bücher.example.com",
            "a@xn--bcher-kva.com",
            "a@xn--e1afmkfd.xn--p1ai",
            "a@somebody.github.io",
        ] {
            assert!(has_provider(good), "{good}");
        }
        for bad in [
            "",
            "a",
            "a@",
            "a@localhost",
            "a@server",
            "a@server.local",
            "a@mail.corp",
            "a@router.lan",
            "a@10.0.0.1",
            "a@[10.0.0.1]",
            "a@home.arpa",
            "a@x.example",
            "a@example.org.",
            "a@printer.companyname",
            "a@2gzyxa5ihm7nsggfxnu52rck2vv4rvmdlkiu3zzui5du4xyclen53wid.onion",
            "a@co.uk",
            "a@github.io",
        ] {
            assert!(!has_provider(bad), "{bad}");
        }
    }
}
