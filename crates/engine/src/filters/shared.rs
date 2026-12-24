//! A filter in the form in which it is kept on a server, for Postrider on other computers.
//!
//! It is what the user has written, with folders by the names that the server gives them. Whatever else
//! stands in the script is made from it, here as well as there, so nothing else has to be believed: a
//! filter that pretends to do something else than it does is found out by composing it again.
//!
//! All of it comes from a server and is data from outside. It is bounded, it is read strictly, and a
//! filter is taken over only if it could have been saved here ([`rules::check`](crate::rules::check)).

use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use base64::{Engine as _, alphabet};
use pr_store::StoredMailbox;
use pr_types::api::{Account, Mailbox, Rule, RuleAction};
use pr_types::{AccountId, Category, Incoming, MailboxId, MailboxRole, RuleId, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// More than a filter with the longest conditions and the most actions needs.
const LONGEST: usize = 100_000;
/// The store does not keep more.
pub(super) const MOST: usize = 1000;
const LONGEST_NAME: usize = 1000;
/// Computers that a filter was moved between, the last ones.
const MOST_HOMES: usize = 5;

/// A filter as the user wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Shared {
    pub name: String,
    pub on: bool,
    pub query: String,
    #[serde(rename = "do")]
    pub deeds: Vec<Deed>,
    pub stop: bool,
    /// Whose task it is to forward what the server does not.
    pub homes: Vec<Home>,
}

/// [`RuleAction`], with mailboxes by their names on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Deed {
    Archive,
    Read,
    Star,
    Important,
    Label(String),
    Move(String),
    Trash,
    NeverJunk,
    Tab(Category),
    Forward(String),
    Quiet,
}

/// A computer that is responsible for a filter, from some moment on.
///
/// Two computers that see the same message must not both forward it, and neither of them knows
/// whether the other one is switched on. So it is always the one on which the filter was saved
/// last. It also means that nothing is ever forwarded from here because a server said so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Home {
    #[serde(rename = "by")]
    pub device: String,
    /// For mail that arrived at this time or later. The others have to have heard of it by then.
    pub since: Timestamp,
}

/// Why something on the server cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Trouble {
    /// It is no filter of ours, or too large.
    Nonsense,
    /// It names this folder or label, which is not known, or not yet.
    Folder(String),
}

/// The names that the mailboxes of an account have in scripts.
#[derive(Debug, Clone, Default)]
pub(super) struct Names {
    by_id: HashMap<MailboxId, String>,
    by_name: HashMap<String, MailboxId>,
    /// They exist here, and their account is about to create them on the server.
    planned: HashSet<MailboxId>,
}

impl Names {
    pub fn new(account: &Account, all: &[Mailbox], stored: &[StoredMailbox]) -> Self {
        let usable = stored.iter().filter(|m| m.remote.selectable);
        let by_id: HashMap<MailboxId, String> = usable
            .map(|m| (m.id, name_of(&account.config.incoming, m)))
            .collect();
        let own = all.iter().filter(|m| m.account_id == account.id);
        let on_server: HashSet<MailboxId> = stored.iter().map(|m| m.id).collect();
        Self {
            by_name: by_id.iter().map(|(id, name)| (name.clone(), *id)).collect(),
            by_id,
            planned: own
                .map(|m| m.id)
                .filter(|id| !on_server.contains(id))
                .collect(),
        }
    }

    /// `None` for one that the account does not have.
    fn of(&self, id: MailboxId) -> Result<Option<&str>, Trouble> {
        if self.planned.contains(&id) {
            return Err(Trouble::Folder(String::new()));
        }
        Ok(self.by_id.get(&id).map(String::as_str))
    }

    pub fn find(&self, name: &str) -> Result<MailboxId, Trouble> {
        // The server does not care how the inbox is written.
        let is_inbox = name.eq_ignore_ascii_case(INBOX);
        let name = if is_inbox { INBOX } else { name };
        let missing = || Trouble::Folder(name.to_owned());
        self.by_name.get(name).copied().ok_or_else(missing)
    }
}

const INBOX: &str = "INBOX";

/// What a script calls a mailbox: the name that it has over IMAP, as IMAP writes it. Another computer with the
/// same account may use that.
pub(super) fn name_of(incoming: &Incoming, m: &StoredMailbox) -> String {
    match incoming {
        Incoming::Jmap { .. } if m.remote.role == Some(MailboxRole::Inbox) => INBOX.to_owned(),
        // There, the id says nothing to anybody else.
        Incoming::Jmap { .. } => as_in_imap(&m.remote.path.join("/")),
        _ => m.remote.remote_id.clone(),
    }
}

/// `,` in place of `/`, and no padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::IMAP_MUTF7,
    GeneralPurposeConfig::new().with_encode_padding(false),
);

/// Modified UTF-7 (RFC 3501, 5.1.3).
fn as_in_imap(name: &str) -> String {
    let is_plain = |c: char| (' '..='~').contains(&c);
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let is_next = |c| is_plain(c) != is_plain(first);
        let (part, others) = rest.split_at(rest.find(is_next).unwrap_or(rest.len()));
        rest = others;
        if is_plain(first) {
            out.push_str(&part.replace('&', "&-"));
        } else {
            let units: Vec<u8> = part.encode_utf16().flat_map(u16::to_be_bytes).collect();
            out.push('&');
            BASE64.encode_string(units, &mut out);
            out.push('-');
        }
    }
    out
}

impl Shared {
    /// A filter of this computer, without what it says about mailboxes of other accounts or about
    /// some that are gone. It has to wait if a folder is not on the server yet.
    pub fn of(rule: &Rule, names: &Names, homes: Vec<Home>) -> Result<Self, Trouble> {
        let deed = |a: &RuleAction| {
            Ok(Some(match a {
                RuleAction::Archive => Deed::Archive,
                RuleAction::MarkRead => Deed::Read,
                RuleAction::Star => Deed::Star,
                RuleAction::Important => Deed::Important,
                RuleAction::AddLabel { mailbox_id } => match names.of(*mailbox_id)? {
                    Some(name) => Deed::Label(name.to_owned()),
                    None => return Ok(None),
                },
                RuleAction::Move { mailbox_id } => match names.of(*mailbox_id)? {
                    Some(name) => Deed::Move(name.to_owned()),
                    None => return Ok(None),
                },
                RuleAction::Trash => Deed::Trash,
                RuleAction::NeverJunk => Deed::NeverJunk,
                RuleAction::SetCategory { category } => Deed::Tab(*category),
                RuleAction::Forward { to } => Deed::Forward(to.clone()),
                RuleAction::Quiet => Deed::Quiet,
            }))
        };
        let deeds = rule.actions.iter().map(deed).filter_map(Result::transpose);
        Ok(Self {
            name: rule.name.clone(),
            on: rule.enabled,
            query: rule.query.clone(),
            deeds: deeds.collect::<Result<_, _>>()?,
            stop: rule.stop,
            homes,
        })
    }

    /// For this account alone, whatever it was where it comes from.
    pub fn rule(
        &self,
        id: RuleId,
        account: AccountId,
        names: &Names,
        position: u32,
    ) -> Result<Rule, Trouble> {
        let action = |d: &Deed| {
            Ok(match d {
                Deed::Archive => RuleAction::Archive,
                Deed::Read => RuleAction::MarkRead,
                Deed::Star => RuleAction::Star,
                Deed::Important => RuleAction::Important,
                Deed::Label(name) => RuleAction::AddLabel {
                    mailbox_id: names.find(name)?,
                },
                Deed::Move(name) => RuleAction::Move {
                    mailbox_id: names.find(name)?,
                },
                Deed::Trash => RuleAction::Trash,
                Deed::NeverJunk => RuleAction::NeverJunk,
                Deed::Tab(category) => RuleAction::SetCategory {
                    category: *category,
                },
                Deed::Forward(to) => RuleAction::Forward { to: to.clone() },
                Deed::Quiet => RuleAction::Quiet,
            })
        };
        Ok(Rule {
            id,
            name: self.name.clone(),
            enabled: self.on,
            account_id: Some(account),
            query: self.query.clone(),
            actions: self.deeds.iter().map(action).collect::<Result<_, _>>()?,
            stop: self.stop,
            position,
            on_server: false,
            server_note: None,
        })
    }

    /// For the script.
    pub fn write(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn read(text: &str) -> Result<Self, Trouble> {
        if text.len() > LONGEST {
            return Err(Trouble::Nonsense);
        }
        let read: Self = serde_json::from_str(text).map_err(|_| Trouble::Nonsense)?;
        let is_sound = read.name.len() <= LONGEST_NAME
            && !read.homes.is_empty()
            && read.homes.len() <= MOST_HOMES
            && read.homes.iter().all(|h| is_device(&h.device));
        is_sound.then_some(read).ok_or(Trouble::Nonsense)
    }

    /// Two filters that are the same have the same one, whoever forwards what the server does not.
    /// Short, because every computer remembers it for every filter.
    pub fn digest(&self) -> String {
        let homes = Vec::new();
        short(
            &Self {
                homes,
                ..self.clone()
            }
            .write(),
        )
    }

    pub fn forwards(&self) -> impl Iterator<Item = &str> {
        self.deeds.iter().filter_map(|d| match d {
            Deed::Forward(to) => Some(to.as_str()),
            _ => None,
        })
    }
}

impl Home {
    /// The computer whose task a message is.
    pub fn responsible(homes: &[Self], received_at: Timestamp) -> Option<&str> {
        let begun = homes.iter().rev().find(|h| h.since <= received_at);
        begun.or(homes.first()).map(|h| h.device.as_str())
    }

    /// The filter was saved on this computer. `since` is late enough for the others to hear of it.
    pub fn moved(homes: &[Self], device: &str, since: Timestamp) -> Vec<Self> {
        let mut homes = homes.to_vec();
        if homes.last().is_none_or(|h| h.device != device) {
            let since = if homes.is_empty() { 0 } else { since };
            // Another one that was to begin later never does.
            homes.retain(|h| h.since < since);
            homes.push(Self {
                device: device.to_owned(),
                since,
            });
        }
        let surplus = homes.len().saturating_sub(MOST_HOMES);
        homes.drain(..surplus);
        homes
    }
}

/// 16 letters that nobody else has.
pub(super) fn random() -> String {
    format!("{:016x}", rand::random::<u64>())
}

/// Whether this can be the name of a filter or of a script. Others would be somebody's joke.
pub(super) fn is_name(text: &str) -> bool {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    (1..=40).contains(&text.len()) && text.bytes().all(is_plain)
}

fn is_device(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn short(text: &str) -> String {
    blake3::hash(text.as_bytes())
        .to_hex()
        .chars()
        .take(16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::as_in_imap;

    #[test]
    fn a_folder_has_the_same_name_whatever_reads_it() {
        for (name, expected) in [
            ("Work", "Work"),
            ("Entwürfe", "Entw&APw-rfe"),
            ("Q&A", "Q&-A"),
            ("Gärten & Co", "G&AOQ-rten &- Co"),
            ("~peter/mail/台北/日本語", "~peter/mail/&U,BTFw-/&ZeVnLIqe-"),
            ("🐅", "&2D3cBQ-"),
            ("", ""),
        ] {
            assert_eq!(as_in_imap(name), expected);
            assert_eq!(pr_testbed::imap::decode_name(expected), name);
        }
    }
}
