//! Starting, stopping and replacing accounts.

use super::{Session, network};
use crate::account::{Account, Link};
use crate::setup;
use pr_types::api::{self, AppEvent};
use pr_types::{AccountId, Error, Result};
use std::sync::{Arc, PoisonError};
use tokio::sync::MutexGuard;

/// The right to change accounts: which there are, what they connect with, and what the store says about
/// both. Only one at a time has it, so what somebody has read in the store stays true until they are done.
///
/// Whoever has it works in [`Session::finish`]: an account that has stopped has to start again.
pub(crate) struct Changing<'a> {
    session: &'a Arc<Session>,
    _turn: MutexGuard<'a, ()>,
}

impl<'a> Changing<'a> {
    pub(super) fn new(session: &'a Arc<Session>, turn: MutexGuard<'a, ()>) -> Self {
        Self {
            session,
            _turn: turn,
        }
    }

    /// Begin to work for an account. `row` is what the store has. `link` is one that has been tried with the
    /// same settings, if there is one.
    ///
    /// An account that was there before is replaced: until then others can use it, though its connection is
    /// closed.
    pub async fn start(&self, row: api::Account, link: Option<Link>) -> Result<()> {
        let s = self.session;
        let old = s.account(row.id).ok();
        if let Some(old) = &old {
            old.stop().await;
        }
        let link = match link {
            _ if !row.enabled => Err(Error::network("This account is switched off")),
            Some(link) => Ok(link),
            None => s.connect.link(s, &row),
        };
        // An account that cannot be started says so in its status, and the user can repair it.
        let link = link.unwrap_or_else(Link::refusing);
        let new = Account::new(s, &row, link).await?;
        let is_there = match s
            .accounts
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(all) => {
                all.insert(row.id, new.clone());
                true
            }
            None => false,
        };
        if !is_there {
            new.stop().await;
            return Err(Error::locked("Postrider is locked"));
        }
        if old.is_some() {
            // It says something else than the old one did last.
            s.send(AppEvent::Sync {
                status: new.status(),
            });
        }
        if row.enabled {
            new.start(s);
        }
        Ok(())
    }

    pub(super) async fn start_all(&self) -> Result<()> {
        for row in self.session.store.accounts().await? {
            let id = row.id.0;
            if let Err(error) = self.start(row, None).await {
                tracing::error!(account = id, %error, "an account could not be started");
            }
        }
        Ok(())
    }

    /// End its connections and everything it does. It stays known until it is started again or removed.
    pub async fn stop(&self, id: AccountId) {
        if let Ok(account) = self.session.account(id) {
            account.stop().await;
        }
    }

    /// Stop it for good.
    pub async fn remove(&self, id: AccountId) {
        let old = match self
            .session
            .accounts
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(all) => all.remove(&id),
            None => None,
        };
        if let Some(old) = old {
            old.stop().await;
        }
    }

    /// See [`Session::reconnect`].
    pub async fn reconnect(&self) -> Result<()> {
        let s = self.session;
        let exceptions = setup::certificates::exceptions(s)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "certificate exceptions could not be read");
                Vec::new()
            });
        let (net, problem) = network::open(&s.options, &s.settings(), exceptions)?;
        // First of all, so that nobody begins something new on the old way.
        s.net.send_replace(net);
        for flow in s.setup.end_sign_ins() {
            let error =
                Error::cancelled("The connection to the internet was changed. Sign in again");
            s.send(AppEvent::Oauth {
                flow,
                error: Some(error.into()),
            });
        }
        let stopping: Vec<_> = s
            .accounts()
            .into_iter()
            .map(|a| tokio::spawn(async move { a.stop().await }))
            .collect();
        for account in stopping {
            let _ = account.await;
        }
        s.setup.tokens.retire_all().await;
        s.setup.calendar_tokens.retire_all().await;
        self.start_all().await?;
        problem.map_or(Ok(()), Err)
    }
}
