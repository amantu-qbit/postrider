//! Random mailboxes and queries. A search, a filter and a plain evaluation of the query have to find the
//! same messages.
//!
//! `PR_STORE_SEARCHES` is a range of seeds, such as `500..900`.

mod life;
mod meaning;
mod queries;

use super::*;
use crate::db::{Commit, Lane};
use crate::search::find::{Request, find};
use crate::testing::block_on;
use crate::words::is_beginning;
use crate::{Content, Expr, Phrase, Term};
use pr_types::api::{Action, Target};
use queries::{negated_at_the_end, opened, something};
use rand::prelude::*;
use rand::rngs::StdRng;
use std::collections::{BTreeMap, BTreeSet, HashSet};

const WORDS: &[&str] = &[
    "dinner",
    "Dinners",
    "din",
    "x",
    "42",
    "Müller",
    "straße",
    "東京都",
    "京都",
    "東",
    "東京 大阪",
    "foo-bar",
    "bar",
    "co2",
];
const FILES: &[&str] = &["report.pdf", "Dinner plan.PDF", "東京.jpg", "noname"];
const PEOPLE: &[(&str, &str)] = &[
    ("Anna Müller", "anna@example.com"),
    ("Joanna", "joanna@example.com"),
    ("Dinner Club", "Club@example.com.example.net"),
    ("", "x@example.net"),
    ("Me", "me@example.org"),
    ("The Boss", "boss@firm.example"),
];

/// What the test knows about a message.
#[derive(Debug)]
struct Mail {
    subject: String,
    /// From, To, Cc, Bcc.
    people: [Vec<Address>; 4],
    delivered: Vec<Address>,
    list: String,
    mid: String,
    /// Its text, wherever that is.
    text: String,
    files: Vec<String>,
    /// What can be known of its text here.
    seen: String,
    /// Nothing more will be known of it.
    text_known: bool,
    files_known: bool,
    encrypted: bool,
}

/// What the tables say about it now.
#[derive(Debug)]
struct Now {
    account: i64,
    thread: i64,
    date: i64,
    size: i64,
    flags: Flags,
    has_files: bool,
    places: BTreeSet<i64>,
    snoozed: bool,
    muted: bool,
    category: i64,
}

struct Place {
    account: i64,
    path: String,
    role: Option<MailboxRole>,
}

struct World {
    home: Home,
    mails: BTreeMap<i64, Mail>,
    now: BTreeMap<i64, Now>,
    places: BTreeMap<i64, Place>,
}

fn pick<'a, T: ?Sized>(dice: &mut StdRng, list: &[&'a T]) -> &'a T {
    list.choose(dice).unwrap()
}

fn words(dice: &mut StdRng, most: usize) -> String {
    let n = dice.random_range(0..=most);
    (0..n)
        .map(|_| pick(dice, WORDS))
        .collect::<Vec<_>>()
        .join(pick(dice, &[" ", ", ", " - "]))
}

fn people(dice: &mut StdRng, most: usize) -> Vec<Address> {
    let n = dice.random_range(0..=most);
    let person =
        |(name, email): (&str, &str)| Address::new(Some(name).filter(|n| !n.is_empty()), email);
    (0..n)
        .map(|_| person(*PEOPLE.choose(dice).unwrap()))
        .collect()
}

impl World {
    async fn new(dice: &mut StdRng) -> Self {
        let mut w = Self {
            home: Home::new().await,
            mails: BTreeMap::new(),
            now: BTreeMap::new(),
            places: BTreeMap::new(),
        };
        for _ in 0..3 {
            for account in [w.home.me, w.home.firm] {
                let n = dice.random_range(5..15);
                w.arrive(dice, account, n).await;
            }
            for _ in 0..15 {
                w.happen(dice).await;
            }
        }
        w.look().await;
        w
    }

    /// Read from the tables what a query can ask for.
    async fn look(&mut self) {
        let read = self.home.store.read(Lane::Normal, |c| {
            let mut now = BTreeMap::new();
            let mut s = c.prepare(
                "SELECT /* test */ m.id, m.account_id, m.thread_id, m.date, m.size, m.flags, m.attachments > 0,
                        t.snoozed_until IS NOT NULL, t.muted, t.category
                 FROM message m JOIN thread t ON t.id = m.thread_id",
            )?;
            let mut rows = s.query([])?;
            while let Some(r) = rows.next()? {
                let one = Now {
                    account: r.get(1)?,
                    thread: r.get(2)?,
                    date: r.get(3)?,
                    size: r.get(4)?,
                    flags: crate::work::flags(r.get(5)?),
                    has_files: r.get(6)?,
                    places: BTreeSet::new(),
                    snoozed: r.get(7)?,
                    muted: r.get(8)?,
                    category: r.get(9)?,
                };
                now.insert(r.get::<_, i64>(0)?, one);
            }
            let mut s =
                c.prepare("SELECT /* test */ message_id, mailbox_id FROM message_mailbox WHERE state & 2")?;
            let mut rows = s.query([])?;
            while let Some(r) = rows.next()? {
                now.get_mut(&r.get(0)?).unwrap().places.insert(r.get(1)?);
            }
            Ok(now)
        });
        self.now = read.await.unwrap();
        assert!(self.now.keys().eq(self.mails.keys()));
        for account in [self.home.me, self.home.firm] {
            for m in self.home.store.stored_mailboxes(account).await.unwrap() {
                let place = Place {
                    account: account.0,
                    path: m.remote.path.join("/"),
                    role: m.remote.role,
                };
                self.places.insert(m.id.0, place);
            }
        }
    }

    async fn check(&self, dice: &mut StdRng) {
        let root = something(dice, 3, &self.mails);
        // Only the last word can be unfinished.
        let open = dice.random() && !negated_at_the_end(&root);
        let root = if open { opened(root) } else { root };
        let query = Query::of(root.clone(), open);
        let both = [self.home.me.0, self.home.firm.0];
        let account = dice.random_bool(0.3).then(|| *both.choose(dice).unwrap());
        let of = account.map_or(both.to_vec(), |a| vec![a]);

        // A search, with what a server says it has found.
        let also: HashSet<i64> = self
            .mails
            .keys()
            .copied()
            .filter(|_| dice.random_bool(0.05))
            .collect();
        let mut bins = BTreeSet::new();
        self.bins(&root, true, &of, &mut bins);
        let mut expected: BTreeMap<i64, (i64, bool)> = BTreeMap::new();
        for (id, now) in &self.now {
            let is_shown = now
                .places
                .iter()
                .any(|p| of.contains(&self.places[p].account))
                && !now.places.iter().any(|p| {
                    matches!(
                        self.places[p].role,
                        Some(MailboxRole::Trash | MailboxRole::Junk)
                    ) && !bins.contains(p)
                });
            let fits = |unknown| self.fits(*id, &root, open, &of, unknown);
            // The server has read the text, so what it finds is there.
            let fits = if also.contains(id) {
                self.told(*id, &root, open, &of)
            } else {
                fits(Some(false)).unwrap()
            };
            if is_shown && fits {
                let e = expected.entry(now.thread).or_default();
                e.0 = e.0.max(now.date);
                e.1 |= !now.flags.contains(Flags::SEEN);
            }
        }
        let unread = expected.values().filter(|(_, unread)| *unread).count();
        let mut expected: Vec<(i64, i64)> = expected
            .into_iter()
            .map(|(t, (date, _))| (date, t))
            .collect();
        expected.sort_unstable_by(|a, b| b.cmp(a));
        let most = dice.random_range(1..50);
        let (q, told): (Query, Vec<MessageId>) =
            (query.clone(), also.iter().copied().map(MessageId).collect());
        let found = self.home.store.read(Lane::Normal, move |c| {
            let request = Request {
                query: &q,
                account,
                also: &told,
                up_to: i64::MAX,
                most,
                careful: false,
            };
            Ok(find(c, &request)?.0)
        });
        let found = found.await.unwrap();
        assert_eq!(
            (found.total, found.unread),
            (expected.len(), unread),
            "{root:?} {open} {account:?} {also:?}"
        );
        expected.truncate(most);
        let hits: Vec<_> = found
            .hits
            .iter()
            .map(|h| (i64::from(h.date), i64::from(h.thread)))
            .collect();
        assert_eq!(hits, expected, "{root:?} {open} {account:?} {also:?}");

        // Some of them are judged one by one.
        let ids: Vec<i64> = self
            .mails
            .keys()
            .copied()
            .filter(|_| dice.random_bool(0.7))
            .collect();
        let m = self
            .home
            .store
            .matching_search(&query, ids.iter().copied().map(MessageId).collect())
            .await
            .unwrap();
        let of_both = |id: i64| self.fits(id, &root, open, &both, None);
        let those = |answer| {
            ids.iter()
                .copied()
                .filter(|id| of_both(*id) == answer)
                .map(MessageId)
                .collect::<Vec<_>>()
        };
        for (said, expected) in [
            (&m.matching, those(Some(true))),
            (&m.text_needed, those(None)),
        ] {
            let differs =
                |id: &&i64| said.contains(&MessageId(**id)) != expected.contains(&MessageId(**id));
            if let Some(id) = ids.iter().find(differs) {
                let (mail, now) = (&self.mails[id], &self.now[id]);
                panic!("{root:?} {open} about {id}, expected {expected:?}\n{mail:?}\n{now:?}");
            }
            assert_eq!(*said, expected, "in the same order");
        }
    }
}

#[test]
fn searches_and_filters_find_what_a_plain_evaluation_finds() {
    let seeds = std::env::var("PR_STORE_SEARCHES").ok();
    let seeds = seeds.and_then(|s| {
        s.split_once("..")
            .and_then(|(a, b)| Some(a.parse().ok()?..b.parse().ok()?))
    });
    for seed in seeds.unwrap_or(0..12) {
        println!("seed {seed}");
        let mut dice = StdRng::seed_from_u64(seed);
        block_on(async {
            let world = World::new(&mut dice).await;
            assert_eq!(world.home.store.verify().await.unwrap(), [""; 0]);
            for _ in 0..150 {
                world.check(&mut dice).await;
            }
        });
    }
}
