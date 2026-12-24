//! Which texts to fetch next, and which to leave alone for now.
//!
//! There are messages that a server cannot read: it hangs or ends the connection, and with it goes
//! whatever else was asked for. So when the connection is lost while texts are on their way, each of
//! them is tried alone, once. The one with which it happens again is left out for a while.

use crate::account::read;
use crate::account::texts::concerns_connection;
use pr_store::StoredMessage;
use pr_types::{Error, ErrorKind, MessageId, RemoteRef};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;

/// Texts in one piece of work. New mail waits behind it, so it must not take long on a slow line either.
const TEXTS: usize = 50;
const TEXT_BYTES: u64 = 256 << 10;
/// Assumed for messages of unknown structure.
const USUAL_TEXT: u64 = 20 << 10;
const HOUR: Duration = Duration::from_secs(60 * 60);
/// How long a text that could not be had is left alone after the first, the second and any further time.
const LATER: [Duration; 3] = [HOUR, HOUR.saturating_mul(4), HOUR.saturating_mul(24)];
/// Texts that are left alone. Beyond this something is wrong with all of them.
const MAX_LATER: usize = 1000;
/// Texts somebody waits for. Beyond this nobody remembers the first ones.
const MAX_WANTED: usize = 1000;

#[derive(Debug, Default)]
pub(super) struct Backlog {
    /// Somebody waits for these.
    wanted: BTreeSet<MessageId>,
    /// To be tried alone, with how often the connection was lost because of it.
    suspects: BTreeMap<MessageId, u32>,
    later: HashMap<MessageId, Later>,
    /// What was tried last, and where.
    asked: Vec<(MessageId, Option<RemoteRef>)>,
    /// Those of them that did not come because the connection was lost.
    lost: Vec<MessageId>,
}

#[derive(Debug)]
struct Later {
    until: Instant,
    tries: u32,
    why: Why,
}

#[derive(Debug)]
enum Why {
    /// It ends the connection.
    Fatal,
    /// It was not here. If it turns up somewhere else, there is nothing to wait for.
    NotAt(Option<RemoteRef>),
}

impl Backlog {
    /// Somebody waits for these and could not get them because of the connection.
    pub fn want(&mut self, ids: BTreeSet<MessageId>) {
        // Whoever opens a message that ends the connection has seen what happens. Once is enough.
        self.wanted.extend(
            ids.into_iter()
                .filter(|id| self.later.get(id).is_none_or(|l| !l.why.is_fatal())),
        );
        while self.wanted.len() > MAX_WANTED {
            self.wanted.pop_first();
        }
    }

    /// What does not have to be looked for in the store. Empty if there is nothing of the kind.
    pub fn first(&mut self) -> Vec<MessageId> {
        let wanted = self
            .wanted
            .iter()
            .rev()
            .filter(|id| !self.suspects.contains_key(id))
            .take(TEXTS);
        let mut ids: Vec<MessageId> = wanted.copied().collect();
        if ids.is_empty() {
            ids.extend(self.suspects.last_key_value().map(|(id, _)| *id));
        }
        self.asked = ids.iter().map(|id| (*id, None)).collect();
        ids
    }

    /// How many missing texts [`choose`](Self::choose) has to see to find some that can be tried.
    pub fn limit(&self) -> u32 {
        u32::try_from(TEXTS + self.later.len()).unwrap_or(u32::MAX)
    }

    /// As many of the `missing` texts, newest first, as can be downloaded in a moment, but at least one.
    pub fn choose(
        &mut self,
        now: Instant,
        missing: &[StoredMessage],
        only_copy: bool,
    ) -> Vec<MessageId> {
        let still: HashSet<MessageId> = missing.iter().map(|m| m.id).collect();
        self.later.retain(|id, l| {
            let over = l.until <= now;
            if over && l.why.is_fatal() && still.contains(id) {
                self.suspects.insert(*id, l.tries);
            }
            !over || !l.why.is_fatal() && still.contains(id)
        });
        if self.later.len() >= MAX_LATER {
            return Vec::new();
        }
        let is_open = |m: &&StoredMessage| {
            !self.suspects.contains_key(&m.id)
                && self.later.get(&m.id).is_none_or(|l| match &l.why {
                    Why::Fatal => false,
                    Why::NotAt(at) => l.until <= now || *at != m.r#ref,
                })
        };
        let mut total = 0u64;
        let mut chosen = Vec::new();
        for m in missing.iter().filter(is_open).take(TEXTS) {
            total = total.saturating_add(size(m, only_copy));
            if !chosen.is_empty() && total > TEXT_BYTES {
                break;
            }
            chosen.push((m.id, m.r#ref.clone()));
        }
        if chosen.is_empty() {
            return self.first();
        }
        self.asked = chosen;
        self.asked.iter().map(|(id, _)| *id).collect()
    }

    /// What was asked for last has come, except for what has `failed`. Returns an error that is not about
    /// single texts, if there was one.
    pub fn tried(
        &mut self,
        now: Instant,
        failed: Vec<(MessageId, Error)>,
        hurry: u32,
    ) -> Option<Error> {
        let mut failed: HashMap<MessageId, Error> = failed.into_iter().collect();
        let mut reason = None;
        self.lost.clear();
        for (id, at) in std::mem::take(&mut self.asked) {
            let error = failed.remove(&id);
            if let Some(e) = error.as_ref().filter(|e| concerns_connection(e)) {
                if matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout) {
                    self.lost.push(id);
                }
                reason.get_or_insert_with(|| e.clone());
                continue;
            }
            self.wanted.remove(&id);
            self.suspects.remove(&id);
            let before = self.later.remove(&id).map_or(0, |l| l.tries);
            if error.is_some() {
                self.put_off(now, id, before, Why::NotAt(at), hurry);
            }
        }
        reason
    }

    /// The connection was lost, but the server is there. So it may be because of one of these.
    pub fn blame(&mut self, now: Instant, hurry: u32) {
        for id in std::mem::take(&mut self.lost) {
            // One that was a suspect before was alone.
            match self.suspects.remove(&id) {
                Some(tries) => {
                    self.wanted.remove(&id);
                    self.put_off(now, id, tries, Why::Fatal, hurry);
                }
                None => drop(self.suspects.insert(id, 0)),
            }
        }
    }

    fn put_off(&mut self, now: Instant, id: MessageId, tries: u32, why: Why, hurry: u32) {
        let n = usize::try_from(tries)
            .unwrap_or(usize::MAX)
            .min(LATER.len() - 1);
        let until = now + LATER[n] / hurry.max(1);
        self.later.insert(
            id,
            Later {
                until,
                tries: tries.saturating_add(1),
                why,
            },
        );
    }
}

impl Why {
    fn is_fatal(&self) -> bool {
        matches!(self, Self::Fatal)
    }
}

/// What has to come over the line for this text.
fn size(m: &StoredMessage, only_copy: bool) -> u64 {
    if only_copy || read::needs_raw(m) {
        return m.size.max(USUAL_TEXT);
    }
    match m
        .parts
        .iter()
        .filter(|p| p.in_text || p.in_html)
        .map(|p| p.size)
        .sum()
    {
        0 => USUAL_TEXT,
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{
        AccountId, Flags, MessageHeaders, PartRole, RemotePart, ThreadId, TransferEncoding,
    };

    fn message(id: i64, at: &str) -> StoredMessage {
        let r#ref = Some(RemoteRef::Uid {
            mailbox: at.into(),
            uidvalidity: 1,
            uid: id as u32,
        });
        StoredMessage {
            id: MessageId(id),
            thread_id: ThreadId(id),
            account_id: AccountId(1),
            r#ref,
            received_at: id,
            size: 0,
            flags: Flags::empty(),
            headers: MessageHeaders::default(),
            parts: Vec::new(),
            body_ready: false,
            inner_subject: None,
        }
    }
    /// The newest first.
    fn messages(n: i64) -> Vec<StoredMessage> {
        (1..=n).rev().map(|id| message(id, "INBOX")).collect()
    }
    fn ids(ids: impl IntoIterator<Item = i64>) -> Vec<MessageId> {
        ids.into_iter().map(MessageId).collect()
    }

    /// Plays the worker: fetches what is missing until nothing is to be done now. The connection does
    /// not survive the text of `bad` ones, and texts arrive in the opposite order. Returns how often it
    /// was lost and how many requests there were.
    fn fetch(
        b: &mut Backlog,
        now: Instant,
        missing: &mut Vec<StoredMessage>,
        bad: &[i64],
    ) -> (usize, usize) {
        let (mut losses, mut requests) = (0, 0);
        loop {
            let mut next = b.first();
            if next.is_empty() {
                next = b.choose(now, missing, false);
            }
            if next.is_empty() {
                return (losses, requests);
            }
            requests += 1;
            assert!(requests < 500, "it goes round in circles: {b:?}");
            let mut failed = Vec::new();
            for id in next.iter().rev() {
                if !failed.is_empty() || bad.contains(&id.0) {
                    failed.push((*id, Error::network("cut")));
                } else {
                    missing.retain(|m| m.id != *id);
                }
            }
            if b.tried(now, failed, 1).is_some() {
                losses += 1;
                b.blame(now, 1);
            }
        }
    }
    fn left(missing: &[StoredMessage]) -> Vec<i64> {
        missing.iter().map(|m| m.id.0).collect()
    }

    #[tokio::test]
    async fn one_that_ends_the_connection_is_found_and_left_alone() {
        let (mut b, now, mut missing) = (Backlog::default(), Instant::now(), messages(120));
        let (losses, requests) = fetch(&mut b, now, &mut missing, &[7, 80, 81]);
        assert_eq!(left(&missing), [81, 80, 7]);
        // Once together with others, once alone.
        assert!(losses <= 5, "{losses}");
        assert!(requests <= 80, "{requests}");
        assert_eq!(
            fetch(&mut b, now + HOUR / 2, &mut missing, &[7, 80, 81]),
            (0, 0)
        );

        // What is new is not taken for guilty.
        missing.insert(0, message(121, "INBOX"));
        assert_eq!(
            fetch(&mut b, now + HOUR / 2, &mut missing, &[7, 80, 81]),
            (0, 1)
        );

        // After an hour they get another chance, each of them alone, and then not for a longer time.
        let later = now + HOUR * 2;
        assert_eq!(fetch(&mut b, later, &mut missing, &[80, 81]), (2, 3));
        assert_eq!(left(&missing), [81, 80]);
        assert_eq!(
            fetch(&mut b, later + HOUR * 2, &mut missing, &[80, 81]),
            (0, 0)
        );
        assert_eq!(fetch(&mut b, later + HOUR * 5, &mut missing, &[]), (0, 2));
        assert!(missing.is_empty());
        fetch(&mut b, later + HOUR * 5, &mut missing, &[]);
        assert!(
            b.later.is_empty() && b.suspects.is_empty() && b.wanted.is_empty(),
            "{b:?}"
        );
    }

    #[tokio::test]
    async fn a_connection_that_is_lost_once_costs_nobody_an_hour() {
        let (mut b, now, missing) = (Backlog::default(), Instant::now(), messages(1));
        assert_eq!(b.choose(now, &missing, false), ids([1]));
        assert!(
            b.tried(now, vec![(MessageId(1), Error::network("cut"))], 1)
                .is_some()
        );
        b.blame(now, 1);
        assert_eq!(b.first(), ids([1]));
        assert!(b.tried(now, Vec::new(), 1).is_none());
        assert!(b.first().is_empty());

        // And if the server was not there at all, nobody is a suspect.
        b.choose(now, &messages(3), false);
        assert!(
            b.tried(now, vec![(MessageId(3), Error::network("cut"))], 1)
                .is_some()
        );
        assert!(b.first().is_empty());
        assert_eq!(b.choose(now, &messages(3), false), ids([3, 2, 1]));
    }

    #[tokio::test]
    async fn one_that_was_moved_is_looked_for_in_its_new_place_at_once() {
        let (mut b, now) = (Backlog::default(), Instant::now());
        assert_eq!(b.choose(now, &messages(2), false), ids([2, 1]));
        assert!(
            b.tried(now, vec![(MessageId(2), Error::not_found("gone"))], 1)
                .is_none()
        );
        assert!(
            b.choose(now, &[message(2, "INBOX")], false).is_empty(),
            "nothing has changed"
        );
        assert_eq!(b.choose(now, &[message(2, "Work")], false), ids([2]));
        assert!(
            b.tried(now, vec![(MessageId(2), Error::not_found("gone"))], 1)
                .is_none()
        );
        assert!(
            b.choose(now + HOUR * 2, &[message(2, "Work")], false)
                .is_empty(),
            "the second time it takes longer"
        );
        assert_eq!(
            b.choose(now + HOUR * 5, &[message(2, "Work")], false),
            ids([2])
        );
    }

    #[tokio::test]
    async fn those_somebody_waits_for_come_first() {
        let (mut b, now) = (Backlog::default(), Instant::now());
        b.want([MessageId(3), MessageId(5)].into());
        assert_eq!(b.first(), ids([5, 3]));
        // There is still no connection. Nobody forgets them.
        assert!(
            b.tried(now, vec![(MessageId(3), Error::rate_limited("later"))], 1)
                .is_some()
        );
        assert_eq!(b.first(), ids([3]));
        assert!(b.tried(now, Vec::new(), 1).is_none());
        assert!(b.first().is_empty());

        // One that ends the connection each time is not repeated each time somebody clicks.
        fetch(&mut b, now, &mut messages(1), &[1]);
        b.want([MessageId(1)].into());
        assert!(b.first().is_empty());
    }

    #[test]
    fn a_portion_does_not_keep_new_mail_waiting() {
        let (mut b, now) = (Backlog::default(), Instant::now());
        let mut all = messages(200);
        assert_eq!(b.choose(now, &all, false).len(), 12, "of unknown size");
        let text = RemotePart {
            id: "1".into(),
            mime: "text/plain".into(),
            charset: None,
            encoding: TransferEncoding::Identity,
            name: None,
            size: 500,
            content_id: None,
            role: PartRole::Body,
            in_text: true,
            in_html: false,
        };
        all.iter_mut()
            .for_each(|m| (m.size, m.parts) = (30 << 20, vec![text.clone()]));
        assert_eq!(
            b.choose(now, &all, false).len(),
            TEXTS,
            "attachments are not fetched"
        );
        // Except where only the complete message will do.
        assert_eq!(b.choose(now, &all, true).len(), 1);
        for m in &mut all {
            m.headers.content_type = Some("multipart/signed".into());
        }
        assert_eq!(b.choose(now, &all, false).len(), 1);
    }
}
