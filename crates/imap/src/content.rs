//! The contents of messages: texts to read, whole messages, and single parts.
//!
//! The mailbox is opened with `EXAMINE`, which changes nothing, and what is wanted from it goes out
//! together with that. The answers count only if the mailbox still has the numbering that the
//! references are from. If it is open already, it may be some time ago: a message the server does
//! not know then is asked for again after a `NOOP`.
//!
//! Texts are fetched with a limit, for many messages in one command. Whole messages and attachments
//! are passed on while they arrive.

mod stream;
mod texts;

pub(crate) use stream::{part, raw};
pub(crate) use texts::Texts;

use crate::{
    facts::Facts,
    google::names::look_up,
    mailboxes::layout,
    message::{Detail, Folder, Previews},
    refs::{Place, by_place},
    session::{Event, LONG, Outcome, Refused, Session},
    wire::{command::Command, fetch::Fetch, set::parts},
};
use pr_types::{Error, RemoteMessage, RemoteRef, Result, UidSet};
use std::collections::HashMap;

/// Messages asked for in one command.
const TOGETHER: u64 = 100;

/// A mailbox that messages are read from.
pub(crate) struct Opening {
    place: Place,
    /// The command. `None` if the mailbox was open already.
    tag: Option<u32>,
}

impl Opening {
    /// Sends what makes the following commands be about this mailbox.
    pub async fn begin(s: &mut Session, place: &Place) -> Result<Self> {
        let mut opening = Self {
            place: place.clone(),
            tag: None,
        };
        if !opening.is_right(s) {
            opening.tag = Some(
                s.send(&Command::open(&place.mailbox, true, s.utf8, ""))
                    .await?,
            );
        }
        Ok(opening)
    }

    /// The end of a command, if it is ours. An error if the mailbox is not what it was.
    pub fn done(&self, s: &Session, tag: u32, outcome: &Outcome) -> Option<Result<()>> {
        (self.tag == Some(tag)).then(|| match outcome {
            Err(refused) => Err(refused.error.clone()),
            Ok(_) if self.is_right(s) => Ok(()),
            Ok(_) => Err(Place::expired()),
        })
    }

    /// What the server says now is about the mailbox that was meant.
    pub fn is_right(&self, s: &Session) -> bool {
        s.selected.as_ref().is_some_and(|o| {
            o.ready && o.id == self.place.mailbox && o.uidvalidity == Some(self.place.uidvalidity)
        })
    }

    /// Makes the server look for messages that have come since the mailbox was opened. `false` if
    /// it has done that already. Nothing can be pipelined with this: Dovecot does not wait for the
    /// end of a `NOOP` before it begins with the next command.
    pub async fn refresh(&mut self, s: &mut Session) -> Result<bool> {
        if self.tag.is_some() {
            return Ok(false);
        }
        self.tag = Some(0);
        s.ask(Command::new("NOOP"), LONG).await??;
        Ok(true)
    }
}

/// What the list shows about these messages. Those that do not exist any more are left out. Fails
/// if there is nothing to return because of an error.
pub(crate) async fn messages(
    s: &mut Session,
    facts: &Facts,
    refs: &[RemoteRef],
) -> Result<Vec<RemoteMessage>> {
    let layout = if s.caps.is_google() {
        Some(layout(s, facts).await?)
    } else {
        None
    };
    let all_mail = layout
        .as_ref()
        .and_then(|l| l.google.as_ref())
        .map(|g| g.all.as_str());
    let mut out: Vec<RemoteMessage> = Vec::with_capacity(refs.len());
    let mut problem = None;
    for (place, uids) in by_place(refs)? {
        let labels = all_mail == Some(place.mailbox.as_str());
        let mut missing = uids;
        let mut opening = Opening::begin(s, &place).await?;
        loop {
            let got = ask(s, facts, &opening, &missing, labels).await?;
            missing = missing.difference(
                &got.messages
                    .iter()
                    .filter_map(|m| uid_of(&m.r#ref))
                    .collect(),
            );
            out.extend(got.messages);
            if let Some(refused) = got.refused {
                // Without the extension that it does not like, once more.
                if refused.bad && opening.is_right(s) && s.give_up_detail() {
                    continue;
                }
                problem = Some(refused.error);
                break;
            }
            if missing.is_empty() || !opening.refresh(s).await? {
                break;
            }
        }
    }
    if out.is_empty()
        && let Some(e) = problem
    {
        return Err(e);
    }
    let names = facts.names();
    let labels = out.iter().flat_map(|m| &m.mailboxes);
    let unknown: Vec<String> = labels.filter(|id| names.is_unknown(id)).cloned().collect();
    if !unknown.is_empty() {
        look_up(s, facts, &unknown).await?;
        let names = facts.names();
        for m in &mut out {
            let labels = std::mem::take(&mut m.mailboxes).into_iter();
            m.mailboxes = labels.filter_map(|id| names.ours(id)).collect();
        }
    }
    let order: HashMap<&RemoteRef, usize> = refs.iter().enumerate().map(|(i, r)| (r, i)).collect();
    out.sort_by_key(|m| order.get(&m.r#ref).copied());
    out.dedup_by(|a, b| a.r#ref == b.r#ref);
    Ok(out)
}

#[derive(Default)]
struct Answer {
    messages: Vec<RemoteMessage>,
    refused: Option<Refused>,
}

impl Answer {
    /// If the mailbox has been open for some time, Dovecot answers with what it knew then, and says
    /// at the end of the command what is different now.
    fn changed(&mut self, folder: &Folder, uid: u32, news: &Fetch) {
        let is_it = |m: &RemoteMessage| uid_of(&m.r#ref) == Some(uid);
        if news.flags.as_ref().is_some_and(|f| f.is_deleted()) {
            self.messages.retain(|m| !is_it(m));
        } else if let Some(m) = self.messages.iter_mut().find(|m| is_it(m)) {
            folder.renew(m, news);
        }
    }
}

async fn ask(
    s: &mut Session,
    facts: &Facts,
    opening: &Opening,
    uids: &UidSet,
    labels: bool,
) -> Result<Answer> {
    let items = Folder {
        labels,
        ..Folder::default()
    }
    .items(s, Detail::Full(Previews::All));
    for (_, some) in parts(uids, TOGETHER) {
        s.send(&Command::new(format!("UID FETCH {some} {items}")))
            .await?;
    }
    let mut answer = Answer::default();
    // The messages by their numbers, which count as long as none is removed.
    let mut numbers: HashMap<u32, u32> = HashMap::new();
    let removals = |s: &Session| s.selected.as_ref().map(|o| o.removals);
    let before = removals(s);
    while s.is_busy() {
        match s.event(LONG).await? {
            Event::Message(f) if opening.is_right(s) => {
                let Some(folder) = Folder::open(s, facts, labels) else {
                    continue;
                };
                if !crate::message::is_full(&f) {
                    let number = numbers.get(&f.seq).filter(|_| removals(s) == before);
                    if let Some(uid) = f.uid.or(number.copied()) {
                        answer.changed(&folder, uid, &f);
                    }
                    continue;
                }
                numbers.extend(f.uid.map(|uid| (f.seq, uid)));
                if !f.flags.as_ref().is_some_and(|f| f.is_deleted()) {
                    answer.messages.extend(folder.message(*f));
                }
            }
            Event::Done(tag, outcome) => {
                let refused = match opening.done(s, tag, &outcome) {
                    Some(opened) => opened.err().map(Refused::from),
                    None => outcome.err(),
                };
                // The first is the reason for the others.
                answer.refused = answer.refused.or(refused);
            }
            _ => {}
        }
    }
    Ok(answer)
}

fn uid_of(r: &RemoteRef) -> Option<u32> {
    match r {
        RemoteRef::Uid { uid, .. } => Some(*uid),
        RemoteRef::Id(_) => None,
    }
}

/// Section numbers come from the store, and go into a command.
fn is_section(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn gone() -> Error {
    Error::not_found("This message is not on the server any more")
}

#[cfg(test)]
mod tests;
