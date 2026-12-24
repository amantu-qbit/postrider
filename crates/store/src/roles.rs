//! Lists and their numbers.
//!
//! Everything a view can show is a *list*: a set of conversations ordered by date. Most lists are
//! mailboxes. The others – Starred, All mail, the inbox tabs – are kept in the same table under
//! negative ids, one set per account, so that one index and one kind of counter serve them all.
//! A role number says what a list is for; unified views read all lists of one role.

use crate::work::{AccountInfo, Boxes};
use pr_types::{Category, MailboxRole, api::View};

/// Lists that are not mailboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Virtual {
    /// Everything that is kept on this device, except trash and junk.
    All,
    Starred,
    Snoozed,
    Important,
    /// One tab of the inbox.
    Tab(Category),
}

/// First role number of the virtual lists. Mailbox roles stay below.
const VIRTUAL: i64 = 16;
const TAB: i64 = 24;
/// Role numbers per account in the negative id space.
const SPAN: i64 = 64;

pub(crate) fn role_number(r: MailboxRole) -> i64 {
    match r {
        MailboxRole::Inbox => 0,
        MailboxRole::Archive => 1,
        MailboxRole::Drafts => 2,
        MailboxRole::Sent => 3,
        MailboxRole::Trash => 4,
        MailboxRole::Junk => 5,
        MailboxRole::All => 6,
        MailboxRole::Flagged => 7,
        MailboxRole::Important => 8,
    }
}

pub(crate) fn role_from(n: i64) -> Option<MailboxRole> {
    MailboxRole::ALL.into_iter().find(|r| role_number(*r) == n)
}

pub(crate) fn category_number(c: Category) -> i64 {
    match c {
        Category::Primary => 0,
        Category::Social => 1,
        Category::Promotions => 2,
        Category::Updates => 3,
        Category::Forums => 4,
    }
}

/// Unknown numbers cannot come from us; they show up in the default tab rather than nowhere.
pub(crate) fn category_from(n: i64) -> Category {
    Category::ALL
        .into_iter()
        .find(|c| category_number(*c) == n)
        .unwrap_or_default()
}

impl Virtual {
    pub fn role(self) -> i64 {
        match self {
            Self::All => VIRTUAL,
            Self::Starred => VIRTUAL + 1,
            Self::Snoozed => VIRTUAL + 2,
            Self::Important => VIRTUAL + 3,
            Self::Tab(c) => TAB + category_number(c),
        }
    }
    /// The id of this list for one account.
    pub fn id(self, account: i64) -> i64 {
        -(account * SPAN + self.role())
    }
}

/// The list with this role in one account: a mailbox, or one of our own.
pub(crate) fn list_in(boxes: &Boxes, account: i64, role: i64) -> Option<i64> {
    list_with(boxes.account(account), account, role)
}

fn list_with(info: Option<&AccountInfo>, account: i64, role: i64) -> Option<i64> {
    match role_from(role) {
        Some(role) => info?.role(role),
        None => Some(-(account * SPAN + role)),
    }
}

/// The lists with this role that do not belong into the one of all accounts: those of accounts that are switched
/// off, or that have been removed and whose mail is still being deleted.
pub(crate) fn lists_apart(boxes: &Boxes, role: i64) -> impl Iterator<Item = i64> {
    let off = boxes.account_ids().filter(move |a| !boxes.covers(None, *a));
    let off = off.filter_map(move |a| list_in(boxes, a, role));
    off.chain(
        boxes
            .leaving()
            .filter_map(move |(a, info)| list_with(Some(info), a, role)),
    )
}

/// The account that a list of our own belongs to.
pub(crate) fn account_of(list: i64) -> i64 {
    // Role numbers are above 0 and below SPAN.
    (-list).div_euclid(SPAN)
}

/// The number of the category if this list is an inbox tab.
pub(crate) fn tab_of(list: i64) -> Option<i64> {
    if list >= 0 {
        return None;
    }
    let category = list.rem_euclid(SPAN);
    // Ids are -(account * SPAN + role), so the role comes out as SPAN - role.
    let role = SPAN - category;
    (role >= TAB && role < TAB + Category::ALL.len() as i64).then_some(role - TAB)
}

/// Which rows of `thread_mailbox` a view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// One list.
    List(i64),
    /// The lists of this role in every account.
    Role(i64),
    /// The mailbox with this role in one account, if there is one.
    RoleOf(i64, i64),
    /// Outbox entries: scheduled by the user, or not.
    Outbox {
        scheduled: bool,
        account: Option<i64>,
    },
    Search,
}

/// Starred, Important and All mail are answered from flags for every account, even where the
/// server has a mailbox of that name: the server's version would miss other accounts, and changes
/// it has not seen yet.
pub(crate) fn source(view: &View) -> Source {
    let list = |v: Virtual, account: Option<i64>| match account {
        Some(a) => Source::List(v.id(a)),
        None => Source::Role(v.role()),
    };
    match view {
        View::Role {
            role,
            account_id,
            category,
        } => {
            let a = account_id.map(|a| a.0);
            match (role, category) {
                (MailboxRole::Inbox, Some(c)) => list(Virtual::Tab(*c), a),
                (MailboxRole::All, _) => list(Virtual::All, a),
                (MailboxRole::Flagged, _) => list(Virtual::Starred, a),
                (MailboxRole::Important, _) => list(Virtual::Important, a),
                (r, _) => match a {
                    Some(a) => Source::RoleOf(a, role_number(*r)),
                    None => Source::Role(role_number(*r)),
                },
            }
        }
        View::Mailbox { mailbox_id } => Source::List(mailbox_id.0),
        View::Starred { account_id } => list(Virtual::Starred, account_id.map(|a| a.0)),
        View::Snoozed { account_id } => list(Virtual::Snoozed, account_id.map(|a| a.0)),
        View::All { account_id } => list(Virtual::All, account_id.map(|a| a.0)),
        View::Scheduled { account_id } => Source::Outbox {
            scheduled: true,
            account: account_id.map(|a| a.0),
        },
        View::Outbox { account_id } => Source::Outbox {
            scheduled: false,
            account: account_id.map(|a| a.0),
        },
        View::Search { .. } => Source::Search,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn numbers_are_distinct_and_reversible() {
        let mut roles: HashSet<i64> = MailboxRole::ALL.into_iter().map(role_number).collect();
        for r in MailboxRole::ALL {
            assert_eq!(role_from(role_number(r)), Some(r));
        }
        let mut ids = HashSet::new();
        let tabs = Category::ALL.into_iter().map(Virtual::Tab);
        let all = [
            Virtual::All,
            Virtual::Starred,
            Virtual::Snoozed,
            Virtual::Important,
        ];
        for v in all.into_iter().chain(tabs) {
            assert!(roles.insert(v.role()), "{v:?}");
            assert!(v.role() < SPAN);
            for account in 1..50 {
                assert!(v.id(account) < 0);
                let tab = if let Virtual::Tab(c) = v {
                    Some(category_number(c))
                } else {
                    None
                };
                assert_eq!(tab_of(v.id(account)), tab, "{v:?} of {account}");
                assert!(ids.insert(v.id(account)));
            }
        }
        assert_eq!((tab_of(0), tab_of(25)), (None, None));
        for c in Category::ALL {
            assert_eq!(category_from(category_number(c)), c);
        }
    }
}
