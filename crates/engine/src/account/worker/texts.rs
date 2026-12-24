//! Texts for reading without a connection.

use super::Worker;
use pr_types::{Priority, Result};
use tokio::time::Instant;

const DAY: i64 = 24 * 3600;

impl Worker {
    /// Download a few texts: those somebody waits for, else the newest that are missing.
    pub(super) async fn texts(&mut self) -> Result<()> {
        let now = Instant::now();
        let mut ids = self.backlog.first();
        if ids.is_empty() {
            let days = i64::from(self.session.settings().offline_days);
            let since = if days == 0 {
                i64::MIN
            } else {
                self.session.now().saturating_sub(days * DAY)
            };
            let missing = self
                .session
                .store
                .missing_bodies(self.account.id, since, self.backlog.limit())
                .await?;
            ids = self
                .backlog
                .choose(now, &missing, self.account.caps().drop_box);
        }
        if ids.is_empty() {
            self.plan.have_texts();
            return Ok(());
        }
        let failed = self
            .account
            .texts(&self.session, &ids, Priority::Background)
            .await;
        let some = failed.len() < ids.len();
        let error = self.backlog.tried(now, failed, self.session.hurry());
        if some || error.is_none() {
            self.works();
            self.plan.texts_came();
        }
        error.map_or(Ok(()), Err)
    }
}
