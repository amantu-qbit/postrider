//! Whether a filter makes sense, before it is saved.

use super::judge::read;
use crate::notify::is_invisible;
use crate::session::Session;
use pr_types::api::{Account, Mailbox, Rule, RuleAction};
use pr_types::{Address, Error, MailboxKind, MailboxRole, Result};
use std::collections::HashSet;

/// Longer ones are no conditions that a person has written.
const LONGEST_QUERY: usize = 10_000;
const MOST_ACTIONS: usize = 30;

/// `Invalid` or `NotFound` with a reason the user can do something about. Tidies up what is only untidy.
pub(super) async fn check(s: &Session, rule: &mut Rule) -> Result<()> {
    examine(
        rule,
        &s.store.accounts().await?,
        &s.store.mailboxes().await?,
    )
}

/// The same for whoever has the accounts and mailboxes already.
pub(crate) fn examine(rule: &mut Rule, accounts: &[Account], mailboxes: &[Mailbox]) -> Result<()> {
    if rule.query.len() > LONGEST_QUERY {
        return Err(Error::invalid("The conditions of this filter are too long"));
    }
    read(&rule.query)?;
    let concerned: Vec<_> = accounts
        .iter()
        .filter(|a| rule.account_id.is_none_or(|id| id == a.id))
        .collect();
    if concerned.is_empty() && rule.account_id.is_some() {
        return Err(Error::not_found(
            "The account of this filter no longer exists",
        ));
    }
    if rule.actions.is_empty() {
        return Err(Error::invalid("Choose what the filter should do"));
    }
    if rule.actions.len() > MOST_ACTIONS {
        return Err(Error::invalid("This filter does too many things at once"));
    }
    let own: HashSet<String> = concerned
        .iter()
        .flat_map(|a| a.identities.iter().map(|i| &i.email).chain([&a.email]))
        .map(|email| email.to_lowercase())
        .collect();
    let several = |m: &Mailbox| {
        accounts
            .iter()
            .any(|a| a.id == m.account_id && a.caps.multi_mailbox)
    };

    let never_junk = rule.actions.contains(&RuleAction::NeverJunk);
    let (mut places, mut tabs) = (HashSet::new(), HashSet::new());
    let mut actions: Vec<RuleAction> = Vec::with_capacity(rule.actions.len());
    for mut action in std::mem::take(&mut rule.actions) {
        match &mut action {
            RuleAction::Move { mailbox_id } | RuleAction::AddLabel { mailbox_id } => {
                let mailbox = mailboxes.iter().find(|m| m.id == *mailbox_id);
                let mailbox = mailbox.ok_or_else(|| {
                    Error::not_found(
                        "The folder or label of this filter no longer exists. Choose another one.",
                    )
                })?;
                check_mailbox(rule, mailbox, never_junk)?;
                if matches!(action, RuleAction::Move { .. }) {
                    // A filter for all accounts can name one folder of each.
                    places.insert((mailbox.account_id, mailbox.id));
                } else if mailbox.kind == MailboxKind::Folder && !several(mailbox) {
                    return Err(Error::invalid(
                        "In this account, a message can only be in one folder. Choose to move it there instead.",
                    ));
                }
            }
            RuleAction::Forward { to } => *to = check_address(to, &own)?,
            RuleAction::SetCategory { category } => {
                tabs.insert(*category);
            }
            _ => {}
        }
        if !actions.contains(&action) {
            actions.push(action);
        }
    }
    rule.actions = actions;

    let accounts_with_place: HashSet<_> = places.iter().map(|(account, _)| account).collect();
    if accounts_with_place.len() < places.len() {
        return Err(Error::invalid(
            "A filter can move a message to one folder only",
        ));
    }
    if !places.is_empty() && rule.actions.contains(&RuleAction::Trash) {
        return Err(Error::invalid(
            "A filter cannot both move a message and delete it",
        ));
    }
    if tabs.len() > 1 {
        return Err(Error::invalid("A filter can choose one tab only"));
    }
    Ok(())
}

fn check_mailbox(rule: &Rule, mailbox: &Mailbox, never_junk: bool) -> Result<()> {
    if rule.account_id.is_some_and(|id| id != mailbox.account_id) {
        return Err(Error::invalid(
            "The folder belongs to another account than the filter",
        ));
    }
    if !mailbox.selectable {
        return Err(Error::invalid(
            "This folder only contains other folders. Choose one of those.",
        ));
    }
    match mailbox.role {
        Some(MailboxRole::Drafts | MailboxRole::Sent) => Err(Error::invalid(
            "Mail from others cannot be moved to Drafts or Sent",
        )),
        // They show what has a certain property, and that is what the filter can set.
        Some(MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important) => {
            Err(Error::invalid(
                "Choose to archive, star or mark as important instead of a folder for that",
            ))
        }
        Some(MailboxRole::Junk) if never_junk => Err(Error::invalid(
            "A filter cannot both move a message to Junk and keep it out of there",
        )),
        _ => Ok(()),
    }
}

/// One address, and not one at which the mail would arrive again.
fn check_address(to: &str, own: &HashSet<String>) -> Result<String> {
    let invalid =
        || Error::invalid("Enter one complete address to forward to, such as name@example.com");
    let to = Address::new(None, to).email;
    let is_one = to.matches('@').count() == 1
        && !to.contains([' ', '\t', ',', ';', '<', '>', '"', '(', ')'])
        // It would look like another address.
        && !to.contains(is_invisible);
    if !is_one || pr_mime::wire_address(&to, true).is_err() {
        return Err(invalid());
    }
    if own.contains(&to.to_lowercase()) {
        return Err(Error::invalid(
            "Mail cannot be forwarded to the account in which it arrives",
        ));
    }
    Ok(to)
}
