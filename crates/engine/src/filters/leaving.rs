//! Folders that are about to be deleted, or to get another name.
//!
//! The server would go on filing mail into them. In a folder that is being deleted, that mail would be gone
//! with it. And many servers make a new folder if there is none with the name that a script uses, so an old name
//! would come back. Therefore the script lets go of a folder before anything happens to it. Mail that would go
//! there comes to the inbox, and is filed from here.

use super::keeper::{PATIENCE, open};
use crate::compute::compute;
use crate::session::Session;
use pr_types::{AccountId, MailboxId, Result};
use std::sync::{Arc, PoisonError};

/// Mailboxes that are getting other names. The script gets those when this is dropped, or keeps the old ones if
/// nothing has come of it.
pub(crate) struct Moving {
    s: Arc<Session>,
    account: AccountId,
    ids: Vec<MailboxId>,
}

impl Moving {
    fn new(s: &Arc<Session>, account: AccountId, ids: Vec<MailboxId>) -> Self {
        let all = &s.filters.moving;
        all.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(&ids);
        Self {
            s: s.clone(),
            account,
            ids,
        }
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        let all = &self.s.filters.moving;
        let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
        for id in &self.ids {
            // Somebody else may be at the same one.
            if let Some(n) = all.iter().position(|one| one == id) {
                all.swap_remove(n);
            }
        }
        drop(all);
        super::account_changed(&self.s, self.account);
    }
}

/// These mailboxes are about to get other names. Returns when the server files nothing into them any more, or
/// when it does not answer in time.
pub(crate) async fn moves(s: &Arc<Session>, account: AccountId, ids: Vec<MailboxId>) -> Moving {
    let moving = Moving::new(s, account, ids);
    let_go(s, account).await;
    moving
}

/// The same for mailboxes that are about to be deleted, which [`mailboxes`](crate::mailboxes::doomed) knows.
pub(crate) async fn let_go(s: &Arc<Session>, account: AccountId) {
    let desk = s.filters.desk(account);
    // Perhaps a script that names them is on its way.
    let is_writing = desk.is_at_work();
    desk.changed();
    let is_concerned = async {
        let account = s.account(account)?;
        // Without a connection nothing can happen to a mailbox either.
        if account.link.filters.is_none() || !account.is_online() {
            return Ok(false);
        }
        let Some(mut office) = open(s, account.id).await? else {
            return Ok(false);
        };
        Ok(is_writing || compute(move || office.has_news()).await?)
    };
    let is_concerned: Result<bool> = is_concerned.await;
    if is_concerned.unwrap_or(false) {
        desk.look(PATIENCE).await;
    }
}
