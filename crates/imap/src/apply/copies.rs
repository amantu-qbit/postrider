//! Finds messages that an earlier attempt has put somewhere.
//!
//! A copy has the Message-ID, size and date of the original. What was put into a mailbox lately is
//! at its end, so we look there ourselves. Searches come second, because some servers index new
//! mail only after a while.

use super::TOGETHER;
use crate::{
    refs::Place,
    session::{LONG, Session},
    wire::{
        command::Command,
        cursor::lossy,
        fetch::Fetch,
        response::Response,
        set::{from_unsorted, parts},
    },
};
use pr_types::{Error, RemoteRef, Result, UidSet};
use std::collections::HashMap;

/// So many messages at the end of the mailbox are looked at, and as many more as are looked for,
/// if some time may have passed since the last attempt.
const RECENT: usize = 300;
/// Message-IDs in one search.
const IN_ONE: usize = 8;

const ITEMS: &str = "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";

/// What a message can be recognised by.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Print {
    uid: u32,
    id: Option<String>,
    size: Option<u64>,
    date: Option<i64>,
    /// It carries the mark that it is deleted.
    marked: bool,
}

impl Print {
    fn read(f: &Fetch) -> Option<Self> {
        let id = f.header.as_deref().and_then(message_id);
        Some(Self {
            uid: f.uid?,
            id,
            size: f.size,
            date: f.date,
            marked: f.flags.as_ref().is_some_and(|f| f.is_deleted()),
        })
    }

    fn is_copy_of(&self, original: &Self) -> bool {
        self.id == original.id
            && self.size == original.size
            && (self.id.is_some() || self.date == original.date)
    }
}

/// The value of the field `Message-ID`, without brackets and line ends.
fn message_id(header: &[u8]) -> Option<String> {
    let text = lossy(header);
    let (name, value) = text.split_once(':')?;
    name.trim()
        .eq_ignore_ascii_case("message-id")
        .then(|| normal(value))
        .filter(|id| !id.is_empty())
}

fn normal(id: &str) -> String {
    let id: String = id.chars().filter(|c| !c.is_whitespace()).collect();
    id.trim_start_matches('<').trim_end_matches('>').to_owned()
}

/// What an earlier attempt has left.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// Where the copies are, by the numbers of the originals.
    pub copies: HashMap<u32, RemoteRef>,
    /// Originals that are marked as deleted, and of which there is no copy.
    pub marked: UidSet,
}

/// Copies of these messages of the open mailbox in another one. That one is open afterwards.
pub(super) async fn find(s: &mut Session, uids: &UidSet, to: &str) -> Result<Found> {
    let ask =
        parts(uids, TOGETHER).map(|(_, some)| Command::new(format!("UID FETCH {some} {ITEMS}")));
    let originals = prints(s, ask.collect(), true).await?;
    let without = |found: &HashMap<u32, RemoteRef>| {
        let marked = originals
            .iter()
            .filter(|o| o.marked && !found.contains_key(&o.uid));
        from_unsorted(marked.map(|o| o.uid).collect())
    };
    let Some(place) = open(s, to).await? else {
        return Ok(Found {
            marked: without(&HashMap::new()),
            ..Found::default()
        });
    };
    let mut found = HashMap::new();
    let mut used = Vec::new();
    let mut compare = |candidates: Vec<Print>, found: &mut HashMap<u32, RemoteRef>| {
        for original in &originals {
            if found.contains_key(&original.uid) {
                continue;
            }
            // The newest is the one that we have made.
            let fits = |c: &&Print| c.is_copy_of(original) && !used.contains(&c.uid);
            if let Some(copy) = candidates.iter().filter(fits).max_by_key(|c| c.uid) {
                used.push(copy.uid);
                found.insert(original.uid, place.reference(copy.uid));
            }
        }
    };
    compare(
        recent(s, originals.len().saturating_add(RECENT)).await?,
        &mut found,
    );
    let left: Vec<String> = originals
        .iter()
        .filter(|o| !found.contains_key(&o.uid))
        .filter_map(|o| o.id.clone())
        .collect();
    compare(by_id(s, &left).await?, &mut found);
    Ok(Found {
        marked: without(&found),
        copies: found,
    })
}

/// The message with this Message-ID, which has been put there a moment ago (`fresh`) or perhaps at
/// some time. The mailbox is open afterwards.
pub(super) async fn find_one(
    s: &mut Session,
    mailbox: &str,
    message_id: &str,
    fresh: bool,
) -> Result<Option<RemoteRef>> {
    let id = normal(message_id);
    let Some(place) = open(s, mailbox).await?.filter(|_| !id.is_empty()) else {
        return Ok(None);
    };
    let newest = |prints: Vec<Print>| {
        prints
            .into_iter()
            .filter(|p| p.id.as_ref() == Some(&id))
            .map(|p| p.uid)
            .max()
            .map(|uid| place.reference(uid))
    };
    if let Some(found) = newest(recent(s, if fresh { 20 } else { RECENT }).await?) {
        return Ok(Some(found));
    }
    Ok(newest(by_id(s, std::slice::from_ref(&id)).await?))
}

/// `None` if the numbers of this mailbox do not last, or nothing is in it.
async fn open(s: &mut Session, mailbox: &str) -> Result<Option<Place>> {
    s.ask(Command::open(mailbox, true, s.utf8, ""), LONG)
        .await??;
    let selected = s
        .selected
        .as_ref()
        .ok_or_else(|| Error::internal("No mailbox is open"))?;
    let uidvalidity = selected.uidvalidity.filter(|_| selected.exists > 0);
    Ok(uidvalidity.map(|uidvalidity| Place {
        mailbox: mailbox.to_owned(),
        uidvalidity,
    }))
}

/// The messages at the end of the open mailbox.
async fn recent(s: &mut Session, count: usize) -> Result<Vec<Print>> {
    let exists = s.selected.as_ref().map_or(0, |o| o.exists);
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    let from = exists.saturating_sub(count).saturating_add(1);
    prints(
        s,
        vec![Command::new(format!("FETCH {from}:* {ITEMS}"))],
        false,
    )
    .await
}

/// Messages in the open mailbox with one of these Message-IDs.
async fn by_id(s: &mut Session, ids: &[String]) -> Result<Vec<Print>> {
    // The others would need literals, and hardly any program makes such.
    let is_plain = |id: &&String| {
        id.len() < 250
            && id
                .bytes()
                .all(|b| (0x21..0x7f).contains(&b) && !b"\"\\".contains(&b))
    };
    let plain: Vec<&String> = ids.iter().filter(is_plain).collect();
    let mut searches: Vec<String> = Vec::new();
    for some in plain.chunks(IN_ONE) {
        let mut criteria = String::new();
        for (i, id) in some.iter().enumerate() {
            if i.saturating_add(1) < some.len() {
                criteria.push_str("OR ");
            }
            criteria.push_str(&format!("HEADER MESSAGE-ID \"{id}\" "));
        }
        searches.push(criteria.trim_end().to_owned());
    }
    let mut uids = Vec::new();
    for found in s.find(&searches).await? {
        // A server that cannot search is no reason to give up.
        uids.extend(found.unwrap_or_default().iter().rev().take(1000));
    }
    let uids = from_unsorted(uids);
    let ask =
        parts(&uids, TOGETHER).map(|(_, some)| Command::new(format!("UID FETCH {some} {ITEMS}")));
    prints(s, ask.collect(), false).await
}

async fn prints(s: &mut Session, commands: Vec<Command>, deleted: bool) -> Result<Vec<Print>> {
    let mut out = Vec::new();
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Fetch(seq, c) = r {
                let f = Fetch::parse(seq, c);
                if deleted || !f.flags.as_ref().is_some_and(|f| f.is_deleted()) {
                    out.extend(Print::read(&f).filter(|_| f.header.is_some()));
                }
            }
        })
        .await?;
    for outcome in outcomes {
        outcome?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids() {
        let id = |h: &str| message_id(h.as_bytes());
        assert_eq!(id("Message-ID: <a@b>\r\n\r\n").as_deref(), Some("a@b"));
        assert_eq!(
            id("MESSAGE-Id:\r\n <long@example.org>\r\n\r\n").as_deref(),
            Some("long@example.org")
        );
        assert_eq!(id("message-id:\r\n\r\n"), None);
        assert_eq!(id("\r\n"), None);
        assert_eq!(normal("a@b"), normal(" <a@b> "));
    }

    #[test]
    fn what_a_copy_is() {
        let p = |id: Option<&str>, size, date| Print {
            uid: 1,
            id: id.map(Into::into),
            size: Some(size),
            date: Some(date),
            marked: false,
        };
        // Some servers give a copy the date of the copying.
        assert!(p(Some("a"), 5, 9).is_copy_of(&p(Some("a"), 5, 1)));
        assert!(!p(Some("a"), 5, 1).is_copy_of(&p(Some("a"), 6, 1)));
        assert!(!p(Some("a"), 5, 1).is_copy_of(&p(Some("b"), 5, 1)));
        assert!(!p(None, 5, 1).is_copy_of(&p(Some("b"), 5, 1)));
        assert!(p(None, 5, 1).is_copy_of(&p(None, 5, 1)));
        assert!(!p(None, 5, 2).is_copy_of(&p(None, 5, 1)));
    }
}
