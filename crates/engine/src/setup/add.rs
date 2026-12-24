//! `accounts.add`
//!
//! An account is several rows in the store, and the store writes them one after the other. A note says
//! that this is going on. If it is still there when the data is opened the next time, the program ended in
//! between, and what there is of the account is removed again.

use super::certificates;
use super::oauth::{self, Taken};
use super::servers::{self, Door};
use super::verify::{Sides, Trial, Typed, verify};
use crate::account::{Entered, Keys, PASSWORD};
use crate::session::Session;
use pr_store::{AccountSettings, NewAccount, SMTP_PASSWORD};
use pr_types::api::{Account, AddAccountReq, AppEvent, Identity};
use pr_types::{
    AccountConfig, AccountId, Address, Error, IdentityId, Outgoing, Result, Secret, ServerPart,
    SignIn,
};
use secrecy::{ExposeSecret, SecretString};
use std::sync::Arc;

/// The same as in `ui/src/lib/state/mailboxes.ts`, where the user can choose another one.
const COLORS: [&str; 12] = [
    "#2f7d5b", "#1f8a8a", "#3a6fb0", "#6a5acd", "#8e4fb0", "#b4507a", "#b8443c", "#a8621b",
    "#8f7a14", "#5d7d2a", "#5a6b7a", "#7a5c4f",
];
/// Some companies give everybody every address there is.
const MAX_IDENTITIES: usize = 20;
/// The note says which was the last account before the one that is being stored.
const JOURNAL: &str = "account_before";

pub(super) async fn add(s: &Arc<Session>, req: AddAccountReq) -> Result<Account> {
    let check = s.setup.checks.begin();
    let email = servers::address(&req.email)?;
    let config = servers::check(req.config)?;
    let color = req.color.as_deref().map(color).transpose()?;
    only_once(s, None, &email, &config).await?;

    let mut entered = Entered::default();
    let mut flow = None;
    if matches!(config.sign_in, SignIn::Oauth { .. }) {
        let id = req
            .oauth_flow
            .ok_or_else(|| Error::auth("Sign in in the browser first").at(ServerPart::Incoming))?;
        let taken = oauth::take(s, &id, &email, &config).await?;
        entered.tokens = Some(taken.tokens.clone());
        flow = Some(taken);
    } else {
        let password = typed(req.password, &config.sign_in);
        entered.password = Some(
            password.ok_or_else(|| Error::auth("Enter the password").at(ServerPart::Incoming))?,
        );
    }
    if signs_in_to_send(&config) {
        entered.smtp_password = typed(req.smtp_password, &config.sign_in);
    }
    let secrets = Secrets {
        main: entered.password.clone(),
        smtp: entered.smtp_password.clone(),
    };

    let keys = Keys::new(s, &config, None, secrets.smtp.is_some(), entered);
    let sides = Sides {
        incoming: true,
        outgoing: true,
    };
    let everything = Typed {
        incoming: true,
        outgoing: signs_in_to_send(&config),
        filters: true,
    };
    let trial = check
        .run(verify(s, &email, config, keys, sides, everything))
        .await?;
    check.passed()?;
    let new = New {
        email,
        name: req.name,
        display_name: req.display_name,
        color,
        secrets,
        flow,
    };
    let me = s.clone();
    s.finish(async move { save(&me, new, trial).await }).await
}

struct New {
    email: String,
    name: String,
    display_name: String,
    color: Option<String>,
    secrets: Secrets,
    flow: Option<Taken>,
}

/// What goes into the vault as it was typed.
pub(super) struct Secrets {
    pub main: Option<SecretString>,
    pub smtp: Option<SecretString>,
}

async fn save(s: &Arc<Session>, new: New, mut trial: Trial) -> Result<Account> {
    let changing = s.change_accounts().await;
    // Nobody else can add one from here on.
    let others = s.store.accounts().await?;
    is_not_among(&others, None, &new.email, &trial.config)?;
    let last = others.iter().map(|a| a.id.0).max().unwrap_or(0);
    s.store
        .set_note(None, JOURNAL, Some(&last.to_string()))
        .await?;
    let color = new.color.clone().unwrap_or_else(|| free_color(&others));
    let row = match store(s, &new, &trial, color).await {
        Ok(row) => row,
        Err(e) => {
            if let Err(error) = remove_after(s, last).await {
                tracing::error!(%error, "half of an account could not be removed");
            }
            return Err(e);
        }
    };
    if let Some(flow) = new.flow {
        flow.used();
    }
    certificates::remember_keys(s, &row.config).await;
    // That may have made exceptions superfluous.
    let row = s.store.account(row.id).await.unwrap_or(row);
    changing.start(row.clone(), trial.take_link(&row)).await?;
    s.send(AppEvent::AccountsChanged);
    s.send(AppEvent::MailboxesChanged);
    Ok(row)
}

async fn store(s: &Arc<Session>, new: &New, trial: &Trial, color: String) -> Result<Account> {
    let display_name = one_line(&new.display_name);
    let row = NewAccount {
        email: new.email.clone(),
        name: new.name.clone(),
        display_name: display_name.clone(),
        config: trial.config.clone(),
        caps: trial.caps.clone().unwrap_or_default(),
    };
    let id = s.store.add_account(row).await?.id;
    for address in more_addresses(&new.email, &trial.identities) {
        let name = address
            .name
            .as_deref()
            .map(one_line)
            .filter(|n| !n.is_empty());
        s.store
            .save_identity(identity(
                id,
                name.unwrap_or_else(|| display_name.clone()),
                address.email,
            ))
            .await?;
    }
    store_secrets(s, id, &new.secrets).await?;
    trial.keys.adopt(s, id).await?;
    // The last write reaches the disk, and with it everything before.
    s.store.set_note(None, JOURNAL, None).await?;
    s.store
        .update_account(
            id,
            AccountSettings {
                color: Some(color),
                ..Default::default()
            },
        )
        .await
}

pub(super) async fn store_secrets(s: &Session, id: AccountId, secrets: &Secrets) -> Result<()> {
    if let Some(password) = &secrets.smtp {
        s.store
            .set_secret(Some(id), SMTP_PASSWORD, password)
            .await?;
    }
    if let Some(password) = &secrets.main {
        s.store.set_secret(Some(id), PASSWORD, password).await?;
    }
    Ok(())
}

/// Remove an account that was not stored completely when the program ended.
pub(super) async fn finish_what_was_interrupted(s: &Session) -> Result<()> {
    match s.store.note(None, JOURNAL).await? {
        // Written above, so it is a number.
        Some(last) => remove_after(s, last.parse().unwrap_or(i64::MAX)).await,
        None => Ok(()),
    }
}

async fn remove_after(s: &Session, last: i64) -> Result<()> {
    for account in s
        .store
        .accounts()
        .await?
        .into_iter()
        .filter(|a| a.id.0 > last)
    {
        s.store.remove_account(account.id).await?;
    }
    s.store.set_note(None, JOURNAL, None).await
}

/// What the user has typed, or pasted. Passwords for programs are copied from a web page, and often
/// something comes along.
pub(super) fn typed(secret: Option<Secret>, sign_in: &SignIn) -> Option<SecretString> {
    let secret = secret?.into_inner();
    let trimmed = match sign_in {
        SignIn::AppPassword | SignIn::ApiToken => SecretString::from(secret.expose_secret().trim()),
        _ => secret,
    };
    (!trimmed.expose_secret().is_empty()).then_some(trimmed)
}

/// Whether there is a server for outgoing mail with a sign-in of its own.
pub(super) fn signs_in_to_send(config: &AccountConfig) -> bool {
    matches!(config.outgoing, Outgoing::Smtp { .. })
        && Door::at(config, ServerPart::Outgoing).is_some()
}

/// `Conflict` if another account is the same mailbox: everything would be there twice.
pub(super) async fn only_once(
    s: &Session,
    except: Option<AccountId>,
    email: &str,
    config: &AccountConfig,
) -> Result<()> {
    is_not_among(&s.store.accounts().await?, except, email, config)
}

pub(super) fn is_not_among(
    all: &[Account],
    except: Option<AccountId>,
    email: &str,
    config: &AccountConfig,
) -> Result<()> {
    let is_same = |a: &Account| {
        Some(a.id) != except && servers::is_same_mailbox((&a.email, &a.config), (email, config))
    };
    if all.iter().any(is_same) {
        Err(Error::conflict("This mailbox is in Postrider already"))
    } else {
        Ok(())
    }
}

/// The addresses the server names, apart from the one the user has entered.
fn more_addresses(own: &str, named: &[Address]) -> Vec<Address> {
    let mut more: Vec<Address> = Vec::new();
    for address in named {
        let is_known = |known: &str| servers::same_address(known, &address.email);
        if more.len() == MAX_IDENTITIES {
            break;
        }
        // Whole domains are listed as well, as `*@example.org`.
        if !address.email.starts_with('*')
            && servers::address(&address.email).is_ok()
            && !is_known(own)
            && !more.iter().any(|a| is_known(&a.email))
        {
            more.push(address.clone());
        }
    }
    more
}

fn identity(account_id: AccountId, name: String, email: String) -> Identity {
    Identity {
        id: IdentityId(0),
        account_id,
        name,
        email,
        reply_to: None,
        signature_html: String::new(),
        is_default: false,
        pgp_key: None,
        smime_cert: None,
        sign_by_default: false,
        encrypt_when_possible: false,
    }
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// As the interface writes it: `#rrggbb`.
pub(super) fn color(typed: &str) -> Result<String> {
    let is_color = typed
        .strip_prefix('#')
        .is_some_and(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_hexdigit()));
    is_color
        .then(|| typed.to_ascii_lowercase())
        .ok_or_else(|| Error::invalid("This is not a colour"))
}

/// One that no other account has, or else the one that fewest have.
fn free_color(accounts: &[Account]) -> String {
    let used = |c: &&str| {
        accounts
            .iter()
            .filter(|a| a.color.eq_ignore_ascii_case(c))
            .count()
    };
    COLORS
        .iter()
        .min_by_key(|c| used(c))
        .map_or_else(String::new, |c| (*c).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_that_was_copied_loses_what_came_along() {
        let typed = |text: &str, how| {
            super::typed(Some(Secret::from(text)), &how).map(|s| s.expose_secret().to_owned())
        };
        assert_eq!(
            typed(" abcd efgh\n", SignIn::AppPassword).as_deref(),
            Some("abcd efgh")
        );
        assert_eq!(
            typed(" secret ", SignIn::Password).as_deref(),
            Some(" secret "),
            "may belong to it"
        );
        assert_eq!(typed("", SignIn::Password), None);
        assert_eq!(typed(" \n", SignIn::ApiToken), None);
    }

    #[test]
    fn addresses_of_the_server_are_taken_once_and_not_without_limit() {
        let named = |all: &[&str]| {
            all.iter()
                .map(|a| Address::new(Some("N"), a))
                .collect::<Vec<_>>()
        };
        let more = |all: &[&str]| {
            more_addresses("Anna@example.org", &named(all))
                .into_iter()
                .map(|a| a.email)
                .collect::<Vec<_>>()
        };
        let found = more(&[
            "anna@EXAMPLE.org",
            "a.b@example.org",
            "A.B@example.org",
            "*@example.org",
            "x",
            "info@e.net",
        ]);
        assert_eq!(found, ["a.b@example.org", "info@e.net"]);
        let many: Vec<String> = (0..500).map(|i| format!("a{i}@example.org")).collect();
        assert_eq!(
            more(&many.iter().map(String::as_str).collect::<Vec<_>>()).len(),
            MAX_IDENTITIES
        );
    }

    #[test]
    fn a_colour_is_what_the_interface_writes_and_nothing_else() {
        assert_eq!(color("#2F7d5b").unwrap(), "#2f7d5b");
        for bad in [
            "",
            "#fff",
            "2f7d5b0",
            "#2f7d5g",
            "red",
            "#2f7d5b;background:url(x)",
        ] {
            assert!(color(bad).is_err(), "{bad}");
        }
        assert!(COLORS.iter().all(|c| color(c).is_ok_and(|n| n == *c)));
    }
}
