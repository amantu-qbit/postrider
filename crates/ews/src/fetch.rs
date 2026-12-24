//! `GetItem` for many messages at once.
//!
//! One message that the server cannot describe, or describes in a way that cannot be read, must not
//! keep the others away: a folder would never get past it. So it is singled out, asked for again
//! with the few properties that every item has, and left out if even that fails.
//!
//! But a mailbox that moves to another server in the middle of an answer also has a problem with
//! every item from there on, and the same codes for it. A message that is left out for that would
//! be missing for good. So nothing is left out unless the server has shown in the meantime that it
//! can open the mailbox.

use crate::http::Lane;
use crate::items::{self, FULL, MINIMAL};
use crate::soap::{Call, Soap};
use pr_types::{Error, ErrorKind, RemoteMessage, Result};

/// Messages per request. More would only delay the first of them.
pub(crate) const BATCH: usize = 100;
/// After so many failures, and nothing but failures, it is not about the messages.
const MAX_FAILURES: u32 = 3;

/// What came of asking for messages. Those that no longer exist, or are no mail, are in neither.
pub(crate) struct Found {
    pub messages: Vec<RemoteMessage>,
    /// The server has them but cannot describe them.
    pub left_out: Vec<String>,
}

/// The messages with these ids. `folder` is where they are, if that is known.
pub(crate) async fn messages(
    soap: &Soap,
    lane: Lane,
    ids: &[&str],
    folder: Option<&str>,
) -> Result<Found> {
    let mut work = Work {
        soap,
        lane,
        folder,
        found: Vec::with_capacity(ids.len()),
    };
    // What is still to be asked for. The last one is next.
    let mut open: Vec<Task<'_>> = ids
        .chunks(BATCH)
        .map(|some| Task::new(some, FULL))
        .collect();
    open.reverse();
    let (mut answered, mut failures) = (0usize, 0u32);
    let mut left_out: Vec<&str> = Vec::new();
    while let Some(mut task) = open.pop() {
        let mut round = Round::default();
        let result = work.ask(&task, &mut round).await;
        answered += round.answered;
        if let Some(error) = round.refused_for_now.take_if(|_| task.shape == MINIMAL) {
            if task.last_chance {
                left_out.append(&mut round.refused);
            } else {
                if soap.ping(lane).await.is_err() {
                    return Err(error);
                }
                open.push(Task {
                    ids: std::mem::take(&mut round.refused),
                    shape: MINIMAL,
                    last_chance: true,
                });
            }
        } else if task.shape == MINIMAL {
            left_out.append(&mut round.refused);
        } else {
            open.push(Task {
                ids: round.refused,
                shape: MINIMAL,
                last_chance: false,
            });
        }
        if let Some(error) = round.put_off {
            if round.answered == 0 {
                return Err(error);
            }
            // Some servers do only so many per request. Exchange says so when it is busy.
            task.ids.drain(..round.answered.min(task.ids.len()));
            open.push(task);
            continue;
        }
        let Err(error) = result else {
            open.retain(|task| !task.ids.is_empty());
            continue;
        };
        if !matches!(
            error.kind,
            ErrorKind::Protocol | ErrorKind::Invalid | ErrorKind::Internal
        ) {
            return Err(error);
        }
        failures += 1;
        if answered == 0 && failures > MAX_FAILURES {
            return Err(error);
        }
        if task.ids.len() > 1 {
            // The answers come in the order of the questions, so it is the one after the last that
            // was understood. If there was none, it can be any.
            let mut rest = task.ids.split_off(round.answered.min(task.ids.len()));
            let others = rest.split_off(match round.answered {
                0 => rest.len() / 2,
                _ => rest.len().min(1),
            });
            for ids in [others, rest] {
                open.push(Task { ids, ..task });
            }
        } else if task.shape == FULL {
            open.push(Task {
                shape: MINIMAL,
                ..task
            });
        } else {
            left_out.append(&mut task.ids);
        }
        open.retain(|task| !task.ids.is_empty());
    }
    if !left_out.is_empty() {
        tracing::warn!(
            count = left_out.len(),
            "messages were left out because the server cannot describe them"
        );
    }
    Ok(Found {
        messages: work.found,
        left_out: left_out.into_iter().map(str::to_owned).collect(),
    })
}

/// One request to make.
struct Task<'a> {
    ids: Vec<&'a str>,
    shape: &'static str,
    /// The server has shown that it can open the mailbox.
    last_chance: bool,
}

impl<'a> Task<'a> {
    fn new(ids: &[&'a str], shape: &'static str) -> Self {
        Self {
            ids: ids.to_vec(),
            shape,
            last_chance: false,
        }
    }
}

struct Work<'a> {
    soap: &'a Soap,
    lane: Lane,
    folder: Option<&'a str>,
    found: Vec<RemoteMessage>,
}

/// What came out of one request.
#[derive(Default)]
struct Round<'a> {
    /// How many answers there were, of whatever kind.
    answered: usize,
    /// The server has a problem with just these.
    refused: Vec<&'a str>,
    /// It may be a problem that passes, for one of them at least.
    refused_for_now: Option<Error>,
    /// The server did not want to deal with the next one now, and why.
    put_off: Option<Error>,
}

impl Work<'_> {
    async fn ask<'a>(&mut self, task: &Task<'a>, round: &mut Round<'a>) -> Result<()> {
        let body = format!(
            "<m:GetItem>{}{}</m:GetItem>",
            task.shape,
            items::item_ids(task.ids.iter().copied())
        );
        let mut answer = self
            .soap
            .call(self.lane, |_| Call::new("GetItem", body.clone()))
            .await?;
        for &id in &task.ids {
            let Some(reply) = answer.next().await? else {
                break;
            };
            match reply.check() {
                Ok(message) => {
                    let item = message
                        .child("Items")
                        .and_then(|items| items.children().next());
                    self.found
                        .extend(item.and_then(|item| items::convert(item, self.folder)));
                }
                Err(refusal) if refusal.is_missing() => {}
                Err(refusal) => {
                    let error = refusal.error();
                    match error.kind {
                        ErrorKind::RateLimited => {
                            // All that follow get the same answer.
                            round.put_off = Some(error);
                            break;
                        }
                        ErrorKind::Auth | ErrorKind::Cancelled => return Err(error),
                        _ => round.refused.push(id),
                    }
                    if error.is_transient() {
                        round.refused_for_now.get_or_insert(error);
                    }
                }
            }
            round.answered += 1;
        }
        Ok(())
    }
}
