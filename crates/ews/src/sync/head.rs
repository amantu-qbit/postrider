//! The newest messages of a folder, before there is a token for it.

use super::changes;
use super::state::{Head, Phase, State};
use super::stretch::Stretch;
use super::{Folder, MAX_CHANGES, SCREEN, count, is_over, upserts};
use crate::find::{self, Page};
use crate::items::{BARE, LISTING, Listed};
use crate::time;
use pr_types::{BackfillReport, Error, RemoteChange, RemoteRef, Result, SyncReport, Timestamp};
use std::collections::HashSet;
use std::time::Instant;

/// How far down a sync looks during the walk.
const REFRESHED: usize = 100;
/// By how much the head grows with each step of the walk, and how large it gets.
const GROWTH: usize = 200;
const MAX_HEAD: usize = 1000;

/// What came out of comparing a page with the store.
struct News {
    changes: Vec<RemoteChange>,
    added: u32,
    /// The versions that the store has after these changes. Not all of the page: some may be older
    /// than wanted, or no mail.
    held: Vec<u64>,
}

impl Folder<'_> {
    /// The first sync of a folder.
    pub(super) async fn begin(&self) -> Result<SyncReport> {
        let print = self.folders.print(self.id);
        let mut token = None;
        // Unknown counts as small: then it costs one request that is of use anyway.
        if self
            .folders
            .total(self.id)
            .is_none_or(|n| n as usize <= MAX_CHANGES)
        {
            let changes = changes::next(self.soap, Self::LANE, self.id, None, LISTING).await?;
            token = Some(changes.token);
            if changes.complete {
                let mut items = changes.created;
                items.extend(changes.updated);
                let state = State {
                    token,
                    phase: Phase::Filling {
                        mark: None,
                        head: Head::default(),
                    },
                    print,
                    synced: time::now(),
                    fetch_when_read: Vec::new(),
                };
                return self.show(state, Stretch::whole(items)).await;
            }
        }
        let head = Head::default();
        let state = State {
            token,
            phase: Phase::Walking { head: head.clone() },
            print: None,
            synced: 0,
            fetch_when_read: Vec::new(),
        };
        let page = find::page(self.soap, Self::LANE, self.id, 0, SCREEN).await?;
        self.cover(state, head, page, 0).await
    }

    /// Fetches the top of a folder of which everything is known.
    async fn show(&self, mut state: State, mut stretch: Stretch) -> Result<SyncReport> {
        let mut changes: Vec<RemoteChange> = stretch.take_retain().into_iter().collect();
        let mut screen = stretch.open(|item| self.is_too_old(item));
        let wanted_no_more = screen.len() <= SCREEN;
        screen.truncate(SCREEN);
        let (n, screen): (usize, Vec<Listed>) =
            (screen.len(), screen.into_iter().cloned().collect());
        let messages = self.fetch(&screen).await?;
        let added = count(messages.len());
        changes.extend(upserts(messages));
        state.phase = stretch.phase(n, wanted_no_more, &Head::default());
        stretch.advance(n);
        self.commit(changes, &state).await?;
        if !stretch.is_empty() {
            self.stretches.put(self.id, stretch);
        }
        Ok(SyncReport {
            added,
            ..SyncReport::default()
        })
    }

    /// A sync during the walk.
    pub(super) async fn refresh(&self, state: State) -> Result<SyncReport> {
        let Phase::Walking { head } = &state.phase else {
            return Ok(SyncReport::default());
        };
        let head = head.clone();
        let page = find::page(self.soap, Self::LANE, self.id, 0, REFRESHED).await?;
        self.cover(state, head, page, 0).await
    }

    /// Brings the store up to date with one page from the top of the folder.
    async fn cover(
        &self,
        mut state: State,
        mut head: Head,
        page: Page,
        offset: usize,
    ) -> Result<SyncReport> {
        let news = self.compare(&head.versions(), &page, offset).await?;
        head.add(news.held);
        head.count = head.count.max(page.next);
        state.phase = Phase::Walking { head };
        self.commit(news.changes, &state).await?;
        Ok(SyncReport {
            added: news.added,
            ..SyncReport::default()
        })
    }

    /// What the store has to learn from a page, if it has these versions already.
    async fn compare(&self, versions: &HashSet<u64>, page: &Page, offset: usize) -> Result<News> {
        let wanted = page
            .items
            .iter()
            .filter(|item| item.is_mail && !self.is_too_old(item));
        let (known, new): (Vec<_>, Vec<_>) = wanted
            .cloned()
            .partition(|item| versions.contains(&item.version));
        let messages = self.fetch(&new).await?;
        let there: HashSet<&RemoteRef> = messages.iter().map(|message| &message.r#ref).collect();
        let arrived = new
            .into_iter()
            .filter(|item| there.contains(&RemoteRef::Id(item.id.clone())));
        let held = known
            .iter()
            .cloned()
            .chain(arrived)
            .map(|item| item.version)
            .collect();
        let added = count(messages.len());
        let updates = known.into_iter().map(|item| item.update(self.id));
        let changes = retain(page, offset)
            .into_iter()
            .chain(updates)
            .chain(upserts(messages));
        Ok(News {
            changes: changes.collect(),
            added,
            held,
        })
    }

    /// One step of the walk, which also extends the head.
    pub(super) async fn walk(&self, mut state: State) -> Result<BackfillReport> {
        let Phase::Walking { head } = &state.phase else {
            return Ok(BackfillReport::default());
        };
        let mut head = head.clone();
        let begun = Instant::now();
        let growth = async {
            if head.count >= MAX_HEAD {
                return Ok::<_, Error>(None);
            }
            let page = find::page(self.soap, Self::LANE, self.id, head.count, GROWTH).await?;
            let news = self.compare(&head.versions(), &page, head.count).await?;
            Ok(Some((page, news)))
        };
        let steps = async {
            let mut token = state.token.clone();
            loop {
                self.check_cancelled()?;
                let print = self.folders.print(self.id);
                let next = changes::next(self.soap, Self::LANE, self.id, token.as_deref(), BARE);
                let changes = next.await?;
                token = Some(changes.token);
                if changes.complete || is_over(begun) {
                    return Ok((token, changes.complete, print));
                }
            }
        };
        let (growth, (token, complete, print)) = futures_util::try_join!(growth, steps)?;
        let (mut changes, mut added) = (Vec::new(), 0);
        if let Some((page, news)) = growth {
            head.add(news.held);
            // Nothing more to come has to look like the end.
            head.count = if page.is_last { MAX_HEAD } else { page.next };
            self.ctx
                .progress(page.next as u64, page.total.map(|total| total as u64));
            (changes, added) = (news.changes, news.added);
        }
        state.token = token;
        if complete {
            state.phase = Phase::Filling { mark: None, head };
            state.print = print;
            state.synced = time::now();
        } else {
            state.phase = Phase::Walking { head };
        }
        self.commit(changes, &state).await?;
        Ok(BackfillReport { added, done: false })
    }
}

/// Which messages exist in the part of the folder that a page describes completely. The seconds at
/// its ends may have more items on the pages before and after.
fn retain(page: &Page, offset: usize) -> Option<RemoteChange> {
    let first = page.items.first().and_then(|item| item.received);
    let last = page.items.iter().filter_map(|item| item.received).min();
    let until = if offset == 0 { Timestamp::MAX } else { first? };
    let from = if page.is_last {
        Timestamp::MIN
    } else {
        last?.saturating_add(1)
    };
    let present = page.items.iter().map(|item| item.id.clone()).collect();
    (from < until).then_some(RemoteChange::RetainIds {
        from,
        until,
        present,
    })
}
