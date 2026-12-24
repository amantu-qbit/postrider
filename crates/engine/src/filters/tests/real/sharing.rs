//! Two computers with the same account. Whatever happens to the filters on them, and in whatever order, in
//! the end both have the same ones, and so does the server.

use super::{Real, SERVERS, arrived, client, config, deliver, jmap, number, testbed};
use crate::filters::note::MARKER;
use crate::filters::tests::model::Dice;
use crate::rules;
use crate::rules::tests::run;
use pr_testbed::imap::encode_name;
use pr_testbed::{Server, Testbed, User};
use pr_types::RuleId;
use pr_types::api::{ReorderRulesReq, Rule, RuleAction, RuleRef};
use std::collections::BTreeSet;
use std::time::Duration;

const STEPS: usize = 24;
/// IMAP and JMAP do not write this name in the same way.
const FOLDER: &str = "Gärten & Co";
const QUERIES: &[&str] = &[
    "subject:alpha",
    "from:bob",
    "is:important",
    "larger:1M OR from:ann",
];

/// Another computer of the same user, whose mail program was set up in another way if the server knows several.
async fn another(tb: &Testbed, user: &User) -> Real {
    let config = match user.server {
        Server::Stalwart => jmap(tb, user),
        _ => config(tb, user),
    };
    Real::with(tb, user, config).await
}

/// What both should agree about.
async fn filters(c: &Real) -> Vec<String> {
    let one = |r: Rule| {
        let deeds: Vec<String> = r
            .actions
            .iter()
            .map(|a| match a {
                // Ids are different everywhere.
                RuleAction::Move { .. } => "move".to_owned(),
                other => format!("{other:?}"),
            })
            .collect();
        let (on, stop) = (r.enabled, r.stop);
        format!("{}: {} {deeds:?} {on} {stop}", r.name, r.query)
    };
    c.rules().await.into_iter().map(one).collect()
}

fn name(filter: &str) -> &str {
    filter.split(':').next().unwrap()
}

/// The user does something with the filters. Returns what it was.
async fn change(c: &Real, dice: &mut Dice, seen: &mut Seen) -> String {
    let all = c.rules().await;
    let any = |dice: &mut Dice| (!all.is_empty()).then(|| all[dice.below(all.len())].clone());
    match dice.below(8) {
        3 | 4 if !all.is_empty() => {
            let old = any(dice).unwrap();
            let query = (*dice.pick(QUERIES)).to_owned();
            let story = format!("{} means {query}", old.name);
            save(c, Rule { query, ..old }).await;
            story
        }
        5 if !all.is_empty() => {
            let old = any(dice).unwrap();
            let enabled = !old.enabled;
            let story = format!("{} is on: {enabled}", old.name);
            save(c, Rule { enabled, ..old }).await;
            story
        }
        6 if !all.is_empty() => {
            let old = any(dice).unwrap();
            seen.deleted.insert(old.name.clone());
            let req = RuleRef { rule_id: old.id };
            rules::delete(&c.session, req).await.unwrap();
            format!("{} is deleted", old.name)
        }
        7 if all.len() > 1 => {
            let mut rule_ids: Vec<RuleId> = all.iter().map(|r| r.id).collect();
            for n in 1..rule_ids.len() {
                rule_ids.swap(n, dice.below(n + 1));
            }
            let req = ReorderRulesReq { rule_ids };
            rules::reorder(&c.session, req).await.unwrap();
            "another order".to_owned()
        }
        _ => {
            let name = format!("f{}", seen.made.len());
            seen.made.insert(name.clone());
            let deed = match dice.below(3) {
                0 => RuleAction::Star,
                1 => RuleAction::MarkRead,
                _ => c.to_folder(FOLDER).await,
            };
            let query = *dice.pick(QUERIES);
            c.save(&name, query, &[deed]).await;
            format!("{name} is new and means {query}")
        }
    }
}

/// Somebody else may have deleted it a moment ago. Then it is new.
async fn save(c: &Real, rule: Rule) {
    rules::save(&c.session, rule).await.unwrap();
}

/// Names of filters.
#[derive(Default)]
struct Seen {
    made: BTreeSet<String>,
    deleted: BTreeSet<String>,
}

async fn history(tb: &Testbed, server: Server, seed: u64, is_calm: bool) {
    let mut dice = Dice(seed);
    let me = tb.user_on(server, "filters-share");
    tb.imap(&me).create(&encode_name(FOLDER));
    let mut all = [Real::new(tb, &me).await, another(tb, &me).await];
    let mut seen = Seen::default();
    let mut story = Vec::new();
    for _ in 0..STEPS {
        let who = dice.below(2);
        if !is_calm && dice.one_in(6) {
            let c = &mut all[who];
            if c.is_on {
                story.push(format!("{who} is switched off"));
                c.stop().await;
            } else {
                story.push(format!("{who} is switched on"));
                c.start().await;
            }
        }
        if !all[who].is_on {
            continue;
        }
        let what = change(&all[who], &mut dice, &mut seen).await;
        story.push(format!("{who}: {what}"));
        if is_calm {
            // Both have time to hear of it, so there is only one way in which this can end.
            all[who].agreed().await;
            all[1 - who].look().await;
            let both = [filters(&all[0]).await, filters(&all[1]).await];
            assert_eq!(both[0], both[1], "{server:?}, seed {seed}: {story:#?}");
        } else {
            tokio::time::sleep(Duration::from_millis(dice.below(200) as u64)).await;
        }
    }
    for c in &mut all {
        if !c.is_on {
            c.start().await;
        }
    }
    for c in [0, 1, 0, 1] {
        all[c].look().await;
    }

    let both = [filters(&all[0]).await, filters(&all[1]).await];
    assert_eq!(both[0], both[1], "{server:?}, seed {seed}: {story:#?}");
    let there = client(tb, &me).filters().await.unwrap();
    let whole = there
        .rules
        .iter()
        .filter(|r| r.id != MARKER && !r.id.contains('/'));
    let names: Vec<&str> = whole.map(|r| r.name.as_str()).collect();
    let here: Vec<&str> = both[0].iter().map(|f| name(f)).collect();
    let (mut a, mut b) = (names.clone(), here.clone());
    a.sort_unstable();
    b.sort_unstable();
    assert_eq!(a, b, "{server:?}, seed {seed}: {story:#?}");
    // Nothing gets lost, and nothing comes from nowhere.
    let here: BTreeSet<String> = here.into_iter().map(str::to_owned).collect();
    let kept: BTreeSet<String> = seen.made.difference(&seen.deleted).cloned().collect();
    assert!(
        kept.is_subset(&here) && here.is_subset(&seen.made),
        "{here:?} but not {kept:?}, {server:?}, seed {seed}: {story:#?}"
    );
    for c in &mut all {
        c.stop().await;
    }
    tb.remove(&me);
}

#[test]
fn whatever_two_computers_change_both_have_the_same_filters() {
    let Some(tb) = testbed() else { return };
    run(async {
        for seed in 1..=number("PR_ROUNDS", 2) {
            let [a, b] = SERVERS.map(|server| history(&tb, server, seed, false));
            tokio::join!(a, b);
        }
    });
}

#[test]
fn a_change_on_one_computer_is_the_same_change_on_the_other() {
    let Some(tb) = testbed() else { return };
    run(async {
        for seed in 1..=number("PR_ROUNDS", 1) {
            let [a, b] = SERVERS.map(|server| history(&tb, server, 1000 + seed, true));
            tokio::join!(a, b);
        }
    });
}

/// A new computer finds the filters, and the server goes on applying them.
#[test]
fn a_new_computer_takes_over_what_is_there() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-new");
            tb.imap(&me).create(&encode_name(FOLDER));
            let mut old = Real::new(&tb, &me).await;
            let work = old.to_folder(FOLDER).await;
            old.save("work", "from:bob", &[work, RuleAction::Star])
                .await;
            old.save("here", "is:important", &[RuleAction::MarkRead])
                .await;
            old.agreed().await;
            let mine = filters(&old).await;
            old.stop().await;

            let new = another(&tb, &me).await;
            new.look().await;
            assert_eq!(filters(&new).await, mine);
            let there = new.rules().await;
            assert!(there[0].on_server && !there[1].on_server, "{there:?}");
            assert!(there.iter().all(|r| r.account_id == Some(new.id)));
            deliver(&tb, &me, "one");
            let spots = arrived(&tb, &me, &["one"]);
            assert_eq!(spots["one"][0].0, FOLDER);

            // Its first change is one for the old one.
            let work = there[0].clone();
            save(
                &new,
                Rule {
                    enabled: false,
                    ..work
                },
            )
            .await;
            new.agreed().await;
            old.start().await;
            old.look().await;
            assert_eq!(filters(&old).await, filters(&new).await);
            assert!(!old.rules().await[0].enabled);
            for mut c in [old, new] {
                c.stop().await;
            }
            tb.remove(&me);
        }
    });
}
