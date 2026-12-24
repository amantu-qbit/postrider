//! What can happen in the middle: a part of an answer does not arrive, or somebody else does
//! something between two of our steps.

use crate::support::front::{Front, Instead, Looks};
use crate::support::raw::{Raw, assert_same};
use crate::support::store::Store;
use crate::support::{catch_up, mail, now, provider_behind, sync, user, with_id};
use pr_testbed::Testbed;
use pr_types::{ErrorKind, Flags, MailProvider, RemoteOp, RemoteRef};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A server that can be told to fail, by a rule that sees each call.
async fn front(
    tb: &Testbed,
    fails: fn(&str, &Value) -> Option<Instead>,
) -> (Front, Arc<AtomicBool>) {
    let is_broken = Arc::new(AtomicBool::new(false));
    let broken = is_broken.clone();
    let rule = move |method: &str, arguments: &mut Value| {
        broken
            .load(Ordering::SeqCst)
            .then(|| fails(method, arguments))?
    };
    (
        Front::new(
            tb,
            Looks {
                rule: Mutex::new(Box::new(rule)),
                ..Looks::default()
            },
        )
        .await,
        is_broken,
    )
}

/// A new message is described and an updated one is not. Before the next try the new one is
/// destroyed, and then the server does not mention it any more.
#[tokio::test(flavor = "multi_thread")]
async fn half_a_step() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jhalf");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.mailboxes().await["Inbox"].clone();
    let old = raw.import(&mail("Old", ""), &[&inbox], &[], None).await;
    let (front, is_broken) = front(&tb, |method, arguments| {
        // Nothing is described along with the changes. Asked again, the new one is, whole. Of the
        // updated one, only what can change would be of interest.
        let is_whole = arguments["properties"]
            .as_array()
            .is_some_and(|p| p.contains(&json!("preview")));
        let error = || Instead::Answer("error", json!({ "type": "serverUnavailable" }));
        (method == "Email/get" && !(arguments["ids"].is_array() && is_whole)).then(error)
    })
    .await;
    let (p, store) = (provider_behind(&tb, &user, &front), Store::default());
    let scope = catch_up(&p, &store).await;

    let new = raw.import(&mail("New", ""), &[&inbox], &[], None).await;
    raw.set(json!({ "update": { (old.as_str()): { "keywords/$flagged": true } } }))
        .await;
    is_broken.store(true, Ordering::SeqCst);
    assert_eq!(
        sync(&p, &store, &scope).await.unwrap_err().kind,
        ErrorKind::Network
    );
    raw.destroy(&[new]).await;
    is_broken.store(false, Ordering::SeqCst);
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
}

/// Every time we are about to delete what is in the trash, another client takes a message out of it.
/// Not at the same time but just before that, because Stalwart does not check the condition and make
/// the change in one step: 3 times out of 80 it told one client that a message was moved and the
/// other that it was deleted.
#[tokio::test(flavor = "multi_thread")]
async fn mail_is_taken_out_of_the_trash_while_it_is_emptied() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jrescue");
    let raw = Arc::new(Raw::new(&tb, &user).await);
    let boxes = raw.mailboxes().await;
    let (inbox, trash) = (boxes["Inbox"].clone(), boxes["Deleted Items"].clone());
    let mails: Vec<_> = (0..30)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - n)))
        .collect();
    raw.import_all(&mails, &[&trash], &[]).await;

    let saved = Arc::new(Mutex::new(BTreeSet::new()));
    let (other, all, from) = (raw.clone(), saved.clone(), trash.clone());
    let rule = move |method: &str, arguments: &mut Value| {
        let mut saved = all.lock().unwrap();
        if method == "Email/set" && saved.len() < 5 {
            let id = arguments["destroy"][saved.len()]
                .as_str()
                .unwrap()
                .to_owned();
            let patch = json!({ (format!("mailboxIds/{from}")): null, (format!("mailboxIds/{inbox}")): true });
            let update = other.set(json!({ "update": { (id.as_str()): patch } }));
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(update));
            saved.insert(id);
        }
        None
    };
    let front = Front::new(
        &tb,
        Looks {
            rule: Mutex::new(Box::new(rule)),
            ..Looks::default()
        },
    )
    .await;
    let p = provider_behind(&tb, &user, &front);
    let outcome = p
        .apply(
            RemoteOp::EmptyMailbox {
                mailbox: trash,
                received_until: now(),
                last_uid: None,
            },
            false,
        )
        .await;
    let outcome = outcome.unwrap();
    assert!(
        outcome.failed.is_empty() && outcome.missing.is_empty(),
        "{outcome:?}"
    );
    let left: BTreeSet<String> = raw.everything().await.into_keys().collect();
    assert_eq!((left.len(), &left), (5, &*saved.lock().unwrap()));
}

/// Stalwart refuses with `forbidden` what another client is changing at the same moment, and with it
/// the rest of the call. That passes, but not if it really is forbidden.
#[tokio::test(flavor = "multi_thread")]
async fn two_clients_change_the_same_messages() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jcontested");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, trash) = (boxes["Inbox"].as_str(), boxes["Deleted Items"].as_str());
    let mails: Vec<_> = (0..4)
        .map(|n| (mail(&format!("Mail {n}"), ""), None))
        .collect();
    let ids = raw.import_all(&mails, &[inbox, trash], &[]).await;
    let refs: Vec<_> = ids.iter().cloned().map(RemoteRef::Id).collect();

    let refusals = Arc::new(AtomicUsize::new(0));
    let left = refusals.clone();
    let rule = move |method: &str, arguments: &mut Value| {
        let again = |n: usize| n.checked_sub(1);
        if !method.ends_with("/set")
            || left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, again)
                .is_err()
        {
            return None;
        }
        let e = json!({ "type": "forbidden", "description": "Another process modified this, please try again." });
        let all = |ids: Vec<String>| {
            ids.into_iter()
                .map(|id| (id, e.clone()))
                .collect::<serde_json::Map<_, _>>()
        };
        let updated = arguments["update"]
            .as_object()
            .map(|u| all(u.keys().cloned().collect()));
        let text = |id: &Value| id.as_str().unwrap().to_owned();
        let destroyed = arguments["destroy"]
            .as_array()
            .map(|ids| all(ids.iter().map(text).collect()));
        let method = if method == "Email/set" {
            "Email/set"
        } else {
            "Mailbox/set"
        };
        Some(Instead::Answer(
            method,
            json!({ "notUpdated": updated, "notDestroyed": destroyed }),
        ))
    };
    let front = Front::new(
        &tb,
        Looks {
            rule: Mutex::new(Box::new(rule)),
            ..Looks::default()
        },
    )
    .await;
    let p = provider_behind(&tb, &user, &front);
    let apply = async |refused: usize, op: RemoteOp<'_>| {
        refusals.store(refused, Ordering::SeqCst);
        let outcome = p.apply(op, false).await;
        (outcome, refusals.swap(0, Ordering::SeqCst))
    };

    let flag = || RemoteOp::SetFlags {
        refs: refs.clone(),
        add: Flags::FLAGGED,
        remove: Flags::empty(),
    };
    let (outcome, left) = apply(3, flag()).await;
    assert_eq!((outcome.unwrap().failed.len(), left), (0, 0));
    assert!(
        raw.everything()
            .await
            .values()
            .all(|m| m.flags == Flags::FLAGGED)
    );
    let (outcome, left) = apply(100, flag()).await;
    let failed = outcome.unwrap().failed;
    assert!(failed.len() == 4 && failed.iter().all(|(_, e)| e.kind == ErrorKind::Permission));
    assert!(left > 90, "tried {} times", 100 - left);

    let rename = |to: &str| RemoteOp::RenameMailbox {
        mailbox: trash.into(),
        name: to.into(),
        parent: None,
    };
    let (outcome, _) = apply(2, rename("Bin")).await;
    assert_eq!(outcome.unwrap().mailbox.unwrap().path, ["Bin"]);
    assert_eq!(
        apply(100, rename("Basket")).await.0.unwrap_err().kind,
        ErrorKind::Permission
    );

    let empty = || RemoteOp::EmptyMailbox {
        mailbox: trash.into(),
        received_until: now() + 5,
        last_uid: None,
    };
    let (outcome, left) = apply(100, empty()).await;
    assert_eq!(outcome.unwrap().failed.len(), 4);
    assert!(left > 90, "tried {} times", 100 - left);
    let (outcome, _) = apply(3, empty()).await;
    assert!(outcome.unwrap().failed.is_empty());
    assert!(
        raw.everything()
            .await
            .values()
            .all(|m| m.mailboxes.iter().eq([inbox]))
    );
}

/// A server that cannot divide what has changed (RFC 8621, 4.3), after a long time away. This is
/// too much for one commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_is_too_large() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jundivided");
    let raw = Raw::new(&tb, &user).await;
    let (front, is_broken) = front(&tb, |method, arguments| {
        let error = || Instead::Answer("error", json!({ "type": "cannotCalculateChanges" }));
        (method == "Email/changes" && !arguments["maxChanges"].is_null()).then(error)
    })
    .await;
    let (p, store) = (provider_behind(&tb, &user, &front), Store::default());
    let scope = catch_up(&p, &store).await;
    is_broken.store(true, Ordering::SeqCst);

    let mails: Vec<Vec<u8>> = (0..1200)
        .map(|n| with_id(&format!("{n}.{}", user.name), &format!("Mail {n}"), ""))
        .collect();
    let mails: Vec<(&[u8], &[&str], i64)> = mails
        .iter()
        .map(|m| (m.as_slice(), &[][..], now()))
        .collect();
    tb.imap(&user).append_all("INBOX", &mails);
    // Two of three parts get into the store, and one of their messages is destroyed after that.
    store.lock().fail_after = Some(2);
    assert_eq!(
        sync(&p, &store, &scope).await.unwrap_err().kind,
        ErrorKind::Storage
    );
    assert_eq!(store.len(), 1000);
    let gone = store.lock().rows.keys().next().unwrap().clone();
    raw.destroy(&[gone]).await;
    store.lock().fail_after = None;
    let report = sync(&p, &store, &scope).await.unwrap();
    assert_eq!((report.added, report.removed), (1199, 1));
    assert_same(&store, &raw.everything().await);

    // After that there is nothing left to ask about.
    let before = front.requests();
    sync(&p, &store, &scope).await.unwrap();
    assert!(
        front.requests() - before <= 2,
        "{} requests",
        front.requests() - before
    );
}
