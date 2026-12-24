//! Which mailboxes there are.

use super::Worker;
use crate::account::answer::Arriving;
use crate::{actions, filters};
use pr_types::{MailboxId, MailboxRole, RemoteMailbox, Result, SyncScope};
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

/// Before the list of mailboxes is asked for again because one is missing in it.
const LIST_CONFIRM: Duration = Duration::from_secs(10);

impl Worker {
    /// Find out what is to be kept up to date, and tell the provider. It learns from that, too: the
    /// names of labels, and how keywords are spelled.
    pub(super) async fn load_scopes(&mut self) -> Result<()> {
        let stored = self.session.store.stored_mailboxes(self.account.id).await?;
        self.names = stored
            .iter()
            .map(|m| (m.id, m.remote.remote_id.clone()))
            .collect();
        let kept: Vec<RemoteMailbox> = stored
            .into_iter()
            .filter(|m| m.synced && m.remote.selectable)
            .map(|m| m.remote)
            .collect();
        if let Some(inbox) = kept.iter().find(|m| m.role == Some(MailboxRole::Inbox)) {
            self.plan.begin_with(&inbox.remote_id);
        }
        let mut scopes = self.account.link.provider.scopes(&kept);
        // As long as no mailbox is known, there is nothing to sync. The list has to come first.
        scopes.retain(|s| !s.mailboxes.is_empty());
        let states = self
            .session
            .store
            .set_scopes(self.account.id, scopes.clone())
            .await?;
        let state = |id: &str| states.iter().find(|s| s.scope == id);
        let known = scopes
            .iter()
            .map(|s| {
                let state = state(&s.id);
                (
                    s.clone(),
                    state.is_some_and(|s| s.state.is_some()),
                    state.is_some_and(|s| s.complete),
                )
            })
            .collect();
        self.plan.set_scopes(Instant::now(), known);
        self.account.scopes.send_if_modified(|old| {
            // Other intervals are no reason to begin listening again.
            let what = |s: &SyncScope| SyncScope {
                poll: None,
                ..s.clone()
            };
            let is_new = !old.iter().map(what).eq(scopes.iter().map(what));
            *old = scopes.into();
            is_new
        });
        Ok(())
    }

    /// Compare the list of mailboxes.
    pub(super) async fn mailboxes(&mut self) -> Result<()> {
        // What a sync reports from now on is in the words of this list, so the store has to know it
        // before, and the provider what is kept of it. And the user may be renaming one just now.
        let account = self.account.clone();
        let _turn = account.turn().await;
        let list = account
            .answer(&Arriving::default(), account.link.provider.list_mailboxes())
            .await?;
        self.works();
        let sizes: HashMap<_, _> = list
            .iter()
            .filter_map(|m| Some((m.remote_id.clone(), m.total?)))
            .collect();
        let report = self
            .session
            .store
            .reconcile_mailboxes(self.account.id, list)
            .await?;
        self.plan.listed(Instant::now());
        if report.changes.mailbox_list {
            filters::account_changed(&self.session, self.account.id);
        }
        self.session.tell(report.changes);
        actions::refused(&self.session, &self.account, report.refused).await;
        let removed = self.miss(report.missing).await?;
        self.load_scopes().await?;
        // Of several mailboxes in one scope a message can be in more than one.
        let size = |s: &SyncScope| match s.mailboxes.as_slice() {
            [only] => sizes.get(only).map(|n| (s.id.clone(), u64::from(*n))),
            _ => None,
        };
        self.account.status.expect(
            self.plan
                .scopes
                .iter()
                .filter_map(|s| size(&s.scope))
                .collect(),
        );
        self.sizes = sizes
            .into_iter()
            .filter(|(mailbox, _)| self.plan.shares(mailbox))
            .collect();
        if removed {
            // What was in there may be somewhere else now.
            self.plan.ask_all();
        }
        Ok(())
    }

    /// The server did not list these. That is not enough to forget a mailbox with everything in it:
    /// servers leave some out while a disk or a part of the network is missing. If it has a scope of
    /// its own, that has to be gone as well; otherwise the next list has to agree. Returns whether one
    /// was removed.
    async fn miss(&mut self, missing: Vec<MailboxId>) -> Result<bool> {
        let before = std::mem::take(&mut self.missing);
        let mut removed = false;
        for id in missing {
            let name = self.names.get(&id).cloned().unwrap_or_default();
            let own = self.plan.scope_of(&name);
            if own.map_or(before.contains(&id), |i| self.plan.is_gone(i)) {
                let gone = self.session.store.remove_mailbox(id).await?;
                self.session.tell(gone.changes);
                actions::refused(&self.session, &self.account, gone.refused).await;
                filters::account_changed(&self.session, self.account.id);
                removed = true;
                continue;
            }
            self.missing.insert(id);
            match own {
                Some(_) => self.plan.changed(&name),
                None => self.plan.list_soon(Instant::now(), LIST_CONFIRM),
            }
        }
        Ok(removed)
    }
}
