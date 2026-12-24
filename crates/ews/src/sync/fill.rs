//! Fetching the rest of a folder once there is a token for it. The parent module explains why the
//! order of the steps matters.

use super::state::{Phase, State};
use super::{AT_ONCE, Folder, count, is_over, upserts};
use crate::fetch::BATCH;
use crate::items::Listed;
use futures_util::StreamExt;
use futures_util::stream::FuturesOrdered;
use pr_types::{BackfillReport, RemoteChange, Result};
use std::collections::HashSet;
use std::time::Instant;

impl Folder<'_> {
    pub(super) async fn fill(&self, mut state: State) -> Result<BackfillReport> {
        let begun = Instant::now();
        let mut added = 0;
        loop {
            self.check_cancelled()?;
            let Phase::Filling { mark, head } = &state.phase else {
                return Ok(BackfillReport { added, done: true });
            };
            let (mark, head) = (mark.clone(), head.clone());
            let oldest = self.ctx.oldest_wanted();
            if mark
                .as_ref()
                .zip(oldest)
                .is_some_and(|(mark, oldest)| mark.time < oldest)
            {
                return Ok(BackfillReport { added, done: true });
            }

            let kept = self.stretches.take(self.id);
            let mut stretch = match kept.filter(|stretch| stretch.continues(mark.as_ref())) {
                Some(stretch) => stretch,
                None => self.next_stretch(mark.as_ref()).await?,
            };
            if !stretch.mentioned {
                let lead = stretch.take_retain().into_iter().collect();
                let report = self.follow(&mut state, lead).await?;
                added += report.added;
                stretch.mentioned = !report.more;
                // Following may have moved the mark because something old was left out.
                let stays =
                    matches!(&state.phase, Phase::Filling { mark: now, .. } if *now == mark);
                if !stays {
                    return Ok(BackfillReport { added, done: false });
                }
                if report.more || is_over(begun) {
                    self.stretches.put(self.id, stretch);
                    return Ok(BackfillReport { added, done: false });
                }
            }

            let versions = head.versions();
            let open = stretch.open(|item| self.is_too_old(item));
            let mut done = 0;
            let mut chunks = open.chunks(BATCH);
            let mut fetches = FuturesOrdered::new();
            loop {
                // What has begun is finished, because it is on its way already.
                while fetches.len() < AT_ONCE
                    && !is_over(begun)
                    && let Some(some) = chunks.next()
                {
                    fetches.push_back(self.supply(some, &versions));
                }
                let Some(result) = fetches.next().await else {
                    break;
                };
                let (changes, n, news) = result?;
                done += n;
                state.phase = stretch.phase(done, done == open.len(), &head);
                self.commit(changes, &state).await?;
                added = added.saturating_add(news);
                if let Phase::Filling {
                    mark: Some(mark), ..
                } = &state.phase
                {
                    let total = stretch.total.map(|total| total.max(mark.offset) as u64);
                    self.ctx.progress(mark.offset as u64, total);
                }
                self.check_cancelled()?;
            }
            drop(fetches);
            let all = done == open.len();
            if open.is_empty() {
                state.phase = stretch.phase(0, true, &head);
                self.commit(Vec::new(), &state).await?;
            }
            stretch.advance(done);
            if !all {
                self.stretches.put(self.id, stretch);
            }
            if state.phase == Phase::Complete {
                return Ok(BackfillReport { added, done: true });
            }
            if is_over(begun) {
                return Ok(BackfillReport { added, done: false });
            }
        }
    }

    /// The changes for some items, how many items that were, and how many messages are new.
    async fn supply(
        &self,
        items: &[&Listed],
        versions: &HashSet<u64>,
    ) -> Result<(Vec<RemoteChange>, usize, u32)> {
        let mail = items
            .iter()
            .filter(|item| item.is_mail)
            .map(|item| (*item).clone());
        let (known, new): (Vec<_>, Vec<_>) =
            mail.partition(|item| versions.contains(&item.version));
        let messages = self.fetch(&new).await?;
        let news = count(messages.len());
        let updates = known.into_iter().map(|item| item.update(self.id));
        Ok((
            updates.chain(upserts(messages)).collect(),
            items.len(),
            news,
        ))
    }
}
