//! Mailboxes: creating, changing, emptying, deleting, writing them into files, and filling them from files.
//!
//! What other programs would see is done on the server first, while the user waits. Only then it is noted
//! here, so that a refusal changes nothing. What concerns this device alone, such as a colour, needs no
//! connection.

mod delete;
mod export;
mod import;
mod long;
#[cfg(test)]
mod tests;

pub(crate) use delete::delete;
pub(crate) use export::{cancel_export, export};
pub(crate) use import::{cancel_import, import};

use crate::account::Account;
use crate::actions;
use crate::filters;
use crate::search::servers::newest_in;
use crate::session::Session;
use pr_store::{Changes, MailboxSettings, StoredMailbox};
use pr_types::api::{
    Action, CreateMailboxReq, Mailbox, MailboxRef, Target, UpdateMailboxReq, View,
};
use pr_types::{
    Error, ErrorKind, MailboxId, MailboxKind, MailboxRole, OpOutcome, RemoteOp, Result,
};
use std::sync::Arc;
use tokio::sync::MutexGuard;
use unicode_normalization::UnicodeNormalization;

/// Longer names are refused by many servers, and nobody could read them in a list.
const LONGEST: usize = 200;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    doomed: delete::Doomed,
    export: long::Slot,
    import: long::Slot,
    uploaded: import::Uploaded,
}

/// Mailboxes that are being deleted at this moment. Nothing new should go in there.
pub(crate) fn doomed(s: &Session) -> Vec<MailboxId> {
    s.mailboxes.doomed.all()
}

/// `mailboxes.list`
pub(crate) async fn list(s: &Arc<Session>) -> Result<Vec<Mailbox>> {
    s.store.mailboxes().await
}

/// `mailboxes.create`
pub(crate) async fn create(s: &Arc<Session>, req: CreateMailboxReq) -> Result<Mailbox> {
    let me = s.clone();
    // Once the server has it, it belongs into the list, whoever still waits for the answer.
    s.finish(async move { make(&me, req).await }).await
}

/// `mailboxes.update`
pub(crate) async fn update(s: &Arc<Session>, req: UpdateMailboxReq) -> Result<Mailbox> {
    let me = s.clone();
    s.finish(async move { change(&me, req).await }).await
}

/// `mailboxes.empty`
pub(crate) async fn empty(s: &Arc<Session>, req: MailboxRef) -> Result<()> {
    let me = s.clone();
    s.finish(async move { clear(&me, req.mailbox_id).await })
        .await
}

async fn make(s: &Arc<Session>, req: CreateMailboxReq) -> Result<Mailbox> {
    let a = s.account(req.account_id)?;
    let caps = a.caps();
    let kind = if caps.multi_mailbox {
        MailboxKind::Label
    } else {
        req.kind
    };
    if kind == MailboxKind::Label && !caps.multi_mailbox && !caps.keywords {
        return Err(Error::unsupported(
            "This account has no labels. Create a folder instead.",
        ));
    }
    if !caps.create_mailboxes && (caps.multi_mailbox || kind == MailboxKind::Folder) {
        return Err(Error::unsupported(
            "New folders cannot be created in this account",
        ));
    }
    let name = checked_name(&req.name)?;
    check_color(req.color.as_deref())?;
    let parent = req.parent_id.filter(|p| p.0 != 0);
    let check = |known: &Known| {
        known.check_free(&name, parent, kind, None)?;
        parent.map(|p| known.above(p, kind)).transpose()
    };
    // At once, so that nobody has to wait for a refusal, and again when nobody else can change anything.
    check(&Known::of(s, &a).await?)?;
    let turn = a.promptly(a.turn()).await;
    let known = Known::of(s, &a).await?;
    let above = check(&known)?;
    let op = RemoteOp::CreateMailbox {
        name,
        parent: above,
        kind,
    };
    let mailbox = a.promptly(on_server(&a, &turn, op)).await?.mailbox;
    let Some(mailbox) = mailbox else {
        a.mailboxes_changed();
        return Err(Error::protocol(
            "The server has not said whether this has worked. Look at the list in a moment.",
        ));
    };
    // Two names can be the same one to a server.
    if known
        .stored
        .iter()
        .any(|b| b.remote.remote_id == mailbox.remote_id)
    {
        return Err(taken(kind, false));
    }
    let new = s.store.add_mailbox(a.id, mailbox, req.color).await?;
    drop(turn);
    s.tell(Changes {
        mailbox_list: true,
        ..Changes::default()
    });
    a.selection_changed();
    filters::account_changed(s, a.id);
    Ok(new)
}

/// The server comes first, because it may refuse. What is left after that has been checked before.
async fn change(s: &Arc<Session>, req: UpdateMailboxReq) -> Result<Mailbox> {
    let id = req.mailbox_id;
    let old = s.store.mailbox(id).await?;
    let a = s.account(old.account_id)?;
    Known::of(s, &a).await?.check_stays(id)?;
    let is_inbox = old.role == Some(MailboxRole::Inbox);
    if req.synced == Some(false) && is_inbox {
        return Err(Error::invalid("The inbox is always kept on this device"));
    }
    if let Some(role) = req.role {
        use MailboxRole as R;
        let is_mark = old.kind == MailboxKind::Label && !a.caps().multi_mailbox;
        if is_inbox
            || is_mark
            || !old.selectable
            || !matches!(role, R::Archive | R::Drafts | R::Sent | R::Trash | R::Junk)
        {
            return Err(Error::invalid("This mailbox cannot be used for that"));
        }
    }
    check_color(req.color.as_deref())?;
    // Whatever the old name is like, it may stay.
    let name = req
        .name
        .as_deref()
        .filter(|n| *n != old.name)
        .map(checked_name)
        .transpose()?;
    let name = name.filter(|n| *n != old.name);
    let parent = req
        .parent_id
        .map(|p| Some(p).filter(|p| p.0 != 0))
        .filter(|p| *p != old.parent_id);
    let is_renamed = name.is_some() || parent.is_some();
    if is_renamed {
        rename(s, &a, id, name, parent).await?;
    }

    let selects = req.synced.is_some_and(|v| v != old.synced)
        || req.role.is_some_and(|r| old.role != Some(r));
    let settings = MailboxSettings {
        color: req.color,
        hidden: req.hidden,
        synced: req.synced,
        role: req.role,
    };
    let (new, changes) = s
        .store
        .set_mailbox_settings(id, settings)
        .await
        .map_err(|e| {
            if is_renamed {
                e.context("Everything but the name and the place has stayed as it was")
            } else {
                e
            }
        })?;
    s.tell(changes);
    if selects {
        a.selection_changed();
        filters::account_changed(s, a.id);
        // What is only in there need not be here any more. That is not left to the next time of tidying up.
        s.timers.settings_changed();
    }
    Ok(new)
}

/// `parent`: `None` stays where it is, `Some(None)` goes to the top.
async fn rename(
    s: &Arc<Session>,
    a: &Arc<Account>,
    id: MailboxId,
    name: Option<String>,
    parent: Option<Option<MailboxId>>,
) -> Result<()> {
    let check = |known: &Known| {
        known.check_stays(id)?;
        let old = known
            .get(id)
            .ok_or_else(|| Error::not_found("This one does not exist any more"))?;
        let what = word(old.kind);
        let mailbox = known.remote_id(id).filter(|_| old.can_rename);
        let mailbox = mailbox.ok_or_else(|| {
            Error::unsupported(format!("This {what} cannot get another name or place"))
        })?;
        let above = match parent {
            Some(Some(p)) if known.path_to(p).any(|m| m.id == id) => {
                return Err(Error::invalid(format!(
                    "A {what} cannot be moved into itself"
                )));
            }
            Some(Some(p)) => Some(Some(known.above(p, old.kind)?)),
            Some(None) => Some(None),
            None => None,
        };
        let name = name.clone().unwrap_or_else(|| old.name.clone());
        known.check_free(&name, parent.unwrap_or(old.parent_id), old.kind, Some(id))?;
        Ok(RemoteOp::RenameMailbox {
            mailbox,
            name,
            parent: above,
        })
    };
    // As above.
    check(&Known::of(s, a).await?)?;
    // Mail that a server files under an old name would bring the folder back.
    let all = delete::family(s, id).await?;
    let moving = filters::moves(s, a.id, all.iter().map(|m| m.id).collect()).await;
    let turn = a.promptly(a.turn()).await;
    let op = check(&Known::of(s, a).await?)?;
    let outcome = a.promptly(on_server(a, &turn, op)).await?;
    let changes = s.store.rename_mailbox(id, outcome).await;
    drop(turn);
    // Folders below it have other names now, too.
    a.mailboxes_changed();
    a.selection_changed();
    drop(moving);
    s.tell(changes?);
    Ok(())
}

/// Delete for good what the user has seen in Trash or Junk.
async fn clear(s: &Arc<Session>, id: MailboxId) -> Result<()> {
    let bin = s.store.mailbox(id).await?;
    if !matches!(bin.role, Some(MailboxRole::Trash | MailboxRole::Junk)) {
        return Err(Error::invalid("Only Trash and Spam can be emptied"));
    }
    let a = s.account(bin.account_id)?;
    // On a drop box the server has no Trash, and there may be none on the server yet.
    let remote = Known::of(s, &a)
        .await?
        .remote_id(id)
        .filter(|_| !a.caps().drop_box);
    if let Some(mailbox) = remote.clone().filter(|_| !bin.synced) {
        // What is in it now is not known here. It is enough to know the newest: all others are older.
        match newest_in(s, &a, mailbox, 1).await {
            Err(e) if e.kind != ErrorKind::Unsupported => return Err(unreachable_server(e)),
            _ => {}
        }
    }
    let view = View::Mailbox { mailbox_id: id };
    let up_to = s.store.list(view.clone(), 0, 0).await?.up_to;
    if let Some(mailbox) = remote {
        let limits = s.store.empty_limits(id).await?;
        let op = RemoteOp::EmptyMailbox {
            mailbox: mailbox.clone(),
            received_until: limits.received_until,
            last_uid: limits.last_uid,
        };
        let turn = a.promptly(a.turn()).await;
        a.patiently(on_server(&a, &turn, op)).await?;
        let changes = s.store.mailbox_emptied(id, limits).await?;
        drop(turn);
        s.tell(changes);
        a.mailbox_changed(&mailbox);
    }
    // What was still on its way there, and what exists only here.
    let rest = s
        .store
        .act(Target::Everything { view, up_to }, Action::DeleteForever)
        .await?;
    actions::stored(s, rest.changes);
    rest.error.map_or(Ok(()), Err)
}

/// What there is in an account.
struct Known {
    shown: Vec<Mailbox>,
    stored: Vec<StoredMailbox>,
    /// Its labels are places, not marks.
    multi: bool,
    doomed: Vec<MailboxId>,
}

impl Known {
    async fn of(s: &Session, a: &Account) -> Result<Self> {
        let mut shown = s.store.mailboxes().await?;
        shown.retain(|m| m.account_id == a.id);
        let stored = s.store.stored_mailboxes(a.id).await?;
        Ok(Self {
            shown,
            stored,
            multi: a.caps().multi_mailbox,
            doomed: s.mailboxes.doomed.all(),
        })
    }

    fn get(&self, id: MailboxId) -> Option<&Mailbox> {
        self.shown.iter().find(|m| m.id == id)
    }

    /// `None` if the server does not have it.
    fn remote_id(&self, id: MailboxId) -> Option<String> {
        self.stored
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.remote.remote_id.clone())
    }

    /// It and everything above it.
    fn path_to(&self, id: MailboxId) -> impl Iterator<Item = &Mailbox> {
        // No longer than there are mailboxes, even if a server puts two of them into each other.
        std::iter::successors(self.get(id), |m| self.get(m.parent_id?)).take(self.shown.len())
    }

    /// Whether nobody is just deleting it.
    fn check_stays(&self, id: MailboxId) -> Result<()> {
        match self.path_to(id).find(|m| self.doomed.contains(&m.id)) {
            Some(m) => Err(Error::conflict(format!(
                "This {} is just being deleted",
                word(m.kind)
            ))),
            None => Ok(()),
        }
    }

    /// What the server calls a mailbox that is to contain another one.
    fn above(&self, id: MailboxId, kind: MailboxKind) -> Result<String> {
        let Some(m) = self.get(id) else {
            return Err(Error::not_found(
                "The one it was to be put into does not exist in this account",
            ));
        };
        if !self.multi && (kind == MailboxKind::Label || m.kind == MailboxKind::Label) {
            return Err(Error::invalid(
                "The labels of this account cannot contain others or be inside of one",
            ));
        }
        self.check_stays(id)?;
        self.remote_id(id)
            .ok_or_else(|| Error::invalid("This one cannot contain others"))
    }

    /// Whether a name is not used yet in this place, except by the one that is about to change.
    fn check_free(
        &self,
        name: &str,
        parent: Option<MailboxId>,
        kind: MailboxKind,
        except: Option<MailboxId>,
    ) -> Result<()> {
        // Many servers do not care for case, and people would confuse them.
        let plain = |name: &str| name.nfc().collect::<String>().to_lowercase();
        let new = plain(name);
        let is_same = |m: &&Mailbox| {
            m.parent_id == parent
                && (self.multi || m.kind == kind)
                && Some(m.id) != except
                && plain(&m.name) == new
        };
        self.shown
            .iter()
            .find(is_same)
            .map_or(Ok(()), |m| Err(taken(m.kind, m.hidden)))
    }
}

/// Have the server change something, which cannot wait for a connection.
async fn on_server(a: &Account, turn: &MutexGuard<'_, ()>, op: RemoteOp<'_>) -> Result<OpOutcome> {
    a.apply(turn, op).await.map_err(|e| {
        if e.is_transient() {
            // Nobody knows whether it was done.
            a.mailboxes_changed();
        }
        unreachable_server(e)
    })
}

/// Errors of the network say what has happened, but not what to do.
fn unreachable_server(e: Error) -> Error {
    match e.kind {
        ErrorKind::Network | ErrorKind::Timeout => {
            let message =
                "The mail server cannot be reached. Try again when there is a connection.";
            Error {
                message: message.into(),
                ..e
            }
        }
        _ => e,
    }
}

fn word(kind: MailboxKind) -> &'static str {
    match kind {
        MailboxKind::Label => "label",
        MailboxKind::Folder => "folder",
    }
}

fn taken(kind: MailboxKind, hidden: bool) -> Error {
    let word = word(kind);
    Error::conflict(if hidden {
        format!("There is a {word} with this name already. It is hidden from the list.")
    } else {
        format!("There is a {word} with this name already. Choose another one.")
    })
}

/// A name as it goes to the server, which decides whether it likes every character in it. Only the
/// provider knows which one separates the levels.
fn checked_name(name: &str) -> Result<String> {
    // One character for each letter with an accent, whatever it was typed or copied as (RFC 5198). To many
    // servers the other way of writing it is another name, but nobody can see the difference.
    let name: String = name.trim().nfc().collect();
    if name.is_empty() {
        return Err(Error::invalid("Enter a name"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::invalid("A name has to be a single line"));
    }
    if name.chars().count() > LONGEST {
        return Err(Error::invalid(format!(
            "This name is too long. Use at most {LONGEST} characters."
        )));
    }
    Ok(name)
}

/// Empty for none.
fn check_color(color: Option<&str>) -> Result<()> {
    let is_color = |c: &str| {
        let digits = c.strip_prefix('#').unwrap_or_default();
        c.is_empty()
            || matches!(digits.len(), 3 | 6) && digits.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if color.is_none_or(is_color) {
        Ok(())
    } else {
        Err(Error::invalid(
            "This is not a colour. Write it like #3a6fb0.",
        ))
    }
}
