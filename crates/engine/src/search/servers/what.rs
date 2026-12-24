//! What servers are asked for.

use crate::account::Account;
use crate::session::Session;
use pr_store::{Expr, Query, StoredMailbox, Term};
use pr_types::{MailboxRole, ProviderCaps, RemoteQuery, Result};

/// What a server is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum What {
    /// Messages that match a query, as it was typed.
    Query(String),
    /// The newest messages of a mailbox (`remote_id`) that is not kept here.
    Mailbox(String),
}

/// The same in the language of a server.
pub(super) struct Question {
    /// What matches is among the answers to these. More than one if the server cannot be asked for one thing or
    /// another.
    pub remotes: Vec<RemoteQuery>,
    /// Decides about what the server has found.
    pub query: Option<Query>,
}

impl What {
    pub fn query(text: &str) -> Self {
        Self::Query(text.trim().to_owned())
    }

    /// `None` if this server cannot add anything to what is known here.
    pub(super) async fn question(&self, s: &Session, a: &Account) -> Result<Option<Question>> {
        let text = match self {
            Self::Mailbox(id) => {
                let remote = RemoteQuery {
                    mailbox: Some(id.clone()),
                    ..RemoteQuery::default()
                };
                return Ok(Some(Question {
                    remotes: vec![remote],
                    query: None,
                }));
            }
            Self::Query(text) => text,
        };
        // Finished, even if the last word is not: no server looks for the beginning of a word.
        let query = Query::parse(text, false).0;
        let row = s.store.account(a.id).await?;
        let own: Vec<String> = std::iter::once(row.email)
            .chain(row.identities.into_iter().map(|i| i.email))
            .collect();
        let boxes = s.store.stored_mailboxes(a.id).await?;
        let remotes = translate(&query.with_own(&own), &boxes, &a.caps());
        Ok((!remotes.is_empty()).then_some(Question {
            remotes,
            query: Some(query),
        }))
    }
}

/// As much of a query as this server can evaluate. Empty if that is nothing: it would name all it has.
fn translate(query: &Query, boxes: &[StoredMailbox], caps: &ProviderCaps) -> Vec<RemoteQuery> {
    let mut remotes = vec![query.remote()];
    // The text says more than the fields, for the only one who reads it.
    let says_nothing = |q: &RemoteQuery| {
        *q == RemoteQuery {
            raw: q.raw.clone(),
            ..RemoteQuery::default()
        }
    };
    if says_nothing(&remotes[0]) && !caps.features.iter().any(|f| f == "X-GM-EXT-1") {
        remotes = query.one_by_one();
    }
    remotes.retain(|q| *q != RemoteQuery::default());
    let place = place(query.expr(), boxes);
    // The list of what is in a mailbox that is kept here is complete, texts or not.
    if remotes.is_empty() && place.is_some_and(|b| !b.synced) {
        remotes.push(RemoteQuery::default());
    }
    let mailbox = place.map(|b| b.remote.remote_id.clone());
    remotes
        .iter_mut()
        .for_each(|q| q.mailbox.clone_from(&mailbox));
    remotes
}

/// The mailbox that everything has to be in to match, if the query names one.
fn place<'a>(e: &Expr, boxes: &'a [StoredMailbox]) -> Option<&'a StoredMailbox> {
    let conditions = match e {
        Expr::All(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    conditions.iter().find_map(|c| match c {
        // These are marks, and everything.
        Expr::Is(Term::Role(MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important)) => {
            None
        }
        Expr::Is(Term::Role(role)) => boxes.iter().find(|b| b.remote.role == Some(*role)),
        Expr::Is(Term::Mailbox(name)) => {
            let mut all = boxes.iter().filter(|b| is_called(b, name));
            // Which of several is meant, the store decides afterwards.
            all.next().filter(|_| all.next().is_none())
        }
        _ => None,
    })
}

/// Dashes stand for spaces and slashes for nesting, and it may be the last part of the name alone.
fn is_called(b: &StoredMailbox, name: &str) -> bool {
    let plain = |s: &str| s.replace(['-', '_'], " ").to_lowercase();
    let name = plain(name);
    b.remote.path.last().is_some_and(|last| plain(last) == name)
        || plain(&b.remote.path.join("/")) == name
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{AccountId, MailboxId, MailboxKind, RemoteMailbox};

    fn mailbox(id: i64, path: &str, role: Option<MailboxRole>, synced: bool) -> StoredMailbox {
        let remote = RemoteMailbox {
            remote_id: format!("<{path}>"),
            path: path.split('/').map(str::to_owned).collect(),
            parent: None,
            stable_id: None,
            role,
            kind: MailboxKind::Folder,
            selectable: true,
            subscribed: true,
            can_rename: true,
            can_delete: true,
            total: None,
            unread: None,
            color: None,
        };
        StoredMailbox {
            id: MailboxId(id),
            account_id: AccountId(1),
            synced,
            remote,
        }
    }

    fn all_asked(query: &str, google: bool) -> Vec<RemoteQuery> {
        let boxes = [
            mailbox(1, "INBOX", Some(MailboxRole::Inbox), true),
            mailbox(2, "Trash", Some(MailboxRole::Trash), true),
            mailbox(3, "Work", None, true),
            mailbox(4, "Work/Old things", None, false),
            mailbox(5, "Private/Bills", None, true),
            mailbox(6, "Work/Bills", None, true),
        ];
        let features = if google {
            vec!["X-GM-EXT-1".to_owned()]
        } else {
            Vec::new()
        };
        let query = Query::parse(query, false)
            .0
            .with_own(&["me@example.com".into()]);
        translate(
            &query,
            &boxes,
            &ProviderCaps {
                features,
                ..ProviderCaps::default()
            },
        )
    }
    fn asked(query: &str, google: bool) -> Option<RemoteQuery> {
        let mut all = all_asked(query, google);
        assert!(all.len() < 2, "{all:?}");
        all.pop()
    }

    #[test]
    fn a_server_is_asked_for_what_it_can_know() {
        let q = asked("from:me invoice is:unread", false).unwrap();
        assert_eq!(
            (q.from, q.text, q.unread),
            (
                vec!["me@example.com".into()],
                vec!["invoice".into()],
                Some(true)
            )
        );
        for nothing in [
            "",
            "   ",
            "is:muted",
            "in:snoozed",
            "category:social",
            "in:anywhere",
            "in:inbox",
            "label:work",
        ] {
            assert_eq!(asked(nothing, false), None, "{nothing:?}");
        }
        // Only one server knows how to answer this, and the others would list everything.
        assert_eq!(asked("-anna", false), None);
        assert_eq!(asked("anna OR is:muted", false), None);
        assert!(!asked("-anna", true).unwrap().raw.is_empty());
    }

    #[test]
    fn a_server_that_knows_no_or_is_asked_more_than_once() {
        let texts = |query: &str| {
            all_asked(query, false)
                .into_iter()
                .map(|q| (q.mailbox, q.text.join(" ")))
                .collect::<Vec<_>>()
        };
        let anywhere = |text: &str| (None, text.to_owned());
        assert_eq!(texts("anna OR ben"), [anywhere("anna"), anywhere("ben")]);
        let there = |text: &str| (Some("<Work/Old things>".to_owned()), text.to_owned());
        assert_eq!(
            texts("label:old-things (anna OR ben)"),
            [there("anna"), there("ben")]
        );
        assert!(
            !asked("anna OR ben", true).unwrap().raw.is_empty(),
            "once is enough"
        );
    }

    #[test]
    fn a_mailbox_in_the_query_is_where_the_server_looks() {
        let place = |query: &str| asked(query, false).and_then(|q| q.mailbox);
        assert_eq!(place("in:trash invoice").as_deref(), Some("<Trash>"));
        assert_eq!(place("invoice label:work").as_deref(), Some("<Work>"));
        assert_eq!(
            place("label:old-things").as_deref(),
            Some("<Work/Old things>"),
            "it is not kept here"
        );
        assert_eq!(
            place("in:work/old-things x").as_deref(),
            Some("<Work/Old things>")
        );
        assert_eq!(
            place("label:private/bills x").as_deref(),
            Some("<Private/Bills>")
        );
        // Not decided, or not said.
        for query in [
            "label:bills x",
            "-in:trash x",
            "in:trash OR x",
            "in:starred x",
            "label:unknown x",
            "x",
        ] {
            assert_eq!(place(query), None, "{query}");
        }
    }
}
