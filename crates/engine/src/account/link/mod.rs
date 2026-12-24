//! From an account's settings to something that can talk to its servers.
//!
//! [`Servers`] picks the crate for the protocol. What that gives is wrapped once, in `side`, where
//! everything happens that is the same for all protocols. `keys` has the passwords and tokens.
//!
//! A link never changes. New settings, a new password or another proxy make a new one, and the old one
//! is closed for good.

mod keys;
mod refusal;
mod side;

pub(crate) use keys::{
    CALENDAR_GRANT, Entered, GRANT, Keys, PASSWORD, Register, Tokens, for_calendars,
};

use crate::filters::{self, FilterServer};
use crate::session::Session;
use crate::setup::servers;
use async_trait::async_trait;
use pr_ews::EwsProvider;
use pr_graph::GraphProvider;
use pr_imap::ImapProvider;
use pr_jmap::JmapProvider;
use pr_net::NetContext;
use pr_pop3::Pop3Provider;
use pr_sieve::SieveClient;
use pr_smtp::SmtpSubmitter;
use pr_types::{
    AccountConfig, Error, Incoming, MailProvider, MailSubmitter, Outgoing, Result, ServerPart, api,
};
use refusal::Refusal;
use side::{About, Side};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The connections of an account. They are made when they are needed and come back by themselves.
#[derive(Clone)]
pub(crate) struct Link {
    pub provider: Arc<dyn MailProvider>,
    pub submitter: Arc<dyn MailSubmitter>,
    /// `None` if nobody knows a server that applies filters.
    pub filters: Option<Arc<dyn FilterServer>>,
}

impl Link {
    /// For an account that cannot connect: everything it is asked for fails with this error.
    pub fn refusing(why: Error) -> Self {
        let refusal = Arc::new(Refusal(why));
        Self {
            provider: refusal.clone(),
            submitter: refusal.clone(),
            filters: Some(refusal),
        }
    }
}

/// Makes links. Replaced in tests.
#[async_trait]
pub(crate) trait Connect: Send + Sync {
    /// For an account as it is stored. Does not talk to a server. Fails if the settings make no sense; a
    /// password that is missing shows when somebody needs it.
    fn link(&self, session: &Arc<Session>, account: &api::Account) -> Result<Link>;

    /// The same for settings and passwords that are not stored yet.
    fn trial(&self, session: &Arc<Session>, config: &AccountConfig, keys: &Keys) -> Result<Link> {
        let _ = (session, config, keys);
        Err(Error::unsupported("No other accounts can be set up here"))
    }

    /// Before that: signs in with what has just been typed. If this does not work, but something similar at
    /// the same servers does, that is the answer.
    async fn correct(
        &self,
        net: &NetContext,
        email: &str,
        config: &AccountConfig,
        typed: pr_discover::Keys<'_>,
    ) -> Result<AccountConfig> {
        let _ = (net, email, typed);
        Ok(config.clone())
    }
}

/// Real servers.
pub(crate) struct Servers;

#[async_trait]
impl Connect for Servers {
    fn link(&self, session: &Arc<Session>, account: &api::Account) -> Result<Link> {
        self.trial(session, &account.config, &Keys::stored(session, account))
    }

    fn trial(&self, session: &Arc<Session>, config: &AccountConfig, keys: &Keys) -> Result<Link> {
        // What is stored was checked when it was entered, but perhaps by another version.
        let config = servers::check(config.clone())?;
        let (incoming, outgoing) = (servers::incoming(&config), servers::outgoing(&config));
        let filtering = servers::filters(&config);
        let net = session.net();
        let (provider, itself): (Arc<dyn MailProvider>, Option<Arc<dyn MailSubmitter>>) =
            match config.incoming {
                Incoming::Imap { server } => (
                    Arc::new(ImapProvider::new(net.clone(), server, keys.incoming())),
                    None,
                ),
                Incoming::Pop3 { server, .. } => (
                    Arc::new(Pop3Provider::new(net.clone(), server, keys.incoming())),
                    None,
                ),
                Incoming::Jmap {
                    session_url,
                    username,
                } => {
                    let both = Arc::new(JmapProvider::new(
                        net.clone(),
                        session_url,
                        username,
                        keys.incoming(),
                    ));
                    (both.clone(), Some(both))
                }
                Incoming::Graph => {
                    let both = Arc::new(GraphProvider::new(net.clone(), keys.incoming()));
                    (both.clone(), Some(both))
                }
                Incoming::Ews { url, username } => {
                    let both = Arc::new(EwsProvider::new(
                        net.clone(),
                        url,
                        username,
                        keys.incoming(),
                    ));
                    (both.clone(), Some(both))
                }
            };
        let submitter: Arc<dyn MailSubmitter> = match (config.outgoing, itself) {
            (Outgoing::Smtp { server }, _) => {
                Arc::new(SmtpSubmitter::new(net.clone(), server, keys.outgoing()))
            }
            (Outgoing::SameAsIncoming, Some(itself)) => itself,
            (Outgoing::SameAsIncoming, None) => {
                return Err(Error::invalid("The server for sending mail is missing")
                    .at(ServerPart::Outgoing));
            }
        };
        let filters = config.sieve.map(|server| -> Arc<dyn FilterServer> {
            Arc::new(SieveClient::new(net.clone(), server, keys.incoming()))
        });
        let about = Arc::new(About {
            session: Arc::downgrade(session),
            net,
            keys: keys.clone(),
            closed: CancellationToken::new(),
        });
        Ok(Link {
            provider: Side::new(provider, &about, ServerPart::Incoming, incoming),
            submitter: Side::new(submitter, &about, ServerPart::Outgoing, outgoing),
            filters: filters.map(|f| -> Arc<dyn FilterServer> {
                Side::new(f, &about, ServerPart::Filters, filtering)
            }),
        })
    }

    async fn correct(
        &self,
        net: &NetContext,
        email: &str,
        config: &AccountConfig,
        typed: pr_discover::Keys<'_>,
    ) -> Result<AccountConfig> {
        // The search for settings does not look for a server for filters everywhere.
        let filters = async { Ok::<_, Error>(filters::find_server(net, email, config).await) };
        let corrected = pr_discover::try_settings(net, email, config, Some(typed));
        let (corrected, filters) = tokio::try_join!(corrected, filters)?;
        Ok(filters::with_server(corrected, filters))
    }
}

/// The server mail comes from, if the settings name one.
pub(super) fn incoming_host(config: &AccountConfig) -> Option<&str> {
    match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => Some(&server.host),
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => {
            let host = url.split_once("://")?.1.split(['/', ':', '?']).next()?;
            Some(host.rsplit('@').next().unwrap_or(host))
        }
        Incoming::Graph => Some("graph.microsoft.com"),
    }
}
