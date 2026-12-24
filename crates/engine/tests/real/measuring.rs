//! Numbers for the report. Run one at a time, because each looks at the whole process:
//! `cargo test -p pr-engine --test real measuring::<name> -- --ignored --exact --nocapture`

use crate::desk::*;
use pr_testbed::generate::{Mailbox, Options};
use pr_testbed::{Server, Testbed};
use pr_types::api::*;
use pr_types::*;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_owned()
}

/// Private and shared memory of this process that is in use, in MB.
pub fn memory() -> f64 {
    let all = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let kb = all
        .lines()
        .find_map(|l| l.strip_prefix("Pss:"))
        .unwrap()
        .trim()
        .trim_end_matches(" kB");
    kb.parse::<f64>().unwrap() / 1024.0
}

async fn first_page(
    tb: &Testbed,
    server: Server,
    config: fn(&Testbed, &pr_testbed::User) -> AccountConfig,
) {
    let user = tb.user_on(server, "engine-measure");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let filled = tb.fill(
        &user,
        &Mailbox::new(Options::new(7, now, 5000).owner(&user.name)),
    );
    let there = filled.folder("INBOX").len() as u32;
    let d = Desk::new(tb).await;
    let start = Instant::now();
    let id = d.add(&user, config(tb, &user)).await.unwrap().id;
    let added = start.elapsed();
    let growth = Mutex::new(Vec::new());
    d.until("the first page", async || {
        let (n, mut growth) = (d.inbox(id).await, growth.lock().unwrap());
        if n > 0 && growth.last().is_none_or(|(_, last)| *last != n) {
            growth.push((start.elapsed().as_millis(), n));
        }
        n >= 50.min(there)
    })
    .await;
    let page = start.elapsed();
    d.until_idle(id).await;
    println!(
        "{server:?}: added after {added:?}, first page after {page:?}, idle after {:?} with {} conversations of {there} messages in the inbox; load {}; milliseconds and conversations until the page was full: {:?}",
        start.elapsed(),
        d.inbox(id).await,
        load(),
        growth.lock().unwrap()
    );
    d.engine.stop().await;
    tb.remove(&user);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn first_page_imap() {
    let Some(tb) = testbed() else { return };
    first_page(&tb, Server::Full, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn first_page_jmap() {
    let Some(tb) = testbed() else { return };
    first_page(&tb, Server::Stalwart, jmap).await;
}

/// From the moment the server has the message to the event. Delivery itself is not counted: the clock
/// starts when the last byte is sent.
async fn latency(
    tb: &Testbed,
    server: Server,
    config: fn(&Testbed, &pr_testbed::User) -> AccountConfig,
) {
    let user = tb.user_on(server, "engine-latency");
    let mut d = Desk::new(tb).await;
    let id = d.add(&user, config(tb, &user)).await.unwrap().id;
    d.until_idle(id).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut all = Vec::new();
    for n in 0..20 {
        d.forget_events().await;
        let raw = mail(&format!("News {n}"));
        let (delivering, tb, user) = (Instant::now(), tb.clone(), user.clone());
        let delivery = tokio::task::spawn_blocking(move || {
            tb.deliver(&user, &raw);
            Instant::now()
        });
        let changed = |e: &AppEvent| matches!(e, AppEvent::ThreadsChanged { account_id, .. } if *account_id == id);
        let mut meanwhile = Vec::new();
        d.event("news", |e| {
            meanwhile.push((delivering.elapsed(), format!("{e:?}")));
            changed(e).then_some(())
        })
        .await;
        let seen = Instant::now();
        let delivered = delivery.await.unwrap();
        let took = seen.saturating_duration_since(delivered);
        if took > Duration::from_secs(2) {
            println!("number {n} took {took:?}: {meanwhile:#?}");
        }
        all.push((took, seen - delivering));
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    all.sort();
    println!(
        "{server:?}: from delivery (when the server says so) to the event: median {:?}, slowest {:?}; from the \
         start of the delivery: median {:?}; load {}",
        all[10].0,
        all[19].0,
        all[10].1,
        load()
    );
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn latency_imap_dovecot() {
    let Some(tb) = testbed() else { return };
    latency(&tb, Server::Full, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn latency_imap_stalwart() {
    let Some(tb) = testbed() else { return };
    latency(&tb, Server::Stalwart, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn latency_jmap_stalwart() {
    let Some(tb) = testbed() else { return };
    latency(&tb, Server::Stalwart, jmap).await;
}

async fn idle_memory(tb: &Testbed, accounts: usize) {
    let before = memory();
    let d = Desk::new(tb).await;
    let empty = memory();
    for n in 0..accounts {
        let user = tb.user_on(
            if n % 2 == 0 {
                Server::Stalwart
            } else {
                Server::Full
            },
            "engine-memory",
        );
        let letters: Vec<_> = (0..200).map(|n| mail(&format!("Number {n}"))).collect();
        tb.deliver_all(&user, letters.iter().map(Vec::as_slice));
        let config = if n % 2 == 0 {
            jmap(tb, &user)
        } else {
            imap(tb, &user)
        };
        let id = d.add(&user, config).await.unwrap().id;
        d.until_inbox(id, 200).await;
        d.until_idle(id).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let working = memory();
    d.engine.trim();
    tokio::time::sleep(Duration::from_secs(5)).await;
    println!(
        "{accounts} accounts: {before:.1} MB before the engine, {empty:.1} MB without accounts, {working:.1} MB \
         idle, {:.1} MB after trim; load {}",
        memory(),
        load()
    );
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn memory_of_one_account() {
    let Some(tb) = testbed() else { return };
    idle_memory(&tb, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn memory_of_five_accounts() {
    let Some(tb) = testbed() else { return };
    idle_memory(&tb, 5).await;
}

/// How long the user looks at the dialog, and how long it goes on behind it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn removal() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-removal");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    tb.fill(
        &user,
        &Mailbox::new(Options::new(7, now, 5000).owner(&user.name)),
    );
    let d = Desk::new(&tb).await;
    let id = d.add(&user, jmap(&tb, &user)).await.unwrap().id;
    d.until_idle(id).await;
    let start = Instant::now();
    d.remove(id).await;
    let answered = start.elapsed();
    d.engine.stop().await;
    println!(
        "answered after {answered:?}, all deleted and closed after {:?}; load {}",
        start.elapsed(),
        load()
    );
    tb.remove(&user);
}
