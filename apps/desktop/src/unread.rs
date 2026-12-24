//! How much unread mail there is, for the icon. The interface counts for itself, but it is not there
//! while the window is closed.

use pr_types::api::{Mailbox, MailboxCount};
use pr_types::{AccountId, MailboxId, MailboxRole};
use std::collections::HashMap;

/// Unread conversations in the inboxes of all accounts that are switched on.
#[derive(Debug, Default)]
pub struct Unread(HashMap<MailboxId, u32>);

impl Unread {
    pub fn new(mailboxes: &[Mailbox], is_on: impl Fn(AccountId) -> bool) -> Self {
        let inboxes = mailboxes
            .iter()
            .filter(|m| m.role == Some(MailboxRole::Inbox) && is_on(m.account_id));
        Self(inboxes.map(|m| (m.id, m.unread)).collect())
    }

    /// Only inboxes are known here. What other mailboxes count makes no difference.
    pub fn update(&mut self, counts: &[MailboxCount]) {
        for c in counts {
            if let Some(n) = self.0.get_mut(&c.mailbox_id) {
                *n = c.unread;
            }
        }
    }

    pub fn total(&self) -> u32 {
        self.0.values().fold(0, |sum, n| sum.saturating_add(*n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::MailboxKind;

    fn mailbox(id: i64, account: i64, role: Option<MailboxRole>, unread: u32) -> Mailbox {
        Mailbox {
            id: MailboxId(id),
            account_id: AccountId(account),
            parent_id: None,
            name: String::new(),
            role,
            kind: MailboxKind::Folder,
            color: None,
            position: 0,
            hidden: false,
            synced: true,
            selectable: true,
            can_rename: true,
            can_delete: true,
            total: unread,
            unread,
        }
    }

    #[test]
    fn counts_the_inboxes_of_accounts_that_are_on() {
        let inbox = Some(MailboxRole::Inbox);
        let all = [
            mailbox(1, 1, inbox, 3),
            mailbox(2, 1, Some(MailboxRole::Junk), 90),
            mailbox(3, 2, inbox, 4),
            mailbox(4, 3, inbox, 50),
            mailbox(5, 1, None, 7),
        ];
        let mut u = Unread::new(&all, |a| a != AccountId(3));
        assert_eq!(u.total(), 7);
        let count = |id, unread| MailboxCount {
            mailbox_id: MailboxId(id),
            total: 99,
            unread,
        };
        u.update(&[count(1, 0), count(2, 91), count(4, 51), count(77, 5)]);
        assert_eq!(
            u.total(),
            4,
            "junk, accounts that are off and unknown mailboxes do not count"
        );
        u.update(&[count(1, u32::MAX), count(3, 2)]);
        assert_eq!(u.total(), u32::MAX);
    }
}
