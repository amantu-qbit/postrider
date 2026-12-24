//! What the servers do with a message that they have sent, and where it would be.
//!
//! Some put a copy into Sent, and others leave that to us. A few of them say what they do, and of some providers
//! it is known. For all others the first message shows it, and that is remembered for the account.
//!
//! What was learned can be wrong: the server was slow that day, or the user has changed a setting there. If a
//! copy does not come although it was expected, the habit is forgotten. If there are two copies of a message
//! after we have uploaded ours, the server keeps them after all.

use super::{is_gone, lock};
use crate::account::Account;
use crate::session::Session;
use pr_types::{
    AccountId, MailboxId, MailboxRole, MessageId, RemoteMailbox, Result, ThreadId, Timestamp,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// Name of the note about what the server of an account does.
pub(super) const NOTE: &str = "outbox keeps copies";
const YES: &str = "yes";
const NO: &str = "no";

/// So many messages of an account are remembered that have a copy from us. When the next one is sent, nobody may
/// have looked into Sent since the last one.
const LAST: usize = 3;
/// Among so many messages in Sent that have come after ours we look for a second copy.
const MANY: u32 = 50;

/// What a server does with a message it has sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Habit {
    /// It puts a copy into Sent.
    Keeps,
    /// It has done so before.
    Kept,
    Leaves,
    Unknown,
}

/// Where copies are.
pub(super) struct Place {
    pub habit: Habit,
    pub sent: Mailbox,
}

/// The mailbox for sent mail.
pub(super) enum Mailbox {
    /// It is kept on this device.
    Here {
        id: MailboxId,
        remote_id: String,
        /// When it was read for the last time.
        read_at: Option<Timestamp>,
    },
    /// The user does not keep it on this device, so nobody sees what is in there.
    Elsewhere,
    /// There is none, at least not on a server.
    Nowhere,
}

impl Mailbox {
    pub fn read_at(&self) -> Option<Timestamp> {
        match self {
            Self::Here { read_at, .. } => *read_at,
            _ => None,
        }
    }
}

/// What the server of an account does, and where.
pub(super) async fn place(s: &Session, account: &Account) -> Result<Place> {
    let caps = account.caps();
    if caps.drop_box {
        return Ok(Place {
            habit: Habit::Leaves,
            sent: Mailbox::Nowhere,
        });
    }
    let sent = mailbox(s, account).await?;
    let habit = if caps.auto_saves_sent || is_known_to_keep(s, account.id).await? {
        Habit::Keeps
    } else {
        learned(s, account.id, &sent).await?
    };
    Ok(Place { habit, sent })
}

async fn learned(s: &Session, account: AccountId, sent: &Mailbox) -> Result<Habit> {
    match s.store.note(Some(account), NOTE).await?.as_deref() {
        Some(YES) => return Ok(Habit::Kept),
        Some(NO) => {}
        _ => return Ok(Habit::Unknown),
    }
    if !are_there_two(s, account, sent).await? {
        return Ok(Habit::Leaves);
    }
    learn(s, account, Habit::Kept).await?;
    Ok(Habit::Kept)
}

/// Remember it for the next messages of the account.
pub(super) async fn learn(s: &Session, account: AccountId, habit: Habit) -> Result<()> {
    let note = match habit {
        Habit::Keeps | Habit::Kept => Some(YES),
        Habit::Leaves => Some(NO),
        Habit::Unknown => None,
    };
    s.store.set_note(Some(account), NOTE, note).await
}

/// It is another server now, and another mailbox for sent mail.
pub(super) async fn forget(s: &Session, account: AccountId) -> Result<()> {
    lock(&s.outbox.ours.0).remove(&account);
    learn(s, account, Habit::Unknown).await
}

async fn is_known_to_keep(s: &Session, account: AccountId) -> Result<bool> {
    let config = s.store.account(account).await?.config;
    Ok(pr_discover::known(&config).is_some_and(|p| p.saves_sent()))
}

// ── Second copies ──

/// Messages whose copy in Sent came from us.
#[derive(Default)]
pub(super) struct Ours(Mutex<HashMap<AccountId, VecDeque<Filed>>>);

#[derive(Clone)]
struct Filed {
    id: MessageId,
    /// From its headers.
    message_id: String,
}

/// The copy of a message in this conversation was put into Sent by us.
pub(super) async fn we_have_filed(
    s: &Session,
    account: AccountId,
    sent: &Mailbox,
    thread: ThreadId,
) -> Result<()> {
    let Mailbox::Here { id: sent, .. } = sent else {
        return Ok(());
    };
    let found = match s.store.thread(thread).await {
        Ok(found) => found,
        Err(e) if is_gone(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    // If there are several, the others have had their turn.
    let all = found.detail.messages.iter().zip(&found.messages);
    let last = all
        .filter(|(m, _)| m.mailbox_ids.contains(sent))
        .max_by_key(|(m, _)| m.id);
    if let Some((_, m)) = last
        && let Some(message_id) = m.headers.message_id.clone()
    {
        let mut all = lock(&s.outbox.ours.0);
        let its = all.entry(account).or_default();
        its.push_back(Filed {
            id: m.id,
            message_id,
        });
        if its.len() > LAST {
            its.pop_front();
        }
    }
    Ok(())
}

/// Whether there is a copy in Sent besides ours. Then the server has put it there.
async fn are_there_two(s: &Session, account: AccountId, sent: &Mailbox) -> Result<bool> {
    let Mailbox::Here { id: sent, .. } = sent else {
        return Ok(false);
    };
    let ours = lock(&s.outbox.ours.0).get(&account).cloned();
    for ours in ours.into_iter().flatten() {
        // The other one was seen for the first time after the message was written here.
        let later = s
            .store
            .messages_after(Some(account), Some(*sent), ours.id, MANY);
        for id in later.await? {
            let message = match s.store.message(id).await {
                Ok(message) => message,
                Err(e) if is_gone(&e) => continue,
                Err(e) => return Err(e),
            };
            if message.headers.message_id.as_ref() == Some(&ours.message_id) {
                lock(&s.outbox.ours.0).remove(&account);
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// ── The mailbox ──

fn is_sent(m: &RemoteMailbox) -> bool {
    m.role == Some(MailboxRole::Sent)
}

/// The `remote_id` of the mailbox for sent mail, whether or not it is kept on this device.
pub(super) async fn sent(s: &Session, account: AccountId) -> Result<Option<String>> {
    let boxes = s.store.stored_mailboxes(account).await?;
    let its = boxes.into_iter().map(|b| b.remote).find(is_sent);
    Ok(its.map(|m| m.remote_id))
}

pub(super) async fn mailbox(s: &Session, account: &Account) -> Result<Mailbox> {
    let mut boxes = s.store.stored_mailboxes(account.id).await?;
    if !boxes.iter().any(|b| is_sent(&b.remote)) {
        return Ok(Mailbox::Nowhere);
    }
    boxes.retain(|b| b.synced && b.remote.selectable);
    let Some(sent) = boxes.iter().find(|b| is_sent(&b.remote)) else {
        return Ok(Mailbox::Elsewhere);
    };
    let (id, remote_id) = (sent.id, sent.remote.remote_id.clone());
    let kept: Vec<RemoteMailbox> = boxes.into_iter().map(|b| b.remote).collect();
    let scopes = account.link.provider.scopes(&kept);
    let Some(scope) = scopes.iter().find(|s| s.mailboxes.contains(&remote_id)) else {
        return Ok(Mailbox::Elsewhere);
    };
    let states = s.store.scopes(account.id).await?;
    let state = states.iter().find(|state| state.scope == scope.id);
    Ok(Mailbox::Here {
        id,
        remote_id,
        read_at: state.and_then(|s| s.synced_at),
    })
}
