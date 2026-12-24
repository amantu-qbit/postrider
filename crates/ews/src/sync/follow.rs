//! From a token to the present.

use super::changes::{self, Changes};
use super::state::{Mark, Phase, State};
use super::{AT_ONCE, Folder, count, is_over, upserts};
use crate::fetch::BATCH;
use crate::items::{LISTING, Listed};
use crate::time;
use futures_util::StreamExt;
use futures_util::stream::FuturesOrdered;
use pr_types::{Flags, RemoteChange, RemoteFlags, RemoteRef, Result, SyncReport};
use std::time::Instant;

impl Folder<'_> {
    /// Applies everything that has happened since the token. `lead` is written along with the first
    /// of it.
    pub(super) async fn follow(
        &self,
        state: &mut State,
        lead: Vec<RemoteChange>,
    ) -> Result<SyncReport> {
        let begun = Instant::now();
        let mut report = SyncReport::default();
        let mut lead = Some(lead);
        loop {
            self.check_cancelled()?;
            // From before the question, so the answer contains everything it stands for.
            let print = self.folders.print(self.id);
            let token = state.token.as_deref();
            let changes = changes::next(self.soap, Self::LANE, self.id, token, LISTING).await?;
            let complete = changes.complete;
            state.token = Some(changes.token.clone());
            state.print = print.filter(|_| complete);
            if complete {
                state.synced = time::now();
            }
            self.digest(state, lead.take().unwrap_or_default(), changes, &mut report)
                .await?;
            if complete {
                return Ok(report);
            }
            if is_over(begun) {
                report.more = true;
                return Ok(report);
            }
        }
    }

    /// Fetches what has to be fetched, and commits. `state` is what is true after that.
    async fn digest(
        &self,
        state: &mut State,
        mut first: Vec<RemoteChange>,
        changes: Changes,
        report: &mut SyncReport,
    ) -> Result<()> {
        let before = self.state()?;
        report.removed = report.removed.saturating_add(count(changes.deleted.len()));
        let updated = changes.updated.len() + changes.read.len();
        report.updated = report.updated.saturating_add(count(updated));

        first.extend(
            changes
                .deleted
                .into_iter()
                .map(|id| RemoteChange::Remove(RemoteRef::Id(id))),
        );
        first.extend(
            changes
                .read
                .iter()
                .cloned()
                .map(|(id, read)| RemoteChange::Update {
                    r#ref: RemoteRef::Id(id),
                    flags: Some(RemoteFlags {
                        known: Flags::SEEN,
                        set: if read { Flags::SEEN } else { Flags::empty() },
                    }),
                    mailboxes: None,
                }),
        );
        let mut wanted: Vec<Listed> = Vec::new();
        for (id, _) in &changes.read {
            if self.fetch_when_read().contains(id) {
                wanted.push(Listed::unknown(id.clone()));
            }
        }
        let mut skipped = false;
        for (item, is_new) in changes
            .created
            .into_iter()
            .map(|item| (item, true))
            .chain(changes.updated.into_iter().map(|item| (item, false)))
        {
            if !item.is_mail {
                continue;
            }
            if self.is_too_old(&item) {
                skipped |= is_new;
                // It may be known from a search.
                first.push(item.update(self.id));
            } else {
                report.added = report.added.saturating_add(u32::from(is_new));
                wanted.push(item);
            }
        }
        if skipped {
            self.leave_a_gap(state);
        }
        wanted.sort_by_key(|item| std::cmp::Reverse(item.received));

        let mut chunks = wanted.chunks(BATCH);
        let mut left = chunks.len();
        let mut fetches = FuturesOrdered::new();
        let mut batch = first;
        loop {
            while fetches.len() < AT_ONCE
                && let Some(some) = chunks.next()
            {
                fetches.push_back(self.fetch(some));
            }
            let Some(messages) = fetches.next().await else {
                break;
            };
            batch.extend(upserts(messages?));
            left -= 1;
            // The new token is only true when all of its changes are written. Until then the old
            // state stays, and should this end here, the same changes come again.
            let state = if left == 0 {
                Some(&*state)
            } else {
                before.as_ref()
            };
            if let Some(state) = state {
                self.commit(std::mem::take(&mut batch), state).await?;
            }
            self.check_cancelled()?;
        }
        if wanted.is_empty() {
            self.commit(batch, state).await?;
        }
        Ok(())
    }

    /// Something that is older than wanted was left out, so the store does not have everything
    /// before the mark any more. Should older mail be wanted one day, filling goes on from there.
    fn leave_a_gap(&self, state: &mut State) {
        let Some(oldest) = self.ctx.oldest_wanted() else {
            return;
        };
        let at = Mark {
            time: oldest.saturating_sub(1),
            id: None,
            offset: 0,
        };
        let covered = match &state.phase {
            Phase::Walking { .. } => return,
            Phase::Filling { mark, .. } => mark.as_ref().is_some_and(|mark| mark.time < at.time),
            Phase::Complete => true,
        };
        if covered {
            state.phase = Phase::Filling {
                mark: Some(at),
                head: super::state::Head::default(),
            };
        }
    }
}
