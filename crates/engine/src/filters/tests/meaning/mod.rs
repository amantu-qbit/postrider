//! Whether a filter means the same messages on a server as here.
//!
//! Generated queries are translated and put on a real server, which applies them to generated messages and
//! to some that were made to be difficult. Then this computer downloads the messages and judges them with
//! the store, as the filters do. For each query the server marks two things: what is `surely` meant, and what
//! `maybe`. Between the two is what it cannot know.

mod letters;
mod pool;
mod reasons;

use super::super::translate::Meaning;
use super::model::Dice;
use super::real::{Real, SERVERS, client, config, number, testbed};
use crate::rules::tests::run;
use letters::difficult;
use pool::Pool;
use pr_mime::parse_message;
use pr_sieve::{Action, Rule};
use pr_store::Query;
use pr_testbed::Testbed;
use pr_testbed::generate::{Mailbox, Options, broken, foreign};
use pr_types::{AccountConfig, Address, MessageHeaders, MessageId, Priority, RemoteRef};
use reasons::reason;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Queries in one script.
const TOGETHER: usize = 60;
/// Generated messages for one script.
const MESSAGES: usize = 90;

/// One question: a query as text, and what became of it.
struct Asked {
    text: String,
    query: Query,
    meaning: Meaning,
    /// The server applies both.
    is_there: bool,
}

#[derive(Debug, Default)]
struct Tally {
    queries: usize,
    /// The server has to say the same as the store about all messages.
    exact: usize,
    refused: BTreeMap<String, usize>,
    judged: usize,
    meant: usize,
    /// By what is different about them.
    explained: BTreeMap<&'static str, usize>,
    /// The most bytes that the server has added to a message.
    added: u64,
}

/// What the server and this computer say about these queries.
async fn compare(
    tb: &Testbed,
    server: pr_testbed::Server,
    round: u64,
    tally: &mut Tally,
) -> Vec<String> {
    let user = tb.user_on(server, "filters-meaning");
    let options = Options {
        max_attachment: 20_000,
        ..Options::new(1000 + round, 1_798_012_800, MESSAGES)
    };
    let mut raws: Vec<Vec<u8>> = Mailbox::new(options).messages().map(|m| m.raw).collect();
    raws.extend(difficult());
    let mut dice = Dice(round * 7919 + 5);
    let (all_foreign, all_broken) = (foreign(), broken());
    raws.extend((0..20).map(|_| dice.pick(&all_foreign).raw.clone()));
    let small = |raw: &&Vec<u8>| raw.len() < 200_000 && raw.windows(3).all(|w| w != b"\0\0\0");
    raws.extend((0..10).filter_map(|_| Some(&dice.pick(&all_broken).raw).filter(small).cloned()));
    // One server drops a message that it has seen already.
    let mut ids = HashSet::new();
    raws.retain(|raw| {
        let id = parse_message(raw).headers.message_id;
        id.is_some_and(|id| ids.insert(id))
    });

    let mut pool = Pool::default();
    raws.iter().for_each(|raw| pool.learn(raw));
    let mut asked: Vec<Asked> = Vec::new();
    while asked.len() < TOGETHER {
        let depth = [0, 0, 0, 2][dice.below(4)];
        let text = pool.query(&mut dice, depth);
        let (query, error) = Query::parse(&text, false);
        let meaning = Meaning::of(query.expr());
        if error.is_none() && !query.is_empty() && meaning.unknown.is_none() {
            asked.push(Asked {
                text,
                query,
                meaning,
                is_there: true,
            });
        }
    }

    let mark = |kind: &str, n: usize, condition| Rule {
        id: format!("{kind}{n}"),
        name: format!("{kind}{n}"),
        condition,
        actions: vec![Action::Flag(format!("{kind}{n}"))],
        stop: false,
        source: String::new(),
    };
    let rules: Vec<Rule> = asked
        .iter()
        .enumerate()
        .flat_map(|(n, a)| {
            [
                mark("s", n, a.meaning.surely.clone()),
                mark("m", n, a.meaning.maybe.clone()),
            ]
        })
        .collect();
    let installed = client(tb, &user).set_rules(&rules, None).await.unwrap();
    assert_eq!(installed.problem, None);
    for (rule, outcome) in rules.iter().zip(&installed.outcomes) {
        if !outcome.on_server {
            let n: usize = rule.id[1..].parse().unwrap();
            asked[n].is_there = false;
            *tally
                .refused
                .entry(outcome.note.clone().unwrap())
                .or_default() += 1;
        }
    }

    tokio::task::block_in_place(|| tb.deliver_all(&user, raws.iter().map(Vec::as_slice)));
    // The script of this user would be taken for something that has to be tidied up.
    let without = AccountConfig {
        sieve: None,
        ..config(tb, &user)
    };
    let mut c = Real::with(tb, &user, without).await;
    let inbox = c.mailbox("INBOX").await;
    let store = &c.session.store;
    let everything = async || {
        store
            .messages_after(Some(c.id), Some(inbox), MessageId(0), 5000)
            .await
            .unwrap()
    };
    c.until("all messages", async || {
        everything().await.len() == raws.len()
    })
    .await;
    let ids = everything().await;
    let account = c.session.account(c.id).unwrap();
    let missing = account.texts(&c.session, &ids, Priority::Interactive).await;
    assert!(missing.is_empty(), "{missing:?}");

    let marks = tokio::task::block_in_place(|| tb.imap(&user).flags("INBOX"));
    let mut letters = Vec::new();
    for id in &ids {
        let m = store.message(*id).await.unwrap();
        let Some(&RemoteRef::Uid { uid, .. }) = m.r#ref.as_ref() else {
            panic!("{:?}", m.r#ref)
        };
        // Messages arrive in the order in which they were sent.
        let raw = &raws[usize::try_from(uid).unwrap() - 1];
        let sent = u64::try_from(raw.len()).unwrap();
        tally.added = tally.added.max(m.size.saturating_sub(sent));
        letters.push((*id, m, raw, &marks[&uid]));
    }
    let mut wrong = Vec::new();
    let queries: Vec<Query> = asked.iter().map(|a| a.query.clone()).collect();
    let here = store.matching_each(queries, ids).await.unwrap();
    for (n, a) in asked.iter().enumerate().filter(|(_, a)| a.is_there) {
        let here = here[n].as_ref().unwrap();
        assert!(here.text_needed.is_empty(), "{}", a.text);
        let meant: BTreeSet<MessageId> = here.matching.iter().copied().collect();
        tally.queries += 1;
        tally.exact += usize::from(a.meaning.is_exact());
        tally.meant += meant.len();
        for (id, m, raw, flags) in &letters {
            tally.judged += 1;
            let has = |kind: &str| {
                let name = format!("{kind}{n}");
                flags.iter().any(|f| f.eq_ignore_ascii_case(&name))
            };
            let (surely, maybe, here) = (has("s"), has("m"), meant.contains(id));
            if (!surely || here) && (!here || maybe) && (!a.meaning.is_exact() || surely == here) {
                continue;
            }
            if let Some(why) = reason(&a.query, m, raw) {
                *tally.explained.entry(why).or_default() += 1;
                continue;
            }
            wrong.push(format!(
                "{server:?} {}: here {here}, surely {surely}, maybe {maybe}\n  {}\n  {:?}\n",
                a.text,
                about(&m.headers),
                String::from_utf8_lossy(&raw[..raw.len().min(3000)]),
            ));
        }
    }
    c.stop().await;
    tokio::task::block_in_place(|| tb.remove(&user));
    wrong
}

fn about(h: &MessageHeaders) -> String {
    let people = |all: &[Address]| -> Vec<String> {
        all.iter()
            .map(|a| format!("{:?} <{}>", a.name, a.email))
            .collect()
    };
    format!(
        "{:?} from {:?} to {:?} cc {:?}",
        h.subject,
        people(&h.from),
        people(&h.to),
        people(&h.cc)
    )
}

#[test]
fn a_query_means_the_same_on_real_servers() {
    let Some(tb) = testbed() else { return };
    run(async {
        let mut wrong = Vec::new();
        for server in SERVERS {
            let mut tally = Tally::default();
            for round in 0..number("PR_ROUNDS", 2) {
                wrong.extend(compare(&tb, server, round, &mut tally).await);
            }
            println!("{server:?}: {tally:?}");
            assert!(tally.exact > 50 && tally.meant > 100, "{tally:?}");
        }
        let some: String = wrong.iter().take(60).map(String::as_str).collect();
        assert!(wrong.is_empty(), "{} differences\n{some}", wrong.len());
    });
}
