//! `accounts.update`
//!
//! Name, colour, place and whether an account is on concern nobody but this device. Everything else is
//! tried first, while the account goes on with what it has. Which stored passwords may be used for that is
//! decided in [`plan`]: only where the server is the one they were entered for.

mod plan;

use super::add::{self, Secrets};
use super::certificates;
use super::oauth::{self, Taken};
use super::servers;
use super::verify::{Trial, verify};
use crate::account::{Entered, Keys, Link};
use crate::arrivals;
use crate::outbox;
use crate::session::{Changing, Session};
use plan::{Choice, Plan, Typed, plan, sign_in_again};
use pr_store::AccountSettings;
use pr_types::api::{Account, AppEvent, SmtpPassword, UpdateAccountReq};
use pr_types::{AccountConfig, AccountId, Error, ErrorKind, Incoming, Result, ServerPart, SignIn};
use std::sync::Arc;

pub(super) async fn update(s: &Arc<Session>, req: UpdateAccountReq) -> Result<Account> {
    let check = s.setup.checks.begin();
    let old = s.store.account(req.account_id).await?;
    let here = AccountSettings {
        // Without a name an account is called by its address.
        name: req.name.map(|n| {
            if n.trim().is_empty() {
                old.email.clone()
            } else {
                n
            }
        }),
        color: req.color.as_deref().map(add::color).transpose()?,
        enabled: req.enabled,
        position: req.position,
        config: None,
        caps: None,
    };
    let me = s.clone();
    let config = req
        .config
        .map(servers::check)
        .transpose()?
        .unwrap_or_else(|| old.config.clone());
    let main = add::typed(req.password, &config.sign_in);
    let (smtp, choice) = match req.smtp_password {
        None => (None, None),
        Some(SmtpPassword::SameAsIncoming) => (None, Some(Choice::Same)),
        Some(SmtpPassword::Own { password }) => match add::typed(Some(password), &config.sign_in) {
            None => {
                return Err(
                    Error::auth("Enter the password for outgoing mail").at(ServerPart::Outgoing)
                );
            }
            typed => (typed, Some(Choice::Own)),
        },
    };
    let is_oauth = matches!(config.sign_in, SignIn::Oauth { .. });
    let typed = Typed {
        main: if is_oauth {
            req.oauth_flow.is_some()
        } else {
            main.is_some()
        },
        smtp: choice,
    };
    if config == old.config && !typed.main && typed.smtp.is_none() {
        return s
            .finish(async move { change_here(&me, old.id, here).await })
            .await;
    }

    let plan = plan(&old, &config, typed)?;
    if plan.is_other_mailbox {
        add::only_once(s, Some(old.id), &old.email, &config).await?;
    }
    let flow = match req.oauth_flow.filter(|_| is_oauth) {
        Some(id) => Some(oauth::take(s, &id, &old.email, &config).await?),
        None => None,
    };
    let secrets = Secrets {
        main: main.filter(|_| !is_oauth),
        smtp: smtp.filter(|_| plan.own_smtp_password),
    };
    let entered = Entered {
        password: secrets.main.clone(),
        smtp_password: secrets.smtp.clone(),
        tokens: flow.as_ref().map(|f| f.tokens.clone()),
    };
    let keys = Keys::new(s, &config, Some(old.id), plan.own_smtp_password, entered);
    let work = async {
        keys.check().await.map_err(|e| match e.kind {
            // The one that is stored was not given for these servers.
            ErrorKind::Permission if flow.is_none() => sign_in_again(),
            _ => e,
        })?;
        if !plan.sides.incoming && !plan.sides.outgoing {
            return Ok(None);
        }
        if let (true, Incoming::Pop3 { .. }, Ok(running)) =
            (plan.sides.incoming, &config.incoming, s.account(old.id))
        {
            // A drop box lets in one at a time.
            running.link.provider.trim().await;
        }
        let (config, keys) = (config.clone(), keys.clone());
        verify(s, &old.email, config, keys, plan.sides, plan.typed)
            .await
            .map(Some)
    };
    let trial = check.run(work).await?;
    check.passed()?;
    // What was typed may have been corrected, and then the change means something else.
    let plan = match &trial {
        Some(trial) if trial.config != config => self::plan(&old, &trial.config, typed)?,
        _ => plan,
    };
    let change = Change {
        old,
        config,
        here,
        plan,
        secrets,
        keys,
        flow,
        trial,
    };
    s.finish(async move { save(&me, change).await }).await
}

/// Nothing has to be asked, so this works offline.
async fn change_here(s: &Arc<Session>, id: AccountId, here: AccountSettings) -> Result<Account> {
    let changing = s.change_accounts().await;
    let old = s.store.account(id).await?;
    let row = s.store.update_account(id, here).await?;
    if row.enabled != old.enabled {
        changing.start(row.clone(), None).await?;
        // Views that cover all accounts have more or less in them now.
        s.send(AppEvent::MailboxesChanged);
    }
    s.send(AppEvent::AccountsChanged);
    Ok(row)
}

/// A change that has been tried.
struct Change {
    old: Account,
    config: AccountConfig,
    here: AccountSettings,
    plan: Plan,
    secrets: Secrets,
    keys: Keys,
    flow: Option<Taken>,
    trial: Option<Trial>,
}

async fn save(s: &Arc<Session>, mut change: Change) -> Result<Account> {
    let changing = s.change_accounts().await;
    let (old, id) = (&change.old, change.old.id);
    let now = s.store.account(id).await?;
    if (&now.config, now.own_smtp_password) != (&old.config, old.own_smtp_password) {
        return Err(Error::conflict(
            "The account was changed elsewhere in the meantime. Look at it and try again",
        ));
    }
    let config = change.trial.as_ref().map_or(&change.config, |t| &t.config);
    if change.plan.is_other_mailbox {
        add::only_once(s, Some(id), &old.email, config).await?;
    }
    changing.stop(id).await;
    let stored = store(s, &change, config).await;
    if stored.is_ok()
        && let Some(flow) = change.flow.take()
    {
        flow.used();
    }
    let link = |row: &Account| {
        change
            .trial
            .as_mut()
            .filter(|_| stored.is_ok())
            .and_then(|t| t.take_link(row))
    };
    let started = start_again(s, &changing, id, link).await;
    s.send(AppEvent::AccountsChanged);
    if change.plan.is_other_mailbox || started.as_ref().is_ok_and(|row| row.enabled != now.enabled)
    {
        s.send(AppEvent::MailboxesChanged);
    }
    stored?;
    started
}

/// With whatever is stored, also if not everything could be.
async fn start_again(
    s: &Arc<Session>,
    changing: &Changing<'_>,
    id: AccountId,
    link: impl FnOnce(&Account) -> Option<Link>,
) -> Result<Account> {
    let row = s.store.account(id).await?;
    certificates::remember_keys(s, &row.config).await;
    // That may have made exceptions superfluous.
    let row = s.store.account(id).await.unwrap_or(row);
    let link = link(&row);
    changing.start(row.clone(), link).await?;
    Ok(row)
}

/// One step after the other, so that after a crash at any point no password is stored together with a server
/// it was not entered for. It has to be entered again then.
async fn store(s: &Arc<Session>, change: &Change, config: &AccountConfig) -> Result<()> {
    let id = change.old.id;
    if change.plan.is_other_mailbox {
        arrivals::forget_server(s, id).await?;
        // Before the new address, or the next start would take the mail there for changes of the mail here.
        s.tell(s.store.reset_account(id).await?);
    }
    if change.plan.is_other_mailbox || change.old.config.outgoing != config.outgoing {
        outbox::forget_server(s, id).await?;
    }
    if change.plan.main_is_replaced {
        // Nobody renews the old ones from here on, or they would overwrite the new.
        s.setup.tokens.retire(id).await;
    }
    for secret in &change.plan.obsolete {
        s.store.delete_secret(Some(id), secret).await?;
    }
    let settings = AccountSettings {
        config: Some(config.clone()),
        caps: change.trial.as_ref().and_then(|t| t.caps.clone()),
        ..change.here.clone()
    };
    s.store.update_account(id, settings).await?;
    add::store_secrets(s, id, &change.secrets).await?;
    change.keys.adopt(s, id).await
}
