//! A filter that forwards is moved between the server and the computers while mail keeps arriving, and
//! computers are switched on and off. Every message is forwarded once, by whoever it is.

use super::{Real, SERVERS, deliver, deliver_report, from_computers, number, spots, testbed};
use crate::filters::tests::model::Dice;
use crate::rules;
use crate::rules::tests::run;
use pr_testbed::{Server, Testbed};
use pr_types::api::{Rule, RuleAction};
use std::collections::BTreeMap;
use std::time::Duration;

/// All of them mean `alpha`, whoever judges them.
const QUERIES: &[&str] = &[
    // The server decides it.
    "subject:alpha",
    // Only computers know when "now" is.
    "subject:alpha newer_than:7d",
    // The server does one part of it, and computers the other: only they see the word in the name of a file,
    // which every `beta` has.
    "subject:alpha OR report",
];
/// Filters that change more often than this are not left to a server at all.
const CHANGES: usize = 6;
const STEPS: usize = 16;

/// Who has forwarded what.
#[derive(Debug, Default)]
struct Tally {
    by_server: usize,
    by_computers: usize,
}

async fn history(tb: &Testbed, server: Server, seed: u64, computers: usize) -> Tally {
    let mut dice = Dice(seed);
    let me = tb.user_on(server, "filters-move");
    let friend = tb.user_on(server, "filters-friend");
    let mut all = Vec::new();
    for _ in 0..computers {
        all.push(Real::new(tb, &me).await);
    }
    let to = RuleAction::Forward {
        to: friend.name.clone(),
    };
    all[0]
        .save("send", QUERIES[0], &[to, RuleAction::Star])
        .await;
    all[0].agreed().await;

    let mut story = Vec::new();
    let mut sent = Vec::new();
    let mut changes = 0;
    for n in 0..STEPS {
        let who = dice.below(all.len());
        let c = &mut all[who];
        match dice.below(4) {
            0 | 1 if c.is_on && changes < CHANGES => {
                if dice.one_in(2) {
                    c.look().await;
                }
                if let Some(rule) = c.rules().await.pop() {
                    let query = *dice.pick(QUERIES);
                    changes += usize::from(rule.query != query);
                    story.push(format!("{who} saves {query}"));
                    let query = query.to_owned();
                    let rule = Rule { query, ..rule };
                    rules::save(&c.session, rule).await.unwrap();
                }
            }
            2 if c.is_on => {
                story.push(format!("{who} is switched off"));
                c.stop().await;
            }
            2 => {
                story.push(format!("{who} is switched on"));
                c.start().await;
            }
            _ => {}
        }
        for part in 0..=dice.below(2) {
            tokio::time::sleep(Duration::from_millis(dice.below(250) as u64)).await;
            let word = *dice.pick(&["alpha", "alpha", "beta", "gamma"]);
            let subject = format!("{word} {n} {part}");
            story.push(subject.clone());
            if word == "beta" {
                deliver_report(tb, &me, &subject);
            } else {
                deliver(tb, &me, &subject);
            }
            sent.push(subject);
        }
    }

    for c in &mut all {
        if !c.is_on {
            c.start().await;
        }
    }
    let count = async |all: &[Real]| {
        let mut by: BTreeMap<String, (usize, Vec<usize>)> = BTreeMap::new();
        for (subject, spots) in spots(tb, &friend) {
            by.entry(subject).or_default().0 = spots.len();
        }
        for (n, c) in all.iter().enumerate() {
            for (subject, _) in c.forwarded().await {
                by.entry(subject).or_default().1.push(n);
            }
        }
        by
    };
    let is_done = async || {
        let by = count(&all).await;
        let alphas = sent.iter().filter(|s| s.starts_with("alpha"));
        alphas.into_iter().all(|s| by.contains_key(s))
    };
    all[0].until("everything is forwarded", is_done).await;
    // Whoever does it again would do it now.
    for c in &all {
        c.sync().await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;

    let by = count(&all).await;
    let mut tally = Tally::default();
    for (subject, (server, computers)) in &by {
        let times = server + computers.len();
        let is_meant = !subject.starts_with("gamma");
        assert!(
            is_meant && times == 1,
            "{subject} by {server} and {computers:?}, seed {seed}: {story:#?}"
        );
        tally.by_server += server;
        tally.by_computers += computers.len();
    }
    // And the friend has got what the computers wanted to send, once.
    let theirs = by
        .iter()
        .filter(|(_, (_, computers))| !computers.is_empty());
    let theirs: Vec<String> = theirs.map(|(subject, _)| subject.clone()).collect();
    let has_come = async || from_computers(tb, &friend).len() >= theirs.len();
    all[0].until("their mail arrives", has_come).await;
    assert_eq!(
        from_computers(tb, &friend),
        theirs,
        "seed {seed}: {story:#?}"
    );
    for c in &mut all {
        c.stop().await;
    }
    [&me, &friend].iter().for_each(|user| tb.remove(user));
    tally
}

async fn histories(computers: usize, first: u64) {
    let Some(tb) = testbed() else { return };
    let mut tally = Tally::default();
    for seed in first..first + number("PR_ROUNDS", 2) {
        let [a, b] = SERVERS.map(|server| history(&tb, server, seed, computers));
        for one in <[Tally; 2]>::from(tokio::join!(a, b)) {
            tally.by_server += one.by_server;
            tally.by_computers += one.by_computers;
        }
    }
    println!("{computers} computers: {tally:?}");
    assert!(tally.by_server > 0 && tally.by_computers > 0, "{tally:?}");
}

#[test]
fn a_filter_that_moves_forwards_every_message_once() {
    run(histories(1, 1));
}

#[test]
fn a_filter_that_two_computers_change_forwards_every_message_once() {
    run(histories(2, 100));
}
