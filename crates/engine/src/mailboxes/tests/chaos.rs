//! Mailboxes and mail change all the time, here and elsewhere, and the line is bad. When it is quiet again, both
//! sides have to have the same, and nothing may be lost that nobody has deleted.

use super::*;
use crate::actions::{apply, undo};
use pr_types::Flags;
use pr_types::api::{ActionReq, Coverage, ListReq, UndoReq};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use std::time::Duration;
use tokio::task::JoinSet;

async fn wild(style: Style, seed: u64, steps: usize) {
    let mut dice = StdRng::seed_from_u64(seed);
    // Nobody deletes mail for good, so everything has to be there at the end.
    let careful = seed % 4 < 2;
    let server = FakeServer::new(style).with(|o| {
        o.page = 5 + (seed % 20) as usize;
        o.poll = Duration::from_secs(4);
        o.silent_moves = seed.is_multiple_of(3);
        o.push = !seed.is_multiple_of(5);
    });
    for name in ["A", "A/B", "A/B/C", "D"] {
        server.create(name);
    }
    let places = server.mailboxes();
    let mut sent = 0;
    for _ in 0..dice.random_range(5..60) {
        server.deliver_at(
            places.choose(&mut dice).unwrap(),
            letter(sent),
            LONG_AGO + i64::from(sent),
        );
        sent += 1;
    }
    let mut b = Bench::idle(server).await;
    b.session.begin().await.unwrap();

    let mut log = Vec::new();
    let mut undoable = Vec::new();
    // What the user has asked for and not waited for.
    let mut running: JoinSet<(String, Result<()>)> = JoinSet::new();
    for step in 0..steps {
        let there = b.server.mailboxes();
        let place = there.choose(&mut dice).unwrap().clone();
        let message = b.server.messages(&place).choose(&mut dice).map(|m| m.id);
        let here = b.session.store.mailboxes().await.unwrap();
        let one = here.choose(&mut dice).cloned();
        let other = here.choose(&mut dice).cloned();
        let s = b.session.clone();
        let account = b.id;
        let what = dice.random_range(0..32);
        log.push(format!(
            "{step}: {what} {place} {message:?} {:?}",
            one.as_ref().map(|m| &m.name)
        ));
        let mut ask =
            |what: String, work: std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send>>| {
                running.spawn(async move { (what, work.await) });
            };
        match what {
            // The server and other devices.
            0..=3 => {
                if b.server.try_deliver(&place, letter(sent)).is_some() {
                    sent += 1;
                }
            }
            4 | 5 => {
                if let (Some(id), Some(to)) = (message, there.choose(&mut dice)) {
                    b.server.move_to(id, to);
                }
            }
            6 => {
                if let Some(id) = message {
                    b.server.flag(id, Flags::FLAGGED, Flags::SEEN);
                }
            }
            7 if !careful => message.into_iter().for_each(|id| b.server.delete(id)),
            8 if !careful && place.starts_with("Box") => b.server.drop_mailbox(&place),
            9 if there.len() < 14 => b.server.create(&format!("Box {step}")),
            10 if style == Style::Folders => b.server.renumber(&place),
            // The line.
            11 => {
                b.server.offline(true);
                tokio::time::sleep(Duration::from_millis(dice.random_range(0..30))).await;
            }
            12 | 13 => b.server.offline(false),
            14..=16 => {
                use ErrorKind::*;
                let calls = [
                    Call::Apply,
                    Call::Apply,
                    Call::Search,
                    Call::Fetch,
                    Call::Sync,
                    Call::List,
                    Call::Backfill,
                ];
                let kind = *[Network, Timeout, RateLimited, StateExpired, Protocol]
                    .choose(&mut dice)
                    .unwrap();
                let fault = if dice.random() {
                    Fault::Before(kind)
                } else {
                    Fault::After(kind)
                };
                b.server.fault(*calls.choose(&mut dice).unwrap(), fault);
            }
            17 if dice.random_bool(0.2) => b.restart().await,
            // The user.
            18 | 19 => {
                if let Some(action_id) = undoable.pop() {
                    ask(
                        "undo".into(),
                        Box::pin(async move { undo(&s, UndoReq { action_id }).await }),
                    );
                }
            }
            20 => {
                let kind = if dice.random() { FOLDER } else { LABEL };
                let parent_id = one.filter(|_| dice.random()).map(|m| m.id);
                let req = CreateMailboxReq {
                    account_id: account,
                    name: format!("New {step}"),
                    parent_id,
                    kind,
                    color: None,
                };
                ask(
                    format!("{req:?}"),
                    Box::pin(async move { create(&s, req).await.map(drop) }),
                );
            }
            21 | 22 => {
                let (Some(m), Some(parent)) = (one, other) else {
                    continue;
                };
                let req = if dice.random() {
                    renamed(m.id, &format!("Name {step}"))
                } else {
                    moved(m.id, parent.id)
                };
                ask(
                    format!("{req:?}"),
                    Box::pin(async move { update(&s, req).await.map(drop) }),
                );
            }
            23 => {
                let Some(m) = one else { continue };
                let req = UpdateMailboxReq {
                    synced: Some(!m.synced),
                    ..nothing(m.id)
                };
                ask(
                    format!("{req:?}"),
                    Box::pin(async move { update(&s, req).await.map(drop) }),
                );
            }
            24 | 25 => {
                let deletable: Vec<_> = here
                    .iter()
                    .filter(|m| m.can_delete && m.role.is_none())
                    .collect();
                let Some(m) = deletable.choose(&mut dice) else {
                    continue;
                };
                let (what, req) = (
                    format!("delete {:?}", m.name),
                    MailboxRef { mailbox_id: m.id },
                );
                ask(what, Box::pin(async move { delete(&s, req).await }));
            }
            26 if !careful => {
                let bins: Vec<_> = here
                    .iter()
                    .filter(|m| matches!(m.role, Some(MailboxRole::Trash | MailboxRole::Junk)))
                    .collect();
                let Some(m) = bins.choose(&mut dice) else {
                    continue;
                };
                let req = MailboxRef { mailbox_id: m.id };
                ask(
                    format!("empty {:?}", m.name),
                    Box::pin(async move { empty(&s, req).await }),
                );
            }
            _ => {
                let Some(m) = one else { continue };
                let view = View::Mailbox { mailbox_id: m.id };
                let req = ListReq {
                    view: view.clone(),
                    offset: 0,
                    limit: 50,
                    preview: false,
                };
                let page = crate::lists::list(&s, req).await.unwrap();
                let to = other.map_or(m.id, |m| m.id);
                let actions = [
                    Action::Star,
                    Action::MarkRead,
                    Action::Archive,
                    Action::Trash,
                    Action::MoveToInbox,
                    Action::Junk,
                    Action::Move { mailbox_id: to },
                    Action::Move { mailbox_id: to },
                    Action::AddLabel { mailbox_id: to },
                    Action::RemoveLabel { mailbox_id: to },
                    Action::DeleteForever,
                ];
                let action = actions.choose(&mut dice).cloned().unwrap();
                if careful && action == Action::DeleteForever {
                    continue;
                }
                let target = match page.items.choose(&mut dice) {
                    Some(row) if dice.random_bool(0.8) => Target::Threads {
                        ids: vec![row.id],
                        view: Some(view),
                    },
                    _ => Target::Everything {
                        view,
                        up_to: page.up_to,
                    },
                };
                log.push(format!("   {action:?} on {target:?}"));
                // Not everything can be done everywhere.
                match apply(&s, ActionReq { target, action }).await {
                    Ok(done) => undoable.extend(done.undo),
                    Err(e) => assert_ne!(e.kind, ErrorKind::Internal, "{e:?}"),
                }
            }
        }
        while let Some(done) = running.try_join_next() {
            let (what, result) = done.unwrap();
            log.push(format!("   done: {what}: {result:?}"));
            assert!(
                !matches!(&result, Err(e) if e.kind == ErrorKind::Internal),
                "{what}: {result:?}"
            );
        }
        if dice.random_bool(0.4) {
            tokio::time::sleep(Duration::from_millis(dice.random_range(0..20))).await;
        }
    }

    b.server.heal();
    b.account().wake();
    while let Some(done) = running.join_next().await {
        let (what, result) = done.unwrap();
        log.push(format!("   done: {what}: {result:?}"));
        assert!(
            !matches!(&result, Err(e) if e.kind == ErrorKind::Internal),
            "{what}: {result:?}"
        );
    }
    let last = log.split_off(log.len().saturating_sub(80)).join("\n");
    println!("{style:?}, seed {seed}\n{last}");
    assert!(b.session.mailboxes.doomed.all().is_empty());
    // Only what is kept here can be compared.
    for m in b
        .session
        .store
        .mailboxes()
        .await
        .unwrap()
        .iter()
        .filter(|m| !m.synced)
    {
        let req = UpdateMailboxReq {
            synced: Some(true),
            ..nothing(m.id)
        };
        match set(&b, req).await {
            Err(e) => assert_eq!(e.kind, ErrorKind::NotFound, "{e:?}"),
            Ok(m) => assert!(m.synced),
        }
    }
    b.settled().await;
    if careful {
        let there: BTreeSet<String> = everywhere(&b.server)
            .into_iter()
            .map(|(subject, _)| subject)
            .collect();
        let lost: Vec<_> = (0..sent)
            .map(|n| format!("Letter {n}"))
            .filter(|s| !there.contains(s))
            .collect();
        assert!(lost.is_empty(), "{lost:?}\n{}", b.server.journal());
    }
    // Nothing goes on that should have ended.
    for m in b.session.store.mailboxes().await.unwrap() {
        // The last piece may just be on its way.
        b.until(&format!("{} is complete", m.name), async || {
            let req = ListReq {
                view: View::Mailbox { mailbox_id: m.id },
                offset: 0,
                limit: 1,
                preview: true,
            };
            let page = crate::lists::list(&b.session, req).await.unwrap();
            page.coverage == Coverage::Complete
        })
        .await;
    }
}

/// `SEED` and `SEEDS` choose others, or more of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_lost_and_both_sides_agree_after_any_chaos() {
    let number = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let from = number("SEED").unwrap_or(0);
    for seed in from..from + number("SEEDS").unwrap_or(8) {
        wild(BOTH[seed as usize % 2], seed, 70).await;
    }
}
