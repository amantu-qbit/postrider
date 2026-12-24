//! Changes on this computer because of what a server says.

use super::super::office::{Decision, Write};
use super::{load, lock, store};
use crate::account::Account;
use crate::arrivals::forward;
use crate::filters;
use crate::mailboxes;
use crate::session::Session;
use pr_types::api::{AppEvent, CreateMailboxReq};
use pr_types::{AccountId, MailboxKind, Result, RuleId};
use std::sync::Arc;
use std::time::Duration;

/// Change what is here. With the books in hand. Returns what the server should have.
pub(super) async fn carry_out(
    s: &Arc<Session>,
    account: &Arc<Account>,
    mut d: Decision,
) -> Result<Option<Write>> {
    // The first one to see what this server can do is not the one who connects.
    let mut caps = account.caps();
    if d.note.caps.has("vacation") && !caps.vacation {
        caps.vacation = true;
        account.set_caps(s, caps).await?;
    }
    let mut changed = false;
    if let Some(slots) = d.rules.take() {
        if !d.arriving.is_empty() {
            // If the program ends in the middle of this, nobody must think that the user has made them.
            let before = load(s, &s.store.account(account.id).await?).await?;
            if let Some(mut before) = before {
                before.arriving = std::mem::take(&mut d.arriving);
                store(s, account.id, before).await?;
            }
        }
        if !d.forwards.is_empty() {
            tracing::warn!(
                count = d.forwards.len(),
                "filters from the server forward mail"
            );
        }
        for id in std::mem::take(&mut d.deleted) {
            s.store.delete_rule(id).await?;
        }
        let (mut order, mut copies) = (Vec::new(), Vec::new());
        for slot in slots {
            if !slot.is_changed {
                order.push(slot.rule.id);
                continue;
            }
            let of = slot.rule.account_id;
            let saved = s.store.save_rule(slot.rule).await?;
            order.push(saved.id);
            if let Some(mut known) = slot.known {
                known.id = saved.id;
                d.note.known.push(known);
            }
            if let (Some(of), Some(former)) = (of, slot.instead_of) {
                copies.push((of, former, saved.id));
            }
        }
        s.store.order_rules(order).await?;
        for (of, former, new) in copies {
            rename(s, of, former, new).await?;
        }
        filters::watch(s).await;
        changed = true;
    }
    d.note.arriving.clear();
    store(s, account.id, d.note).await?;
    if changed {
        s.send(AppEvent::SettingsChanged);
        filters::changed(s);
    }
    if !d.missing.is_empty() {
        find_missing(s, account, d.missing);
    }
    Ok(d.write)
}

/// A filter for every account has become one for each of them.
async fn rename(s: &Arc<Session>, account: AccountId, former: RuleId, new: RuleId) -> Result<()> {
    if let Some(mut note) = load(s, &s.store.account(account).await?).await? {
        for known in note.known.iter_mut().filter(|k| k.id == former) {
            known.id = new;
        }
        store(s, account, note).await?;
    }
    forward::renamed(s, account, former, new).await
}

/// A filter names mailboxes that are not known here. Folders are in the next list of the server. Labels are
/// nowhere before there is a message with them, so they are created.
fn find_missing(s: &Arc<Session>, account: &Arc<Account>, missing: Vec<String>) {
    let desk = s.filters.desk(account.id);
    let (session, id) = (s.clone(), account.id);
    let new: Vec<String> = {
        let mut created = lock(&desk.created);
        missing
            .into_iter()
            .filter(|name| created.insert(name.clone()))
            .collect()
    };
    if new.is_empty() {
        // The list of the server does not have them either.
        return;
    }
    account.mailboxes_changed();
    s.tasks.spawn(async move {
        for name in new.iter().filter_map(|name| name.strip_prefix("kw:")) {
            let req = CreateMailboxReq {
                account_id: id,
                parent_id: None,
                name: name.to_owned(),
                kind: MailboxKind::Label,
                color: None,
            };
            if let Err(e) = mailboxes::create(&session, req).await {
                tracing::info!(kind = ?e.kind, "a label that a filter uses could not be created");
            }
        }
        // By then the list should be here.
        tokio::time::sleep(session.pace(Duration::from_secs(10))).await;
        let desk = session.filters.desk(id);
        desk.wish();
    });
}
