//! What a change means: what has to be tried, and which stored passwords may be used for that.

use crate::account::{GRANT, PASSWORD};
use crate::setup::add;
use crate::setup::servers::{self, Door};
use crate::setup::verify::{self, Sides};
use pr_store::SMTP_PASSWORD;
use pr_types::api::Account;
use pr_types::{AccountConfig, Error, Incoming, Outgoing, Result, ServerPart, SignIn};

/// What the user has entered.
#[derive(Debug, Clone, Copy)]
pub(super) struct Typed {
    /// The password for incoming mail, or a new sign-in through the browser.
    pub main: bool,
    pub smtp: Option<Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Same,
    Own,
}

/// What a change means.
#[derive(Debug)]
pub(super) struct Plan {
    /// Outgoing mail has a password of its own.
    pub own_smtp_password: bool,
    /// What has to be tried.
    pub sides: Sides,
    /// What may be corrected: only what the user has just entered a password for. Tokens may go to every port
    /// of the servers they are for.
    pub typed: verify::Typed,
    /// The mail that is stored here comes from somewhere else than the mail that will be there.
    pub is_other_mailbox: bool,
    pub main_is_replaced: bool,
    /// Secrets that go before the new settings come.
    pub obsolete: Vec<&'static str>,
}

pub(super) fn sign_in_again() -> Error {
    Error::auth("Sign in again in the browser, because the servers have changed")
        .at(ServerPart::Incoming)
}

/// Fails with `Auth` if a password is needed that has not been entered.
pub(super) fn plan(old: &Account, new: &AccountConfig, typed: Typed) -> Result<Plan> {
    let is_oauth = |c: &AccountConfig| matches!(c.sign_in, SignIn::Oauth { .. });
    let is_token = |c: &AccountConfig| c.sign_in == SignIn::ApiToken;
    // Where tokens may go is decided by the grant itself, see `Grant::check_hosts`.
    let same_kind = match (is_oauth(&old.config), is_oauth(new)) {
        (false, false) => is_token(&old.config) == is_token(new),
        _ => old.config.sign_in == new.sign_in,
    };
    let same_door = |part| Door::at(&old.config, part) == Door::at(new, part);
    let main_may_go_to = |part| typed.main || same_kind && (is_oauth(new) || same_door(part));
    let missing = |part| {
        if is_oauth(new) {
            sign_in_again()
        } else {
            Error::auth("Enter the password again. A stored one is never sent to a server it was not entered for").at(part)
        }
    };

    if !main_may_go_to(ServerPart::Incoming) {
        return Err(missing(ServerPart::Incoming));
    }
    let signs_in_to_send = add::signs_in_to_send(new);
    let own = signs_in_to_send
        && typed
            .smtp
            .map_or(old.own_smtp_password, |c| c == Choice::Own);
    let own_is_typed = typed.smtp == Some(Choice::Own);
    if signs_in_to_send {
        let may_go = match own {
            true => own_is_typed || same_door(ServerPart::Outgoing),
            // A server that had a password of its own has never been given the other one.
            false => {
                typed.main
                    || is_oauth(new) && same_kind
                    || !old.own_smtp_password && main_may_go_to(ServerPart::Outgoing)
            }
        };
        if !may_go {
            return Err(
                Error::auth("Enter the password for outgoing mail again").at(ServerPart::Outgoing)
            );
        }
    }
    if new.sieve.is_some() && !main_may_go_to(ServerPart::Filters) {
        return Err(missing(ServerPart::Filters));
    }

    let main_is_new = typed.main || old.config.sign_in != new.sign_in;
    let main_is_free = typed.main || is_oauth(new);
    let incoming = main_is_new || connection(&old.config.incoming) != connection(&new.incoming);
    let other_way_out =
        old.config.outgoing != new.outgoing || own != old.own_smtp_password || own_is_typed;
    let outgoing = other_way_out
        || match new.outgoing {
            Outgoing::SameAsIncoming => incoming,
            Outgoing::Smtp { .. } => signs_in_to_send && !own && main_is_new,
        };
    let moves = old.config != *new;
    let mut obsolete = Vec::new();
    if typed.main && moves || !same_kind {
        obsolete.push(if is_oauth(&old.config) {
            GRANT
        } else {
            PASSWORD
        });
    }
    if old.own_smtp_password && (!own || own_is_typed && moves) {
        obsolete.push(SMTP_PASSWORD);
    }
    Ok(Plan {
        own_smtp_password: own,
        sides: Sides { incoming, outgoing },
        typed: verify::Typed {
            incoming: incoming && main_is_free,
            outgoing: outgoing && signs_in_to_send && if own { own_is_typed } else { main_is_free },
            // It is no reason to refuse a new password if the server for filters is away at the moment.
            filters: incoming && main_is_free && old.config.sieve != new.sieve,
        },
        is_other_mailbox: !servers::stays_the_mailbox(&old.email, &old.config, new),
        main_is_replaced: typed.main || !same_kind,
        obsolete,
    })
}

/// What matters for a connection: not how long mail stays on the server.
fn connection(incoming: &Incoming) -> Incoming {
    match incoming {
        Incoming::Pop3 { server, .. } => Incoming::Pop3 {
            server: server.clone(),
            keep_days: None,
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{
        AccountId, AuthMethod, ErrorKind, OAuthProvider, ProviderCaps, ServerConfig, TlsMode,
    };

    const NOTHING: Typed = Typed {
        main: false,
        smtp: None,
    };
    const PASSWORD_TYPED: Typed = Typed {
        main: true,
        smtp: None,
    };

    fn server(host: &str, username: &str) -> ServerConfig {
        let auth = AuthMethod::Auto;
        ServerConfig {
            host: host.into(),
            port: 1,
            tls: TlsMode::Implicit,
            username: username.into(),
            auth,
        }
    }
    fn config(sign_in: SignIn) -> AccountConfig {
        AccountConfig {
            incoming: Incoming::Imap {
                server: server("imap", "anna"),
            },
            outgoing: Outgoing::Smtp {
                server: server("smtp", "anna"),
            },
            sieve: None,
            sign_in,
        }
    }
    fn account(config: AccountConfig, own_smtp_password: bool) -> Account {
        Account {
            id: AccountId(1),
            email: "anna@example.org".into(),
            name: String::new(),
            color: String::new(),
            config,
            own_smtp_password,
            caps: ProviderCaps::default(),
            enabled: true,
            position: 0,
            identities: Vec::new(),
            only_here: 0,
            certificate_exceptions: Vec::new(),
        }
    }
    fn google() -> SignIn {
        SignIn::Oauth {
            provider: OAuthProvider::Google,
        }
    }
    /// What has to be tried, and which secrets go before the new settings come.
    fn outcome(
        old: &Account,
        new: &AccountConfig,
        typed: Typed,
    ) -> std::result::Result<(bool, bool, Vec<&'static str>), Option<ServerPart>> {
        plan(old, new, typed)
            .map(|p| (p.sides.incoming, p.sides.outgoing, p.obsolete))
            .map_err(|e| {
                assert_eq!(e.kind, ErrorKind::Auth);
                e.server
            })
    }

    #[test]
    fn only_what_changes_is_tried() {
        let old = account(config(SignIn::Password), false);
        assert_eq!(
            outcome(&old, &old.config, PASSWORD_TYPED),
            Ok((true, true, vec![]))
        );
        // How long mail stays there says nothing about a connection.
        let drop_box = |keep_days, server| AccountConfig {
            incoming: Incoming::Pop3 { server, keep_days },
            ..old.config.clone()
        };
        let pop = account(drop_box(None, server("imap", "anna")), false);
        assert_eq!(
            outcome(&pop, &drop_box(Some(3), server("imap", "anna")), NOTHING),
            Ok((false, false, vec![]))
        );
        // Another way to sign in at the same server needs no other password.
        let mut plain = old.config.clone();
        plain.incoming = Incoming::Imap {
            server: ServerConfig {
                auth: AuthMethod::Plain,
                ..server("imap", "anna")
            },
        };
        assert_eq!(outcome(&old, &plain, NOTHING), Ok((true, false, vec![])));
        // Outgoing mail alone.
        let mut open = old.config.clone();
        open.outgoing = Outgoing::Smtp {
            server: server("relay", ""),
        };
        assert_eq!(outcome(&old, &open, NOTHING), Ok((false, true, vec![])));
        assert_eq!(
            outcome(&account(config(SignIn::Password), true), &open, NOTHING),
            Ok((false, true, vec![SMTP_PASSWORD]))
        );
        let mut filters = old.config.clone();
        filters.sieve = Some(server("imap", "anna"));
        assert_eq!(
            outcome(&old, &filters, NOTHING),
            Err(Some(ServerPart::Filters))
        );
        assert_eq!(
            outcome(&account(filters.clone(), false), &filters, NOTHING),
            Ok((false, false, vec![]))
        );
    }

    #[test]
    fn only_what_came_with_a_password_may_be_corrected() {
        let corrected = |old: &Account, new: &AccountConfig, typed| {
            let t = plan(old, new, typed).unwrap().typed;
            (t.incoming, t.outgoing, t.filters)
        };
        let old = account(config(SignIn::Password), false);
        let own = account(config(SignIn::Password), true);
        assert_eq!(
            corrected(&old, &old.config, PASSWORD_TYPED),
            (true, true, false)
        );
        assert_eq!(
            corrected(&own, &own.config, PASSWORD_TYPED),
            (true, false, false)
        );
        let special = Typed {
            main: false,
            smtp: Some(Choice::Own),
        };
        assert_eq!(corrected(&old, &old.config, special), (false, true, false));
        // The stored password goes where it was entered for, in another way.
        let app = config(SignIn::AppPassword);
        assert_eq!(corrected(&old, &app, NOTHING), (false, false, false));
        // Nobody signs in to send.
        let mut open = old.config.clone();
        open.outgoing = Outgoing::Smtp {
            server: server("relay", ""),
        };
        assert_eq!(corrected(&old, &open, PASSWORD_TYPED), (true, false, false));
        let mut filters = old.config.clone();
        filters.sieve = Some(server("imap", "anna"));
        assert_eq!(
            corrected(&old, &filters, PASSWORD_TYPED),
            (true, true, true)
        );
        // Tokens may go to every port of the servers they are for.
        let mut moved = config(google());
        moved.incoming = Incoming::Imap {
            server: ServerConfig {
                port: 143,
                ..server("imap", "anna")
            },
        };
        let with_browser = account(config(google()), false);
        assert_eq!(
            corrected(&with_browser, &moved, NOTHING),
            (true, false, false)
        );
    }

    #[test]
    fn a_password_of_its_own_stays_until_it_is_taken_back() {
        let own = account(config(SignIn::Password), true);
        let typed = |main, smtp| Typed {
            main,
            smtp: Some(smtp),
        };
        // The main one is new, and the server for sending has nothing to do with it.
        assert_eq!(
            outcome(&own, &own.config, PASSWORD_TYPED),
            Ok((true, false, vec![]))
        );
        assert_eq!(
            outcome(&own, &own.config, typed(false, Choice::Same)),
            Err(Some(ServerPart::Outgoing))
        );
        assert_eq!(
            outcome(&own, &own.config, typed(true, Choice::Same)),
            Ok((true, true, vec![SMTP_PASSWORD]))
        );
        assert_eq!(
            outcome(&own, &own.config, typed(false, Choice::Own)),
            Ok((false, true, vec![]))
        );
        let mut moved = own.config.clone();
        moved.outgoing = Outgoing::Smtp {
            server: server("elsewhere", "anna"),
        };
        assert_eq!(
            outcome(&own, &moved, PASSWORD_TYPED),
            Err(Some(ServerPart::Outgoing))
        );
        assert_eq!(
            outcome(&own, &moved, typed(false, Choice::Own)),
            Ok((false, true, vec![SMTP_PASSWORD]))
        );
    }

    #[test]
    fn another_way_to_sign_in_needs_its_own_secret_and_the_old_one_goes() {
        let with_password = account(config(SignIn::Password), false);
        let with_browser = account(config(google()), false);
        assert_eq!(
            outcome(&with_password, &config(google()), NOTHING),
            Err(Some(ServerPart::Incoming))
        );
        assert_eq!(
            outcome(&with_password, &config(google()), PASSWORD_TYPED),
            Ok((true, true, vec![PASSWORD]))
        );
        assert_eq!(
            outcome(&with_browser, &config(SignIn::Password), NOTHING),
            Err(Some(ServerPart::Incoming))
        );
        assert_eq!(
            outcome(&with_browser, &config(SignIn::Password), PASSWORD_TYPED),
            Ok((true, true, vec![GRANT]))
        );
        // A password for programs is a password; a token goes to the server in another way.
        assert_eq!(
            outcome(&with_password, &config(SignIn::AppPassword), NOTHING),
            Ok((true, true, vec![]))
        );
        assert_eq!(
            outcome(&with_password, &config(SignIn::ApiToken), NOTHING),
            Err(Some(ServerPart::Incoming))
        );
        // The same provider: a new sign-in takes the place of the old one in one step.
        assert_eq!(
            outcome(&with_browser, &config(google()), PASSWORD_TYPED),
            Ok((true, true, vec![]))
        );
        let microsoft = config(SignIn::Oauth {
            provider: OAuthProvider::Microsoft,
        });
        assert_eq!(
            outcome(&with_browser, &microsoft, NOTHING),
            Err(Some(ServerPart::Incoming))
        );
        // Where the tokens may go is asked of the grant.
        let mut moved = config(google());
        moved.incoming = Incoming::Imap {
            server: server("elsewhere", "anna"),
        };
        assert_eq!(
            outcome(&with_browser, &moved, NOTHING),
            Ok((true, false, vec![]))
        );
    }

    #[test]
    fn a_change_of_protocol_needs_the_password_and_begins_a_new_mailbox() {
        let imap = account(config(SignIn::Password), false);
        let jmap = AccountConfig {
            incoming: Incoming::Jmap {
                session_url: "https://imap:1/".into(),
                username: "anna".into(),
            },
            outgoing: Outgoing::SameAsIncoming,
            ..imap.config.clone()
        };
        let there = plan(&imap, &jmap, PASSWORD_TYPED).unwrap();
        assert!(there.is_other_mailbox && there.sides.incoming && there.sides.outgoing);
        let back = account(jmap.clone(), false);
        assert_eq!(
            outcome(&back, &imap.config, NOTHING),
            Err(Some(ServerPart::Outgoing))
        );
        assert!(
            plan(&back, &imap.config, PASSWORD_TYPED)
                .unwrap()
                .is_other_mailbox
        );
        assert!(
            !plan(&imap, &imap.config, PASSWORD_TYPED)
                .unwrap()
                .is_other_mailbox
        );
    }
}
