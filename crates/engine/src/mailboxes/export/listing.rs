//! What a server has in a mailbox that is not completely known here.
//!
//! Servers list the newest messages, and not more than some thousands of them. Some only guess which ones are
//! the newest. So they are asked for one period of time after the other, from today backwards: if they list fewer
//! than they could, that is everything from this period.

use super::fetch::{Found, Wanted, sender};
use super::{Export, Out};
use crate::account::read::headers;
use crate::compute::compute;
use crate::search::servers::patiently;
use pr_types::{
    Error, ErrorKind, Flags, MailboxId, MessageId, RemoteMessage, RemoteQuery, RemoteRef, Result,
    Timestamp,
};
use std::collections::{HashMap, HashSet};

/// Every server lists that many at once …
const FULL: u32 = if cfg!(test) { 100 } else { 1000 };
/// … and this is asked for if more than that have come in the same second.
const CROWD: u32 = 10_000;
/// Messages whose headers are asked for at a time.
const PORTION: usize = 50;
const DAY: i64 = 86_400;

/// From `since` until just before `before`, without a limit if there is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Period {
    since: Option<Timestamp>,
    before: Option<Timestamp>,
    /// So many messages are asked for.
    limit: u32,
}

impl Period {
    const ALL: Self = Self {
        since: None,
        before: None,
        limit: FULL,
    };

    fn end(&self, now: Timestamp) -> Timestamp {
        self.before
            .unwrap_or_else(|| now.max(self.since.unwrap_or(0)).saturating_add(1))
    }

    /// A shorter one, because the list was full. `last` is when the last message of the list came. `None` if this
    /// cannot be any shorter.
    fn narrower(self, now: Timestamp, last: Option<Timestamp>) -> Option<Self> {
        let end = self.end(now);
        let since = match self.since {
            Some(since) => since + (end - since) / 2,
            // If the server knows which ones are the newest, exactly these come after it.
            None => last
                .map_or(end - 365 * DAY, |t| t.saturating_add(1))
                .min(end - 1),
        };
        if self.since.is_none_or(|s| since > s) {
            return Some(Self {
                since: Some(since),
                ..self
            });
        }
        (self.limit < CROWD).then_some(Self {
            limit: CROWD,
            ..self
        })
    }

    /// The one before it, which should have about half as many messages as can be listed. `count` were in this one.
    fn earlier(self, now: Timestamp, count: usize) -> Option<Self> {
        let since = self.since?;
        let length = self.end(now).saturating_sub(since).max(1);
        let half = i64::from(FULL / 2);
        let count = i64::try_from(count).unwrap_or(half).max(half / 16);
        let length = length.saturating_mul(half) / count;
        let since_then = Some(since.saturating_sub(length.max(1))).filter(|t| *t > 0);
        Some(Self {
            since: since_then,
            before: Some(since),
            limit: FULL,
        })
    }
}

impl Export {
    /// Write what is in this mailbox and was not known here. Everything up to `last` was, and has been written.
    pub async fn unknown(
        &mut self,
        out: &mut Out,
        mailbox: MailboxId,
        last: MessageId,
    ) -> Result<()> {
        let all = self.s.store.stored_mailboxes(self.account).await?;
        // Otherwise it exists only here.
        let Some(name) = all
            .into_iter()
            .find(|b| b.id == mailbox)
            .map(|b| b.remote.remote_id)
        else {
            return Ok(());
        };
        if !self.s.account(self.account)?.caps().server_search {
            self.unlisted = true;
            return Ok(());
        }
        let now = self.s.now();
        let mut next = Some(Period::ALL);
        let mut tries = 0;
        while let Some(period) = next {
            let a = self.server.connected(&mut self.progress).await?;
            let Period {
                since,
                before,
                limit,
            } = period;
            let question = RemoteQuery {
                mailbox: Some(name.clone()),
                since,
                before,
                ..RemoteQuery::default()
            };
            let refs = match patiently(&self.s, &a, a.link.provider.search(&question, limit)).await
            {
                Ok(refs) => refs,
                // Somebody else has deleted it.
                Err(e) if e.kind == ErrorKind::NotFound => return Ok(()),
                Err(e) => {
                    self.server
                        .again(&mut self.progress, &a, &mut tries, e)
                        .await?;
                    continue;
                }
            };
            self.server.answered(&a);
            tries = 0;
            self.progress.moves();
            let count = refs.len();
            if count >= limit as usize {
                let oldest = self.received_at(refs.last()).await?;
                next = period.narrower(now, oldest);
                if next.is_some() {
                    continue;
                }
                self.unlisted = true;
            }
            self.write_listed(out, refs, last).await?;
            next = period.earlier(now, count);
        }
        Ok(())
    }

    async fn write_listed(
        &mut self,
        out: &mut Out,
        refs: Vec<RemoteRef>,
        last: MessageId,
    ) -> Result<()> {
        let mut twice = HashSet::new();
        let known = self.s.store.resolve(self.account, refs.clone()).await?;
        let (mut new, mut unknown) = (Vec::new(), Vec::new());
        for (r, id) in refs.into_iter().zip(known) {
            match id {
                _ if !twice.insert(r.clone()) => {}
                Some(id) if id <= last => {}
                // It has been downloaded while we were busy.
                Some(id) => new.push(id),
                None => unknown.push(r),
            }
        }
        drop(twice);
        self.progress.expect(new.len() + unknown.len());
        for id in new {
            self.known(out, id).await?;
        }
        let mut before = 0;
        for some in unknown.chunks(PORTION) {
            let messages = self.described(some).await?;
            let read = move || {
                messages
                    .into_iter()
                    .map(described)
                    .collect::<HashMap<_, _>>()
            };
            let mut read = compute(read).await?;
            for r in some {
                let w = read.remove(r).unwrap_or_else(|| {
                    // Not every server says why it leaves one out. If it is gone, that comes out now.
                    let (parts, sender) = (Vec::new(), String::new());
                    Wanted {
                        id: None,
                        r#ref: r.clone(),
                        size: 0,
                        parts,
                        sender,
                        received_at: before,
                        flags: Flags::SEEN,
                    }
                });
                before = w.received_at;
                self.want(out, w).await?;
            }
        }
        Ok(())
    }

    /// What the server says about these messages. Some may be missing.
    async fn described(&mut self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        let mut tries = 0;
        loop {
            let a = self.server.connected(&mut self.progress).await?;
            match patiently(&self.s, &a, a.link.provider.fetch_messages(refs)).await {
                Ok(messages) => return Ok(messages),
                Err(e) => match self
                    .server
                    .again(&mut self.progress, &a, &mut tries, e)
                    .await
                {
                    Err(e) if e.is_transient() || e.kind.needs_user() => return Err(e),
                    // Something is wrong with one of them.
                    Err(_) => return Ok(Vec::new()),
                    Ok(()) => {}
                },
            }
        }
    }

    async fn received_at(&mut self, r: Option<&RemoteRef>) -> Result<Option<Timestamp>> {
        let Some(r) = r else { return Ok(None) };
        let known = self.s.store.resolve(self.account, vec![r.clone()]).await?;
        if let Some(id) = known.into_iter().next().flatten()
            && let Found::At(m) = self.find(id, None).await?
        {
            return Ok(Some(m.received_at));
        }
        Ok(self
            .described(std::slice::from_ref(r))
            .await?
            .first()
            .map(|m| m.received_at))
    }
}

fn described(m: RemoteMessage) -> (RemoteRef, Wanted) {
    let sender = sender(&headers(&m.headers)).to_owned();
    let (size, parts, received_at, flags) = (m.size, m.parts, m.received_at, m.flags.set);
    (
        m.r#ref.clone(),
        Wanted {
            id: None,
            r#ref: m.r#ref,
            size,
            parts,
            sender,
            received_at,
            flags,
        },
    )
}

/// Said at the end, if something is missing for this reason.
pub(super) fn unlisted() -> Error {
    Error::unsupported(
        "The server does not list all of its older mail. What is known on this device has been exported.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = 1_798_016_400;

    /// Goes through a mailbox whose messages came at these times. `lies`: the server does not list the newest, but
    /// those that were put there last. Returns how often each was listed, and how many questions that took.
    fn listed(times: &[Timestamp], lies: bool) -> (Vec<u32>, usize) {
        let mut seen = vec![0; times.len()];
        let mut questions = 0;
        let mut next = Some(Period::ALL);
        while let Some(p) = next {
            questions += 1;
            assert!(questions < 2000, "{p:?}");
            let fits =
                |t: Timestamp| p.since.is_none_or(|s| t >= s) && p.before.is_none_or(|b| t < b);
            let mut found: Vec<usize> =
                (0..times.len()).rev().filter(|i| fits(times[*i])).collect();
            if !lies {
                found.sort_by_key(|i| std::cmp::Reverse(times[*i]));
            }
            found.truncate(p.limit as usize);
            if found.len() == p.limit as usize {
                next = p.narrower(NOW, found.last().map(|i| times[*i]));
                if next.is_some() {
                    continue;
                }
            }
            found.iter().for_each(|i| seen[*i] += 1);
            next = p.earlier(NOW, found.len());
        }
        (seen, questions)
    }

    #[test]
    fn every_message_is_listed_once_whatever_the_times() {
        let small: Vec<i64> = (0..99).map(|i| NOW - i * 10_000).collect();
        let even: Vec<i64> = (0..3000).map(|i| NOW - i * 70_000).collect();
        // Old mail that was imported in a few minutes, on top of what came by itself.
        let imported: Vec<i64> = (0..500)
            .map(|i| NOW - i * 30_000)
            .chain((0..2000).map(|i| 1_500_000_000 + i / 5))
            .collect();
        let crowd: Vec<i64> = (0..9000)
            .map(|_| 1_000_000_000)
            .chain([0, -5, 5, NOW, NOW + 1, i64::from(u32::MAX)])
            .collect();
        let future: Vec<i64> = (0..300).map(|i| NOW + i * 600).collect();
        for (name, times, most) in [
            ("small", &small, 1),
            ("even", &even, 150),
            ("imported", &imported, 150),
            ("crowd", &crowd, 100),
            ("future", &future, 100),
        ] {
            for lies in [false, true] {
                let (seen, questions) = listed(times, lies);
                assert!(
                    seen.iter().all(|n| *n == 1),
                    "{name}, {lies}: {:?}",
                    seen.iter().position(|n| *n != 1)
                );
                assert!(questions <= most, "{name}, {lies}: {questions}");
            }
        }
    }
}
