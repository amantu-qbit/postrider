//! Messages that are attached to others.
//!
//! Somebody has forwarded them as a file, a server returns what it could not deliver, a mailing list sends
//! its digest. They are in no mailbox, so the store has never heard of them. To be read like any other, with
//! the files and the messages in them, each one gets a number for as long as the program runs, far above
//! those that the store gives out. [`decoded`](super::decoded()) knows what is behind it.
//!
//! What such a message says about itself counts for nothing. Whoever has attached it can have made up every
//! word, so there are no pictures from the web because of its sender, no receipt goes out, and an invitation
//! in it cannot be answered.

use super::decoded::{Decoded, MAX_WHOLE, decoded};
use crate::session::Session;
use pr_types::api::AttachedMessage;
use pr_types::{MessageId, RemotePart, Result};
use std::sync::{Arc, Mutex, PoisonError};

/// The store never gets this far, and JavaScript can still count exactly.
const FIRST: i64 = 1 << 52;

/// Which messages have been given a number: where each of them is, and in which part.
#[derive(Default)]
pub(super) struct Attached(Mutex<Vec<(MessageId, String)>>);

impl Attached {
    /// The number of the message in this part of `of`. It is always the same.
    fn number(&self, of: MessageId, part: &str) -> MessageId {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let known = all.iter().position(|(m, p)| *m == of && p == part);
        let at = known.unwrap_or_else(|| {
            all.push((of, part.to_owned()));
            all.len() - 1
        });
        MessageId(FIRST.saturating_add(i64::try_from(at).unwrap_or(i64::MAX)))
    }

    /// The message that it is attached to, and the part it is in. `None` for a message in a mailbox.
    pub fn place(&self, id: MessageId) -> Option<(MessageId, String)> {
        let at = usize::try_from(id.0.checked_sub(FIRST)?).ok()?;
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(at).cloned()
    }

    /// The message in a mailbox that this one came with.
    pub fn outermost(&self, mut id: MessageId) -> MessageId {
        // The number of a message is always higher than that of the one around it.
        while let Some((of, _)) = self.place(id) {
            id = of;
        }
        id
    }
}

pub(super) fn is_attached(id: MessageId) -> bool {
    id.0 >= FIRST
}

/// The message in this part, if there is one that can be shown.
pub(super) async fn read(
    s: &Arc<Session>,
    d: &Decoded,
    part: &RemotePart,
) -> Result<Option<AttachedMessage>> {
    let is_called_one = || {
        let name = part.name.as_deref().unwrap_or_default().to_lowercase();
        name.ends_with(".eml")
    };
    let is_message = matches!(part.mime.as_str(), "message/rfc822" | "message/global");
    if !is_message && !is_called_one() || part.size > MAX_WHOLE {
        return Ok(None);
    }
    let id = s.reading.attached.number(d.id, &part.id);
    let inside = decoded(s, id).await?;
    // Anybody can call anything a message.
    let h = &inside.headers;
    if inside.unreadable.is_some() || h.from.is_empty() && h.date.is_none() && h.subject.is_empty()
    {
        return Ok(None);
    }
    let people = &inside.correspondents;
    Ok(Some(AttachedMessage {
        id,
        from: people.from.clone(),
        to: people.to.clone(),
        cc: people.cc.clone(),
        subject: inside.subject().to_owned(),
        date: h.date,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_has_one_number() {
        let all = Attached::default();
        let (a, b) = (all.number(MessageId(7), "2"), all.number(MessageId(7), "3"));
        assert_eq!(all.number(MessageId(7), "2"), a);
        assert_ne!(a, b);
        let deeper = all.number(b, "1.2");
        assert_eq!(all.place(deeper), Some((b, "1.2".to_owned())));
        assert_eq!(all.outermost(deeper), MessageId(7));
        assert_eq!(all.outermost(MessageId(7)), MessageId(7));
        assert!(is_attached(deeper) && !is_attached(MessageId(7)));
        // JavaScript gets it as a number.
        assert!(deeper.0 < 1 << 53);
        // Of the last start, or made up.
        for unknown in [FIRST + 3, i64::MAX, -1] {
            assert_eq!(all.place(MessageId(unknown)), None);
        }
    }
}
