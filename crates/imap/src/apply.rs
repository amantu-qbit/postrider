//! Carries out what the user has done.
//!
//! Every operation can be repeated. When a connection is lost nobody knows how far the server got,
//! so a second attempt looks first at what is there. The numbers of messages mean something only
//! under one UIDVALIDITY, which is therefore known before anything is changed.
//!
//! Servers say `OK` to numbers that do not exist. So with every change goes the question which of
//! the messages are there, in the same round trip. A mailbox that has been open for a while may not
//! show what has come in since, so before a message counts as missing the server has to look once
//! more.

mod append;
mod copies;
mod disposal;
mod flags;
mod google;
mod mailboxes;
mod moves;
#[cfg(test)]
mod tests;

pub(crate) use moves::{finish, purge};

use crate::{
    facts::Facts,
    pool::{Lane, Pool, on_connection},
    refs::{Place, by_place},
    session::{LONG, Selected, Session, is_outdated},
    wire::{
        command::Command,
        names::{id_from_wire, wire_from_id},
        response::{MailboxStatus, Response},
    },
};
use append::New;
use flags::Wish;
use google::{Bins, hidden};
use pr_types::{Error, ErrorKind, OpOutcome, RemoteOp, RemoteRef, Result, UidSet};
use std::collections::HashMap;

/// Messages changed with one command.
const TOGETHER: u64 = 500;

pub(crate) async fn run(
    pool: &Pool,
    facts: &Facts,
    op: &RemoteOp<'_>,
    mut retry: bool,
) -> Result<OpOutcome> {
    on_connection!(pool, Lane::Bulk, |lease| {
        let result = apply(lease.session(), facts, op, retry).await;
        // If the connection had died, nobody knows what the server got to see.
        retry = true;
        result
    })
}

async fn apply(
    s: &mut Session,
    facts: &Facts,
    op: &RemoteOp<'_>,
    retry: bool,
) -> Result<OpOutcome> {
    let mut bins = Bins::Everywhere;
    if s.caps.is_google() {
        let layout = crate::mailboxes::layout(s, facts).await?;
        bins = Bins::on_google(&layout);
        if let Some(special) = &layout.google {
            return google::apply(s, facts, special, &bins, op, retry).await;
        }
    }
    match op {
        RemoteOp::SetFlags { refs, add, remove } => {
            let wish = Wish::flags(*add, *remove);
            change(s, facts, refs, &|_| Change::Flags(&wish), retry).await
        }
        RemoteOp::SetLabels { refs, add, remove } => {
            let wish = Wish::labels(add, remove)?;
            change(s, facts, refs, &|_| Change::Flags(&wish), retry).await
        }
        RemoteOp::Move { refs, to, .. } => {
            let to = folder(to)?;
            change(s, facts, refs, &|_| Change::Move(to), retry).await
        }
        RemoteOp::Copy { refs, to } => {
            let to = folder(to)?;
            change(s, facts, refs, &|_| Change::Copy(to), retry).await
        }
        RemoteOp::Delete { refs } => {
            change(s, facts, refs, &|place| bins.delete_from(place), retry).await
        }
        // A number belongs to one mailbox. What is not there any more has none, wherever it went.
        RemoteOp::DeleteDrafts { mailbox, drafts } => {
            let is_here =
                |r: &RemoteRef| matches!(r, RemoteRef::Uid { mailbox: m, .. } if m == mailbox);
            let refs = drafts.iter().map(|(r, _)| r.clone());
            let (here, elsewhere): (Vec<_>, Vec<_>) = refs.partition(is_here);
            let mut out = change(s, facts, &here, &|place| bins.delete_from(place), retry).await?;
            let filed = elsewhere.into_iter().map(|r| (r, no_draft()));
            out.failed.extend(filed);
            Ok(out)
        }
        RemoteOp::Discard { .. } => Err(keeps_messages()),
        RemoteOp::Append {
            mailbox,
            message,
            flags,
            received_at,
            message_id,
            replace,
        } => {
            let mailbox = folder(mailbox)?;
            let new = New {
                mailbox,
                seen_in: mailbox,
                message: *message,
                flags: *flags,
                received_at: *received_at,
                message_id,
                replace: replace.as_ref().map(|(old, _)| old),
                label: None,
                bins: &bins,
            };
            append::append(s, facts, &new, retry).await
        }
        RemoteOp::EmptyMailbox {
            mailbox,
            received_until,
            last_uid,
        } => moves::empty(s, facts, folder(mailbox)?, *received_until, *last_uid)
            .await
            .map(|()| OpOutcome::default()),
        RemoteOp::CreateMailbox { name, parent, kind } => {
            mailboxes::create(s, facts, name, parent.as_deref(), *kind).await
        }
        RemoteOp::RenameMailbox {
            mailbox,
            name,
            parent,
        } => {
            let parent = parent.as_ref().map(Option::as_deref);
            mailboxes::rename(s, facts, mailbox, name, parent, retry).await
        }
        RemoteOp::DeleteMailbox { mailbox } => mailboxes::delete(s, facts, mailbox, true).await,
    }
}

/// Somebody has sent it, or filed it, so it is not what was to be deleted.
fn no_draft() -> Error {
    Error::conflict("The draft was changed at the same time")
}

fn keeps_messages() -> Error {
    Error::unsupported("This server keeps messages, so there is nothing to discard")
}

/// A mailbox that can hold messages.
fn folder(id: &str) -> Result<&str> {
    if id.is_empty() || id.starts_with(crate::keywords::KEYWORD) {
        return Err(Error::invalid(
            "Messages can be put into folders, but not into labels",
        ));
    }
    Ok(id)
}

/// What is done with messages.
#[derive(Clone, Copy)]
enum Change<'a> {
    Flags(&'a Wish),
    Move(&'a str),
    Copy(&'a str),
    Delete,
    /// The same by way of the trash, which is this mailbox.
    Dispose(&'a str),
    /// The same where there is no way.
    Undeletable,
}

/// Does something with messages, one mailbox after the other: `what` says what in each. Fails if
/// nothing at all was changed.
async fn change<'a>(
    s: &mut Session,
    facts: &Facts,
    refs: &[RemoteRef],
    what: &(dyn Fn(&Place) -> Change<'a> + Sync),
    retry: bool,
) -> Result<OpOutcome> {
    let mut out = OpOutcome::default();
    let mut places = by_place(refs)?;
    if places.len() > 1 {
        places = check(s, places, &mut out).await?;
    }
    let (mut any, mut problem) = (!out.missing.is_empty(), None);
    for (place, uids) in places {
        let mut left = uids.clone();
        let done = match &problem {
            // Without a connection there is no point in going on.
            Some(e) if !s.is_clean() => Err(Error::clone(e)),
            _ => in_one_place(s, facts, &place, &mut left, what(&place), retry, &mut out).await,
        };
        any |= left != uids || done.is_ok();
        if let Err(e) = done {
            out.failed
                .extend(left.iter().map(|uid| (place.reference(uid), e.clone())));
            problem = problem.or(Some(e));
        }
    }
    match problem {
        Some(e) if !any => Err(e),
        _ => Ok(out),
    }
}

/// Makes sure that all the numbers are still valid. What is in mailboxes that do not exist any more
/// is missing.
async fn check(
    s: &mut Session,
    places: Vec<(Place, UidSet)>,
    out: &mut OpOutcome,
) -> Result<Vec<(Place, UidSet)>> {
    let utf8 = s.utf8;
    let ask = |(p, _): &(Place, UidSet)| {
        Command::new("STATUS ")
            .string(&wire_from_id(&p.mailbox, utf8))
            .text(" (UIDVALIDITY)")
    };
    let commands: Vec<Command> = places.iter().map(ask).collect();
    let mut valid: HashMap<String, u32> = HashMap::new();
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Mailbox(c) = r
                && let Some(status) = MailboxStatus::parse(c)
            {
                valid.extend(
                    status
                        .uidvalidity
                        .map(|v| (id_from_wire(&status.name, utf8), v)),
                );
            }
        })
        .await?;
    let mut there = Vec::with_capacity(places.len());
    for ((place, uids), outcome) in places.into_iter().zip(outcomes) {
        match outcome {
            Err(refused) if refused.error.kind == ErrorKind::NotFound => {
                out.missing
                    .extend(uids.iter().map(|uid| place.reference(uid)));
            }
            Err(refused) => return Err(refused.error),
            Ok(_) if valid.get(&place.mailbox) == Some(&place.uidvalidity) => {
                there.push((place, uids))
            }
            Ok(_) => return Err(Place::expired()),
        }
    }
    Ok(there)
}

/// `left` are the messages that have not been dealt with, also after an error.
async fn in_one_place(
    s: &mut Session,
    facts: &Facts,
    place: &Place,
    left: &mut UidSet,
    change: Change<'_>,
    retry: bool,
    out: &mut OpOutcome,
) -> Result<()> {
    let mut is_new = match enter(s, place).await {
        // The mailbox has gone, and the messages with it.
        Err(e) if e.kind == ErrorKind::NotFound => {
            out.missing
                .extend(left.iter().map(|uid| place.reference(uid)));
            *left = UidSet::new();
            return Ok(());
        }
        other => other?,
    };
    for look in 0_u32.. {
        let done = match change {
            Change::Flags(wish) => flags::set(s, facts, place, left, wish, out).await,
            Change::Move(to) => moves::relocate(s, facts, place, left, to, false, retry, out).await,
            Change::Copy(to) => moves::relocate(s, facts, place, left, to, true, retry, out).await,
            Change::Delete => purge(s, facts, left)
                .await
                .map(|there| *left = left.difference(&there)),
            Change::Dispose(trash) => disposal::dispose(s, facts, place, left, trash, retry).await,
            Change::Undeletable => return Err(hidden()),
        };
        match done {
            // Somebody has deleted one of them, and the server does not go on before we know.
            Err(e) if is_outdated(&e) && look < 3 => {}
            Err(e) => return Err(e),
            Ok(()) if is_new || left.is_empty() => break,
            Ok(()) => {}
        }
        s.ask(Command::new("NOOP"), LONG).await??;
        is_new = true;
    }
    out.missing
        .extend(left.iter().map(|uid| place.reference(uid)));
    *left = UidSet::new();
    Ok(())
}

/// Opens a mailbox for changes. `false` if it was open already.
async fn enter(s: &mut Session, place: &Place) -> Result<bool> {
    let is_open = |s: &Session| {
        let fits = |o: &Selected| {
            o.ready && o.id == place.mailbox && o.uidvalidity == Some(place.uidvalidity)
        };
        s.selected.as_ref().filter(|o| fits(o)).map(|o| o.read_only)
    };
    if is_open(s) == Some(false) {
        return Ok(false);
    }
    s.ask(Command::open(&place.mailbox, false, s.utf8, ""), LONG)
        .await??;
    match is_open(s) {
        Some(false) => Ok(true),
        Some(true) => Err(Error::permission("This mailbox can only be read")),
        None => Err(Place::expired()),
    }
}
