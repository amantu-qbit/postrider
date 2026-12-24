//! Putting a message onto the server: drafts, and copies of what was sent.

use super::{
    Change, copies,
    disposal::dispose,
    enter,
    google::{Bins, hidden, without},
    no_draft, purge,
};
use crate::{
    facts::Facts,
    refs::{Place, split},
    session::{Refused, Session, appended},
    wire::{command::Command, date, flags::system_flags, names::wire_from_id},
};
use pr_types::{
    Error, ErrorKind, Flags, MessageSource, OpOutcome, RemoteRef, Result, Timestamp, UidSet,
};

pub(super) struct New<'a> {
    /// Where it is put.
    pub mailbox: &'a str,
    /// Where we find it again. On Google everything has its address in `All Mail`.
    pub seen_in: &'a str,
    pub message: &'a dyn MessageSource,
    pub flags: Flags,
    pub received_at: Option<Timestamp>,
    pub message_id: &'a str,
    /// The version that this one takes the place of.
    pub replace: Option<&'a RemoteRef>,
    /// Google: the version is replaced only if it still has this label.
    pub label: Option<&'a str>,
    pub bins: &'a Bins,
}

pub(super) async fn append(
    s: &mut Session,
    facts: &Facts,
    new: &New<'_>,
    retry: bool,
) -> Result<OpOutcome> {
    let old = new.replace;
    if let Some(r) = old {
        // Its number has to mean what it meant. That it is gone is no failure.
        match enter(s, &split(r)?.0).await {
            Err(e) if e.kind == ErrorKind::NotFound => {}
            other => drop(other?),
        }
    }
    if s.caps
        .append_limit()
        .is_some_and(|limit| new.message.len() > limit)
    {
        return Err(Error::quota(
            "The server does not take messages of this size",
        ));
    }
    let mut created = None;
    if retry {
        created = copies::find_one(s, new.seen_in, new.message_id, false).await?;
    }
    if created.is_none() {
        created = match upload(s, facts, new).await? {
            Some((uidvalidity, uid)) if new.seen_in == new.mailbox => Some(
                Place {
                    mailbox: new.mailbox.to_owned(),
                    uidvalidity,
                }
                .reference(uid),
            ),
            // It is there. Where exactly is only good to know.
            _ => copies::find_one(s, new.seen_in, new.message_id, true)
                .await
                .unwrap_or_default(),
        };
    }
    let mut out = OpOutcome {
        created,
        ..OpOutcome::default()
    };
    if let Some(old) = old.filter(|old| out.created.as_ref() != Some(*old)) {
        match remove(s, facts, old, new, retry).await {
            Ok(true) => {}
            // Somebody has deleted it, or moved it to where it has another number.
            Ok(false) => out.missing.push(old.clone()),
            Err(e) => out.failed.push((old.clone(), e)),
        }
    }
    Ok(out)
}

/// Removes the old version. `false` if it is not there any more.
async fn remove(
    s: &mut Session,
    facts: &Facts,
    old: &RemoteRef,
    new: &New<'_>,
    retry: bool,
) -> Result<bool> {
    let (place, uid) = split(old)?;
    match enter(s, &place).await {
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    let mut uids: UidSet = std::iter::once(uid).collect();
    if let Some(label) = new.label.filter(|_| place.mailbox == new.seen_in)
        && !without(s, &uids, label).await?.is_empty()
    {
        return Err(no_draft());
    }
    match new.bins.delete_from(&place) {
        Change::Undeletable => Err(hidden()),
        Change::Dispose(trash) => {
            dispose(s, facts, &place, &mut uids, trash, retry).await?;
            Ok(uids.is_empty())
        }
        _ => Ok(!purge(s, facts, &uids).await?.is_empty()),
    }
}

/// Sends the message. Returns its address if the server tells.
async fn upload(s: &mut Session, facts: &Facts, new: &New<'_>) -> Result<Option<(u32, u32)>> {
    let mut flags: Vec<&str> = system_flags(new.flags.difference(Flags::DELETED)).collect();
    let system = flags.len();
    if facts.keywords() != Some(false) {
        flags.extend(new.flags.iter().filter_map(Flags::keyword));
    }
    loop {
        let mut command = Command::new("APPEND ")
            .string(&wire_from_id(new.mailbox, s.utf8))
            .text(" (");
        command = command.text(&flags.join(" ")).text(") ");
        if let Some(t) = new.received_at {
            command = command.text(&format!("\"{}\" ", date::date_time(t)));
        }
        match s.upload(&command, new.message).await? {
            Ok(done) => return Ok(appended(&done)),
            // Yahoo takes only the keywords it knows itself.
            Err(refused) if flags.len() > system && may_be_flags(&refused) => {
                flags.truncate(system)
            }
            Err(refused) => return Err(refused.error),
        }
    }
}

fn may_be_flags(refused: &Refused) -> bool {
    refused.bad || refused.error.kind == ErrorKind::Permission
}
