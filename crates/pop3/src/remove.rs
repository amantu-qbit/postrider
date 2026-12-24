//! Deleting messages on the server.
//!
//! DELE only makes a mark, and QUIT carries it out. Until the server has confirmed QUIT nobody
//! knows whether anything was deleted, so everything that goes wrong before that is a failure of
//! the whole operation. Repeating it is safe: messages that are gone count as deleted, and the
//! others are found by their addresses again.

use crate::{
    identity::Id,
    locate::{Ids, Place, hidden, locate},
    session::Session,
};
use pr_types::{Error, OpOutcome, RemoteRef, Result};
use std::collections::BTreeMap;

/// Deletes messages and ends the session.
pub(crate) async fn remove(
    mut session: Session,
    refs: Vec<RemoteRef>,
    ids: &Ids,
) -> Result<OpOutcome> {
    let mut outcome = OpOutcome::default();
    let mut wanted = Vec::new();
    for r in refs {
        match &r {
            RemoteRef::Id(id) if let Some(id) = Id::parse(id) => wanted.push((r, id)),
            // Never was an address of ours, so there is nothing to delete.
            _ => outcome.missing.push(r),
        }
    }
    let addresses: Vec<Id> = wanted.iter().map(|(_, id)| id.clone()).collect();
    let places = locate(&mut session, &addresses, ids).await?;
    // In case two addresses lead to the same message.
    let mut refused: BTreeMap<u32, Option<Error>> = BTreeMap::new();
    for place in &places {
        if let Place::At(numbers) = place {
            refused.extend(numbers.iter().map(|n| (*n, None)));
        }
    }
    let questions: Vec<String> = refused.keys().map(|n| format!("DELE {n}")).collect();
    let answers = session.answers(&questions).await?;
    for (error, answer) in refused.values_mut().zip(answers) {
        *error = answer.err().map(|refusal| refusal.command());
    }
    session.commit().await?;

    for ((r, _), place) in wanted.into_iter().zip(places) {
        let error = match place {
            Place::At(numbers) => numbers.iter().find_map(|n| refused.get(n)?.clone()),
            Place::Gone => None,
            Place::Hidden => Some(hidden()),
        };
        outcome.failed.extend(error.map(|error| (r, error)));
    }
    Ok(outcome)
}
