//! What a long absence costs. These are measurements; what they check is only what does not depend on how
//! busy the computer is.

use super::super::step::PORTION;
use super::*;
use pr_types::api::RuleAction;
use pr_types::{Flags, Timestamp};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const MESSAGES: usize = 5000;
const FILTERS: usize = 50;
/// What a large provider hands out in one go.
const BATCH: usize = 400;

/// Fifty filters like people have them: about somebody, about words in the subject, and a few that concern
/// many messages.
async fn fifty_filters(b: &Bench) {
    let work = mailbox(b, b.id, "Work").await;
    for n in 0..FILTERS {
        let action = match n % 5 {
            0 => RuleAction::Move { mailbox_id: work },
            1 => RuleAction::Star,
            2 => RuleAction::MarkRead,
            3 => RuleAction::Archive,
            _ => RuleAction::Important,
        };
        let query = if n.is_multiple_of(2) {
            format!("from:p{n}@")
        } else {
            format!("subject:topic{n}x")
        };
        save(b, &query, &[action]).await;
    }
}

fn letter(n: usize) -> Bytes {
    let topic = if n.is_multiple_of(3) {
        format!("About topic{}x", n % 100)
    } else {
        format!("Letter {n}")
    };
    mail(
        &format!("Person <p{}@example.org>", n % 200),
        &format!("{topic} {n}"),
        "Hi",
    )
}

/// How long somebody who wants the turn has to wait for it, at the most.
fn longest_wait(b: &Bench) -> (Arc<AtomicU64>, tokio::task::JoinHandle<()>) {
    let (longest, account) = (Arc::new(AtomicU64::new(0)), b.account());
    let out = longest.clone();
    let watch = tokio::spawn(async move {
        loop {
            let start = Instant::now();
            drop(account.turn().await);
            longest.fetch_max(
                u64::try_from(start.elapsed().as_millis()).unwrap(),
                Ordering::Relaxed,
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    (out, watch)
}

/// Prints the time until everything is settled and what it was spent on.
async fn measure(style: Style, batch: usize, filters: bool) {
    let mut b = Bench::new(FakeServer::new(style)).await;
    if filters {
        fifty_filters(&b).await;
    }
    let mut ears = Ears::new(&b);
    let account = b.account();
    let now: Timestamp = b.session.now() - 3600;
    b.server.offline(true);
    b.until("the connection is gone", || async { !account.is_online() })
        .await;
    let (longest, watch) = longest_wait(&b);
    let start = Instant::now();
    for first in (0..MESSAGES).step_by(batch) {
        let last = (first + batch).min(MESSAGES);
        for n in first..last {
            b.server.deliver_at("INBOX", letter(n), now + n as i64);
        }
        b.server.offline(false);
        while account.status().state != pr_types::api::SyncPhase::Idle || !account.is_online() || {
            let all = b
                .session
                .store
                .messages_after(Some(b.id), None, pr_types::MessageId(0), 10_000)
                .await;
            all.unwrap().len() < last
        } {
            assert!(start.elapsed() < Duration::from_secs(300));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    while !b.session.store.arrivals(b.id, 1).await.unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let total = start.elapsed();
    watch.abort();
    rest(&mut b).await;
    let trouble = &b.session.arrivals.trouble;
    let (steps, longest) = (trouble.count(At::Judged), longest.load(Ordering::Relaxed));
    println!(
        "{style:?}, {batch} at a time, {}: {total:?}, of it {:?} deciding and \
         {:?} settling in {steps} steps. Longest wait for the turn {longest} ms",
        if filters {
            "fifty filters"
        } else {
            "no filters"
        },
        trouble.time_to(At::Judged),
        trouble.time_to(At::Settled),
    );
    assert!(
        steps <= MESSAGES / PORTION + 3 * MESSAGES.div_ceil(batch),
        "{steps}"
    );
    if !filters {
        return;
    }
    let starred = b
        .server
        .messages("INBOX")
        .iter()
        .filter(|m| m.flags.contains(Flags::FLAGGED))
        .count();
    assert!(
        starred > 0
            && !b.server.messages("Work").is_empty()
            && !b.server.messages("Archive").is_empty()
    );
    // The first messages of a batch may be fetched before the last ones are there.
    assert!(ears.heard().await.len() <= 3 * MESSAGES.div_ceil(batch));
}

#[test]
#[ignore = "a measurement of about a minute"]
fn five_thousand_messages_and_fifty_filters() {
    run(async {
        for style in BOTH {
            measure(style, BATCH, false).await;
            measure(style, BATCH, true).await;
        }
        // More than any provider hands out at once.
        measure(Style::Folders, MESSAGES, true).await;
    });
}
