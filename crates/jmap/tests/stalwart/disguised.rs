//! Servers that are not like Stalwart: with other limits, other habits and rare errors.

use crate::content::Sink;
use crate::support::front::{Front, Instead, Looks};
use crate::support::raw::{Raw, assert_same, assert_same_over_imap};
use crate::support::store::Store;
use crate::support::{
    backfill, catch_up, find, look, mail, now, provider_behind as provider, sync, user, with_id,
};
use bytes::Bytes;
use pr_testbed::Testbed;
use pr_types::{
    ContentRequest, Envelope, ErrorKind, Flags, MailProvider, MailSubmitter, OpOutcome, Priority,
    RemoteOp, RemoteQuery, RemoteRef,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn done(outcome: &OpOutcome) {
    assert!(
        outcome.missing.is_empty() && outcome.failed.is_empty(),
        "{outcome:?}"
    );
}

const CORE: &str = "urn:ietf:params:jmap:core";

/// What an account goes through, compared with the server after each step.
async fn live(tb: &Testbed, looks: Looks) -> Front {
    let user = user(tb, "jlive");
    let raw = Raw::new(tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, junk) = (boxes["Inbox"].as_str(), boxes["Junk Mail"].as_str());
    // Several in each second, and more than one screen.
    let mails: Vec<_> = (0..70)
        .map(|n| {
            (
                mail(&format!("Mail {}", n % 9), ""),
                Some(now() - 1000 * (n / 7)),
            )
        })
        .collect();
    let ids = raw.import_all(&mails, &[inbox], &["$seen", "blue"]).await;
    let front = Front::new(tb, looks).await;
    let (p, store) = (provider(tb, &user, &front), Store::default());
    let check = async || {
        catch_up(&p, &store).await;
        assert_same(&store, &raw.everything().await);
    };
    check().await;

    let changed: serde_json::Map<_, _> = ids[..40]
        .iter()
        .map(|id| (id.clone(), json!({ "keywords/$flagged": true })))
        .collect();
    raw.set(json!({ "update": changed })).await;
    raw.destroy(&ids[40..50]).await;
    raw.import_all(
        &mails[..25]
            .iter()
            .map(|_| (mail("New", ""), None))
            .collect::<Vec<_>>(),
        &[inbox, junk],
        &[],
    )
    .await;
    check().await;

    let refs = store.refs();
    assert_eq!(refs.len(), 85);
    let ops = [
        RemoteOp::SetFlags {
            refs: refs.clone(),
            add: Flags::ANSWERED,
            remove: Flags::SEEN,
        },
        RemoteOp::SetLabels {
            refs: refs[..50].to_vec(),
            add: vec!["kw:green".into()],
            remove: vec!["kw:blue".into()],
        },
        RemoteOp::Move {
            refs: refs[..30].to_vec(),
            from: inbox.into(),
            to: junk.into(),
        },
        RemoteOp::Copy {
            refs: refs[30..50].to_vec(),
            to: junk.into(),
        },
        RemoteOp::Delete {
            refs: refs[..12].to_vec(),
        },
    ];
    for op in ops {
        done(&p.apply(op, false).await.unwrap());
    }
    check().await;

    // A new version of a message, with a program that was started just before.
    let p = provider(tb, &user, &front);
    let (first, second) = (mail("Draft", ""), mail("Draft again", ""));
    let mut replace = None;
    for version in [first, second].map(Bytes::from) {
        let id = pr_mime::parse_headers(&version).message_id.unwrap();
        let draft = RemoteOp::Append {
            mailbox: boxes["Drafts"].clone(),
            message: &version,
            flags: Flags::DRAFT,
            received_at: None,
            message_id: id.clone(),
            replace: replace.take(),
        };
        replace = p
            .apply(draft, false)
            .await
            .unwrap()
            .created
            .map(|created| (created, Some(id)));
    }
    let empty = RemoteOp::EmptyMailbox {
        mailbox: junk.into(),
        received_until: now() + 5,
        last_uid: None,
    };
    done(&p.apply(empty, false).await.unwrap());
    check().await;
    assert_eq!(
        store
            .subjects()
            .iter()
            .filter(|s| s.starts_with("Draft"))
            .collect::<Vec<_>>(),
        ["Draft again"]
    );

    // All that can happen at the same time.
    raw.import_all(
        &mails[..25]
            .iter()
            .map(|_| (mail("Newer", ""), None))
            .collect::<Vec<_>>(),
        &[inbox],
        &[],
    )
    .await;
    let scope = look(&p, &store).await;
    let context = store.context(&scope);
    let rows: Vec<_> = store.lock().rows.values().cloned().collect();
    let request = |(n, want_raw): (usize, bool)| ContentRequest {
        token: n as u64,
        r#ref: RemoteRef::Id(rows[n].id.clone()),
        parts: rows[n].parts.clone(),
        want_raw,
        max_part_bytes: 1 << 20,
    };
    let (texts, originals) = (Sink::default(), Sink::default());
    let all = |want_raw: bool| {
        (0..rows.len())
            .map(|n| request((n, want_raw)))
            .collect::<Vec<_>>()
    };
    let query = RemoteQuery {
        subject: vec!["Mail".into()],
        ..RemoteQuery::default()
    };
    let letter =
        String::from_utf8(with_id(&format!("letter.{}", user.name), "Letter", "").to_vec())
            .unwrap();
    let letter = Bytes::from(letter.replace("ada@example.org", &user.name));
    let envelope = Envelope {
        mail_from: user.name.clone(),
        rcpt_to: vec![user.name.clone()],
        require_tls: false,
    };
    let (synced, a, b, found, sent) = tokio::join!(
        p.sync(&scope, &context),
        p.fetch_content(all(false), Priority::Background, &texts),
        p.fetch_content(all(true), Priority::Interactive, &originals),
        p.search(&query, 500),
        p.submit(&envelope, &letter),
    );
    synced.unwrap();
    a.unwrap();
    b.unwrap();
    let is_found = |r: &&RemoteRef| found.as_ref().unwrap().contains(r);
    assert_eq!(
        rows.iter()
            .filter(|r| r.headers.subject.starts_with("Mail"))
            .count(),
        refs.iter().filter(is_found).count()
    );
    assert!(sent.unwrap().saved_to_sent);
    for sink in [texts, originals] {
        let contents = sink.0.into_inner().unwrap();
        assert_eq!(contents.len(), rows.len());
        assert!(contents.values().all(Result::is_ok), "{contents:?}");
    }
    crate::support::raw::eventually("the letter arrives", async || {
        raw.everything()
            .await
            .values()
            .filter(|m| m.mailboxes.contains(inbox))
            .count()
            > rows.len()
    })
    .await;
    check().await;
    assert_same_over_imap(tb, &user, &store);
    front
}

fn at_most(front: &Front, at_once: usize) {
    assert_eq!(
        front.counters.too_much.load(Ordering::SeqCst),
        0,
        "asked for too much"
    );
    let most = front.counters.at_once.load(Ordering::SeqCst);
    assert!(most <= at_once, "{most} requests at once");
}

#[tokio::test(flavor = "multi_thread")]
async fn small_limits() {
    let Some(tb) = Testbed::get() else { return };
    let limits = json!({
        "maxObjectsInGet": 7, "maxObjectsInSet": 5, "maxCallsInRequest": 3, "maxSizeRequest": 6000,
        "maxConcurrentRequests": 2, "maxConcurrentUpload": 1,
    });
    at_most(&live(&tb, Looks::limited(limits)).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_smallest_limits() {
    let Some(tb) = Testbed::get() else { return };
    let limits = json!({
        "maxObjectsInGet": 30, "maxObjectsInSet": 1, "maxCallsInRequest": 1, "maxSizeRequest": 2500,
        "maxConcurrentRequests": 1,
    });
    at_most(&live(&tb, Looks::limited(limits)).await, 1);
}

/// As in a recorded session, as far as Stalwart goes along with it.
#[tokio::test(flavor = "multi_thread")]
async fn as_fastmail_describes_itself() {
    let Some(tb) = Testbed::get() else { return };
    let session = |s: &mut Value| {
        let capabilities = json!({
            CORE: {
                "maxSizeRequest": 10_000_000, "maxSizeUpload": 250_000_000, "maxObjectsInGet": 4096,
                "maxObjectsInSet": 4096, "maxCallsInRequest": 50, "maxConcurrentUpload": 10,
                "maxConcurrentRequests": 10, "collationAlgorithms": ["i;ascii-numeric", "i;octet"],
            },
            "urn:ietf:params:jmap:mail": {},
            "urn:ietf:params:jmap:submission": {},
        });
        s["capabilities"] = capabilities.clone();
        let account = s["accounts"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        account["accountCapabilities"] = json!({
            CORE: {},
            "urn:ietf:params:jmap:mail": {
                "maxSizeMailboxName": 490, "maxMailboxDepth": null, "mayCreateTopLevelMailbox": true,
                "maxSizeAttachmentsPerEmail": 50_000_000, "maxMailboxesPerEmail": 1000,
                "emailQuerySortOptions": ["receivedAt", "from", "to", "subject", "size"],
            },
            "urn:ietf:params:jmap:submission": { "maxDelayedSend": 44_236_800, "submissionExtensions": {} },
        });
        let main = &mut s["primaryAccounts"];
        let id = main["urn:ietf:params:jmap:mail"].clone();
        *main = json!({ CORE: id, "urn:ietf:params:jmap:mail": id, "urn:ietf:params:jmap:submission": id });
        s["state"] = "cyrus-0;p-11;s-22".into();
    };
    let retouch = |method: &str, answer: &mut Value| {
        if method == "Identity/get" {
            answer["state"] = "".into();
            for identity in answer["list"].as_array_mut().unwrap() {
                identity["bcc"] = Value::Null;
                identity["displayName"] = "x".into();
                identity["saveSentToMailboxId"] = Value::Null;
            }
        }
    };
    // Stalwart takes 500 at most, so nobody may ask for more, whatever is allowed.
    let looks = Looks {
        session: Box::new(session),
        retouch: Box::new(retouch),
        ..Looks::default()
    };
    at_most(&live(&tb, looks).await, 10);
}

/// Whatever the answer to a request for many messages is too large for, is asked for in pieces.
#[tokio::test(flavor = "multi_thread")]
async fn huge_answers() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jhuge");
    let raw = Raw::new(&tb, &user).await;
    let mails: Vec<_> = (0..300).map(|n| mail(&format!("Mail {n}"), "")).collect();
    let mails: Vec<(&[u8], &[&str], i64)> = mails
        .iter()
        .enumerate()
        .map(|(n, m)| (m.as_slice(), &[][..], now() - n as i64))
        .collect();
    tb.imap(&user).append_all("INBOX", &mails);
    let padding = "x".repeat(200_000);
    let retouch = move |method: &str, answer: &mut Value| {
        for email in answer["list"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter(|_| method == "Email/get")
        {
            email["somethingNew"] = padding.clone().into();
        }
    };
    let front = Front::new(
        &tb,
        Looks {
            retouch: Box::new(retouch),
            ..Looks::default()
        },
    )
    .await;
    let (p, store) = (provider(&tb, &user, &front), Store::default());
    catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);
    // A single one that is too large is found, and is there with what can be had.
    let giant = raw.everything().await.into_keys().nth(7).unwrap();
    let id = giant.clone();
    let retouch = move |method: &str, answer: &mut Value| {
        for email in answer["list"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter(|_| method == "Email/get")
        {
            if email["id"] == id.as_str() && email["bodyStructure"].is_object() {
                email["somethingNew"] = "x".repeat(40_000_000).into();
            }
        }
    };
    let front = Front::new(
        &tb,
        Looks {
            retouch: Box::new(retouch),
            ..Looks::default()
        },
    )
    .await;
    let (p, store) = (provider(&tb, &user, &front), Store::default());
    catch_up(&p, &store).await;
    assert_eq!(store.len(), 300);
    let rows = &store.lock().rows;
    let without_subject: Vec<_> = rows
        .iter()
        .filter(|(_, r)| r.headers.subject.is_empty())
        .map(|(id, _)| id)
        .collect();
    assert_eq!(without_subject, [&giant]);
}

/// For a while the server can only say where the messages are. If they were taken over like that,
/// they would never get a sender and a subject.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_has_lost_all_headers_for_a_while() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jheaderless");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let is_unwell = Arc::new(AtomicBool::new(true));
    let unwell = is_unwell.clone();
    let rule = move |method: &str, arguments: &mut Value| {
        let names = arguments["properties"].to_string();
        let fails = method == "Email/get"
            && names.contains("bodyStructure")
            && unwell.load(Ordering::SeqCst);
        fails.then(|| Instead::Answer("error", json!({ "type": "serverFail" })))
    };
    let looks = Looks {
        rule: Mutex::new(Box::new(rule)),
        ..Looks::default()
    };
    let front = Front::new(&tb, looks).await;
    let (p, store) = (provider(&tb, &user, &front), Store::default());
    let mails = |name: &str| -> Vec<_> {
        (0..40)
            .map(|n| (mail(&format!("{name} {n}"), ""), None))
            .collect()
    };
    let have_subjects = |store: &Store| {
        let inner = store.lock();
        inner.rows.values().all(|r| !r.headers.subject.is_empty())
    };

    // The first sync, and one that is told of new messages.
    raw.import_all(&mails("Old"), &[&inbox], &[]).await;
    let scope = look(&p, &store).await;
    let e = sync(&p, &store, &scope).await.unwrap_err();
    assert_eq!((e.kind, store.len()), (ErrorKind::Protocol, 0));
    is_unwell.store(false, Ordering::SeqCst);
    catch_up(&p, &store).await;
    is_unwell.store(true, Ordering::SeqCst);
    raw.import_all(&mails("New"), &[&inbox], &[]).await;
    let e = sync(&p, &store, &scope).await.unwrap_err();
    assert_eq!((e.kind, store.len()), (ErrorKind::Protocol, 40));

    is_unwell.store(false, Ordering::SeqCst);
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
    assert!(store.len() == 80 && have_subjects(&store));
}

/// Servers have a limit for lists as well, and mention it in the answer if at all.
#[tokio::test(flavor = "multi_thread")]
async fn short_lists() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jshort");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    // More in each second than there are in a list.
    let mails: Vec<_> = (0..100)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - 100 * (n / 25))))
        .collect();
    let ids = raw.import_all(&mails, &[&inbox], &[]).await;
    let rule = |method: &str, arguments: &mut Value| {
        if method == "Email/query" {
            arguments["limit"] = arguments["limit"].as_u64().unwrap().min(9).into();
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
    let (p, store) = (provider(&tb, &user, &front), Store::default());
    let scope = catch_up(&p, &store).await;
    assert_same(&store, &raw.everything().await);
    // Everything is compared once more, and somebody interrupts that after every step.
    store.forget_state();
    raw.destroy(&ids[30..35]).await;
    sync(&p, &store, &scope).await.unwrap();
    let mut interruptions = 0;
    loop {
        store.lock().fail_after = Some(1);
        match p.backfill(&scope, &store.context(&scope)).await {
            Ok(report) if report.done => break,
            Ok(_) => {}
            Err(e) => {
                assert_eq!(e.kind, ErrorKind::Storage);
                interruptions += 1;
            }
        }
    }
    store.lock().fail_after = None;
    assert!(interruptions >= 5, "{interruptions}");
    assert_same(&store, &raw.everything().await);

    // One that somebody has searched for, and that is gone before the program is started again. All
    // of this is recent, so there are many lists of it.
    let found = raw.import(&mail("Found", ""), &[&inbox], &[], None).await;
    find(&p, &store, &scope, &found).await;
    raw.destroy(&[found]).await;
    assert_eq!(store.len(), 96);
    sync(&provider(&tb, &user, &front), &store, &scope)
        .await
        .unwrap();
    assert_same(&store, &raw.everything().await);
}

/// The server says that these messages exist, and nothing else about them. So they stay.
#[tokio::test(flavor = "multi_thread")]
async fn messages_that_are_only_listed() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jriddle");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let mails: Vec<_> = (0..120)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - 10 * n)))
        .collect();
    let ids = raw.import_all(&mails, &[&inbox], &[]).await;
    for fails in [true, false] {
        let riddles: BTreeSet<String> = [0, 1, 60, 119].iter().map(|n| ids[*n].clone()).collect();
        let riddles = Arc::new(Mutex::new(riddles));
        let begun = Arc::new(AtomicBool::new(false));
        let (all, now_and_here) = (riddles.clone(), begun.clone());
        let rule = move |method: &str, arguments: &mut Value| {
            // What a reference will bring is not known here. Whatever it is, there may be one in it.
            let has_one = arguments["ids"].as_array().is_none_or(|ids| {
                ids.iter()
                    .any(|id| all.lock().unwrap().contains(id.as_str().unwrap()))
            });
            let fails =
                fails && has_one && method == "Email/get" && now_and_here.load(Ordering::SeqCst);
            fails.then(|| Instead::Answer("error", json!({ "type": "serverFail" })))
        };
        let (all, now_and_here) = (riddles.clone(), begun.clone());
        let retouch = move |method: &str, answer: &mut Value| {
            if !fails && method == "Email/get" && now_and_here.load(Ordering::SeqCst) {
                let list = answer["list"].as_array_mut().unwrap();
                list.retain(|m| !all.lock().unwrap().contains(m["id"].as_str().unwrap()));
            }
        };
        let looks = Looks {
            rule: Mutex::new(Box::new(rule)),
            retouch: Box::new(retouch),
            ..Looks::default()
        };
        let front = Front::new(&tb, looks).await;
        let (p, store) = (provider(&tb, &user, &front), Store::default());
        let scope = catch_up(&p, &store).await;
        assert_same(&store, &raw.everything().await);
        begun.store(true, Ordering::SeqCst);
        store.forget_state();
        sync(&p, &store, &scope).await.unwrap();
        backfill(&p, &store, &scope).await.unwrap();
        assert_same(&store, &raw.everything().await);
        // Somebody who starts now gets all the others.
        let (p, store) = (provider(&tb, &user, &front), Store::default());
        let scope = catch_up(&p, &store).await;
        assert_eq!(store.len(), 116, "fails: {fails}");

        // The server recovers, and has something to say about them. They are not new to it.
        begun.store(false, Ordering::SeqCst);
        raw.set(json!({ "update": { (ids[60].as_str()): { "keywords/$flagged": fails } } }))
            .await;
        sync(&p, &store, &scope).await.unwrap();
        assert!(store.lock().rows.contains_key(&ids[60]), "fails: {fails}");

        // The same with one that arrives while the server is unwell.
        let store = Store::default();
        let scope = catch_up(&p, &store).await;
        assert_same(&store, &raw.everything().await);
        begun.store(true, Ordering::SeqCst);
        let new = raw
            .import_all(
                &[(mail("Unwell", ""), None), (mail("Well", ""), None)],
                &[&inbox],
                &[],
            )
            .await;
        riddles.lock().unwrap().insert(new[0].clone());
        sync(&p, &store, &scope).await.unwrap();
        assert_eq!(
            new.iter()
                .map(|id| store.lock().rows.contains_key(id))
                .collect::<Vec<_>>(),
            [false, true]
        );
        begun.store(false, Ordering::SeqCst);
        raw.update(&new[0], json!({ "keywords/$seen": true })).await;
        sync(&p, &store, &scope).await.unwrap();
        assert_same(&store, &raw.everything().await);
        raw.destroy(&new).await;
    }
}

/// Messages get another id between the moment they are listed and the moment they are described.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_emptied_while_conversations_are_joined() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jghosts");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let trash = boxes["Deleted Items"].as_str();
    let mails: Vec<_> = (0..12)
        .map(|n| (mail(&format!("Mail {n}"), ""), None))
        .collect();
    raw.import_all(&mails, &[trash], &[]).await;
    let lists = Arc::new(AtomicUsize::new(0));
    let count = lists.clone();
    let retouch = move |method: &str, answer: &mut Value| {
        if method == "Email/query" {
            count.fetch_add(1, Ordering::SeqCst);
        }
        // What the first two lists named does not exist any more.
        if method == "Email/get" && lists.load(Ordering::SeqCst) <= 2 {
            let ids: Vec<Value> = answer["list"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].clone())
                .collect();
            answer["list"] = json!([]);
            answer["notFound"] = ids.into();
        }
    };
    let front = Front::new(
        &tb,
        Looks {
            retouch: Box::new(retouch),
            ..Looks::default()
        },
    )
    .await;
    let p = provider(&tb, &user, &front);
    let empty = RemoteOp::EmptyMailbox {
        mailbox: trash.into(),
        received_until: now() + 5,
        last_uid: None,
    };
    done(&p.apply(empty, false).await.unwrap());
    assert!(raw.everything().await.is_empty());
}

/// There are servers that keep changes for a few days only, or not at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_forgets_changes() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jforgets");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let mails: Vec<_> = (0..80)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - n / 3)))
        .collect();
    let ids = raw.import_all(&mails, &[&inbox], &[]).await;
    let forgets = Arc::new(AtomicUsize::new(0));
    let rule = {
        let forgets = forgets.clone();
        move |method: &str, _: &mut Value| {
            let forgets = method.ends_with("/changes") && forgets.load(Ordering::SeqCst) > 0;
            forgets.then(|| Instead::Answer("error", json!({ "type": "cannotCalculateChanges" })))
        }
    };
    let front = Front::new(
        &tb,
        Looks {
            rule: Mutex::new(Box::new(rule)),
            ..Looks::default()
        },
    )
    .await;
    let (p, store) = (provider(&tb, &user, &front), Store::default());
    let scope = catch_up(&p, &store).await;
    for forgetful in [true, false] {
        forgets.store(1, Ordering::SeqCst);
        raw.destroy(&ids[if forgetful { 0..5 } else { 60..65 }])
            .await;
        raw.update(&ids[50], json!({ "keywords/$flagged": forgetful }))
            .await;
        raw.import_all(&[(mail("New", ""), None)], &[&inbox], &[])
            .await;
        // Whoever is asked for what it does not know says so, and does so in time.
        let error = sync(&p, &store, &scope).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::StateExpired);
        store.forget_state();
        forgets.store(usize::from(forgetful), Ordering::SeqCst);
        // Even if it never knows, a new beginning works.
        sync(&p, &store, &scope).await.unwrap();
        backfill(&p, &store, &scope).await.unwrap();
        assert_same(&store, &raw.everything().await);
    }
}

/// Anchors are the one part of queries that servers leave out.
#[tokio::test(flavor = "multi_thread")]
async fn servers_without_anchors() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "janchor");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    // Seconds with more messages than fit into a page are among them.
    let mails: Vec<_> = (0..90)
        .map(|n| (mail(&format!("Mail {n}"), ""), Some(now() - 100 * (n / 20))))
        .collect();
    raw.import_all(&mails, &[&inbox], &[]).await;
    for (refuses, longest_list) in [(true, 5000), (false, 5000), (true, 7)] {
        let rule = move |method: &str, arguments: &mut Value| {
            let query = arguments.as_object_mut().unwrap();
            if method != "Email/query" {
                return None;
            }
            query["limit"] = query["limit"].as_u64().unwrap().min(longest_list).into();
            if !query.contains_key("anchor") {
                return None;
            }
            if refuses {
                return Some(Instead::Answer(
                    "error",
                    json!({ "type": "invalidArguments", "arguments": ["anchor"] }),
                ));
            }
            query.remove("anchor");
            query.remove("anchorOffset");
            None
        };
        let session = |s: &mut Value| s["capabilities"][CORE]["maxObjectsInGet"] = 11.into();
        let looks = Looks {
            session: Box::new(session),
            rule: Mutex::new(Box::new(rule)),
            ..Looks::default()
        };
        let front = Front::new(&tb, looks).await;
        let (p, store) = (provider(&tb, &user, &front), Store::default());
        catch_up(&p, &store).await;
        assert_same(&store, &raw.everything().await);
    }
}
