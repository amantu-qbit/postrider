//! Subjects that were inside an encryption.
//!
//! Many programs protect the subject together with the text, and put something like `...` where everybody can
//! see it. With no more than that, all these messages would look the same in every list. So what was inside is
//! noted next to the outer subject, for lists and the search, and for nothing else:
//! [`StoredMessage::headers`](crate::StoredMessage::headers) has the outer one, which is what goes into answers,
//! files and everything else that leaves this program.
//!
//! The text of such a message is never written down in clear, so that it can be read for as long as the key is
//! here and no longer. [`Store::forget_inner_subjects`] makes the same true of the subjects.

use crate::content::state;
use crate::db::{Commit, Lane};
use crate::message::{MAX_SUBJECT, traits};
use crate::summary::{members, subject_of};
use crate::text::{base_subject, one_line};
use crate::work::Boxes;
use crate::{Changes, Store};
use pr_types::{MessageId, Result, ThreadId};
use rusqlite::params;

/// Messages in one transaction, so that a click never waits long.
const PORTION: i64 = crate::portion(200) as i64;
/// If the first messages of a conversation cannot be opened, the next ones cannot either.
const ATTEMPTS: usize = 3;

/// What programs write in place of a subject that is inside, in lower case.
const STAND_INS: &[&str] = &[
    "...",
    "…",
    "[...]",
    "[…]",
    "encrypted message",
    "encrypted",
    "(encrypted)",
    "[encrypted]",
];

pub(crate) fn is_stand_in(base: &str) -> bool {
    STAND_INS.contains(&base)
}

/// Whether this subject tells nothing, as that of an encrypted message may, perhaps with `Re:` in front.
pub fn says_nothing(subject: &str) -> bool {
    let (base, _) = base_subject(subject);
    base.is_empty() || is_stand_in(&base)
}

impl Store {
    /// Note the subject that was inside the encryption of a message. Does nothing if the message is gone by now,
    /// or is no encrypted one.
    pub async fn set_inner_subject(&self, id: MessageId, subject: &str) -> Result<Changes> {
        let subject = one_line(subject, MAX_SUBJECT);
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let changed = w
                .conn
                .prepare_cached(
                    "UPDATE message SET inner_subject = ?2 WHERE id = ?1 AND traits & ?3 AND inner_subject IS NOT ?2",
                )?
                .execute(params![id.0, subject, traits::ENCRYPTED])?;
            if changed > 0 {
                w.touch_message(id.0)?;
            }
            w.take_changes()
        })
        .await
    }

    /// Of these conversations, those whose subject tells nothing, and the messages that may have it inside, the
    /// oldest first. Only messages that are on this device, and none in Spam or in the trash.
    pub async fn sealed(&self, threads: Vec<ThreadId>) -> Result<Vec<(ThreadId, Vec<MessageId>)>> {
        self.read(Lane::Normal, move |c| {
            let boxes = Boxes::load(c)?;
            let mut is_closed = c.prepare_cached(
                "SELECT 1 FROM message WHERE id = ?1 AND traits & ?2 AND inner_subject IS NULL AND body IN (?3, ?4)",
            )?;
            let mut out = Vec::new();
            for thread in threads {
                let Some((_, all)) = members(c, &boxes, thread.0)? else {
                    continue;
                };
                if !subject_of(&all).is_some_and(says_nothing) {
                    continue;
                }
                let mut closed = Vec::new();
                for m in all.iter().filter(|m| !m.discarded) {
                    if closed.len() < ATTEMPTS
                        && is_closed.exists(params![m.id, traits::ENCRYPTED, state::STORED, state::KEPT])?
                    {
                        closed.push(MessageId(m.id));
                    }
                }
                if !closed.is_empty() {
                    out.push((thread, closed));
                }
            }
            Ok(out)
        })
        .await
    }

    /// Forget the next portion of what [`Store::set_inner_subject`] has noted. `None` when nothing is left.
    pub async fn forget_inner_subjects(&self) -> Result<Option<Changes>> {
        self.write(Lane::Normal, Commit::Grouped, |w| {
            let ids = w
                .conn
                .prepare_cached("SELECT id FROM message INDEXED BY message_inner WHERE inner_subject IS NOT NULL ORDER BY id LIMIT ?1")?
                .query_map([PORTION], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            for id in &ids {
                w.conn
                    .prepare_cached("UPDATE message SET inner_subject = NULL WHERE id = ?1")?
                    .execute([id])?;
                w.touch_message(*id)?;
            }
            if ids.is_empty() { Ok(None) } else { w.take_changes().map(Some) }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_that_only_stands_for_another_one_is_recognised() {
        for nothing in [
            "",
            " ",
            "...",
            "…",
            "[...]",
            "Re: [...]",
            "AW: Fwd: ...",
            "[team] ...",
            "Encrypted Message",
            "RE: (Encrypted)",
        ] {
            assert!(says_nothing(nothing), "{nothing}");
        }
        for something in [
            "Lunch",
            "Re: Lunch",
            "... and another thing",
            "[...] and more",
            "Encrypted message from the bank",
            "?",
        ] {
            assert!(!says_nothing(something), "{something}");
        }
    }
}
