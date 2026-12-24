//! What belongs to an account that works: its place among the others, its identities, how full it is, and
//! its automatic reply. Setting accounts up is the business of [`setup`](crate::setup).

mod identities;
mod quota;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod vacation;

pub(crate) use identities::{delete_identity, save_identity};
pub(crate) use quota::quota;
pub(crate) use vacation::{set_vacation, vacation};

use crate::session::Session;
use pr_types::Result;
use pr_types::api::{AppEvent, ReorderAccountsReq, SyncNowReq};
use std::sync::Arc;
use tokio::sync::Mutex;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// Held by whoever changes the settings, see [`settings::set`](crate::settings::set).
    pub settings: Arc<Mutex<()>>,
    quotas: quota::Quotas,
}

/// `accounts.reorder`. Ids that nobody knows are ignored. Accounts that are not mentioned follow behind the
/// others, as they were: one can have been added while the user was moving the rest.
pub(crate) async fn reorder(s: &Arc<Session>, req: ReorderAccountsReq) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        if me.store.reorder_accounts(req.account_ids).await? {
            me.send(AppEvent::AccountsChanged);
        }
        Ok(())
    })
    .await
}

/// `accounts.sync_now`. One that is switched off stays as it is.
pub(crate) async fn sync_now(s: &Arc<Session>, req: SyncNowReq) -> Result<()> {
    match req.account_id {
        Some(id) => s.account(id)?.sync_now(),
        None => s.accounts().iter().for_each(|a| a.sync_now()),
    }
    Ok(())
}
