//! Who writes, and who gets it.

use crate::session::Session;
use pr_mime::wire_address;
use pr_types::api::{Account, Draft, Identity};
use pr_types::{AccountId, Address, Error, Result};
use std::sync::Arc;

/// The account and the sender of a draft.
pub(super) async fn sender(s: &Arc<Session>, draft: &Draft) -> Result<(Account, Identity)> {
    let account = s.store.account(draft.account_id).await?;
    let me = account
        .identities
        .iter()
        .find(|i| i.id == draft.identity_id);
    let me = me.cloned().ok_or_else(|| {
        Error::not_found("This sender does not exist any more. Choose another one.")
    })?;
    Ok((account, me))
}

/// Everybody in these lists can be written to, and there is somebody. The detail of the error says
/// which address is not one.
pub(super) fn check_recipients(draft: &Draft) -> Result<()> {
    let mut everybody = draft
        .to
        .iter()
        .chain(&draft.cc)
        .chain(&draft.bcc)
        .peekable();
    if everybody.peek().is_none() {
        return Err(Error::invalid("Add at least one recipient"));
    }
    for a in everybody {
        // Whether the server can write to letters like "ü" before the @, only that knows.
        wire_address(&a.email, true).map_err(|e| {
            let which = if a.email.is_empty() {
                e.message
            } else {
                a.email.clone()
            };
            Error::invalid("This is not an email address. Correct or remove it.").with_detail(which)
        })?;
    }
    Ok(())
}

pub(super) fn emails(list: &[Address]) -> Vec<String> {
    list.iter().map(|a| a.email.clone()).collect()
}

/// The same for every way to write an address. The part before the @ could make a difference between large and
/// small letters, but no server does.
pub(super) fn key(email: &str) -> String {
    wire_address(email, true)
        .unwrap_or_else(|_| email.trim().to_owned())
        .to_lowercase()
}

/// Without the `+something` that everybody can add to an address, so that `key` is left.
fn untagged(key: &str) -> String {
    match key.split_once('+').zip(key.rsplit_once('@')) {
        Some(((name, _), (_, domain))) if !name.is_empty() && !name.contains('@') => {
            format!("{name}@{domain}")
        }
        _ => key.to_owned(),
    }
}

/// All addresses of the user.
pub(super) struct Own<'a> {
    accounts: &'a [Account],
    addresses: Vec<Mine<'a>>,
}

struct Mine<'a> {
    key: String,
    untagged: String,
    account: &'a Account,
    identity: &'a Identity,
}

impl<'a> Own<'a> {
    pub fn of(accounts: &'a [Account]) -> Self {
        let mut addresses = Vec::new();
        for account in accounts {
            let mut add = |email: &str, identity| {
                let key = key(email);
                addresses.push(Mine {
                    untagged: untagged(&key),
                    key,
                    account,
                    identity,
                });
            };
            account.identities.iter().for_each(|i| add(&i.email, i));
            // The user may write under another address only, but this is where mail arrives.
            if let Some(default) = default_identity(account) {
                add(&account.email, default);
            }
        }
        Self {
            accounts,
            addresses,
        }
    }

    /// Whether this is an address of the user.
    pub fn has(&self, a: &Address) -> bool {
        let wanted = untagged(&key(&a.email));
        self.addresses.iter().any(|m| m.untagged == wanted)
    }

    /// Whether this is an address of the user in that account.
    pub fn is_of(&self, account: AccountId, email: &str) -> bool {
        let wanted = untagged(&key(email));
        let mut there = self.addresses.iter().filter(|m| m.account.id == account);
        there.any(|m| m.untagged == wanted)
    }

    /// Whom a message in `account` was sent to, if it was one of us. Exactly this address counts more than one
    /// with a `+` in it, and its own account more than the others: a message to two of them is in both.
    pub fn named_in(
        &self,
        account: AccountId,
        emails: &[&str],
    ) -> Option<(&'a Account, &'a Identity)> {
        let keys: Vec<String> = emails.iter().map(|e| key(e)).collect();
        let find = |here: bool, exact: bool| {
            keys.iter().find_map(|k| {
                let mut in_reach = self.addresses.iter().filter(|m| match here {
                    true => m.account.id == account,
                    // Nothing can be sent from one that is switched off.
                    false => m.account.id != account && m.account.enabled,
                });
                let found = in_reach.find(|m| {
                    if exact {
                        m.key == *k
                    } else {
                        m.untagged == untagged(k)
                    }
                });
                found.map(|m| (m.account, m.identity))
            })
        };
        find(true, true)
            .or_else(|| find(true, false))
            .or_else(|| find(false, true))
            .or_else(|| find(false, false))
    }

    pub fn default_of(&self, account: AccountId) -> Option<(&'a Account, &'a Identity)> {
        let account = self.accounts.iter().find(|a| a.id == account)?;
        Some((account, default_identity(account)?))
    }
}

pub(super) fn default_identity(account: &Account) -> Option<&Identity> {
    account
        .identities
        .iter()
        .find(|i| i.is_default)
        .or_else(|| account.identities.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_has_many_spellings() {
        for (a, b) in [
            ("Ann@Example.org", "ann@example.ORG"),
            (" ann@example.org ", "ann@example.org"),
            ("ann@bücher.example", "ann@xn--bcher-kva.example"),
            ("jürgen@example.org", "JÜRGEN@example.org"),
        ] {
            assert_eq!(key(a), key(b), "{a} {b}");
        }
        assert_ne!(key("ann@example.org"), key("ann@example.com"));
        assert_eq!(key("nobody"), "nobody");
    }

    #[test]
    fn a_tag_is_no_other_address() {
        for (tagged, plain) in [
            ("ann+shop@example.org", "ann@example.org"),
            ("ann+a+b@example.org", "ann@example.org"),
            ("ann@example.org", "ann@example.org"),
            ("+ann@example.org", "+ann@example.org"),
            ("ann@exa+mple.org", "ann@exa+mple.org"),
            ("ann+shop", "ann+shop"),
        ] {
            assert_eq!(untagged(tagged), plain);
        }
    }
}
