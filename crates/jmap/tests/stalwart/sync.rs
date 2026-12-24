//! The first sync, reading what was there before, and following changes.

use crate::support::raw::{Raw, assert_same, assert_same_in, assert_same_over_imap};
use crate::support::store::Store;
use crate::support::{
    arrive, assert_quiet, backfill, catch_up, find, look, mail, now, provider, scope_of, sync,
    user, with_id,
};
use bytes::Bytes;
use pr_testbed::Testbed;
use pr_testbed::generate::{Mailbox, Options};
use pr_types::{ErrorKind, Flags, MailProvider, RemoteOp, RemoteRef, SyncScope, SyncState};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn an_account_with_all_kinds_of_mail() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsync");
    let mut options = Options::new(11, now(), 700).owner(&user.name);
    options.broken = true;
    tb.fill(&user, &Mailbox::new(options));
    let (p, store) = (provider(&tb, &user), Store::default());

    let scope = look(&p, &store).await;
    let report = p.sync(&scope, &store.context(&scope)).await.unwrap();
    assert!(
        report.added >= 40 && report.added <= 50 && !report.more,
        "one screen: {report:?}"
    );
    let inbox = store
        .lock()
        .mailboxes
        .values()
        .find(|m| m.path == ["Inbox"])
        .unwrap()
        .remote_id
        .clone();
    assert!(
        store
            .lock()
            .rows
            .values()
            .all(|r| r.mailboxes.contains(&inbox))
    );

    catch_up(&p, &store).await;
    let raw = Raw::new(&tb, &user).await;
    assert_same(&store, &raw.everything().await);
    assert_same_over_imap(&tb, &user, &store);
    let upserts = store.lock().upserts;
    assert!(upserts <= store.len() + 50, "read twice: {upserts}");

    assert_quiet(&p, &store, &scope).await;
    raw.import(&mail("One more", ""), &[&inbox], &[], None)
        .await;
    let state = store.lock().state.clone();
    assert!(
        p.changed(&[(scope.clone(), state)])
            .await
            .unwrap()
            .iter()
            .eq([&scope.id])
    );
    let report = sync(&p, &store, &scope).await.unwrap();
    assert_eq!((report.added, report.updated, report.removed), (1, 0, 0));
    assert_same(&store, &raw.everything().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_another_client_does() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jother");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, junk) = (boxes["Inbox"].as_str(), boxes["Junk Mail"].as_str());
    let mails: Vec<_> = (0..12)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(1_700_000_000 + n)))
        .collect();
    let ids = raw.import_all(&mails, &[inbox], &[]).await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let scope = catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);

    raw.update(
        &ids[0],
        json!({ "keywords/$seen": true, "keywords/$forwarded": true }),
    )
    .await;
    raw.update(&ids[1], json!({ "keywords/holiday": true }))
        .await;
    raw.update(
        &ids[2],
        json!({ (format!("mailboxIds/{inbox}")): null, (format!("mailboxIds/{junk}")): true }),
    )
    .await;
    raw.update(&ids[3], json!({ (format!("mailboxIds/{junk}")): true }))
        .await;
    raw.destroy(&ids[4..6]).await;
    // Mail in a mailbox nobody has heard of, and in one below it.
    let new = raw.create_mailbox("Projects / 2026", None).await;
    let below = raw.create_mailbox("Übung", Some(&new)).await;
    raw.import(&mail("In a new folder", ""), &[&new], &["$seen"], None)
        .await;
    raw.update(&ids[6], json!({ "mailboxIds": { (below.as_str()): true } }))
        .await;
    let report = sync(&p, &store, &scope).await.unwrap();
    assert_eq!((report.added, report.updated, report.removed), (1, 5, 2));
    assert_same(&store, &raw.everything().await);
    let known = store.lock().mailboxes[&below].clone();
    assert_eq!(
        (known.path, known.parent),
        (
            vec!["Projects / 2026".to_owned(), "Übung".to_owned()],
            Some(new.clone())
        )
    );
    assert_eq!(
        store.lock().rows[&ids[0]].flags,
        Flags::SEEN | Flags::FORWARDED
    );

    // The engine does not name the new ones yet, and more arrives.
    raw.import(&mail("Another one there", ""), &[&new], &[], None)
        .await;
    raw.update(
        &ids[1],
        json!({ "keywords/holiday": null, "keywords/$seen": true }),
    )
    .await;
    p.sync(&scope, &store.context(&scope)).await.unwrap();
    assert_same(&store, &raw.everything().await);
    let scope = look(&p, &store).await;
    raw.import(&mail("And another", ""), &[&new], &[], None)
        .await;
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert_quiet(&p, &store, &scope).await;

    // A mailbox disappears together with its mail, except what is also elsewhere.
    raw.update(&ids[7], json!({ (format!("mailboxIds/{below}")): true }))
        .await;
    let gone = json!({ "destroy": [below], "onDestroyRemoveEmails": true });
    let done = raw.call("Mailbox/set", gone).await;
    assert_eq!(done["destroyed"][0], below, "{done}");
    sync(&p, &store, &scope).await.unwrap();
    let truth = raw.everything().await;
    assert!(!truth.contains_key(&ids[6]) && truth.contains_key(&ids[7]));
    assert_same(&store, &truth);
    assert!(backfill(&p, &store, &scope).await.unwrap().done);
    assert_same(&store, &truth);
}

/// Labels that are keywords are not in the list of the mailboxes. The engine learns of them from a
/// sync, and names them from then on as if they were.
#[tokio::test(flavor = "multi_thread")]
async fn labels_that_are_keywords() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jkeywords");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let old = raw.create_mailbox("Old", None).await;
    let mails: Vec<_> = (0..9)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(1_700_000_000 + n)))
        .collect();
    let mut ids = raw.import_all(&mails[..4], &[&inbox], &["work"]).await;
    ids.extend(raw.import_all(&mails[4..], &[&old], &["work"]).await);
    let (p, store) = (provider(&tb, &user), Store::default());
    catch_up(&p, &store).await;
    let scope = look(&p, &store).await;
    assert!(scope.mailboxes.contains(&"kw:work".to_owned()));
    assert_quiet(&p, &store, &scope).await;
    assert_quiet(&provider(&tb, &user), &store, &scope).await;

    // Whatever disappears, disappears from the label as well.
    raw.destroy(&ids[..1]).await;
    raw.update(
        &ids[1],
        json!({ "keywords/work": null, "keywords/new": true }),
    )
    .await;
    raw.update(&ids[4], json!({ "mailboxIds": { (inbox.as_str()): true } }))
        .await;
    let done = raw
        .call(
            "Mailbox/set",
            json!({ "destroy": [old], "onDestroyRemoveEmails": true }),
        )
        .await;
    assert_eq!(done["destroyed"][0], old.as_str());
    let scope = look(&p, &store).await;
    assert_eq!(
        store.len(),
        9,
        "the label holds them until the server says that they are gone"
    );
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert_eq!(store.len(), 4);
    raw.destroy(&ids[1..2]).await;
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert_quiet(&p, &store, &scope).await;

    // The same when it is found out by asking what is there.
    raw.destroy(&ids[2..3]).await;
    store.forget_state();
    catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn conversations_that_become_one() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jmerge");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let first = raw
        .import(
            &with_id("m1@merge.test", "First", ""),
            &[&inbox],
            &["$flagged"],
            None,
        )
        .await;
    let second = raw
        .import(
            &with_id("m2@merge.test", "Second", ""),
            &[&inbox],
            &[],
            None,
        )
        .await;
    let scope = catch_up(&p, &store).await;
    let thread = |id: &String| store.lock().rows[id].thread.clone();
    assert_ne!(thread(&first), thread(&second));

    // Its subject has to be the same for Stalwart to believe it.
    let joining = with_id(
        "m3@merge.test",
        "Re: Second",
        "References: <m1@merge.test> <m2@merge.test>\r\n",
    );
    raw.import(&joining, &[&inbox], &[], None).await;
    let joining = with_id(
        "m4@merge.test",
        "Re: First",
        "References: <m1@merge.test> <m2@merge.test> <m3@merge.test>\r\n",
    );
    raw.import(&joining, &[&inbox], &[], None).await;
    // The server takes its time.
    for attempt in 0.. {
        let truth = arrive(&p, &store, &scope, &raw).await;
        assert_same(&store, &truth);
        let threads: BTreeSet<_> = truth.values().map(|t| &t.thread).collect();
        if threads.len() < 4 {
            break;
        }
        assert!(attempt < 50, "nothing has been merged: {truth:#?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Stalwart joins them a moment after it has answered. So a message can have another id before it is
/// described, or right after.
#[tokio::test(flavor = "multi_thread")]
async fn conversations_are_joined_during_a_sync() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jjoin");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let scope = catch_up(&p, &store).await;
    for round in 0..10 {
        let mail = |n: usize| {
            let refs: String = (0..n)
                .map(|n| format!(" <{round}.{n}@join.test>"))
                .collect();
            let refs = format!("References:{refs}\r\n");
            let is_last = n % 4 == 3;
            let more = if is_last { refs.as_str() } else { "" };
            (
                with_id(&format!("{round}.{n}@join.test"), "Plan", more),
                None,
            )
        };
        let mails: Vec<_> = (0..12).map(mail).collect();
        let to = [inbox.as_str()];
        let importing = raw.import_all(&mails, &to, &[]);
        let keep_syncing = async {
            loop {
                sync(&p, &store, &scope).await.unwrap();
            }
        };
        tokio::select! {
            ids = importing => assert_eq!(ids.len(), 12),
            () = keep_syncing => {}
        }
        // Under load, Stalwart has been seen to show joined messages before it mentioned them as changes.
        // It has to mention them in the end.
        for _ in 0..30 {
            let truth = arrive(&p, &store, &scope, &raw).await;
            let ours: BTreeSet<_> = store.lock().rows.keys().cloned().collect();
            if truth.keys().eq(&ours) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let truth = arrive(&p, &store, &scope, &raw).await;
        assert_same(&store, &truth);
        assert_eq!(truth.len(), 12 * (round + 1), "none is missing");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_that_is_of_no_use_any_more() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jexpired");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let mails: Vec<_> = (0..700)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(1_700_000_000 + n / 50)))
        .collect();
    let ids = raw.import_all(&mails, &[&inbox], &[]).await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let scope = catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);

    let stored = store.lock().state.clone().unwrap();
    let with = |member: &str, value: &str| {
        let mut state: Value = serde_json::from_slice(&stored.0).unwrap();
        state[member] = value.into();
        Some(SyncState(state.to_string().into_bytes()))
    };
    for bad in [
        with("email", "rubbish"),
        with("account", "x"),
        Some(SyncState(vec![1])),
    ] {
        store.lock().state = bad.clone();
        let commits = store.lock().commits;
        assert_eq!(
            sync(&p, &store, &scope).await.unwrap_err().kind,
            ErrorKind::StateExpired,
            "{bad:?}"
        );
        assert_eq!(store.lock().commits, commits);
        assert_eq!(p.changed(&[(scope.clone(), bad)]).await.unwrap().len(), 1);
    }
    // An unreadable state of the mailboxes is not worth starting over for.
    store.lock().state = with("mailbox", "rubbish");
    sync(&p, &store, &scope).await.unwrap();

    // What was deleted meanwhile is found by asking what is there, whenever it was received.
    raw.destroy(&[&ids[..3], &ids[300..400], &ids[697..]].concat())
        .await;
    raw.import(&mail("New", ""), &[&inbox], &[], Some(1_700_000_005))
        .await;
    store.forget_state();
    let upserts = store.lock().upserts;
    catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);
    assert_eq!(store.lock().removals, 106);
    assert!(store.lock().upserts - upserts <= 595 + 50);
}

#[tokio::test(flavor = "multi_thread")]
async fn mailboxes_that_are_not_kept_here() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "joff");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, junk) = (boxes["Inbox"].as_str(), boxes["Junk Mail"].as_str());
    let archive = raw.create_mailbox("Old things", None).await;
    let some = |what: &str, n: i64, from: i64| -> Vec<_> {
        (0..n)
            .map(|n| (mail(&format!("{what} {n}"), ""), Some(from + n)))
            .collect()
    };
    raw.import_all(&some("Inbox", 60, 1_700_000_000), &[inbox], &[])
        .await;
    let junk_ids = raw
        .import_all(&some("Junk", 30, 1_600_000_000), &[junk], &[])
        .await;
    let old_ids = raw
        .import_all(&some("Old", 300, 1_500_000_000), &[&archive], &[])
        .await;
    raw.import_all(&some("Both", 5, 1_650_000_000), &[inbox, junk], &[])
        .await;

    let (p, store) = (provider(&tb, &user), Store::default());
    let all = p.list_mailboxes().await.unwrap();
    store.learn(&all);
    let without = |off: &[&str]| {
        let kept: Vec<_> = all
            .iter()
            .filter(|m| !off.contains(&m.remote_id.as_str()))
            .cloned()
            .collect();
        scope_of(&p, &kept)
    };
    let full = without(&[]);
    let scope = without(&[junk, &archive]);
    sync(&p, &store, &scope).await.unwrap();
    backfill(&p, &store, &scope).await.unwrap();
    assert_eq!(store.len(), 65);
    let check = async |scope: &pr_types::SyncScope| {
        assert_same_in(&store, &raw.everything().await, &scope.mailboxes);
    };
    check(&scope).await;

    // Out of a mailbox that is not kept, in to one, and changes to what we do not see.
    raw.update(&junk_ids[0], json!({ "mailboxIds": { inbox: true } }))
        .await;
    raw.update(&junk_ids[1], json!({ "keywords/$seen": true }))
        .await;
    let one = store
        .lock()
        .rows
        .values()
        .find(|r| r.mailboxes.len() == 1)
        .unwrap()
        .id
        .clone();
    raw.update(&one, json!({ "mailboxIds": { junk: true } }))
        .await;
    sync(&p, &store, &scope).await.unwrap();
    check(&scope).await;
    assert_eq!(
        store.lock().rows[&one].mailboxes,
        BTreeSet::from([junk.to_owned()]),
        "it has left the inbox"
    );
    assert_eq!(store.len(), 66);

    // Switched on, a mailbox is filled, and only that one.
    let upserts = store.lock().upserts;
    let with_junk = without(&[&archive]);
    sync(&p, &store, &with_junk).await.unwrap();
    backfill(&p, &store, &with_junk).await.unwrap();
    check(&with_junk).await;
    assert_eq!(
        store.lock().upserts - upserts,
        35,
        "29 in junk, 5 in both, one was moved there"
    );

    // Off again, and mail is deleted there that is still in the store.
    sync(&p, &store, &scope).await.unwrap();
    raw.destroy(&junk_ids[5..10]).await;
    raw.import_all(&some("More junk", 5, 1_600_000_500), &[junk], &[])
        .await;
    sync(&p, &store, &scope).await.unwrap();
    check(&scope).await;
    sync(&p, &store, &full).await.unwrap();
    raw.destroy(&old_ids[100..110]).await;
    backfill(&p, &store, &full).await.unwrap();
    sync(&p, &store, &full).await.unwrap();
    assert_same(&store, &raw.everything().await);
}

/// The changes since a state do not mention what was created and destroyed since then. If the store
/// knows about it from somewhere else, somebody has to say that it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn mail_that_comes_and_goes_between_two_syncs() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jfleeting");
    let raw = Raw::new(&tb, &user).await;
    let (inbox, junk) = (
        raw.inbox().await,
        raw.mailboxes().await["Junk Mail"].clone(),
    );
    raw.import_all(&[(mail("Old", ""), Some(1_600_000_000))], &[&junk], &[])
        .await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let mailboxes = p.list_mailboxes().await.unwrap();
    store.learn(&mailboxes);
    let all = scope_of(&p, &mailboxes);
    let mut without_junk = all.clone();
    without_junk.mailboxes.retain(|m| *m != junk);
    sync(&p, &store, &without_junk).await.unwrap();
    backfill(&p, &store, &without_junk).await.unwrap();

    // A page that is newer than the last sync.
    let news: Vec<_> = (0..4)
        .map(|n| (mail(&format!("New {n}"), ""), Some(1_600_000_001)))
        .collect();
    let ids = raw.import_all(&news, &[&junk], &[]).await;
    backfill(&p, &store, &all).await.unwrap();
    raw.destroy(&ids[..2]).await;
    sync(&p, &store, &all).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert_eq!(store.len(), 3);

    // Messages the store learns about without a sync: our own, and those a search has found.
    let keep = async |id: &str| find(&p, &store, &all, id).await;
    let found = raw.import(&mail("Found", ""), &[&inbox], &[], None).await;
    keep(&found).await;
    let new_draft = async || -> String {
        let text = Bytes::from(mail("Draft", ""));
        let draft = RemoteOp::Append {
            mailbox: inbox.clone(),
            message: &text,
            flags: Flags::DRAFT,
            received_at: None,
            message_id: "draft@test.example".into(),
            replace: None,
        };
        let Some(RemoteRef::Id(draft)) = p.apply(draft, false).await.unwrap().created else {
            panic!()
        };
        keep(&draft).await;
        draft
    };
    let draft = new_draft().await;
    // Another one stays.
    let stays = raw.import(&mail("Stays", ""), &[&inbox], &[], None).await;
    keep(&stays).await;
    raw.destroy(&[found, draft]).await;
    assert_eq!(store.len(), 6);
    let report = sync(&p, &store, &all).await.unwrap();
    assert_eq!((report.added, report.removed), (1, 2));
    assert_same(&store, &raw.everything().await);
    let commits = store.lock().commits;
    sync(&p, &store, &all).await.unwrap();
    assert_eq!(store.lock().commits, commits);

    // Stored on the way out and finished on another device, so that nobody is left who knows.
    let draft = new_draft().await;
    raw.destroy(&[draft]).await;
    raw.import(&mail("New", ""), &[&inbox], &[], None).await;
    assert_eq!(store.len(), 5);
    let p = provider(&tb, &user);
    let report = sync(&p, &store, &all).await.unwrap();
    assert_eq!((report.added, report.removed), (1, 0));
    assert_same(&store, &raw.everything().await);
}

/// Far more messages with the same time than fit on a page, reading interrupted after every
/// single batch, and mail that comes and goes meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_all_the_time() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jstop");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let same_second = 1_700_000_000;
    let mails: Vec<_> = (0..1500)
        .map(|n| {
            let at = match n {
                0..200 => same_second + 100 + n,
                200..1300 => same_second,
                _ => same_second - n,
            };
            (mail(&format!("Mail {n}"), ""), at)
        })
        .collect();
    let mails: Vec<(&[u8], &[&str], i64)> = mails
        .iter()
        .map(|(raw, at)| (raw.as_slice(), &[][..], *at))
        .collect();
    tb.imap(&user).append_all("INBOX", &mails);
    let mut ids: Vec<(i64, String)> = raw
        .everything()
        .await
        .into_iter()
        .map(|(id, m)| (-m.received_at, id))
        .collect();
    ids.sort();
    let store = Store::default();
    let mut round = 0;
    let scope = look(&provider(&tb, &user), &store).await;
    loop {
        // Each time as if the program had been started anew.
        let p = provider(&tb, &user);
        store.lock().fail_after = Some(1);
        let error = match p.sync(&scope, &store.context(&scope)).await {
            Ok(_) => p
                .backfill(&scope, &store.context(&scope))
                .await
                .map(|r| r.done),
            Err(e) => Err(e),
        };
        match error {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => assert_eq!(e.kind, ErrorKind::Storage),
        }
        round += 1;
        assert!(round < 100);
        if round < 12 {
            // One before the place, one after it, one in the middle of the second.
            let gone = [round * 3, 700 + round * 5, 1499 - round * 60].map(|n| ids[n].1.clone());
            raw.destroy(&gone).await;
            for at in [now(), same_second, same_second - 1000] {
                raw.import(&mail("Late", ""), &[&inbox], &[], Some(at))
                    .await;
            }
        }
    }
    store.lock().fail_after = None;
    let p = provider(&tb, &user);
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert!(round > 5, "only {round} interruptions");
}

/// Mail that nobody has read is not lost when it leaves its mailbox in the wrong moment.
#[tokio::test(flavor = "multi_thread")]
async fn mail_that_leaves_a_mailbox_before_it_is_read() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jleaves");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, junk) = (boxes["Inbox"].as_str(), boxes["Junk Mail"].as_str());
    let other = raw.create_mailbox("Other", None).await;
    let mails: Vec<_> = (0..6)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - 1000 * n)))
        .collect();
    let ids = raw.import_all(&mails, &[junk, &other], &[]).await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let all = look(&p, &store).await;
    let less = SyncScope {
        mailboxes: all
            .mailboxes
            .iter()
            .filter(|m| **m != junk && **m != other)
            .cloned()
            .collect(),
        ..all.clone()
    };
    let step = async |scope: &SyncScope, backfill_first: bool| {
        if backfill_first {
            backfill(&p, &store, scope).await.unwrap();
        }
        sync(&p, &store, scope).await.unwrap();
        backfill(&p, &store, scope).await.unwrap();
    };
    step(&less, false).await;
    assert_eq!(store.len(), 0);

    // It moves, and then its mailbox is switched on and filled before anybody asks for changes.
    let to_inbox =
        |id: &String| json!({ "update": { (id.as_str()): { "mailboxIds": { (inbox): true } } } });
    raw.set(to_inbox(&ids[0])).await;
    step(&all, true).await;
    assert_same(&store, &raw.everything().await);
    // From here on, updates are about mail that is known.
    let state = String::from_utf8(store.lock().state.clone().unwrap().0).unwrap();
    assert!(!state.contains("unsettled"), "{state}");

    // The same with a mailbox that is switched off and then deleted.
    step(&less, false).await;
    let new = raw
        .import(&mail("While it was off", ""), &[&other], &[], None)
        .await;
    step(&less, false).await;
    raw.set(to_inbox(&new)).await;
    let done = raw
        .call(
            "Mailbox/set",
            json!({ "destroy": [other], "onDestroyRemoveEmails": true }),
        )
        .await;
    assert_eq!(done["destroyed"][0], other.as_str());
    look(&p, &store).await;
    step(&less, true).await;
    assert!(store.lock().rows.contains_key(&new));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_last_years() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsince");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let mails: Vec<_> = (0..400)
        .map(|n| {
            (
                mail(&format!("Mail {n}"), ""),
                Some(1_600_000_000 + n * 100_000),
            )
        })
        .collect();
    raw.import_all(&mails, &[&inbox], &[]).await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let since = |t: Option<i64>| *store.oldest_wanted.lock().unwrap() = t;
    since(Some(1_600_000_000 + 300 * 100_000));
    let scope = catch_up(&p, &store).await;
    assert_eq!(store.len(), 100);
    since(Some(1_600_000_000 + 200 * 100_000));
    catch_up(&p, &store).await;
    let upserts = store.lock().upserts;
    assert_eq!(
        (store.len(), upserts),
        (200, 250),
        "only what was missing is read, after the first screen"
    );
    // Changes to old mail are none of our business, and neither is old mail that arrives.
    raw.import(&mail("Old", ""), &[&inbox], &[], Some(1_600_000_001))
        .await;
    sync(&p, &store, &scope).await.unwrap();
    assert_eq!(store.len(), 200);
    since(None);
    catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);
}
