//! Whether filters mean the same on the server as on this computer.
//!
//! Random conditions about random mail run on real servers. Each marks the messages it matches
//! with a keyword of its own, and these are compared with an evaluation that knows nothing of
//! Sieve.

mod common;

use common::{Dice, SERVERS, client, model, number, rule, weaker};
use pr_sieve::Action;
use pr_testbed::{Server, Testbed, wait_until};
use std::{collections::BTreeMap, time::Duration};

#[tokio::test(flavor = "multi_thread")]
async fn random_conditions() {
    let mut dice = Dice(number("POSTRIDER_SEED", 1));
    for _ in 0..number("POSTRIDER_ROUNDS", 2) {
        compare(&mut dice, &SERVERS.map(|server| (server, None))).await;
    }
}

/// Servers that know less: what they get means the same, and the rest stays here.
#[tokio::test(flavor = "multi_thread")]
async fn random_conditions_for_weak_servers() {
    let mut dice = Dice(number("POSTRIDER_SEED", 1));
    let weak = [
        "imap4flags",
        "imap4flags variables body mime",
        "imap4flags regex envelope",
    ];
    compare(
        &mut dice,
        &weak.map(|extensions| (Server::Full, Some(extensions))),
    )
    .await;
}

async fn compare(dice: &mut Dice, servers: &[(Server, Option<&str>)]) {
    let Some(tb) = Testbed::get() else { return };
    let (mut compared, mut matched, mut unclear, mut stated) = (0, 0, 0, 0);
    let mut left = BTreeMap::<String, usize>::new();
    for &(server, extensions) in servers {
        let user = tb.user_on(server, "meaning");
        let mails: Vec<_> = (0..40)
            .map(|n| model::Mail::random(dice, &format!("{n}@example.org"), &user.name))
            .collect();
        let rules: Vec<_> = (0..60)
            .map(|n| {
                let condition = model::condition(dice, &mails, 3);
                rule(&n.to_string(), condition, &[Action::Flag(format!("r{n}"))])
            })
            .collect();
        let client = match extensions {
            Some(extensions) => weaker(&tb, &user, extensions).await,
            None => client(&tb, &user),
        };
        let installed = client.set_rules(&rules, None).await.unwrap();
        let raws: Vec<_> = mails.iter().map(model::Mail::raw).collect();
        tb.deliver_all(&user, raws.iter().map(Vec::as_slice));
        let mut imap = tb.imap(&user);
        let there = wait_until(Duration::from_secs(20), "all messages", || {
            let there = imap.messages("INBOX");
            (there.len() == mails.len()).then_some(there)
        });
        for message in there {
            let id = message
                .message_id
                .as_deref()
                .unwrap()
                .trim_matches(['<', '>']);
            let at = mails.iter().position(|m| m.id == id).unwrap();
            let mail = &mails[at];
            // Some servers measure a message before they add header fields of their own.
            let sizes = [raws[at].len() as u64, message.size];
            for (rule, outcome) in rules.iter().zip(&installed.outcomes) {
                if !outcome.on_server {
                    let note = outcome.note.clone().unwrap();
                    assert_ne!(note, "The server does not accept this filter", "{rule:?}");
                    *left.entry(note).or_default() += 1;
                    continue;
                }
                let [expected, other] = sizes.map(|size| mail.matches(&rule.condition, size));
                if expected != other {
                    unclear += 1;
                    continue;
                }
                let is_marked = message.has_flag(&format!("r{}", rule.id));
                let is_stated = outcome.note.as_ref().is_some_and(|n| n.contains("accent"));
                if is_stated && expected != is_marked {
                    stated += 1;
                    continue;
                }
                compared += 1;
                matched += usize::from(expected);
                if expected != is_marked {
                    let script = client.get("postrider").await.unwrap();
                    let start = script.find(&format!("# rule:[{}]", rule.name)).unwrap();
                    let end = script[start + 1..]
                        .find("# ")
                        .map_or(script.len(), |n| start + n);
                    panic!(
                        "{server:?}: expected {expected}\n{:#?}\n{mail:#?}\n{}",
                        rule.condition,
                        &script[start..end]
                    );
                }
            }
        }
        tb.remove(&user);
    }
    println!(
        "{compared} compared, {matched} matched, {unclear} unclear, {stated} differ as stated"
    );
    println!("Left to this computer: {left:#?}");
    assert!(matched * 20 > compared && unclear * 20 < compared && stated * 5 < compared);
}
