//! What is different on Google.
//!
//! A message is in one of three places: `All Mail`, `Spam` or `Trash`. Between them it is moved,
//! and gets a new number there. Everything else is a matter of labels, which are changed without
//! moving anything. Only in the last two can messages be deleted for good. What is expunged
//! elsewhere loses a label, so it has to go to the trash first. That is so as well when `All Mail`
//! is hidden, and we treat the labels as folders.
//!
//! A message leaves the trash for a label by being moved into the folder that IMAP shows for it.
//! Then the server tells its number in that folder, which is of no use to us, and `sync` finds it
//! in `All Mail`.

use super::{
    Change, TOGETHER,
    append::{self, New},
    change, enter,
    flags::Wish,
    keeps_messages, mailboxes, moves, no_draft,
};
use crate::{
    facts::{Facts, Layout},
    google::{LABEL, Special, as_label, labels::Labels, own_name},
    keywords::KEYWORD,
    mailboxes::role_of,
    refs::{Place, by_place},
    session::{LONG, Session},
    wire::{command::Command, fetch::Fetch, response::Response, set::parts},
};
use pr_types::{
    Error, ErrorKind, MailboxKind, MailboxRole, OpOutcome, RemoteOp, RemoteRef, Result, UidSet,
};

/// Where messages can be deleted for good.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Bins {
    Everywhere,
    /// Google: in others a message loses a label at most.
    Only {
        trash: Option<String>,
        spam: Option<String>,
    },
}

impl Bins {
    pub fn on_google(layout: &Layout) -> Self {
        let with = |role| {
            layout
                .entries
                .iter()
                .find(|e| role_of(e) == Some(role))
                .map(|e| e.id.clone())
        };
        Self::Only {
            trash: with(MailboxRole::Trash),
            spam: with(MailboxRole::Junk),
        }
    }

    /// How messages are deleted from this mailbox.
    pub fn delete_from(&self, place: &Place) -> Change<'_> {
        let is = |bin: &Option<String>| bin.as_ref() == Some(&place.mailbox);
        match self {
            Self::Only { trash, spam } if !is(trash) && !is(spam) => trash
                .as_deref()
                .map_or(Change::Undeletable, Change::Dispose),
            _ => Change::Delete,
        }
    }
}

pub(super) async fn apply(
    s: &mut Session,
    facts: &Facts,
    special: &Special,
    bins: &Bins,
    op: &RemoteOp<'_>,
    retry: bool,
) -> Result<OpOutcome> {
    let is_place = |id: &str| {
        id == special.all
            || special.trash.as_deref() == Some(id)
            || special.spam.as_deref() == Some(id)
    };
    let mut out = match op {
        RemoteOp::SetFlags { refs, add, remove } => {
            let wish = Wish::flags(*add, *remove);
            change(s, facts, refs, &|_| Change::Flags(&wish), retry).await?
        }
        RemoteOp::SetLabels { refs, add, remove } => {
            let wish = Wish::labels(add, remove)?;
            change(s, facts, refs, &|_| Change::Flags(&wish), retry).await?
        }
        RemoteOp::Move { refs, from, to } => {
            let target = folder_of(special, to)?;
            let label = |id: &String| Some(id.clone()).filter(|id| id.starts_with(LABEL));
            let wish = Wish::labels(&Vec::from_iter(label(to)), &Vec::from_iter(label(from)))?;
            let stays = |mailbox: &str| {
                mailbox == special.all && (target == special.all || label(to).is_some())
            };
            let what = |place: &Place| match stays(&place.mailbox) {
                true => Change::Flags(&wish),
                false => Change::Move(target),
            };
            let mut out = change(s, facts, refs, &what, retry).await?;
            let is_done = |r: &&RemoteRef| {
                !out.missing.contains(r) && !out.failed.iter().any(|(f, _)| f == *r)
            };
            let in_place =
                |r: &&RemoteRef| matches!(r, RemoteRef::Uid { mailbox, .. } if stays(mailbox));
            let same: Vec<_> = refs
                .iter()
                .filter(in_place)
                .filter(is_done)
                .map(|r| (r.clone(), Some(r.clone())))
                .collect();
            out.moved.extend(same);
            out
        }
        RemoteOp::Copy { refs, to } => {
            let elsewhere = |r: &RemoteRef| !matches!(r, RemoteRef::Uid { mailbox, .. } if *mailbox == special.all);
            if !to.starts_with(LABEL) || refs.iter().any(elsewhere) {
                return Err(Error::unsupported(
                    "On Google every message exists only once",
                ));
            }
            let wish = Wish::labels(std::slice::from_ref(to), &[])?;
            change(s, facts, refs, &|_| Change::Flags(&wish), retry).await?
        }
        RemoteOp::Delete { refs } => {
            change(s, facts, refs, &|place| bins.delete_from(place), retry).await?
        }
        RemoteOp::DeleteDrafts { mailbox, drafts } => {
            let refs: Vec<RemoteRef> = drafts.iter().map(|(r, _)| r.clone()).collect();
            let (mut due, mut filed) = (Vec::new(), Vec::new());
            for (place, uids) in by_place(&refs)? {
                let mut other = uids.clone();
                if place.mailbox == special.all {
                    other = match enter(s, &place).await {
                        // They are missing, which comes out below.
                        Err(e) if e.kind == ErrorKind::NotFound => UidSet::new(),
                        Err(e) => return Err(e),
                        Ok(_) => without(s, &uids, mailbox).await?,
                    };
                }
                filed.extend(other.iter().map(|uid| (place.reference(uid), no_draft())));
                due.extend(
                    uids.difference(&other)
                        .iter()
                        .map(|uid| place.reference(uid)),
                );
            }
            let mut out = change(s, facts, &due, &|place| bins.delete_from(place), retry).await?;
            out.failed.extend(filed);
            out
        }
        RemoteOp::Discard { .. } => return Err(keeps_messages()),
        RemoteOp::Append {
            mailbox,
            message,
            flags,
            received_at,
            message_id,
            replace,
        } => {
            let target = folder_of(special, mailbox)?;
            let new = New {
                mailbox: target,
                seen_in: if is_place(target) {
                    target
                } else {
                    &special.all
                },
                message: *message,
                flags: *flags,
                received_at: *received_at,
                message_id,
                replace: replace.as_ref().map(|(old, _)| old),
                label: Some(mailbox.as_str()).filter(|m| m.starts_with(LABEL)),
                bins,
            };
            append::append(s, facts, &new, retry).await?
        }
        RemoteOp::EmptyMailbox {
            mailbox,
            received_until,
            last_uid,
        } => {
            if !is_place(mailbox) || *mailbox == special.all {
                return Err(Error::invalid(
                    "Only the trash and the folder for spam can be emptied",
                ));
            }
            moves::empty(s, facts, mailbox, *received_until, *last_uid).await?;
            OpOutcome::default()
        }
        RemoteOp::CreateMailbox { name, parent, .. } => {
            let parent = parent.as_deref().map(above).transpose()?;
            mailboxes::create(s, facts, name, parent, MailboxKind::Folder).await?
        }
        RemoteOp::RenameMailbox {
            mailbox,
            name,
            parent,
        } => {
            let parent = match parent {
                Some(Some(p)) => Some(Some(above(p)?)),
                Some(None) => Some(None),
                None => None,
            };
            mailboxes::rename(s, facts, own_label(mailbox)?, name, parent, retry).await?
        }
        // Messages stay when they lose a label.
        RemoteOp::DeleteMailbox { mailbox } => {
            mailboxes::delete(s, facts, own_label(mailbox)?, false).await?
        }
    };
    let is_known = |r: &RemoteRef| matches!(r, RemoteRef::Uid { mailbox, .. } if is_place(mailbox));
    for (_, new) in &mut out.moved {
        new.take_if(|r| !is_known(r));
    }
    out.mailbox = out.mailbox.map(as_label);
    for (old, new) in &mut out.renamed {
        (*old, *new) = (format!("{LABEL}{old}"), format!("{LABEL}{new}"));
    }
    // The store hears of it through the outcome.
    facts.change_names(|names| {
        names.rename(&out.renamed);
        names.add(out.mailbox.as_slice());
        if let RemoteOp::DeleteMailbox { mailbox } = op {
            names.remove(mailbox);
        }
    });
    Ok(out)
}

/// Those of these messages in the open mailbox that are there without this label. Whoever sends or files a draft may
/// leave the message where it is, with its number, and change nothing but the labels.
pub(super) async fn without(s: &mut Session, uids: &UidSet, label: &str) -> Result<UidSet> {
    let mut out = UidSet::new();
    let utf8 = s.utf8;
    let commands: Vec<Command> = parts(uids, TOGETHER)
        .map(|(_, words)| Command::new(format!("UID FETCH {words} (UID X-GM-LABELS)")))
        .collect();
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Fetch(seq, c) = r {
                let f = Fetch::parse(seq, c);
                // Others may be mentioned without being asked for, and then without labels.
                if let (Some(uid), Some(labels)) = (f.uid, f.labels)
                    && !Labels::read(&labels, utf8)
                        .mailboxes
                        .iter()
                        .any(|m| m == label)
                {
                    out.insert(uid);
                }
            }
        })
        .await?;
    for outcome in outcomes {
        outcome?;
    }
    Ok(out)
}

/// The mailbox that IMAP shows for one of our ids.
fn folder_of<'a>(special: &'a Special, id: &'a str) -> Result<&'a str> {
    special
        .folder_of(id)
        .filter(|f| !f.is_empty())
        .ok_or_else(hidden)
}

/// The name of a label that belongs to the user. Keywords of other programs are labels, too.
fn own_label(id: &str) -> Result<&str> {
    if id.starts_with(KEYWORD) {
        return Ok(id);
    }
    own_name(id).ok_or_else(|| Error::invalid("This label belongs to Google and cannot be changed"))
}

/// The label that another one is put into.
fn above(id: &str) -> Result<&str> {
    let name = own_label(id)?;
    if id.starts_with(KEYWORD) {
        Err(Error::invalid("This label cannot contain others"))
    } else {
        Ok(name)
    }
}

pub(super) fn hidden() -> Error {
    Error::unsupported(
        "Google hides this mailbox from other programs. That can be changed in the settings of Google under \"Labels\"",
    )
}
