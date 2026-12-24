//! What was true of a message when its conversation was opened. By the time its text is shown, the
//! interface has marked it as read.

use super::letters;
use super::warnings::People;
use crate::session::Session;
use pr_store::StoredMessage;
use pr_types::{AccountId, Flags, MailboxId, MailboxRole, MessageId, Result};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A few long conversations.
const MOST: usize = 2000;
/// Which folder is the one for junk hardly ever changes.
const REMEMBER: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Fact {
    /// Nobody had read it before.
    pub unread: bool,
    pub junk: bool,
    pub outgoing: bool,
}

#[derive(Default)]
pub(super) struct Facts {
    known: Mutex<Known>,
    junk: Mutex<HashMap<AccountId, (Instant, Vec<MailboxId>)>>,
}

#[derive(Default)]
struct Known {
    all: HashMap<MessageId, Entry>,
    /// The oldest first.
    order: VecDeque<MessageId>,
}

struct Entry {
    fact: Fact,
    /// Its text was on the screen, whatever the server says about it.
    shown: bool,
}

impl Entry {
    fn now(&self) -> Fact {
        Fact {
            unread: self.fact.unread && !self.shown,
            ..self.fact
        }
    }
}

impl Facts {
    /// A conversation is read again whenever something in it changes. A message that was unread the
    /// first time stays that until its text has been shown. Returns what is known now.
    pub fn note(&self, id: MessageId, new: Fact) -> Fact {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = known.all.get_mut(&id) {
            old.fact = Fact {
                unread: old.fact.unread || new.unread,
                ..new
            };
            return old.now();
        }
        known.all.insert(
            id,
            Entry {
                fact: new,
                shown: false,
            },
        );
        known.order.push_back(id);
        if known.order.len() > MOST
            && let Some(oldest) = known.order.pop_front()
        {
            known.all.remove(&oldest);
        }
        new
    }

    fn get(&self, id: MessageId) -> Option<Fact> {
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
            .get(&id)
            .map(Entry::now)
    }

    /// Its text has been shown.
    pub fn was_shown(&self, id: MessageId) {
        if let Some(entry) = self
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
            .get_mut(&id)
        {
            entry.shown = true;
        }
    }
}

/// What is known, or what the store says now if the conversation was not opened first.
pub(super) async fn of(s: &Arc<Session>, m: &StoredMessage) -> Result<Fact> {
    if let Some(fact) = s.reading.facts.get(m.id) {
        return Ok(fact);
    }
    let junk = junk(s, m.account_id).await?;
    let auth = letters::verdict(letters::auth_server(s, m.account_id), &m.headers).await?;
    let own = People::new(&s.store.accounts().await?).own;
    let all = s.store.thread(m.thread_id).await?.detail.messages;
    let found = all.iter().find(|x| x.id == m.id);
    let fact = match found {
        Some(x) => Fact {
            unread: x.unread,
            junk: x.mailbox_ids.iter().any(|b| junk.contains(b)),
            outgoing: x.outgoing || letters::is_confirmed_own(&auth, &x.from.email, &own),
        },
        // Another copy of the same message is the one that is shown.
        None => Fact {
            unread: !m.flags.contains(Flags::SEEN),
            junk: m.flags.contains(Flags::JUNK),
            outgoing: false,
        },
    };
    Ok(s.reading.facts.note(m.id, fact))
}

/// The mailboxes of an account in which nobody trusts anything.
pub(super) async fn junk(s: &Session, account: AccountId) -> Result<Vec<MailboxId>> {
    let known = &s.reading.facts.junk;
    let fresh = |at: &Instant| at.elapsed() < REMEMBER;
    if let Some((_, ids)) = known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&account)
        .filter(|(at, _)| fresh(at))
    {
        return Ok(ids.clone());
    }
    let all = s.store.stored_mailboxes(account).await?;
    let ids: Vec<MailboxId> = all
        .iter()
        .filter(|m| m.remote.role == Some(MailboxRole::Junk))
        .map(|m| m.id)
        .collect();
    known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(account, (Instant::now(), ids.clone()));
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_counts_as_unread_until_it_has_been_shown() {
        let facts = Facts::default();
        let id = MessageId(1);
        facts.note(
            id,
            Fact {
                unread: true,
                ..Fact::default()
            },
        );
        // The interface marks it as read, and the conversation is loaded again.
        facts.note(
            id,
            Fact {
                junk: true,
                ..Fact::default()
            },
        );
        assert_eq!(
            facts.get(id),
            Some(Fact {
                unread: true,
                junk: true,
                outgoing: false
            })
        );
        facts.was_shown(id);
        // Nobody has told the server yet, or the user wants to come back to it.
        facts.note(
            id,
            Fact {
                unread: true,
                ..Fact::default()
            },
        );
        assert_eq!(facts.get(id), Some(Fact::default()));
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let facts = Facts::default();
        for id in 0..3000 {
            facts.note(MessageId(id), Fact::default());
            facts.note(MessageId(id), Fact::default());
        }
        let known = facts.known.lock().unwrap();
        assert_eq!((known.all.len(), known.order.len()), (MOST, MOST));
        assert!(
            known.all.contains_key(&MessageId(2999)) && !known.all.contains_key(&MessageId(999))
        );
    }
}
