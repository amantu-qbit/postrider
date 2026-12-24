//! Reasons to be careful with a message.
//!
//! Every one of them is about who wrote it, since that is what people decide by. Those that are
//! guesses have exceptions for the honest mail that looks the same: services that write in somebody's
//! name, colleagues with a private address, newsletters answered by another department. Somebody who
//! knows the exceptions can hide behind them, but not behind the first one: a forgery is what the
//! mail server says it is.

use super::domains::{self, Neighbourhood};
use super::latest::Latest;
use super::names::{address_in, is_named_after, is_of_a_person, is_rewritten, words};
use crate::compute::compute;
use crate::links::imitated;
use crate::session::Session;
use pr_store::Sender;
use pr_types::api::{Account, Coverage, ListReq, Message, View, Warning};
use pr_types::{Address, Flags, MessageHeaders, Result};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use unicode_normalization::char::is_combining_mark;

/// How many people are looked up for one conversation. Beyond that it is a mailing list.
const MAX_ADDRESSES: usize = 500;
/// Names that are looked up one by one.
const MAX_NAMES: usize = 10;
/// Senders of whom it is asked one by one whether they have written before.
const MAX_FIRST: usize = 5;
/// The domains of the contacts are read again after this time, even if nobody says that they changed.
const REMEMBER: Duration = Duration::from_secs(600);

/// The domains that the user has to do with. Read once in a while, because there can be many.
pub(super) struct Near(Latest<(), (Instant, Arc<Neighbourhood>)>);

impl Default for Near {
    fn default() -> Self {
        Self(Latest::new(1))
    }
}

impl Near {
    pub fn clear(&self) {
        self.0.clear();
    }

    /// Those of the contacts, and the user's `own`.
    async fn get(&self, s: &Session, own: &HashSet<String>) -> Result<Arc<Neighbourhood>> {
        if let Some((_, near)) = self.0.get(&()).filter(|(at, _)| at.elapsed() < REMEMBER) {
            return Ok(near);
        }
        let era = self.0.era();
        let mut all = s.store.known_domains().await?;
        all.extend(
            own.iter()
                .filter_map(|a| domains::of(a).map(Cow::into_owned)),
        );
        let near =
            Arc::new(compute(move || Neighbourhood::new(all.iter().map(String::as_str))).await?);
        self.0.put((), (Instant::now(), near.clone()), 1, era);
        Ok(near)
    }
}

/// What has to be known before the senders of a conversation can be judged.
#[derive(Default)]
pub(super) struct Questions {
    addresses: BTreeSet<String>,
    /// People by their display name, each with the address they use.
    names: Vec<(String, Vec<String>, String)>,
    /// Those who may be here for the first time.
    first: BTreeSet<String>,
}

impl Questions {
    /// `answers` are the people whom an answer to this message would go to.
    pub fn add(
        &mut self,
        m: &Message,
        h: &MessageHeaders,
        answers: &[Address],
        own: &HashSet<String>,
    ) {
        if m.outgoing || self.addresses.len() >= MAX_ADDRESSES {
            return;
        }
        let from = m.from.email.to_lowercase();
        let on_list =
            h.to.iter()
                .chain(&h.cc)
                .take(LIST_ADDRESSES)
                .filter(|a| is_list_address(a, h));
        let others = answers
            .iter()
            .take(REPLY_ADDRESSES)
            .chain(on_list)
            .map(|a| a.email.to_lowercase());
        self.addresses.extend(others.chain([from.clone()]));
        if own.contains(&from) || !from.contains('@') {
            return;
        }
        if let Some(name) = m.from.name.as_ref().filter(|_| !is_service(h, &from)) {
            let words = words(name);
            if self.names.len() < 10 * MAX_NAMES
                && !self.names.iter().any(|(a, w, _)| *a == from && *w == words)
            {
                self.names.push((from.clone(), words, name.clone()));
            }
        }
        if !is_automatic(h, &from) {
            self.first.insert(from);
        }
    }
}

/// What is known about the people in a conversation.
#[derive(Default)]
pub(super) struct People {
    /// Addresses of the user, in lower case.
    pub own: HashSet<String>,
    /// Names of the user, as [`words`].
    pub own_names: HashSet<Vec<String>>,
    /// By address, in lower case.
    senders: HashMap<String, Sender>,
    /// Contacts by a display name that turned up, as [`words`].
    named: HashMap<Vec<String>, Vec<Address>>,
    near: Arc<Neighbourhood>,
    /// Who has never written before, in lower case.
    first: HashSet<String>,
}

impl People {
    /// Only the user.
    pub fn new(accounts: &[Account]) -> Self {
        let identities = || accounts.iter().flat_map(|a| &a.identities);
        let own = identities()
            .map(|i| i.email.to_lowercase())
            .chain(accounts.iter().map(|a| a.email.to_lowercase()));
        let names = identities()
            .map(|i| words(&i.name))
            .chain(accounts.iter().map(|a| words(&a.name)));
        Self {
            own: own.collect(),
            own_names: names.filter(|n| !n.is_empty()).collect(),
            ..Self::default()
        }
    }

    /// Ask the store about the others. The number of questions does not depend on the number of
    /// messages.
    pub async fn find_out(&mut self, s: &Session, q: Questions) -> Result<()> {
        let addresses: Vec<String> = q.addresses.into_iter().take(MAX_ADDRESSES).collect();
        let found = s.store.senders(addresses.clone()).await?;
        self.senders = addresses.into_iter().zip(found).collect();
        self.near = s.reading.near.get(s, &self.own).await?;
        for (address, words, name) in q.names {
            if self.named.len() >= MAX_NAMES {
                break;
            }
            if self.is_known(&address)
                || self.named.contains_key(&words)
                || !is_of_a_person(&words)
                || self.own_names.contains(&words)
            {
                continue;
            }
            let others = s.store.people_named(&name).await?;
            self.named.insert(words, others);
        }
        let unknown: Vec<String> = q
            .first
            .into_iter()
            .filter(|a| !self.is_known(a))
            .take(MAX_FIRST)
            .collect();
        for address in unknown {
            if never_wrote(s, &address).await {
                self.first.insert(address);
            }
        }
        Ok(())
    }

    fn is_own(&self, email: &str) -> bool {
        self.own.contains(&email.to_lowercase())
    }

    /// The user has saved this address or written to it.
    fn is_known(&self, email: &str) -> bool {
        self.senders
            .get(&email.to_lowercase())
            .is_some_and(|s| s.saved || s.written_to)
    }
}

/// Whether there is no other conversation with mail from this address, as far as that can be known.
async fn never_wrote(s: &Session, address: &str) -> bool {
    // Anything else could mean something in a query.
    let is_plain = |c: char| c.is_alphanumeric() || is_combining_mark(c) || "@.-_+".contains(c);
    if !address.chars().all(is_plain) {
        return false;
    }
    let query = format!("in:anywhere from:{address}");
    let req = ListReq {
        view: View::Search {
            query,
            account_id: None,
        },
        offset: 0,
        limit: 1,
        preview: true,
    };
    // If there may be older mail that is not here, nothing is said.
    s.store
        .search(req, Vec::new())
        .await
        .is_ok_and(|page| page.total <= 1 && page.coverage == Coverage::Complete)
}

/// What to say about this message, the worst first. `answers` as in [`Questions::add`].
pub(super) fn of(
    m: &Message,
    h: &MessageHeaders,
    answers: &[Address],
    flags: Flags,
    people: &People,
) -> Vec<Warning> {
    let mut out = Vec::new();
    if m.outgoing {
        return out;
    }
    if m.auth.dmarc == Some(false) && !is_from_own_list(m, h, people) {
        out.push(Warning::ForgedSender);
    }
    if flags.contains(Flags::PHISHING) {
        out.push(Warning::MarkedPhishing);
    }
    let known = people.is_known(&m.from.email);
    let domain = domains::of(&m.from.email);
    if let Some(domain) = domain.as_deref().filter(|_| !known) {
        // Somebody the user knows is a better explanation than a company that everybody knows.
        let near = people.near.mistaken_for(domain).map(str::to_owned);
        if let Some(resembles) = near.or_else(|| imitated(domain)) {
            out.push(Warning::LookalikeDomain { resembles });
        }
    }
    if let Some(claimed) = claimed_name(m, h, people, known) {
        out.push(Warning::MisleadingName { claimed });
    }
    if let Some(address) = other_reply_address(m, h, answers, people) {
        out.push(Warning::ReplyToDiffers { address });
    }
    if out.is_empty()
        && people.first.contains(&m.from.email.to_lowercase())
        && !is_automatic(h, &m.from.email)
    {
        out.push(Warning::FirstContact);
    }
    out
}

/// Mailing lists add a line at the end, and after that no signature of the author is valid any more. So
/// everybody on a list would look like a forger. If the user writes to the list, and it is the server of
/// the list that has sent this, there is nothing to warn of.
fn is_from_own_list(m: &Message, h: &MessageHeaders, people: &People) -> bool {
    let confirmed = [&m.auth.mailed_by, &m.auth.signed_by];
    h.to.iter().chain(&h.cc).take(LIST_ADDRESSES).any(|a| {
        let is_sender = |domain: &str| {
            confirmed.iter().any(|by| {
                by.as_deref()
                    .is_some_and(|by| domains::registered(by) == domains::registered(domain))
            })
        };
        is_list_address(a, h)
            && people.is_known(&a.email)
            && domains::of(&a.email).is_some_and(|d| is_sender(&d))
    })
}

/// How many recipients of a message from a list are looked at.
const LIST_ADDRESSES: usize = 20;

/// `rust-users@lists.example.org`, if the list calls itself `rust-users.lists.example.org`.
fn is_list_address(a: &Address, h: &MessageHeaders) -> bool {
    let Some(id) = &h.list_id else { return false };
    a.email.split_once('@').is_some_and(|(local, domain)| {
        let id = id.to_lowercase();
        id.strip_prefix(&local.to_lowercase()).is_some_and(|rest| {
            rest.strip_prefix('.')
                .is_some_and(|host| domains::registered(host) == domains::registered(domain))
        })
    })
}

/// Written by a program, or for many people at once.
fn is_automatic(h: &MessageHeaders, from: &str) -> bool {
    const SENDERS: &[&str] = &[
        "alert",
        "bounce",
        "calendar",
        "donotreply",
        "invitation",
        "mailer",
        "no-reply",
        "no_reply",
        "noreply",
        "notif",
        "reply+",
        "do-not-reply",
        "do_not_reply",
        "nicht-antworten",
    ];
    let local = from.split('@').next().unwrap_or_default().to_lowercase();
    h.auto_submitted
        || h.bulk
        || h.list_id.is_some()
        || h.list_post
        || !h.list_unsubscribe.is_empty()
        || SENDERS.iter().any(|s| local.contains(s))
}

/// Calendars, code hosts and the like write in the names of people. Nobody runs one from a place where
/// everybody can have an address.
fn is_service(h: &MessageHeaders, from: &str) -> bool {
    is_automatic(h, from)
        && !domains::of(from).is_some_and(|d| domains::is_freemail(domains::registered(&d)))
}

// ── Names ──

/// Whom the display name claims to be, if that is somebody else.
fn claimed_name(m: &Message, h: &MessageHeaders, people: &People, known: bool) -> Option<String> {
    let name = m.from.name.as_deref()?.trim();
    let domain = domains::of(&m.from.email)?;
    let own = domains::registered(&domain);
    if let Some(claimed) = address_in(name) {
        let its = domains::of(&claimed)?;
        let its = domains::registered(&its);
        let same = its == own || domains::are_siblings(its, own);
        // "anna@example.org via Some Group"
        let on_behalf = name.to_lowercase().contains(" via ") && is_service(h, &m.from.email);
        if !same && !on_behalf && !is_rewritten(&claimed, &m.from.email) {
            return Some(claimed);
        }
        return None;
    }
    if known || is_service(h, &m.from.email) {
        return None;
    }
    let words = words(name);
    let others = people.named.get(&words).filter(|o| !o.is_empty())?;
    // Everybody has a private address, too, and organisations give people more than one.
    let is_plausible = |o: &Address| {
        o.email.eq_ignore_ascii_case(&m.from.email)
            || domains::of(&o.email).is_some_and(|d| {
                let its = domains::registered(&d);
                its == own && !domains::is_freemail(own)
                    || domains::are_siblings(its, own) && its != own
            })
    };
    if others.iter().any(is_plausible) || is_named_after(&m.from.email, &words) {
        return None;
    }
    if words.len() == 1 {
        // Half of all people called Anna are somebody else. "PayPal" at paypal.com is only one.
        let is_company = |o: &Address| {
            domains::of(&o.email).is_some_and(|d| {
                domains::registered(&d).split('.').next() == words.first().map(String::as_str)
            })
        };
        if !others.iter().any(is_company) {
            return None;
        }
    }
    Some(name.to_owned())
}

// ── Answers ──

/// Where an answer would go, if that is somebody the name of the sender does not suggest.
fn other_reply_address(
    m: &Message,
    h: &MessageHeaders,
    answers: &[Address],
    people: &People,
) -> Option<String> {
    // Nobody answers a newsletter, and a list has its own ways.
    if h.list_id.is_some()
        || h.list_post
        || h.bulk
        || h.auto_submitted
        || !h.list_unsubscribe.is_empty()
    {
        return None;
    }
    let from = domains::of(&m.from.email)?;
    let from = domains::registered(&from);
    let elsewhere = |a: &&Address| {
        domains::of(&a.email).is_some_and(|d| {
            let its = domains::registered(&d);
            its != from
                && !domains::are_siblings(its, from)
                && !people.is_own(&a.email)
                && !people.is_known(&a.email)
        })
    };
    answers
        .iter()
        .take(REPLY_ADDRESSES)
        .find(elsewhere)
        .map(|a| a.email.clone())
}

/// How many addresses for answers are looked at.
const REPLY_ADDRESSES: usize = 20;
