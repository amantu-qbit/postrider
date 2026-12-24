//! Sending with real servers: who has a message in the end, and what the sender sees of it.

use crate::desk::*;
use crate::writing;
use pr_engine::Engine;
use pr_testbed::lag::{Fault, Lag, Side};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

type Config = fn(&Testbed, &User) -> AccountConfig;

/// Without time for second thoughts.
pub async fn hasty(e: &Engine) {
    let settings = Settings {
        undo_send_secs: 0,
        ..e.app_bootstrap(Empty {}).await.unwrap().settings
    };
    e.settings_set(settings).await.unwrap();
}

pub async fn draft(e: &Engine, from: AccountId, to: &[&str], subject: &str) -> Draft {
    let compose = ComposeFrom::Blank {
        account_id: Some(from),
    };
    let blank = e.compose_start(ComposeReq { from: compose }).await.unwrap();
    Draft {
        to: to.iter().map(|a| Address::new(None, a)).collect(),
        subject: subject.into(),
        html: format!("<div>This is about {subject}.</div>"),
        ..blank
    }
}

pub fn request(draft: Draft) -> SendReq {
    SendReq {
        draft,
        send_at: None,
        archive: false,
        reveal_files: false,
    }
}

async fn send(d: &Desk, from: AccountId, to: &[&str], subject: &str) -> OutboxId {
    let draft = draft(&d.engine, from, to, subject).await;
    let sent = d.engine.compose_send(request(draft)).await.unwrap();
    sent.outbox_id
}

async fn outbox(d: &Desk) -> Vec<OutboxItem> {
    d.engine.outbox_list(Empty {}).await.unwrap()
}

async fn state(d: &Desk, id: OutboxId) -> Option<OutboxState> {
    let all = outbox(d).await;
    all.into_iter().find(|i| i.id == id).map(|i| i.state)
}

/// Subject, whether it was read, and the whole message, for everything in a folder.
pub fn folder(tb: &Testbed, user: &User, name: &str) -> Vec<(String, bool, Vec<u8>)> {
    let mut imap = tb.imap(user);
    let all = imap.messages(name);
    all.into_iter()
        .map(|m| {
            let raw = imap.raw(name, m.uid);
            (
                pr_mime::parse_headers(&raw).subject,
                m.has_flag("\\Seen"),
                raw,
            )
        })
        .collect()
}

pub fn subjects(tb: &Testbed, user: &User, name: &str) -> Vec<String> {
    let all = folder(tb, user, name).into_iter();
    let mut all: Vec<_> = all.map(|(s, ..)| s).collect();
    all.sort();
    all
}

/// Where the server keeps sent mail, if it has a place for it.
pub fn sent_folder(tb: &Testbed, user: &User) -> Option<String> {
    let all = tb.imap(user).folders().into_iter();
    let mut all = all.filter(|f| f.has_attribute("\\Sent") || f.name.ends_with("Sent"));
    all.next().map(|f| f.name)
}

async fn until_received(d: &Desk, tb: &Testbed, user: &User, n: usize) {
    d.until("the mail has arrived", async || {
        tb.imap(user).messages("INBOX").len() >= n
    })
    .await;
}

/// How many messages the program shows in Sent.
async fn shown(d: &Desk, account: AccountId) -> u32 {
    let all = d.state().await.mailboxes;
    let is_sent = |m: &&Mailbox| m.account_id == account && m.role == Some(MailboxRole::Sent);
    all.iter().find(is_sent).map_or(0, |m| m.total)
}

/// Whether the server does it or we do, there is one copy in Sent.
async fn one_copy(tb: &Testbed, server: Server, config: Config) {
    let (me, ann, boss) = (
        tb.user_on(server, "engine-send"),
        tb.user("engine-ann"),
        tb.user("engine-boss"),
    );
    let mut d = Desk::new(tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, config(tb, &me)).await.unwrap().id;
    d.until_idle(id).await;

    let mut one = draft(&d.engine, id, &[&ann.name], "one").await;
    one.bcc = vec![Address::new(None, &boss.name)];
    let start = Instant::now();
    d.engine.compose_send(request(one)).await.unwrap();
    println!("{server:?}: compose.send took {:?}", start.elapsed());
    for who in [&ann, &boss] {
        until_received(&d, tb, who, 1).await;
        let (subject, _, raw) = folder(tb, who, "INBOX").remove(0);
        assert_eq!(subject, "one");
        let raw = String::from_utf8_lossy(&raw);
        assert!(!raw.contains(&boss.name) || who == &boss, "{raw}");
        assert!(!raw.to_lowercase().contains("\r\nbcc:"), "{raw}");
    }
    // The program may end in the middle.
    send(&d, id, &[&ann.name], "two").await;
    d.restart().await;
    // This one was written for so long that the server has a copy of the draft.
    let mut three = draft(&d.engine, id, &[&ann.name], "three").await;
    writing::save(&d.engine, &mut three).await;
    d.until("the server has the draft", async || {
        let stored = writing::stored(&d.engine, three.id).await;
        stored.unwrap().on_server
    })
    .await;
    assert_eq!(writing::lying(tb, &me).len(), 1, "{server:?}");
    d.engine.compose_send(request(three)).await.unwrap();
    until_received(&d, tb, &ann, 3).await;

    let all = ["one", "three", "two"];
    let sent = async || {
        let name = sent_folder(tb, &me);
        name.map(|n| subjects(tb, &me, &n)).unwrap_or_default()
    };
    d.until("three copies in Sent", async || sent().await.len() >= 3)
        .await;
    d.until("everything is done", async || outbox(&d).await.is_empty())
        .await;
    d.until_idle(id).await;
    // For a copy that comes later.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(sent().await, all, "{server:?}");
    assert_eq!(shown(&d, id).await, 3, "{server:?}");
    let name = sent_folder(tb, &me).unwrap();
    for (subject, seen, raw) in folder(tb, &me, &name) {
        assert!(seen, "{server:?} {subject}");
        let raw = String::from_utf8_lossy(&raw);
        let shows = raw.contains(&format!("\r\nBcc: {}\r\n", boss.name));
        assert_eq!(shows, subject == "one", "{server:?}: {raw}");
    }
    assert_eq!(subjects(tb, &ann, "INBOX"), all);
    let drafts = writing::lying(tb, &me);
    assert!(drafts.is_empty(), "{server:?}: {drafts:?}");
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_dovecot_we_put_the_copy_into_sent() {
    let Some(tb) = testbed() else { return };
    one_copy(&tb, Server::Full, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_server_that_knows_nothing_special_we_make_a_place_for_it() {
    let Some(tb) = testbed() else { return };
    one_copy(&tb, Server::Minimal, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_jmap_the_server_files_the_copy() {
    let Some(tb) = testbed() else { return };
    one_copy(&tb, Server::Stalwart, jmap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_stalwart_over_imap_there_is_one_copy_as_well() {
    let Some(tb) = testbed() else { return };
    one_copy(&tb, Server::Stalwart, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_a_drop_box_the_copy_stays_here() {
    let Some(tb) = testbed() else { return };
    let (me, ann) = (tb.user("engine-pop"), tb.user("engine-ann"));
    let mut d = Desk::new(&tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, pop3(&tb, &me)).await.unwrap().id;
    d.until_idle(id).await;
    send(&d, id, &[&ann.name], "one").await;
    until_received(&d, &tb, &ann, 1).await;
    d.until("it is in Sent", async || shown(&d, id).await == 1)
        .await;
    d.restart().await;
    d.until_idle(id).await;
    assert_eq!(shown(&d, id).await, 1);
    assert!(outbox(&d).await.is_empty());
    let there = tb.imap(&me).folders();
    for f in there {
        assert!(subjects(&tb, &me, &f.name).is_empty(), "{}", f.name);
    }
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_server_says_about_recipients_and_messages_is_what_the_user_sees() {
    let Some(tb) = testbed() else { return };
    let (me, ann) = (tb.user("engine-send"), tb.user("engine-ann"));
    let d = Desk::new(&tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, imap(&tb, &me)).await.unwrap().id;
    d.until_idle(id).await;
    let some = send(&d, id, &[&ann.name, tb.rejected_address()], "some").await;
    let nobody = send(&d, id, &[tb.rejected_address()], "nobody").await;
    let spam = send(&d, id, &["spam@full.test"], "spam").await;
    let later = send(&d, id, &["deferred@full.test"], "later").await;
    let busy = send(&d, id, &["busy@full.test"], "busy").await;
    use OutboxState::*;
    for (id, expected) in [
        (some, Sent),
        (nobody, Failed),
        (spam, Failed),
        (later, Waiting),
        (busy, Waiting),
    ] {
        d.until("the message has its state", async || {
            state(&d, id).await == Some(expected)
        })
        .await;
    }
    let all = outbox(&d).await;
    let some = all.iter().find(|i| i.id == some).unwrap();
    assert_eq!(some.rejected.len(), 1);
    assert_eq!(some.rejected[0].email, tb.rejected_address());
    for item in &all {
        println!("{}: {:?} {:?}", item.subject, item.state, item.error);
        let said = item.error.as_ref().map_or("", |e| &e.message);
        assert!(!said.contains('@'), "{said}");
    }
    // They can all be taken back, except the one that somebody has.
    for item in all.iter().filter(|i| i.state != Sent) {
        let by = OutboxRef { outbox_id: item.id };
        assert_eq!(
            d.engine.outbox_cancel(by).await.unwrap().subject,
            item.subject
        );
    }
    assert_eq!(subjects(&tb, &ann, "INBOX"), ["some"]);
    d.engine.stop().await;
}

/// The connection breaks after every so many bytes, in both directions. Whoever is told that a message was
/// not sent can rely on it, and nobody gets it twice.
#[tokio::test(flavor = "multi_thread")]
async fn the_connection_breaks_at_any_point() {
    let Some(tb) = testbed() else { return };
    let (me, ann) = (tb.user("engine-send"), tb.user("engine-ann"));
    let lag = Lag::to((tb.host(), tb.postfix().submissions));
    let mut config = imap(&tb, &me);
    if let Outgoing::Smtp { server } = &mut config.outgoing {
        server.port = lag.port();
    }
    let d = Desk::new(&tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, config).await.unwrap().id;
    d.until_idle(id).await;
    // How much goes in each direction when nothing breaks.
    lag.cut();
    let before = [Side::Client, Side::Server].map(|s| lag.bytes(s));
    send(&d, id, &[&ann.name], "whole").await;
    until_received(&d, &tb, &ann, 1).await;
    d.until("it is done", async || outbox(&d).await.is_empty())
        .await;
    let whole = [Side::Client, Side::Server].map(|s| lag.bytes(s));

    let (mut sent, mut doubts) = (vec!["whole".to_owned()], BTreeSet::new());
    let points = 14;
    for (i, side) in [Side::Client, Side::Server].into_iter().enumerate() {
        let size = whole[i] - before[i];
        for n in 0..=points {
            let at = size * n / points;
            let subject = format!("{side:?} {n:02}");
            lag.cut();
            lag.inject(Fault::after_bytes(side, at));
            let id = send(&d, id, &[&ann.name], &subject).await;
            d.until("something has become of it", async || {
                let all = outbox(&d).await;
                let Some(i) = all.into_iter().find(|i| i.id == id) else {
                    return true;
                };
                // If the line of a busy computer breaks a second time, the next attempt is a minute later. Whoever
                // looks at it does not wait for that.
                if i.state == OutboxState::Waiting && i.attempts > 1 {
                    let by = OutboxRef { outbox_id: id };
                    let _ = d.engine.outbox_send_now(by).await;
                }
                matches!(i.state, OutboxState::Uncertain | OutboxState::Failed)
            })
            .await;
            lag.clear_faults();
            match state(&d, id).await {
                None => sent.push(subject),
                Some(OutboxState::Uncertain) => {
                    doubts.insert(subject);
                    let by = OutboxRef { outbox_id: id };
                    let e = d.engine.outbox_cancel(by.clone()).await.unwrap_err();
                    assert_eq!(e.kind, ErrorKind::Conflict);
                    d.engine.outbox_settle(by).await.unwrap();
                }
                other => panic!("{subject}: {other:?}"),
            }
        }
    }
    until_received(&d, &tb, &ann, sent.len()).await;
    let got = subjects(&tb, &ann, "INBOX");
    println!(
        "in doubt: {doubts:?}, arrived of these: {}",
        got.len() - sent.len()
    );
    let once: BTreeSet<&String> = got.iter().collect();
    assert_eq!(once.len(), got.len(), "twice: {got:?}");
    assert!(sent.iter().all(|s| got.contains(s)), "{sent:?} {got:?}");
    let unexpected = got
        .iter()
        .find(|s| !sent.contains(s) && !doubts.contains(*s));
    assert_eq!(unexpected, None);
    d.engine.stop().await;
}
