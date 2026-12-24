//! What the tests of filters have in common.

mod judging;
mod running;
mod saving;

use crate::testing::Bench;
use crate::testing::server::Style;
use pr_types::api::{Rule, RuleAction};
use pr_types::{AccountId, MailboxId, RuleId};

pub const BOTH: [Style; 2] = [Style::Folders, Style::Labels];

pub fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

/// The mailbox that the server calls so.
pub async fn mailbox(b: &Bench, account: AccountId, name: &str) -> MailboxId {
    let all = b.session.store.stored_mailboxes(account).await.unwrap();
    all.iter()
        .find(|m| m.remote.remote_id == name)
        .unwrap_or_else(|| panic!("no mailbox {name}"))
        .id
}

/// Save a filter as the page with the filters does.
pub async fn save(b: &Bench, query: &str, actions: &[RuleAction]) -> Rule {
    super::save(&b.session, rule(0, query, actions))
        .await
        .unwrap()
}

pub fn rule(id: i64, query: &str, actions: &[RuleAction]) -> Rule {
    Rule {
        id: RuleId(id),
        name: String::new(),
        enabled: true,
        account_id: None,
        query: query.into(),
        actions: actions.to_vec(),
        stop: false,
        position: 0,
        on_server: false,
        server_note: None,
    }
}
