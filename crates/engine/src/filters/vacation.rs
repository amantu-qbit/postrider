//! Automatic replies for accounts whose mail server has none. They only make sense if they are sent while
//! nobody is at the computer, and the server for filters can do that.

use super::keeper::{PATIENCE, load};
use super::server::FilterServer;
use crate::account::Account;
use crate::session::Session;
use pr_types::{AccountId, Error, ErrorKind, Incoming, Result, Vacation};
use std::sync::Arc;

/// Name of the note with the addresses that the reply on the server is for. Only if there is one, as far as
/// this computer knows.
const TOLD: &str = "filters.reply";

/// The reply that is set now. One that was set with another program is shown as well.
pub(crate) async fn reply(server: &dyn FilterServer) -> Result<Vacation> {
    Ok(server.vacation().await?.vacation)
}

/// The reply that Postrider has set there, if it is on.
pub(crate) async fn own_reply(account: &Account) -> Option<Vacation> {
    let found = account.link.filters.as_ref()?.vacation().await;
    match found {
        Ok(found) => (found.set_with.is_none() && found.vacation.enabled).then_some(found.vacation),
        Err(e) => {
            if e.kind != ErrorKind::Unsupported {
                tracing::info!(kind = ?e.kind, "there may be another automatic reply");
            }
            None
        }
    }
}

/// The mail server is about to get a reply of its own, or to lose it. Returns the one that has ended here.
pub(crate) async fn end_reply(s: &Session, account: &Account) -> Result<Option<Vacation>> {
    let (Some(server), Some(found)) = (&account.link.filters, own_reply(account).await) else {
        return Ok(None);
    };
    let off = Vacation {
        enabled: false,
        ..found.clone()
    };
    set_reply(s, account.id, server.as_ref(), &off).await?;
    Ok(Some(found))
}

pub(crate) async fn set_reply(
    s: &Session,
    account: AccountId,
    server: &dyn FilterServer,
    vacation: &Vacation,
) -> Result<()> {
    let desk = s.filters.desk(account);
    let _alone = desk.reply.lock().await;
    tell(s, account, server, vacation).await
}

/// With the lock in hand, or the addresses can be older than those that somebody else has just sent.
async fn tell(
    s: &Session,
    account: AccountId,
    server: &dyn FilterServer,
    vacation: &Vacation,
) -> Result<()> {
    let own = addresses(s, account).await?;
    server.set_vacation(vacation, &own).await?;
    let told = vacation.enabled.then(|| own.join("\n"));
    if s.store
        .set_note(Some(account), TOLD, told.as_deref())
        .await
        .is_err()
    {
        // The reply is there all the same.
        tracing::warn!("nobody will know which addresses an automatic reply is for");
    }
    Ok(())
}

/// All that the user has in this account. The server only answers mail that names one of them, so that nobody
/// who writes to a list gets a reply.
async fn addresses(s: &Session, account: AccountId) -> Result<Vec<String>> {
    let account = s.store.account(account).await?;
    let mut out: Vec<String> = Vec::new();
    for email in account
        .identities
        .iter()
        .map(|i| &i.email)
        .chain([&account.email])
    {
        if !out.iter().any(|known| known.eq_ignore_ascii_case(email)) {
            out.push(email.clone());
        }
    }
    Ok(out)
}

/// The mail server has got an automatic reply, or has lost it. Some of them use a script for that, in the place of
/// ours. Whoever sets a reply goes away right after that, and so does the computer: returns when our filters are
/// applied again, or when their server does not answer in time.
pub(crate) async fn reply_was_set(s: &Session, account: AccountId) {
    if !s.account(account).is_ok_and(|a| a.link.filters.is_some()) {
        return;
    }
    let desk = s.filters.desk(account);
    let is_used = async {
        let row = s.store.account(account).await?;
        Ok::<_, Error>(load(s, &row).await?.is_some_and(|note| note.seen.applied))
    };
    match is_used.await {
        Ok(true) => desk.look(PATIENCE).await,
        _ => {
            desk.wish();
        }
    }
}

/// The addresses of an account have changed. A reply that is on is for the new ones.
pub(crate) fn addresses_changed(s: &Arc<Session>, account: AccountId) {
    let Ok(Some(server)) = s.account(account).map(|a| a.link.filters.clone()) else {
        return;
    };
    let me = s.clone();
    s.tasks.spawn(async move {
        let update = async {
            if me.store.note(Some(account), TOLD).await?.is_none() {
                // Another computer may have set one.
                me.store.set_note(Some(account), TOLD, Some("")).await?;
            }
            catch_up(&me, account, server.as_ref()).await
        };
        if update.await.is_err() {
            // The task for the filters knows when to try again.
            me.filters.desk(account).wish();
        }
    });
}

/// Whether a reply may be for other addresses than the user has now.
pub(super) async fn is_behind(s: &Session, account: AccountId) -> Result<bool> {
    let told = s.store.note(Some(account), TOLD).await?;
    let own = addresses(s, account).await?.join("\n");
    Ok(told.is_some_and(|told| told != own))
}

/// Tell the server, if it is.
pub(super) async fn catch_up(
    s: &Session,
    account: AccountId,
    server: &dyn FilterServer,
) -> Result<()> {
    let desk = s.filters.desk(account);
    let _alone = desk.reply.lock().await;
    if !is_behind(s, account).await? {
        return Ok(());
    }
    let now = match server.vacation().await {
        Err(e) if e.kind == ErrorKind::Unsupported => None,
        now => Some(now?).filter(|now| now.set_with.is_none() && now.vacation.enabled),
    };
    let done = match now {
        Some(now) => tell(s, account, server, &now.vacation).await,
        // There is none, or another program looks after it.
        None => s.store.set_note(Some(account), TOLD, None).await,
    };
    if let Err(e) = &done {
        tracing::info!(kind = ?e.kind, "the automatic reply does not know the new addresses yet");
    }
    done
}

/// Whether the server for filters can send automatic replies, as far as that is known.
pub(crate) async fn can_reply(s: &Session, account: &Account) -> bool {
    if account.link.filters.is_none() {
        return false;
    }
    let Ok(row) = s.store.account(account.id).await else {
        return false;
    };
    if matches!(row.config.incoming, Incoming::Pop3 { .. }) {
        // Nobody looks there before the user does.
        return true;
    }
    matches!(load(s, &row).await, Ok(Some(note)) if note.caps.has("vacation"))
}
