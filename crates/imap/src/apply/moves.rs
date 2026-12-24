//! Moving, copying, and deleting for good.
//!
//! `MOVE` does everything at once. Without it a message is copied, and removed when the copy is
//! known to exist. A message is removed with `UID EXPUNGE`, which names it. The old `EXPUNGE`
//! removes everything that is marked, by whomever. Without the new one it is only used if nothing
//! but our own messages is marked at that moment, and otherwise they stay marked, which to all
//! programs is the same as gone. Those are remembered, so that the next time removes them, too.

use super::{TOGETHER, copies, enter};
use crate::{
    facts::Facts,
    refs::Place,
    session::{LONG, Session},
    wire::{
        command::Command,
        cursor::parse_u32,
        date,
        fetch::Fetch,
        names::wire_from_id,
        response::Response,
        set::{from_unsorted, in_order, parts, union},
    },
};
use pr_types::{Error, OpOutcome, Result, Timestamp, UidSet};
use std::collections::HashMap;

/// Messages removed with one command when a mailbox is emptied.
const MANY: u64 = 5000;

/// Moves or copies messages from the open mailbox, and takes those out of `left` that exist.
#[expect(clippy::too_many_arguments, reason = "all of them are about one move")]
pub(super) async fn relocate(
    s: &mut Session,
    facts: &Facts,
    place: &Place,
    left: &mut UidSet,
    to: &str,
    copy: bool,
    retry: bool,
    out: &mut OpOutcome,
) -> Result<()> {
    if place.mailbox == to {
        // They are there already.
        let there = present(s, left).await?;
        out.moved.extend(
            there
                .iter()
                .map(|uid| (place.reference(uid), Some(place.reference(uid)))),
        );
        *left = left.difference(&there);
        return Ok(());
    }
    if !copy
        && s.caps.has_or_rev2("MOVE")
        && transfer(s, facts, Way::Move, place, left, to, out).await?
    {
        return Ok(());
    }
    if retry {
        // The last attempt may have been interrupted after the copy was made, or before what was marked
        // could be removed.
        let found = copies::find(s, left, to).await?;
        enter(s, place).await?;
        let mut done = from_unsorted(found.copies.keys().copied().collect());
        if !copy {
            // Only what has been copied is marked, so somebody has moved the copy on since then. Or they have
            // deleted the original. In neither case may there be another copy.
            out.missing
                .extend(found.marked.iter().map(|uid| place.reference(uid)));
            done = union(done, &found.marked);
            if !done.is_empty() {
                purge(s, facts, &done).await?;
            }
        }
        out.moved.extend(
            found
                .copies
                .into_iter()
                .map(|(uid, new)| (place.reference(uid), Some(new))),
        );
        *left = left.difference(&done);
    }
    transfer(
        s,
        facts,
        if copy { Way::Copy } else { Way::CopyAndRemove },
        place,
        left,
        to,
        out,
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Move,
    CopyAndRemove,
    Copy,
}

/// Lets the server move or copy. `false` if it does not know how to move after all.
async fn transfer(
    s: &mut Session,
    facts: &Facts,
    way: Way,
    place: &Place,
    left: &mut UidSet,
    to: &str,
    out: &mut OpOutcome,
) -> Result<bool> {
    let asked: Vec<(UidSet, String)> = parts(left, TOGETHER).collect();
    let (verb, target) = (
        if way == Way::Move { "MOVE" } else { "COPY" },
        wire_from_id(to, s.utf8),
    );
    let commands: Vec<Command> = asked
        .iter()
        .flat_map(|(_, some)| {
            [
                Command::new(format!("UID FETCH {some} (UID)")),
                Command::new(format!("UID {verb} {some} ")).string(&target),
            ]
        })
        .collect();
    let mut there = Vec::new();
    // Where each of them is now. For a move that is said before the end.
    let mut new: HashMap<u32, (u32, u32)> = HashMap::new();
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| match r {
            Response::Fetch(seq, c) => there.extend(Fetch::parse(seq, c).uid),
            Response::Status(a) if a.code.is("COPYUID") => new.extend(copied(a.code.args, left)),
            _ => {}
        })
        .await;
    let there = from_unsorted(there);
    let mut finished = UidSet::new();
    let (mut unknown, mut problem) = (false, None);
    for ((some, _), outcome) in asked
        .iter()
        .zip(outcomes.iter().flatten().skip(1).step_by(2))
    {
        match outcome {
            Ok(done) => {
                if done.code == "COPYUID" {
                    new.extend(copied(&done.args, left));
                }
                let named: UidSet = some.iter().filter(|uid| new.contains_key(uid)).collect();
                // If the server has said which ones, it was not the others.
                let ours = if named.is_empty() {
                    some.difference(&some.difference(&there))
                } else {
                    named
                };
                finished = union(finished, &ours);
            }
            Err(refused) if refused.bad && way == Way::Move => unknown = true,
            Err(refused) => problem = problem.or(Some(refused.error.clone())),
        }
    }
    match way {
        // What has been moved stays moved, however it went on.
        Way::Move => finished = union(finished, &from_unsorted(new.keys().copied().collect())),
        Way::CopyAndRemove if !finished.is_empty() => drop(purge(s, facts, &finished).await?),
        _ => {}
    }
    let address = |uid| {
        new.get(&uid).map(|(v, n)| {
            Place {
                mailbox: to.to_owned(),
                uidvalidity: *v,
            }
            .reference(*n)
        })
    };
    out.moved.extend(
        finished
            .iter()
            .map(|uid| (place.reference(uid), address(uid))),
    );
    *left = left.difference(&finished);
    outcomes?;
    if unknown {
        s.give_up("MOVE");
    }
    problem.map_or(Ok(!unknown), Err)
}

/// Old numbers, the new UIDVALIDITY and the new numbers from `COPYUID 38505 304,319:320 3956:3958`.
/// Nothing if that does not add up.
fn copied(args: &[u8], ours: &UidSet) -> Vec<(u32, (u32, u32))> {
    let mut words = args.split(|b| *b == b' ').filter(|w| !w.is_empty());
    let mut next = || words.next().unwrap_or_default();
    let most = usize::try_from(ours.len()).unwrap_or(usize::MAX);
    let read = |s: &[u8]| in_order(s, most).unwrap_or_default();
    let (validity, old, new) = (parse_u32(next()).unwrap_or(0), read(next()), read(next()));
    if validity == 0 || old.len() != new.len() || !old.iter().all(|uid| ours.contains(*uid)) {
        return Vec::new();
    }
    old.into_iter()
        .zip(new.into_iter().map(|n| (validity, n)))
        .collect()
}

/// Which of these messages are in the open mailbox.
async fn present(s: &mut Session, uids: &UidSet) -> Result<UidSet> {
    let commands: Vec<Command> = parts(uids, TOGETHER)
        .map(|(_, some)| Command::new(format!("UID FETCH {some} (UID)")))
        .collect();
    let mut there = Vec::new();
    s.run(&commands, LONG, &mut |_, r| {
        if let Response::Fetch(seq, c) = r {
            there.extend(Fetch::parse(seq, c).uid);
        }
    })
    .await?;
    Ok(from_unsorted(there))
}

/// Removes messages from the open mailbox for good. Returns those that existed.
pub(crate) async fn purge(s: &mut Session, facts: &Facts, uids: &UidSet) -> Result<UidSet> {
    let removal = facts.removal(here(s), uids);
    let result = mark_and_remove(s, facts, uids).await;
    if s.is_clean() {
        removal.answered();
    }
    result
}

/// Removes what we had marked in this mailbox when the connection was lost. Only what still bears the mark: the server may
/// not have got it, or somebody may have taken it back. To be done after a sync, never before: what was marked too late for the
/// sync to see is still there for the store, which asks for it again.
pub(crate) async fn finish(s: &mut Session, facts: &Facts, mailbox: &str) -> Result<()> {
    let Some((place, uids)) = facts.unfinished(mailbox) else {
        return Ok(());
    };
    let result = remove_marked(s, facts, &place, &uids).await;
    if s.is_clean() {
        facts.finished(&place, &uids);
    }
    result
}

async fn remove_marked(s: &mut Session, facts: &Facts, place: &Place, uids: &UidSet) -> Result<()> {
    enter(s, place).await?;
    if s.caps.has_or_rev2("UIDPLUS") {
        let commands: Vec<Command> = parts(uids, TOGETHER)
            .map(|(_, some)| Command::new(format!("UID EXPUNGE {some}")))
            .collect();
        let outcomes = s.run(&commands, LONG, &mut |_, _| {}).await?;
        if !outcomes.iter().any(|o| matches!(o, Err(r) if r.bad)) {
            return Ok(());
        }
        s.give_up("UIDPLUS");
    }
    expunge_ours(s, facts, uids).await
}

async fn mark_and_remove(s: &mut Session, facts: &Facts, uids: &UidSet) -> Result<UidSet> {
    let by_uid = s.caps.has_or_rev2("UIDPLUS");
    if !by_uid {
        remember(s, facts, uids);
    }
    let mut commands = Vec::new();
    for (_, some) in parts(uids, TOGETHER) {
        commands.push(Command::new(format!(
            "UID STORE {some} +FLAGS.SILENT (\\Deleted)"
        )));
        commands.push(Command::new(format!("UID FETCH {some} (UID FLAGS)")));
        if by_uid {
            commands.push(Command::new(format!("UID EXPUNGE {some}")));
        }
    }
    let (mut there, mut unmarked) = (Vec::new(), Vec::new());
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Fetch(seq, c) = r {
                let f = Fetch::parse(seq, c);
                if let (Some(uid), Some(flags)) = (f.uid, f.flags) {
                    there.push(uid);
                    if !flags.is_deleted() {
                        unmarked.push(uid);
                    }
                }
            }
        })
        .await?;
    let mut unknown = false;
    let is_expunge: &[bool] = if by_uid {
        &[false, false, true]
    } else {
        &[false]
    };
    for (is_expunge, outcome) in is_expunge.iter().cycle().zip(outcomes) {
        match outcome {
            // They are marked, and that is what counts.
            Err(refused) if *is_expunge => unknown |= refused.bad,
            Err(refused) => return Err(refused.error),
            Ok(_) => {}
        }
    }
    if !unmarked.is_empty() {
        // Perhaps the answer was only too early.
        let left = still_unmarked(s, &from_unsorted(unmarked)).await?;
        if !left.is_empty() {
            return Err(not_deletable());
        }
    }
    if unknown {
        s.give_up("UIDPLUS");
    }
    if unknown || !by_uid {
        expunge_ours(s, facts, uids).await?;
    }
    Ok(from_unsorted(there))
}

async fn still_unmarked(s: &mut Session, uids: &UidSet) -> Result<UidSet> {
    let commands: Vec<Command> = parts(uids, TOGETHER)
        .map(|(_, some)| Command::new(format!("UID FETCH {some} (UID FLAGS)")))
        .collect();
    let mut left = Vec::new();
    s.run(&commands, LONG, &mut |_, r| {
        if let Response::Fetch(seq, c) = r {
            let f = Fetch::parse(seq, c);
            left.extend(f.uid.filter(|_| f.flags.is_some_and(|f| !f.is_deleted())));
        }
    })
    .await?;
    Ok(from_unsorted(left))
}

/// The mailbox that is open.
fn here(s: &Session) -> Option<Place> {
    let open = s.selected.as_ref()?;
    Some(Place {
        mailbox: open.id.clone(),
        uidvalidity: open.uidvalidity?,
    })
}

/// These messages of the open mailbox are about to be marked.
fn remember(s: &Session, facts: &Facts, uids: &UidSet) {
    if let Some(place) = here(s) {
        facts.mark(&place, uids);
    }
}

/// `EXPUNGE` removes everything that is marked, so nothing else may be.
async fn expunge_ours(s: &mut Session, facts: &Facts, uids: &UidSet) -> Result<()> {
    remember(s, facts, uids);
    let Ok(marked) = s.find_one("DELETED".into()).await? else {
        return Ok(());
    };
    let place = here(s);
    let ours = place.as_ref().map_or(uids.clone(), |p| facts.marked(p));
    // If the server refuses, they stay marked.
    if !marked.is_empty()
        && marked.difference(&ours).is_empty()
        && s.ask(Command::new("EXPUNGE"), LONG).await?.is_ok()
        && let Some(place) = place
    {
        facts.removed(&place);
    }
    Ok(())
}

/// Removes what was in a mailbox at a certain moment.
pub(super) async fn empty(
    s: &mut Session,
    facts: &Facts,
    mailbox: &str,
    received_until: Timestamp,
    last_uid: Option<(u32, u32)>,
) -> Result<()> {
    let uids = match last_uid {
        Some((_, 0)) => return Ok(()),
        Some((uidvalidity, last)) => {
            if !enter(
                s,
                &Place {
                    mailbox: mailbox.to_owned(),
                    uidvalidity,
                },
            )
            .await?
            {
                s.ask(Command::new("NOOP"), LONG).await??;
            }
            s.find_one(format!("UID 1:{last}")).await??
        }
        None => {
            s.ask(Command::open(mailbox, false, s.utf8, ""), LONG)
                .await??;
            if s.selected.as_ref().is_some_and(|o| o.read_only) {
                return Err(Error::permission("This mailbox can only be read"));
            }
            received_by(s, received_until).await?
        }
    };
    if uids.is_empty() {
        Ok(())
    } else {
        wipe(s, facts, &uids).await
    }
}

/// Removes many messages, without a word about each.
async fn wipe(s: &mut Session, facts: &Facts, uids: &UidSet) -> Result<()> {
    let removal = facts.removal(here(s), uids);
    let result = mark_and_remove_many(s, facts, uids).await;
    if s.is_clean() {
        removal.answered();
    }
    result
}

async fn mark_and_remove_many(s: &mut Session, facts: &Facts, uids: &UidSet) -> Result<()> {
    let by_uid = s.caps.has_or_rev2("UIDPLUS");
    if !by_uid {
        remember(s, facts, uids);
    }
    let mut commands = Vec::new();
    for (_, some) in parts(uids, MANY) {
        commands.push(Command::new(format!(
            "UID STORE {some} +FLAGS.SILENT (\\Deleted)"
        )));
        if by_uid {
            commands.push(Command::new(format!("UID EXPUNGE {some}")));
        }
    }
    let mut unknown = false;
    for (i, outcome) in s
        .run(&commands, LONG, &mut |_, _| {})
        .await?
        .into_iter()
        .enumerate()
    {
        match outcome {
            Err(refused) if by_uid && i % 2 == 1 => unknown |= refused.bad,
            other => drop(other?),
        }
    }
    if unknown {
        s.give_up("UIDPLUS");
    }
    if unknown || !by_uid {
        expunge_ours(s, facts, uids).await?;
    }
    let left: Vec<String> = parts(uids, MANY)
        .map(|(_, some)| format!("UID {some} UNDELETED"))
        .collect();
    for found in s.find(&left).await? {
        if !found?.is_empty() {
            return Err(not_deletable());
        }
    }
    Ok(())
}

/// Messages in the open mailbox that the server got no later than this.
async fn received_by(s: &mut Session, time: Timestamp) -> Result<UidSet> {
    // `SEARCH` knows only days, in a time zone that we do not know.
    let day = date::day(time.saturating_sub(86_400));
    let mut found = s
        .find(&[format!("BEFORE {day}"), format!("SINCE {day}")])
        .await?
        .into_iter();
    let mut next = || found.next().transpose().map(Option::unwrap_or_default);
    let (before, since) = (next()?, next()?);
    let commands: Vec<Command> = parts(&since, MANY)
        .map(|(_, some)| Command::new(format!("UID FETCH {some} (UID INTERNALDATE)")))
        .collect();
    let mut old = Vec::new();
    s.run(&commands, LONG, &mut |_, r| {
        if let Response::Fetch(seq, c) = r {
            let f = Fetch::parse(seq, c);
            old.extend(f.uid.filter(|_| f.date.is_some_and(|d| d <= time)));
        }
    })
    .await?;
    Ok(union(before, &from_unsorted(old)))
}

fn not_deletable() -> Error {
    Error::permission("The server does not allow messages to be deleted from this mailbox")
}
