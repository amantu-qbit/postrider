//! The mailbox somebody looks at, where it is only a part of what is read together.

use super::Worker;
use crate::search::servers::newest_in;
use pr_types::Result;
use pr_types::api::View;
use std::time::Duration;
use tokio::sync::oneshot;

/// Messages to look for. Some of them will be in the same conversation.
const NEWEST: u32 = 100;
/// So many conversations fill the screen.
const SCREEN: u32 = 50;
/// Everything else waits for so long, and then goes on beside it: some servers look through all messages before
/// they answer.
const WITHIN: Duration = Duration::from_secs(5);

impl Worker {
    /// Labels are filled in the order in which messages were received, whatever they carry. The newest with this
    /// one are fetched ahead of the others.
    pub(super) async fn newest(&mut self) -> Result<()> {
        let Some(mailbox) = self.plan.behind().map(str::to_owned) else {
            return Ok(());
        };
        self.plan.is_ahead(mailbox.clone());
        if !self.account.caps().server_search || !self.lacks_some(&mailbox).await? {
            return Ok(());
        }
        let (session, account) = (self.session.clone(), self.account.clone());
        let (done, is_done) = oneshot::channel::<()>();
        self.account.tasks.spawn(async move {
            let _done = done;
            match newest_in(&session, &account, mailbox, NEWEST).await {
                // One of them may be what a change has been waiting for.
                Ok(_) => account.operations_queued(),
                // They come with the others. If anything else does not work either, the worker finds out.
                Err(error) => tracing::warn!(account = account.id.0, %error, "the screen was not filled first"),
            }
        });
        let _ = tokio::time::timeout(self.session.pace(WITHIN), is_done).await;
        Ok(())
    }

    /// Whether the server has more in this mailbox than there is here, and here is not enough for the screen.
    async fn lacks_some(&self, mailbox: &str) -> Result<bool> {
        let there = self.sizes.get(mailbox).copied().unwrap_or(0);
        let Some((id, _)) = self.names.iter().find(|(_, name)| *name == mailbox) else {
            return Ok(false);
        };
        let here = self
            .session
            .store
            .list(View::Mailbox { mailbox_id: *id }, 0, 0)
            .await?
            .total;
        Ok(here < there.min(SCREEN))
    }
}
