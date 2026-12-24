//! Changes made by us, as the server and other clients see them.

use crate::support::raw::{Raw, Truth, assert_same};
use crate::support::store::Store;
use crate::support::{catch_up, mail, now, provider, sync, user, with_id};
use bytes::Bytes;
use pr_jmap::JmapProvider;
use pr_testbed::Testbed;
use pr_types::{
    ErrorKind, Flags, MailProvider, MailboxKind, OpOutcome, Priority, RemoteOp, RemoteRef, Result,
};
use serde_json::json;
use std::collections::BTreeSet;

fn refs(ids: &[String]) -> Vec<RemoteRef> {
    ids.iter().map(|id| RemoteRef::Id(id.clone())).collect()
}
fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}
fn list(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}
fn done(outcome: &OpOutcome) {
    assert!(
        outcome.missing.is_empty() && outcome.failed.is_empty(),
        "{outcome:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn flags_labels_and_places() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jops");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, junk) = (boxes["Inbox"].clone(), boxes["Junk Mail"].clone());
    let work = raw.create_mailbox("Work", None).await;
    let mails: Vec<_> = (0..6)
        .map(|n| (mail(&format!("Mail {n}"), ""), None))
        .collect();
    let ids = raw
        .import_all(&mails, &[&inbox], &["$seen", "nonjunk"])
        .await;
    let p = provider(&tb, &user);
    let get = async |n: usize| -> Truth { raw.everything().await[&ids[n]].clone() };

    // Twice, because it may be repeated after an answer that got lost.
    for _ in 0..2 {
        let mut with_ghost = refs(&ids[..2]);
        with_ghost.push(RemoteRef::Id("ghost".into()));
        let op = RemoteOp::SetFlags {
            refs: with_ghost,
            add: Flags::FLAGGED | Flags::FORWARDED | Flags::JUNK,
            remove: Flags::SEEN | Flags::NOT_JUNK | Flags::DELETED,
        };
        let outcome = p.apply(op, false).await.unwrap();
        assert_eq!(outcome.missing, [RemoteRef::Id("ghost".into())]);
        assert!(outcome.failed.is_empty());
        assert_eq!(
            get(1).await.flags,
            Flags::FLAGGED | Flags::FORWARDED | Flags::JUNK
        );
        assert!(
            !get(1).await.mailboxes.contains("kw:nonjunk"),
            "the other spelling is gone as well"
        );

        let op = RemoteOp::SetLabels {
            refs: refs(&ids[1..3]),
            add: vec![work.clone(), "kw:Urgent/now".into(), "kw:$label1".into()],
            remove: vec!["kw:nothing".into()],
        };
        done(&p.apply(op, false).await.unwrap());
        assert!(get(2).await.mailboxes.is_superset(&set(&[
            &inbox,
            &work,
            "kw:urgent/now",
            "kw:$label1"
        ])));
    }
    let op = RemoteOp::SetLabels {
        refs: refs(&ids[1..3]),
        add: vec![],
        remove: list(&[&inbox, "kw:urgent/now"]),
    };
    done(&p.apply(op, false).await.unwrap());
    assert!(
        !get(2).await.mailboxes.contains(&inbox)
            && !get(2).await.mailboxes.contains("kw:urgent/now")
    );

    // Other places stay, and moving again changes nothing.
    for _ in 0..2 {
        let op = RemoteOp::Move {
            refs: refs(&ids[2..4]),
            from: inbox.clone(),
            to: junk.clone(),
        };
        done(&p.apply(op, true).await.unwrap());
        assert!(get(2).await.mailboxes.is_superset(&set(&[&work, &junk])));
        assert_eq!(
            get(3)
                .await
                .mailboxes
                .iter()
                .filter(|m| !m.starts_with("kw:"))
                .collect::<Vec<_>>(),
            [&junk]
        );
        let op = RemoteOp::Move {
            refs: refs(&ids[3..4]),
            from: junk.clone(),
            to: junk.clone(),
        };
        done(&p.apply(op, false).await.unwrap());
        assert!(get(3).await.mailboxes.contains(&junk));
        done(
            &p.apply(
                RemoteOp::Copy {
                    refs: refs(&ids[4..5]),
                    to: work.clone(),
                },
                true,
            )
            .await
            .unwrap(),
        );
        assert!(get(4).await.mailboxes.is_superset(&set(&[&inbox, &work])));
    }
    // A mailbox that is not there any more.
    let op = RemoteOp::Move {
        refs: refs(&ids[4..6]),
        from: inbox.clone(),
        to: "zz".into(),
    };
    assert_eq!(
        p.apply(op, false).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    let op = RemoteOp::SetLabels {
        refs: refs(&ids[4..6]),
        add: vec!["zz".into()],
        remove: vec![],
    };
    assert_eq!(
        p.apply(op, false).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    let op = RemoteOp::SetLabels {
        refs: refs(&ids[4..6]),
        add: vec![],
        remove: vec!["zz".into()],
    };
    done(&p.apply(op, false).await.unwrap());

    let mut gone = refs(&ids[..1]);
    gone.push(RemoteRef::Id("ghost".into()));
    let outcome = p
        .apply(RemoteOp::Delete { refs: gone.clone() }, false)
        .await
        .unwrap();
    assert_eq!((outcome.missing.len(), outcome.failed.len()), (1, 0));
    let outcome = p
        .apply(RemoteOp::Delete { refs: gone.clone() }, true)
        .await
        .unwrap();
    assert_eq!(outcome.missing, gone);
    assert!(!raw.everything().await.contains_key(&ids[0]));
    assert_eq!(
        p.apply(RemoteOp::Discard { refs: gone }, false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    done(
        &p.apply(RemoteOp::Delete { refs: vec![] }, false)
            .await
            .unwrap(),
    );
}

/// A message in JMAP has to be somewhere. Without its last label it goes to the archive, if there
/// is one.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_label() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jlast");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let work = raw.create_mailbox("Work", None).await;
    let mut ids = raw
        .import_all(
            &[(mail("a", ""), None), (mail("b", ""), None)],
            &[&inbox],
            &[],
        )
        .await;
    ids.push(
        raw.import(&mail("c", ""), &[&inbox, &work], &[], None)
            .await,
    );
    ids.push("ghost".into());
    let p = provider(&tb, &user);
    let remove = || RemoteOp::SetLabels {
        refs: refs(&ids),
        add: vec![],
        remove: vec![inbox.clone()],
    };
    let outcome = p.apply(remove(), false).await.unwrap();
    let kinds: Vec<_> = outcome
        .failed
        .iter()
        .map(|(r, e)| (r.clone(), e.kind))
        .collect();
    assert_eq!(kinds.len(), 2, "{outcome:?}");
    assert!(
        kinds
            .iter()
            .all(|(r, k)| refs(&ids[..2]).contains(r) && *k == ErrorKind::Invalid)
    );
    assert_eq!(outcome.missing, refs(&ids[3..]));

    let done = raw
        .call(
            "Mailbox/set",
            json!({ "create": { "a": { "name": "Archive", "role": "archive" } } }),
        )
        .await;
    let archive = done["created"]["a"]["id"].as_str().unwrap().to_owned();
    let outcome = p.apply(remove(), true).await.unwrap();
    assert!(outcome.failed.is_empty(), "{outcome:?}");
    let all = raw.everything().await;
    let places = |n: usize| all[&ids[n]].mailboxes.clone();
    assert_eq!(
        (places(0), places(1), places(2)),
        (set(&[&archive]), set(&[&archive]), set(&[&work]))
    );
    // And out of the archive there is nowhere to go.
    let op = RemoteOp::SetLabels {
        refs: refs(&ids[..1]),
        add: vec![],
        remove: vec![archive.clone()],
    };
    assert_eq!(p.apply(op, false).await.unwrap().failed.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn more_messages_than_the_server_takes_at_once() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jmany");
    let raw = Raw::new(&tb, &user).await;
    let mails: Vec<Vec<u8>> = (0..1100).map(|n| mail(&format!("Mail {n}"), "")).collect();
    let mails: Vec<(&[u8], &[&str], i64)> = mails
        .iter()
        .map(|m| (m.as_slice(), &[][..], now()))
        .collect();
    tb.imap(&user).append_all("INBOX", &mails);
    let ids: Vec<String> = raw.everything().await.into_keys().collect();
    assert_eq!(ids.len(), 1100);
    let p = provider(&tb, &user);
    done(
        &p.apply(
            RemoteOp::SetFlags {
                refs: refs(&ids),
                add: Flags::SEEN,
                remove: Flags::empty(),
            },
            false,
        )
        .await
        .unwrap(),
    );
    assert!(
        raw.everything()
            .await
            .values()
            .all(|m| m.flags == Flags::SEEN)
    );
    done(
        &p.apply(RemoteOp::Delete { refs: refs(&ids) }, false)
            .await
            .unwrap(),
    );
    assert!(raw.everything().await.is_empty());
}

struct Draft<'a> {
    mailbox: &'a str,
    id: &'a str,
    at: Option<i64>,
    replace: Option<&'a RemoteRef>,
}

async fn append(p: &JmapProvider, d: Draft<'_>, retry: bool) -> Result<OpOutcome> {
    let message = Bytes::from(with_id(d.id, &format!("Draft {}", d.id), ""));
    let op = RemoteOp::Append {
        mailbox: d.mailbox.into(),
        message: &message,
        flags: Flags::DRAFT | Flags::SEEN,
        received_at: d.at,
        message_id: d.id.into(),
        replace: d.replace.map(|r| (r.clone(), None)),
    };
    p.apply(op, retry).await
}

/// The copy a server has filed of what was sent does not say who the hidden recipients are. The one
/// that takes its place does, and has the same Message-ID.
#[tokio::test(flavor = "multi_thread")]
async fn another_version_under_the_same_name() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsamename");
    let raw = Raw::new(&tb, &user).await;
    let sent = raw.mailboxes().await["Sent Items"].clone();
    let p = provider(&tb, &user);
    let sent_already = with_id("sent@same.test", "Sent", "");
    let old = raw.import(&sent_already, &[&sent], &["$seen"], None).await;
    let full = with_id("sent@same.test", "Sent", "Bcc: Eve <eve@example.net>\r\n");
    let message = Bytes::from(full.clone());
    let attempt = async || {
        let op = RemoteOp::Append {
            mailbox: sent.clone(),
            message: &message,
            flags: Flags::SEEN,
            received_at: None,
            message_id: "sent@same.test".into(),
            replace: Some((RemoteRef::Id(old.clone()), None)),
        };
        let outcome = p.apply(op, true).await.unwrap();
        done(&outcome);
        outcome.created.unwrap()
    };
    // The first attempt got nowhere, and the answer to the second is lost.
    let new = attempt().await;
    assert_eq!(attempt().await, new);
    let all = raw.everything().await;
    assert!(all.keys().cloned().map(RemoteRef::Id).eq([new.clone()]));
    let mut stored = Vec::new();
    p.fetch_raw(&new, Priority::Interactive, &mut stored)
        .await
        .unwrap();
    assert_eq!(stored, full);
}

#[tokio::test(flavor = "multi_thread")]
async fn storing_a_draft_and_the_next_version() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jdraft");
    let raw = Raw::new(&tb, &user).await;
    let drafts = raw.mailboxes().await["Drafts"].clone();
    let p = provider(&tb, &user);
    let created = |o: OpOutcome| {
        done(&o);
        o.created.unwrap()
    };
    let draft = |id: &'static str| Draft {
        mailbox: &drafts,
        id,
        at: None,
        replace: None,
    };
    let first = created(append(&p, draft("v1@draft"), false).await.unwrap());
    // The answer got lost, and it is tried again.
    assert_eq!(
        created(append(&p, draft("v1@draft"), true).await.unwrap()),
        first
    );
    let RemoteRef::Id(id) = &first else { panic!() };
    let all = raw.everything().await;
    assert_eq!(
        (all.len(), all[id].flags, all[id].mailboxes.clone()),
        (1, Flags::DRAFT | Flags::SEEN, set(&[&drafts]))
    );

    let second = created(
        append(
            &p,
            Draft {
                replace: Some(&first),
                ..draft("v2@draft")
            },
            false,
        )
        .await
        .unwrap(),
    );
    assert_ne!(second, first);
    // Once more, with the old one gone already.
    let again = created(
        append(
            &p,
            Draft {
                replace: Some(&first),
                ..draft("v2@draft")
            },
            true,
        )
        .await
        .unwrap(),
    );
    assert_eq!(again, second);
    let all = raw.everything().await;
    assert!(all.keys().cloned().map(RemoteRef::Id).eq([second.clone()]));
    // Instead of itself. There has to be one afterwards.
    let same = created(
        append(
            &p,
            Draft {
                replace: Some(&second),
                ..draft("v2@draft")
            },
            true,
        )
        .await
        .unwrap(),
    );
    let all = raw.everything().await;
    assert!(all.keys().cloned().map(RemoteRef::Id).eq([same]));

    // With a time of its own, among many others.
    let mails: Vec<_> = (0..250)
        .map(|n| (mail(&format!("Mail {n}"), ""), None))
        .collect();
    raw.import_all(&mails, &[&drafts], &[]).await;
    let old = |retry| {
        append(
            &p,
            Draft {
                at: Some(1_600_000_000),
                ..draft("old@draft")
            },
            retry,
        )
    };
    let stored = created(old(false).await.unwrap());
    let RemoteRef::Id(id) = &stored else { panic!() };
    assert_eq!(raw.everything().await[id].received_at, 1_600_000_000);
    assert_eq!(created(old(true).await.unwrap()), stored);
    // The same Message-ID in another mailbox is another matter.
    let inbox = raw.inbox().await;
    let copy = created(
        append(
            &p,
            Draft {
                mailbox: &inbox,
                ..draft("v2@draft")
            },
            true,
        )
        .await
        .unwrap(),
    );
    assert_ne!(copy, second);
    let error = append(
        &p,
        Draft {
            mailbox: "zz",
            ..draft("v3@draft")
        },
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
}

/// Servers send a draft by moving it to Sent, where it has the id that it had, and people keep some of them elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_that_was_sent_or_filed_meanwhile_is_not_deleted() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsentdraft");
    let raw = Raw::new(&tb, &user).await;
    let mailboxes = raw.mailboxes().await;
    let (drafts, sent) = (&mailboxes["Drafts"], &mailboxes["Sent Items"]);
    let p = provider(&tb, &user);
    let is_draft = json!({ "keywords/$draft": null });
    let moved = json!({ format!("mailboxIds/{drafts}"): null, format!("mailboxIds/{sent}"): true });
    for (n, what) in [
        ("sent", vec![&is_draft, &moved]),
        ("filed", vec![&moved]),
        ("no draft", vec![&is_draft]),
    ] {
        let first = with_id(&format!("{n}@one.test"), n, "");
        let old = raw
            .import(&first, &[drafts], &["$draft", "$seen"], None)
            .await;
        for patch in what {
            raw.update(&old, patch.clone()).await;
        }
        let old = RemoteRef::Id(old);
        let id = format!("{n}@two.test");
        let next = Draft {
            mailbox: drafts,
            id: &id,
            at: None,
            replace: Some(&old),
        };
        let outcome = append(&p, next, false).await.unwrap();
        let RemoteRef::Id(new) = outcome.created.clone().unwrap() else {
            panic!()
        };
        let [(failed, e)] = &outcome.failed[..] else {
            panic!("{n}: {outcome:?}")
        };
        assert_eq!((failed, e.kind), (&old, ErrorKind::Conflict), "{n}");
        let RemoteRef::Id(old) = &old else { panic!() };
        let all = raw.everything().await;
        assert!(
            all.contains_key(old) && all.contains_key(&new),
            "{n}: {all:?}"
        );
    }
}

/// The same when nothing takes the place of the drafts.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_is_still_a_draft_is_deleted_as_one() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jundraft");
    let raw = Raw::new(&tb, &user).await;
    let mailboxes = raw.mailboxes().await;
    let (drafts, sent) = (&mailboxes["Drafts"], &mailboxes["Sent Items"]);
    let p = provider(&tb, &user);
    let mut ids = Vec::new();
    for n in 0..5 {
        let message = with_id(&format!("{n}@draft.test"), &format!("Draft {n}"), "");
        ids.push(
            raw.import(&message, &[drafts], &["$draft", "$seen"], None)
                .await,
        );
    }
    let is_draft = json!({ "keywords/$draft": null });
    let moved = json!({ format!("mailboxIds/{drafts}"): null, format!("mailboxIds/{sent}"): true });
    raw.update(&ids[1], moved.clone()).await;
    raw.update(&ids[1], is_draft.clone()).await;
    raw.update(&ids[2], moved).await;
    raw.update(&ids[3], is_draft).await;
    let mut all = refs(&ids);
    all.push(RemoteRef::Id("ghost".into()));
    let op = |some: &[RemoteRef]| RemoteOp::DeleteDrafts {
        mailbox: drafts.clone(),
        drafts: some.iter().map(|r| (r.clone(), None)).collect(),
    };
    let outcome = p.apply(op(&all), false).await.unwrap();
    assert_eq!(outcome.missing, all[5..]);
    let failed: Vec<_> = outcome.failed.iter().map(|(r, e)| (r, e.kind)).collect();
    let expected = [1, 2, 3].map(|n: usize| (&all[n], ErrorKind::Conflict));
    assert_eq!(failed, expected);
    let left = raw.everything().await;
    assert_eq!(
        left.keys().cloned().collect::<BTreeSet<_>>(),
        ids[1..4].iter().cloned().collect()
    );
    // Again, as if the answer had been lost.
    let outcome = p.apply(op(&all[..1]), true).await.unwrap();
    assert_eq!(outcome.missing, all[..1]);
}

/// Other messages come and go all the time. That is no reason to delete what was not looked at, nor to give up.
#[tokio::test(flavor = "multi_thread")]
async fn drafts_are_deleted_while_a_lot_is_going_on() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jbusy");
    let raw = Raw::new(&tb, &user).await;
    let mailboxes = raw.mailboxes().await;
    let (drafts, sent) = (&mailboxes["Drafts"], &mailboxes["Sent Items"]);
    let p = provider(&tb, &user);
    let sends = json!({ format!("mailboxIds/{drafts}"): null, format!("mailboxIds/{sent}"): true,
        "keywords/$draft": null });
    for n in 0..12 {
        let message = with_id(&format!("{n}@busy.test"), &format!("Busy {n}"), "");
        let id = raw.import(&message, &[drafts], &["$draft"], None).await;
        let op = RemoteOp::DeleteDrafts {
            mailbox: drafts.clone(),
            drafts: vec![(RemoteRef::Id(id.clone()), None)],
        };
        // Both at once. Whoever comes second finds a message that is gone, or no draft.
        let send = async {
            tokio::time::sleep(std::time::Duration::from_millis(n * 2)).await;
            let update = json!({ "update": { id.as_str(): sends.clone() } });
            raw.call("Email/set", update).await.to_string()
        };
        let (deleted, sent) = tokio::join!(p.apply(op, false), send);
        let was_sent = !sent.contains("notFound");
        let there = raw.everything().await.contains_key(&id);
        assert_eq!(there, was_sent, "{n}: {deleted:?}, {sent}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mailboxes_come_and_go() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jboxes");
    let raw = Raw::new(&tb, &user).await;
    let (p, store) = (provider(&tb, &user), Store::default());
    let create = async |name: &str, parent: Option<&str>| {
        let parent = parent.map(str::to_owned);
        let op = RemoteOp::CreateMailbox {
            name: name.into(),
            parent,
            kind: MailboxKind::Label,
        };
        p.apply(op, true).await
    };
    let home = create("Home / Ü & Co", None)
        .await
        .unwrap()
        .mailbox
        .unwrap();
    assert_eq!(
        (home.path.clone(), home.parent.clone()),
        (vec!["Home / Ü & Co".to_owned()], None)
    );
    assert!(home.can_rename && home.can_delete && home.subscribed);
    assert_eq!(
        create("Home / Ü & Co", None)
            .await
            .unwrap()
            .mailbox
            .unwrap(),
        home,
        "made only once"
    );
    let bills = create("Bills", Some(&home.remote_id))
        .await
        .unwrap()
        .mailbox
        .unwrap();
    assert_eq!(
        (bills.path.len(), bills.parent.as_ref()),
        (2, Some(&home.remote_id))
    );
    let other = create("Bills", None).await.unwrap().mailbox.unwrap();
    assert_ne!(
        other.remote_id, bills.remote_id,
        "the same name in another place"
    );
    assert_eq!(
        create("  ", None).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        create("Lost", Some("zz")).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(raw.mailboxes().await.len() >= 7);

    let rename = async |mailbox: &str, name: &str, parent: Option<Option<&str>>| {
        let parent = parent.map(|p| p.map(str::to_owned));
        p.apply(
            RemoteOp::RenameMailbox {
                mailbox: mailbox.into(),
                name: name.into(),
                parent,
            },
            true,
        )
        .await
    };
    for _ in 0..2 {
        let renamed = rename(&bills.remote_id, "Invoices", None).await.unwrap();
        let after = renamed.mailbox.unwrap();
        assert_eq!(
            (after.remote_id.as_str(), after.path[1].as_str()),
            (bills.remote_id.as_str(), "Invoices")
        );
        assert!(renamed.renamed.is_empty(), "ids stay");
        let moved = rename(&other.remote_id, "Bills", Some(Some(&home.remote_id)))
            .await
            .unwrap()
            .mailbox
            .unwrap();
        assert_eq!(moved.parent.as_ref(), Some(&home.remote_id));
    }
    assert_eq!(
        rename(&other.remote_id, "Invoices", None)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    let inside = rename(&home.remote_id, "Home", Some(Some(&other.remote_id)))
        .await
        .unwrap_err();
    assert_eq!(inside.kind, ErrorKind::Invalid, "into its own child");
    assert_eq!(
        rename("zz", "Nothing", None).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    let root = rename(&other.remote_id, "Bills", Some(None))
        .await
        .unwrap()
        .mailbox
        .unwrap();
    assert_eq!((root.parent, root.path.len()), (None, 1));
    assert_eq!(
        rename("kw:work", "x", None).await.unwrap_err().kind,
        ErrorKind::Unsupported
    );

    let delete = async |mailbox: &str| {
        p.apply(
            RemoteOp::DeleteMailbox {
                mailbox: mailbox.into(),
            },
            false,
        )
        .await
    };
    let id = raw
        .import(&mail("Inside", ""), &[&bills.remote_id], &[], None)
        .await;
    catch_up(&p, &store).await;
    assert_eq!(
        delete(&home.remote_id).await.unwrap_err().kind,
        ErrorKind::Invalid,
        "has children"
    );
    assert_eq!(
        delete(&bills.remote_id).await.unwrap_err().kind,
        ErrorKind::Invalid,
        "has mail"
    );
    assert!(raw.everything().await.contains_key(&id));
    raw.destroy(&[id]).await;
    for _ in 0..2 {
        delete(&bills.remote_id).await.unwrap();
    }
    delete(&home.remote_id).await.unwrap();
    assert_eq!(
        delete(&raw.inbox().await).await.unwrap_err().kind,
        ErrorKind::Permission
    );
    let scope = crate::support::look(&p, &store).await;
    assert!(
        !scope.mailboxes.contains(&bills.remote_id) && scope.mailboxes.contains(&other.remote_id)
    );
    sync(&p, &store, &scope).await.unwrap();
    assert_same(&store, &raw.everything().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn emptying_the_trash() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jempty");
    let raw = Raw::new(&tb, &user).await;
    let boxes = raw.mailboxes().await;
    let (inbox, trash) = (boxes["Inbox"].clone(), boxes["Deleted Items"].clone());
    let asked_at = 1_700_001_000;
    let old: Vec<Vec<u8>> = (0..1200).map(|n| mail(&format!("Old {n}"), "")).collect();
    let old: Vec<(&[u8], &[&str], i64)> = old
        .iter()
        .enumerate()
        .map(|(n, m)| (m.as_slice(), &[][..], asked_at - n as i64 / 3))
        .collect();
    tb.imap(&user).append_all("Deleted Items", &old);
    let elsewhere = raw
        .import_all(
            &[
                (mail("Kept", ""), Some(asked_at)),
                (mail("Kept too", ""), Some(5)),
            ],
            &[&inbox, &trash],
            &[],
        )
        .await;
    let later = raw
        .import(
            &mail("Arrived later", ""),
            &[&trash],
            &[],
            Some(asked_at + 1),
        )
        .await;
    let p = provider(&tb, &user);
    let empty = || RemoteOp::EmptyMailbox {
        mailbox: trash.clone(),
        received_until: asked_at,
        last_uid: None,
    };

    done(&p.apply(empty(), false).await.unwrap());
    let left = raw.everything().await;
    let expected: BTreeSet<String> = elsewhere.iter().chain([&later]).cloned().collect();
    assert_eq!(left.keys().cloned().collect::<BTreeSet<_>>(), expected);
    assert!(
        elsewhere
            .iter()
            .all(|id| left[id].mailboxes == set(&[&inbox]))
    );
    assert_eq!(left[&later].mailboxes, set(&[&trash]));
    done(&p.apply(empty(), true).await.unwrap());
    // There is nothing in a mailbox that does not exist.
    let op = RemoteOp::EmptyMailbox {
        mailbox: "zz".into(),
        received_until: asked_at,
        last_uid: None,
    };
    done(&p.apply(op, false).await.unwrap());
    assert_eq!(raw.everything().await.len(), left.len());
}
