//! Deleting for good on Google, where that only works in the trash.
//!
//! That takes two steps. If the connection is lost between them, a second attempt finds the
//! message no longer where it was, and does not know where it is. So before the first step we take
//! note of the number that Google gives to a message for ever, and look for that one in the trash.
//! Only if the program itself ends at this moment does the message stay there, where Google deletes
//! it after thirty days.

use super::{
    TOGETHER, enter,
    moves::{purge, relocate},
};
use crate::{
    facts::Facts,
    refs::{Place, by_place, split},
    session::{LONG, Session},
    wire::{command::Command, fetch::Fetch, response::Response, set::parts},
};
use pr_types::{OpOutcome, RemoteRef, Result, UidSet};

/// So many messages at the end of the trash are looked at, and as many more as are looked for.
const RECENT: usize = 300;

/// Deletes messages of the open mailbox, and takes those out of `left` that existed.
pub(super) async fn dispose(
    s: &mut Session,
    facts: &Facts,
    place: &Place,
    left: &mut UidSet,
    trash: &str,
    retry: bool,
) -> Result<()> {
    let chunks: Vec<(UidSet, String)> = parts(left, TOGETHER).collect();
    for (some, words) in chunks {
        enter(s, place).await?;
        facts.set_doomed(place, numbers(s, format!("UID FETCH {words}")).await?);
        let (mut missing, mut out) = (some.clone(), OpOutcome::default());
        relocate(s, facts, place, &mut missing, trash, false, retry, &mut out).await?;

        for gone in &out.missing {
            missing.insert(split(gone)?.1);
        }

        let (mut there, mut found) = (Vec::new(), UidSet::new());
        for (old, new) in out.moved {
            if let Some(new) = new {
                there.push(new);
                found.insert(split(&old)?.1);
            }
        }
        // Moved without a word about the new number, or by an attempt that got no further.
        let lost = facts.doomed(place, &some.difference(&found));
        for (uid, new) in look_for(s, trash, &lost).await? {
            there.push(new);
            found.insert(uid);
        }
        missing = missing.difference(&found);
        for (place, uids) in by_place(&there)? {
            enter(s, &place).await?;
            purge(s, facts, &uids).await?;
        }
        facts.spare(place, &some);
        *left = left.difference(&some.difference(&missing));
    }
    Ok(())
}

/// What Google calls the messages that `fetch` names, with their UIDs in the open mailbox.
async fn numbers(s: &mut Session, fetch: String) -> Result<Vec<(u32, String)>> {
    let mut out = Vec::new();
    let ask = Command::new(format!("{fetch} (UID X-GM-MSGID)"));
    let outcomes = s
        .run(&[ask], LONG, &mut |_, r| {
            if let Response::Fetch(seq, c) = r {
                let f = Fetch::parse(seq, c);
                out.extend(f.uid.zip(f.global_id));
            }
        })
        .await?;
    for outcome in outcomes {
        outcome?;
    }
    Ok(out)
}

/// Where these messages are in the trash, which is open afterwards. What has come lately is at its
/// end.
async fn look_for(
    s: &mut Session,
    trash: &str,
    lost: &[(u32, String)],
) -> Result<Vec<(u32, RemoteRef)>> {
    if lost.is_empty() {
        return Ok(Vec::new());
    }
    s.ask(Command::open(trash, false, s.utf8, ""), LONG)
        .await??;
    let open = s.selected.as_ref().filter(|o| o.exists > 0);
    let Some((uidvalidity, exists)) = open.and_then(|o| Some((o.uidvalidity?, o.exists))) else {
        return Ok(Vec::new());
    };
    let count = u32::try_from(lost.len().saturating_add(RECENT)).unwrap_or(u32::MAX);
    let from = exists.saturating_sub(count).saturating_add(1);
    let place = Place {
        mailbox: trash.to_owned(),
        uidvalidity,
    };
    let there = numbers(s, format!("FETCH {from}:*")).await?;
    let found = there.into_iter().filter_map(|(new, id)| {
        let (old, _) = lost.iter().find(|(_, wanted)| *wanted == id)?;
        Some((*old, place.reference(new)))
    });
    Ok(found.collect())
}
