//! Google, where a message is stored once and its mailboxes are labels.
//!
//! Over IMAP every label looks like a folder, and a message with three labels like four messages,
//! because `All Mail` has it, too. So we work with `All Mail`, `Spam` and `Trash` only: every
//! message is in exactly one of them, under a number of its own (X-GM-MSGID), and `All Mail` tells
//! the labels of each (X-GM-LABELS). For the rest of the program the labels are mailboxes called
//! `gl:<name>`, the system's own ones `gl:\Inbox`, `gl:\Sent` and `gl:\Draft`. Stars and importance
//! are flags.
//!
//! `All Mail` can be hidden from IMAP in the settings of Google. Then the labels are treated as the
//! folders they pretend to be.

pub(crate) mod labels;
pub(crate) mod names;

use crate::{
    facts::{Facts, Layout},
    mailboxes::{Entry, add_parents, describe, unique_ids},
    wire::{names::display, response::MailboxStatus},
};
use pr_types::{MailboxKind, MailboxRole, RemoteMailbox};

/// In front of the name of a label.
pub(crate) const LABEL: &str = "gl:";
pub(crate) const INBOX: &str = "gl:\\Inbox";
pub(crate) const SENT: &str = "gl:\\Sent";
pub(crate) const DRAFTS: &str = "gl:\\Draft";

/// The mailboxes that hold messages, and those with a purpose. Their names depend on the language
/// of the user, and in some countries on the law: `[Google Mail]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Special {
    pub all: String,
    pub spam: Option<String>,
    pub trash: Option<String>,
    pub sent: Option<String>,
    pub drafts: Option<String>,
}

impl Special {
    /// `None` if `All Mail` cannot be seen.
    pub fn find(entries: &[Entry]) -> Option<Self> {
        let with = |names: &[&str]| {
            entries
                .iter()
                .find(|e| e.is_selectable() && names.iter().any(|n| e.has(n)))
                .map(|e| e.id.clone())
        };
        Some(Self {
            all: with(&["all", "allmail"])?,
            spam: with(&["junk", "spam"]),
            trash: with(&["trash"]),
            sent: with(&["sent"]),
            drafts: with(&["drafts"]),
        })
    }

    /// The mailbox that IMAP shows for one of our `remote_id`s.
    pub fn folder_of<'a>(&'a self, id: &'a str) -> Option<&'a str> {
        match id {
            INBOX => Some("INBOX"),
            SENT => self.sent.as_deref(),
            DRAFTS => self.drafts.as_deref(),
            _ => match id.strip_prefix(LABEL) {
                Some(label) if label.starts_with('\\') => None,
                Some(label) => Some(label),
                None => Some(id),
            },
        }
    }
}

/// Whether the messages in this mailbox carry labels.
pub(crate) fn is_all_mail(facts: &Facts, mailbox: &str) -> bool {
    facts
        .layout()
        .and_then(|l| l.google.as_ref().map(|g| g.all == mailbox))
        .unwrap_or(false)
}

/// The list as the rest of the program sees it.
pub(crate) fn mailboxes(
    entries: &[Entry],
    layout: &Layout,
    status: impl Fn(&str) -> Option<MailboxStatus>,
) -> Vec<RemoteMailbox> {
    let Some(special) = &layout.google else {
        return Vec::new();
    };
    let root = special.all.rsplit_once('/').map(|(root, _)| root);
    // `[Gmail]` itself and views of it like Starred, Important and Chats.
    let is_system = |id: &str| {
        root.is_some_and(|r| {
            id.strip_prefix(r)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let mut out = vec![label(
        INBOX,
        vec!["Inbox".into()],
        Some(MailboxRole::Inbox),
        status("INBOX"),
    )];
    let mut own = Vec::new();
    for e in entries {
        let is = |id: &Option<String>| id.as_ref() == Some(&e.id);
        let name = || e.id.rsplit('/').next().map(display).into_iter().collect();
        if e.id == special.all {
            out.push(folder(e, layout, MailboxRole::All, "gm:all"));
        } else if is(&special.spam) {
            out.push(folder(e, layout, MailboxRole::Junk, "gm:spam"));
        } else if is(&special.trash) {
            out.push(folder(e, layout, MailboxRole::Trash, "gm:trash"));
        } else if is(&special.sent) {
            out.push(label(SENT, name(), Some(MailboxRole::Sent), status(&e.id)));
        } else if is(&special.drafts) {
            out.push(label(
                DRAFTS,
                name(),
                Some(MailboxRole::Drafts),
                status(&e.id),
            ));
        } else if e.id != "INBOX" && !is_system(&e.id) {
            own.push(describe(e, layout, status(&e.id).as_ref()));
        }
    }
    unique_ids(&mut own);
    add_parents(&mut own, layout, entries);
    out.extend(own.into_iter().map(as_label));
    out.sort_by_cached_key(|m| {
        (
            m.role != Some(MailboxRole::Inbox),
            m.path.iter().map(|p| p.to_lowercase()).collect::<Vec<_>>(),
        )
    });
    out
}

/// `All Mail`, `Spam` and `Trash`. When the user chooses another language, they are the same
/// mailboxes under another name, which `stable_id` tells.
fn folder(e: &Entry, layout: &Layout, role: MailboxRole, stable_id: &str) -> RemoteMailbox {
    let mut m = describe(e, layout, None);
    m.path = m.path.pop().into_iter().collect();
    RemoteMailbox {
        role: Some(role),
        parent: None,
        stable_id: Some(stable_id.to_owned()),
        subscribed: true,
        can_rename: false,
        can_delete: false,
        ..m
    }
}

/// A label of Google's own, which always has the same id.
pub(crate) fn label(
    id: &str,
    path: Vec<String>,
    role: Option<MailboxRole>,
    status: Option<MailboxStatus>,
) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: id.to_owned(),
        path,
        parent: None,
        stable_id: None,
        role,
        kind: MailboxKind::Label,
        selectable: true,
        subscribed: true,
        can_rename: false,
        can_delete: false,
        total: status.as_ref().and_then(|s| s.messages),
        unread: status.and_then(|s| s.unseen),
        color: None,
    }
}

/// What IMAP shows as a folder, as the label it is.
pub(crate) fn as_label(m: RemoteMailbox) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: format!("{LABEL}{}", m.remote_id),
        parent: m.parent.map(|p| format!("{LABEL}{p}")),
        kind: MailboxKind::Label,
        role: None,
        // A label without messages of its own can still be given to some.
        selectable: true,
        subscribed: true,
        can_rename: true,
        can_delete: true,
        ..m
    }
}

/// The name of a label that the user has made.
pub(crate) fn own_name(id: &str) -> Option<&str> {
    id.strip_prefix(LABEL)
        .filter(|n| !n.is_empty() && !n.starts_with('\\'))
}

/// A label that was seen on a message, and that the store does not have. `None` if it is none of
/// the user's.
pub(crate) fn unlisted(id: &str, facts: &Facts) -> Option<RemoteMailbox> {
    let name = own_name(id)?;
    let entry = Entry {
        id: name.to_owned(),
        delimiter: Some('/'),
        attributes: Vec::new(),
    };
    let layout = facts.layout().unwrap_or_default();
    let status = facts
        .status(name)
        .filter(|s| s.uidvalidity.is_some_and(|v| facts.is_unique(v)));
    Some(as_label(describe(&entry, &layout, status.as_ref())))
}
