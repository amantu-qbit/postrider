//! Looking for a server that applies filters where the search for settings does not.
//!
//! For IMAP, `pr-discover` finds it. For JMAP and POP3 it does not look, although the same program often does
//! all of it: Stalwart has JMAP and filters, Dovecot has POP3 and filters. It is the same host at a port of
//! its own, so the password goes to nobody who does not have it already.

use crate::setup::servers;
use pr_net::NetContext;
use pr_types::{AccountConfig, AuthMethod, Incoming, Outgoing, ServerConfig, SignIn, TlsMode};
use std::time::Duration;

/// For ManageSieve (RFC 5804, section 1.8).
const PORT: u16 = 4190;
/// Mostly there is an answer at once, but some firewalls do not say no. The user is waiting.
const PATIENCE: Duration = Duration::from_secs(3);

/// Who signs in for mail, if it is a kind of server that nobody has asked about filters.
fn user(config: &AccountConfig) -> Option<&str> {
    match &config.incoming {
        // It is only good for JMAP.
        _ if config.sign_in == SignIn::ApiToken => None,
        Incoming::Jmap { username, .. } => Some(username),
        Incoming::Pop3 { server, .. } => Some(&server.username),
        _ => None,
    }
}

/// For an account that is being added, or whose servers have changed. Does not sign in.
pub(crate) async fn find_server(
    net: &NetContext,
    email: &str,
    config: &AccountConfig,
) -> Option<ServerConfig> {
    if config.sieve.is_some() {
        return None;
    }
    let server = ServerConfig {
        username: user(config)?.to_owned(),
        host: servers::incoming(config)?.host,
        port: PORT,
        tls: TlsMode::StartTls,
        auth: AuthMethod::Auto,
    };
    visit(net, email, config, server).await
}

/// The settings with the server that was found. The name of the user may have been corrected meanwhile.
pub(crate) fn with_server(mut config: AccountConfig, found: Option<ServerConfig>) -> AccountConfig {
    if let (Some(server), Some(username)) = (found, user(&config).map(str::to_owned)) {
        config.sieve = Some(ServerConfig { username, ..server });
    }
    config
}

/// The server, if there is one, with the encryption that it has.
async fn visit(
    net: &NetContext,
    email: &str,
    config: &AccountConfig,
    server: ServerConfig,
) -> Option<ServerConfig> {
    let only_this = AccountConfig {
        // This has no settings, so nothing else is tried.
        incoming: Incoming::Graph,
        outgoing: Outgoing::SameAsIncoming,
        sieve: Some(server),
        sign_in: config.sign_in.clone(),
    };
    let found = pr_discover::try_settings(net, email, &only_this, None);
    let found = tokio::time::timeout(PATIENCE, found).await;
    found.ok()?.ok()?.sieve
}

#[cfg(test)]
mod tests {
    use super::super::tests::real::{config, network, testbed};
    use super::*;
    use crate::rules::tests::run;
    use pr_testbed::Server;

    #[test]
    fn a_server_is_found_where_there_is_one() {
        let Some(tb) = testbed() else { return };
        run(async {
            let net = network(&tb);
            for server in [Server::Full, Server::Stalwart] {
                let user = tb.user_on(server, "filters-find");
                let config = config(&tb, &user);
                let there = config.sieve.clone().unwrap();
                let found = visit(&net, &user.name, &config, there.clone()).await;
                assert_eq!(found, Some(there.clone()));
                // Something else, and nobody at all.
                for port in [tb.ports(server).imap, 1] {
                    let other = ServerConfig {
                        port,
                        ..there.clone()
                    };
                    let found = visit(&net, &user.name, &config, other).await;
                    assert_ne!(found.map(|f| f.port), Some(port));
                }
            }
        });
    }

    #[test]
    fn a_name_that_was_corrected_is_used_for_filters_as_well() {
        let server = |username: &str| ServerConfig {
            host: "mail.example.org".into(),
            port: PORT,
            tls: TlsMode::StartTls,
            username: username.into(),
            auth: AuthMethod::Auto,
        };
        let config = |incoming| AccountConfig {
            incoming,
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in: SignIn::Password,
        };
        let pop3 = |username| Incoming::Pop3 {
            server: server(username),
            keep_days: None,
        };
        let found = with_server(config(pop3("anna")), Some(server("anna@example.org")));
        assert_eq!(found.sieve, Some(server("anna")));
        assert_eq!(with_server(config(pop3("anna")), None).sieve, None);
        // Where the search for settings looks, the user may have decided against it.
        let imap = Incoming::Imap {
            server: server("anna"),
        };
        assert_eq!(user(&config(imap)), None);
        // This is no password.
        let token = AccountConfig {
            sign_in: SignIn::ApiToken,
            ..config(pop3("anna"))
        };
        assert_eq!(user(&token), None);
    }
}
