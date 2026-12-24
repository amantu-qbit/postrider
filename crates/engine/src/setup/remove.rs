//! `accounts.remove`

use super::{certificates, oauth};
use crate::account::GRANT;
use crate::session::Session;
use pr_discover::Grant;
use pr_types::api::{AppEvent, Settings};
use pr_types::{AccountId, Error, ErrorKind, Result, SignIn, api};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::sleep;

/// How often to look whether the account is gone.
const LOOK: Duration = Duration::from_millis(20);

/// Answers as soon as the account is gone. Deleting its mail can take much longer. That goes on by itself,
/// and if the program ends meanwhile, it continues after the next start.
pub(super) async fn remove(s: &Arc<Session>, id: AccountId) -> Result<()> {
    let (tell, told) = oneshot::channel();
    let me = s.clone();
    s.tasks.finish(async move { work(&me, id, tell).await });
    told.await
        .unwrap_or_else(|_| Err(Error::internal("The account could not be removed")))
}

async fn work(s: &Arc<Session>, id: AccountId, tell: oneshot::Sender<Result<()>>) {
    let _deleting = s.setup.deleting.read().await;
    let changing = s.change_accounts().await;
    let row = match s.store.account(id).await {
        Ok(row) => row,
        Err(e) => return drop(tell.send(Err(e))),
    };
    changing.remove(id).await;
    s.setup.tokens.retire(id).await;
    s.setup.calendar_tokens.retire(id).await;
    let grant = grant(s, &row).await;

    let mut deleting = pin!(s.store.remove_account(id));
    let deleted = loop {
        tokio::select! {
            result = &mut deleting => break Some(result),
            () = sleep(s.pace(LOOK)) => if is_gone(s, id).await { break None },
        }
    };
    if let Some(Err(e)) = &deleted
        && !is_gone(s, id).await
    {
        let e = e.clone();
        if let Err(error) = changing.start(row, None).await {
            tracing::error!(%error, "an account could not be started again");
        }
        return drop(tell.send(Err(e)));
    }

    match no_longer_default(s, id).await {
        Ok(true) => s.send(AppEvent::SettingsChanged),
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "the settings still name an account that is gone"),
    }
    s.send(AppEvent::AccountsChanged);
    s.send(AppEvent::MailboxesChanged);
    // Its calendars are gone with it.
    s.send(AppEvent::CalendarsChanged);
    s.send(AppEvent::EventsChanged);
    if let Some(grant) = grant {
        s.tasks.spawn(oauth::revoke(s.clone(), grant));
    }
    let _ = tell.send(Ok(()));
    drop(changing);

    let deleted = match deleted {
        Some(result) => result,
        None => deleting.await,
    };
    // Exceptions that no other account needs are gone as well.
    let _changing = s.change_accounts().await;
    if let Err(error) = deleted.and(certificates::apply(s).await) {
        tracing::warn!(%error, "an account is removed, but not all of its data yet");
    }
}

async fn is_gone(s: &Session, id: AccountId) -> bool {
    s.store
        .account(id)
        .await
        .is_err_and(|e| e.kind == ErrorKind::NotFound)
}

async fn grant(s: &Session, row: &api::Account) -> Option<Grant> {
    if !matches!(row.config.sign_in, SignIn::Oauth { .. }) {
        return None;
    }
    let secret = s.store.secret(Some(row.id), GRANT).await.ok().flatten()?;
    Grant::from_secret(&secret).ok()
}

/// Whether it was the account that writes new messages.
async fn no_longer_default(s: &Session, id: AccountId) -> Result<bool> {
    let _turn = s.about.settings.lock().await;
    let settings = s.settings();
    if settings.default_account != Some(id) {
        return Ok(false);
    }
    let new = Settings {
        default_account: None,
        ..(*settings).clone()
    };
    s.store.set_settings(new.clone()).await?;
    s.set_settings(new);
    Ok(true)
}
