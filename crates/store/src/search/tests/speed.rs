//! What searching costs in a large mailbox. A measurement: it prints numbers, and checks only that
//! the answers are right.
//!
//! ```text
//! cargo test --profile bench-fast -p pr-store --lib -- --ignored --nocapture one_hundred_thousand
//! ```
//!
//! `PR_STORE_SPEED` is a folder to keep the mailbox in for the next time. Times are those a thread was
//! really running, so that they mean something on a busy computer as well.

use super::*;
use crate::db::{Commit, Lane};
use crate::search::find::{Request, find, judge};
use crate::search::{index, page};
use crate::testing::{block_on, cpu_time};
use crate::{Change, Content};
use pr_types::ContactId;
use pr_types::api::{Action, Contact, Target};
use rand::prelude::*;
use rand::rngs::StdRng;
use rusqlite::Connection;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MESSAGES: usize = 100_000;
/// Of these, the time is taken with and without an index.
const FIRST: usize = 10_000;
const VOCABULARY: usize = 50_000;
/// Words that are in a known part of all texts.
const MARKED: [(&str, f64); 4] = [
    ("half", 0.5),
    ("tenth", 0.1),
    ("hundredth", 0.01),
    ("thousandth", 0.001),
];

/// Peak memory of this process in KiB since it was last asked.
fn peak_memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    line.and_then(|l| l.trim().trim_end_matches(" kB").parse().ok())
        .unwrap_or(0)
}

/// The `n`th word, from the most frequent one to the rarest.
fn word(mut n: usize) -> String {
    let mut out = String::new();
    loop {
        out.push(char::from(b"bdfgklmnprstvwz"[n % 15]));
        out.push(char::from(b"aeiou"[n / 15 % 5]));
        n /= 75;
        if n == 0 {
            return out;
        }
    }
}

/// Language is like that: the second word is half as frequent as the first, the third a third.
fn some_word(dice: &mut StdRng, of: usize) -> usize {
    (of as f64).powf(dice.random()) as usize - 1
}

fn some_words(dice: &mut StdRng, n: usize) -> Vec<String> {
    (0..n).map(|_| word(some_word(dice, VOCABULARY))).collect()
}

fn some_text(dice: &mut StdRng) -> String {
    // Most have about eighty words, and a few have thousands.
    let normal = (0..12).map(|_| dice.random::<f64>()).sum::<f64>() - 6.0;
    let n = (4.4 + 0.9 * normal).exp().clamp(3.0, 3000.0) as usize;
    let mut words = some_words(dice, n);
    for (marked, part) in MARKED {
        if dice.random_bool(part) {
            let at = dice.random_range(0..words.len());
            words.insert(at, marked.into());
            words.insert(at + 1, "marker".into());
        }
    }
    words.join(" ")
}

fn person(n: usize) -> (String, String) {
    let (first, last) = (word(n % 300), word(300 + n));
    (
        format!("{first} {last}"),
        format!("{first}.{last}@company{}.example", n % 200),
    )
}

fn letters(dice: &mut StdRng, from: usize, n: usize) -> Vec<Letter> {
    let one = |n: usize| {
        let length = dice.random_range(2..8);
        let (name, email) = person(some_word(dice, 3000));
        let mut l = letter(&some_words(dice, length).join(" "))
            .from(&name, &email)
            .size(dice.random_range(1000..100_000))
            .received(NOW - 300 * (MESSAGES - n) as i64);
        let mut at = vec!["all mail"];
        if dice.random_bool(0.5) {
            at.push("inbox");
        }
        if dice.random_bool(0.2) {
            at.push("work");
        }
        l = l.at(&at);
        if dice.random_bool(0.85) {
            l = l.flags(Flags::SEEN);
        }
        if dice.random_bool(0.4) {
            l = l.category(Category::Promotions);
        }
        if dice.random_bool(0.1) {
            l = l.file(&format!("{}.pdf", word(some_word(dice, VOCABULARY))));
        }
        let before = n.checked_sub(dice.random_range(1..30));
        let answers = before.filter(|_| dice.random_bool(0.3));
        l.with(|m| {
            m.r#ref = RemoteRef::Id(format!("m{n}"));
            m.headers.message_id = Some(format!("{n}@example.net"));
            m.headers.in_reply_to = answers
                .map(|b| format!("{b}@example.net"))
                .into_iter()
                .collect();
        })
    };
    (from..from + n).map(one).collect()
}

/// Time the writer has been running so far.
async fn written(store: &Store) -> Duration {
    let job = store.write(Lane::Normal, Commit::Alone, |_| Ok(cpu_time()));
    job.await.unwrap()
}

/// Headers of so many more messages, in batches as a sync brings them. Returns the time per message.
async fn store_headers(home: &Home, dice: &mut StdRng, range: Range<usize>) -> Duration {
    let all = home.store.stored_mailboxes(home.me).await.unwrap();
    let mailboxes = all.into_iter().map(|m| m.remote.remote_id).collect();
    let scope = SyncScope {
        id: "all".into(),
        mailboxes,
        rank: 0,
        poll: None,
    };
    let scopes = home.store.set_scopes(home.me, vec![scope.clone()]);
    scopes.await.unwrap();
    let pass = home.store.begin_backfill(home.me, &scope).await.unwrap();
    let (n, before) = (range.len() as u32, written(&home.store).await);
    let is_last = range.end == MESSAGES;
    for from in range.step_by(200) {
        let changes = letters(dice, from, 200).into_iter();
        let batch = Batch {
            changes: changes.map(|l| Change::Upsert(Box::new(l.0))).collect(),
            ..Batch::default()
        };
        home.store.apply_batch(&pass, batch).await.unwrap();
    }
    let took = written(&home.store).await - before;
    home.store.end_backfill(&pass, is_last).await.unwrap();
    took / n
}

async fn ids(store: &Store) -> Vec<MessageId> {
    let ids = store.read(Lane::Normal, |c| {
        let mut s = c.prepare("SELECT id FROM message ORDER BY id")?;
        Ok(s.query_map([], |r| r.get(0).map(MessageId))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    });
    ids.await.unwrap()
}

/// Texts in the background, many at a time. Returns the time per message.
async fn store_texts(home: &Home, dice: &mut StdRng, ids: &[MessageId]) -> Duration {
    let before = written(&home.store).await;
    for some in ids.chunks(100) {
        let jobs = some.iter().map(|id| {
            let body = BodyText {
                text: Some(some_text(dice)),
                ..BodyText::default()
            };
            let (store, id) = (home.store.clone(), *id);
            tokio::spawn(async move {
                store
                    .set_content(
                        id,
                        Content {
                            body,
                            ..Content::default()
                        },
                    )
                    .await
            })
        });
        for job in jobs.collect::<Vec<_>>() {
            job.await.unwrap().unwrap();
        }
    }
    (written(&home.store).await - before) / ids.len() as u32
}

/// As if there was no index.
async fn without_index(store: &Store) {
    let job = store.write(Lane::Normal, Commit::Alone, |w| {
        let mut s = w
            .conn
            .prepare("SELECT name FROM temp.sqlite_schema WHERE type = 'trigger'")?;
        let names = s
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        for name in names.iter().filter(|n| n.starts_with("search_")) {
            w.conn.execute_batch(&format!("DROP TRIGGER temp.{name}"))?;
        }
        Ok(())
    });
    job.await.unwrap();
}

/// The best of several times, on the thread and in total.
async fn timed<T: Send + 'static>(
    store: &Store,
    f: impl Fn(&Connection) -> crate::fault::Res<T> + Clone + Send + 'static,
) -> (T, Duration, Duration) {
    let mut best: Option<(T, Duration, Duration)> = None;
    for _ in 0..7 {
        let f = f.clone();
        let job = store.read(Lane::Urgent, move |c| {
            let (cpu, start) = (cpu_time(), Instant::now());
            let out = f(c)?;
            Ok((out, cpu_time().saturating_sub(cpu), start.elapsed()))
        });
        let one = job.await.unwrap();
        if best.as_ref().is_none_or(|b| one.1 < b.1) {
            best = Some(one);
        }
    }
    best.unwrap()
}

async fn sizes(store: &Store) {
    let job = store.read(Lane::Normal, |c| {
        let mut s =
            c.prepare("SELECT name, sum(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC")?;
        let all = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
    });
    let all = job.await.unwrap();
    let sum = |only: &dyn Fn(&str) -> bool| {
        all.iter()
            .filter(|(n, _)| only(n))
            .map(|(_, b)| *b as f64 / 1e6)
            .sum::<f64>()
    };
    println!(
        "On disk: {:.1} MB, of it words {:.1} MB, facts {:.1} MB, texts {:.1} MB",
        sum(&|_| true),
        sum(&|n| n.starts_with("search_") && n != "search_fact"),
        sum(&|n| n == "search_fact"),
        sum(&|n| n == "body"),
    );
}

#[test]
#[ignore = "a measurement of some minutes"]
fn one_hundred_thousand_messages() {
    let kept = std::env::var_os("PR_STORE_SPEED").map(PathBuf::from);
    block_on(async {
        let mut dice = StdRng::seed_from_u64(1);
        if kept.as_ref().is_none_or(|k| !k.exists()) {
            let plain = Home::new().await;
            without_index(&plain.store).await;
            let headers = store_headers(&plain, &mut dice, 0..FIRST).await;
            let texts = store_texts(&plain, &mut dice, &ids(&plain.store).await).await;
            println!(
                "The first {FIRST} messages without an index: {headers:.1?} for headers, {texts:.1?} for a text"
            );
        }
        let mut home = Home::new().await;
        let here = home.dir.path().join("store");
        if let Some(kept) = kept.as_ref().filter(|k| k.exists()) {
            home.store.close().await.unwrap();
            std::fs::remove_dir_all(&here).unwrap();
            std::fs::rename(kept, &here).unwrap();
            home.store = open(&home.dir).await;
        }
        if home.page("half", 0, 0).await.total == 0 {
            let headers = store_headers(&home, &mut dice, 0..FIRST).await;
            let texts = store_texts(&home, &mut dice, &ids(&home.store).await).await;
            println!("The same with the index: {headers:.1?} for headers, {texts:.1?} for a text");
            let headers = store_headers(&home, &mut dice, FIRST..MESSAGES).await;
            println!("All others: {headers:.1?} for headers");
            for some in ids(&home.store).await[FIRST..].chunks(MESSAGES / 4) {
                let texts = store_texts(&home, &mut dice, some).await;
                println!("  {texts:.1?} for each of {} texts", some.len());
            }
            let (start, mut steps) = (written(&home.store).await, 0);
            while home.store.merge_index().await.unwrap() {
                steps += 1;
            }
            println!(
                "Merging: {steps} steps, {:.1?}",
                written(&home.store).await - start
            );
            sizes(&home.store).await;
        }
        searches(&home).await;
        suggestions(&home).await;
        filters(&home).await;
        upkeep(&home).await;
        home.store.close().await.unwrap();
        if let Some(kept) = kept {
            std::fs::rename(here, kept).unwrap();
        }
    });
}

async fn searches(home: &Home) {
    let queries = [
        "half",
        "tenth",
        "hundredth",
        "thousandth",
        "half tenth",
        "\"half marker\"",
        "ba da",
        "\"ba da\"",
        "half OR tenth",
        "half -tenth",
        "-half",
        "from:ba",
        "hal",
        "bab",
        "subject:half",
        "subject:ba",
        "half is:unread",
        "half in:inbox",
        "half has:attachment before:2026/12/1",
        "is:unread",
        "larger:50k",
        "",
        "nothingatall",
        "category:primary half",
        "category:promotions",
        "in:trash half",
        "ba fa ga OR ka la -ma from:ba OR to:me after:2026/1/1",
    ];
    peak_memory();
    println!(
        "{:<58} {:>8} {:>10} {:>10}",
        "First page of", "found", "CPU", "wall"
    );
    for query in queries {
        first_page(&home.store, query, 0).await;
    }
    for offset in [50, 5_000, 40_000] {
        first_page(&home.store, "half", offset).await;
    }
    println!("Peak memory while searching: {} KiB", peak_memory());
    let everything = timed(&home.store, |c| {
        let (query, _) = Query::parse_at("half", true, NOW);
        let request = Request {
            query: &query,
            account: None,
            also: &[],
            up_to: i64::MAX,
            most: usize::MAX,
            careful: false,
        };
        Ok(find(c, &request)?.0.hits.len())
    });
    let (n, cpu, _) = everything.await;
    println!("All {n} conversations with \"half\": {cpu:.1?}");
}

async fn first_page(store: &Store, query: &str, offset: u32) {
    let view = View::Search {
        query: query.into(),
        account_id: None,
    };
    let req = ListReq {
        view,
        offset,
        limit: 50,
        preview: false,
    };
    let (page, cpu, wall) = timed(store, move |c| Ok(page(c, &req, &[], NOW)?.unwrap())).await;
    let name = if offset > 0 {
        format!("{query}, from {offset}")
    } else {
        query.to_owned()
    };
    println!("{name:<58} {:>8} {cpu:>10.1?} {wall:>10.1?}", page.total);
}

async fn suggestions(home: &Home) {
    if home
        .store
        .suggest_people("ba", 10)
        .await
        .unwrap()
        .is_empty()
    {
        for n in 0..3000 {
            let (name, email) = person(n);
            let contact = Contact {
                id: ContactId(0),
                name,
                email,
                frequency: 0,
                last_contact: None,
                saved: true,
                allow_images: false,
                blocked: false,
                category: None,
            };
            let _ = home.store.save_contact(contact).await;
        }
        for n in 0..100 {
            home.store
                .remember_search(&format!("{} is:unread", word(n * 7)))
                .await
                .unwrap();
        }
    }
    for text in ["b", "ba", "bab", "baba", "half", "ba da", "from:ba", ""] {
        let (mut found, mut best) = (0, Duration::MAX);
        for _ in 0..20 {
            let start = Instant::now();
            found = home.store.suggest(text, 10).await.unwrap().len();
            best = best.min(start.elapsed());
        }
        println!("Suggestions for {text:?}: {found} in {best:.1?} by the clock");
    }
}

async fn filters(home: &Home) {
    let filters: Vec<Query> = (0..50)
        .map(|n| match n % 5 {
            0 => format!("from:{}", person(n).1),
            1 => format!("subject:\"{} {}\"", word(n), word(n + 1)),
            2 => format!("from:company{n}.example OR from:company{}.example", n + 1),
            3 => format!("to:me has:attachment -subject:{}", word(n)),
            _ => format!("{} larger:{n}k", word(n * 10)),
        })
        .map(|text| Query::parse_at(&text, false, NOW).0)
        .collect();
    for n in [100, 200] {
        let filters = filters.clone();
        let (_, cpu, _) = timed(&home.store, move |c| {
            let newest: i64 = c.query_row("SELECT max(id) FROM message", [], |r| r.get(0))?;
            let ids: Vec<MessageId> = (newest - n..newest).map(MessageId).collect();
            judge(c, &filters, &ids, true)
        })
        .await;
        println!("50 filters over {n} messages: {cpu:.1?}");
    }
}

async fn upkeep(home: &Home) {
    let page = home.page("thousandth", 0, 50).await;
    let target = Target::Everything {
        view: View::Search {
            query: "thousandth".into(),
            account_id: None,
        },
        up_to: page.up_to,
    };
    let before = written(&home.store).await;
    let done = home.store.act(target, Action::Star).await.unwrap();
    println!(
        "Starring all {} conversations with \"thousandth\": {:.1?}",
        done.count,
        written(&home.store).await - before
    );
    home.store.undo(done.undo.unwrap()).await.unwrap();

    let start = Instant::now();
    assert_eq!(home.store.verify().await.unwrap(), [""; 0]);
    println!("Verifying everything: {:.1?} by the clock", start.elapsed());

    // Only a part of it, inside of a transaction that is not kept.
    let job = home.store.write(Lane::Normal, Commit::Alone, |w| {
        w.conn.execute_batch("SAVEPOINT speed")?;
        index::reset(w.conn)?;
        let (mut times, start) = (Vec::new(), cpu_time());
        for _ in 0..50 {
            let start = cpu_time();
            index::fill(w.conn)?;
            times.push(cpu_time() - start);
        }
        let all = cpu_time() - start;
        w.conn.execute_batch("ROLLBACK TO speed; RELEASE speed")?;
        Ok((times.into_iter().max(), all))
    });
    let (longest, all) = job.await.unwrap();
    println!(
        "Making the index again: {:.1?} per message, longest step {:.1?}",
        all / 10_000,
        longest.unwrap()
    );
}
