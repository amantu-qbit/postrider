//! Whether everything is forwarded once, in thousands of histories: two computers that are switched on and
//! off, a user who changes filters on both, a server that applies whatever script is there when a message
//! comes, and programs that end in the middle of it.

use super::super::duty::{Answer, Question};
use super::super::forwards::RECEIPT;
use super::computer::{Computer, End};
use super::desk::{ACCOUNT, NOW, shown};
use super::fake::{FakeFilters, World};
use super::model::{Dice, EVERYTHING, Fate, Mail};
use crate::rules::{Boxes, Wish};
use pr_store::Query;
use pr_types::api::{Rule, RuleAction};
use pr_types::{RuleId, Timestamp};
use std::collections::{BTreeMap, BTreeSet};

const HOUR: i64 = 3600;

struct Message {
    mail: Mail,
    /// By the clock of the server.
    at: Timestamp,
    fate: Fate,
    sent: Vec<Sent>,
    /// The filters of the first computer when it came, and what they wanted to do.
    digests: Vec<String>,
    wish: BTreeSet<String>,
    /// Everybody had the same ones at that time, and when they have seen it.
    is_calm: bool,
}

/// Who has forwarded a message, where to, and for which filter.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    who: String,
    to: String,
    filter: String,
}

/// A computer, and how much of the mail it has seen.
struct Reader {
    c: Computer,
    seen: usize,
    is_on: bool,
}

impl Reader {
    fn new(name: &str) -> Self {
        Self {
            c: Computer::new(name),
            seen: 0,
            is_on: true,
        }
    }

    /// What the filters here want to forward.
    fn wish(&self, mail: &Mail) -> Vec<(RuleId, String)> {
        let boxes = Boxes::new(&shown(&self.c.stored), ACCOUNT, false);
        let mut wish = Wish::default();
        for rule in self.c.rules.iter().filter(|r| r.enabled) {
            if mail.meets(Query::parse(&rule.query, false).0.expr()) {
                wish.add(rule, &boxes);
                if rule.stop {
                    break;
                }
            }
        }
        wish.forward
    }

    /// New mail is downloaded and judged.
    fn sync(&mut self, server: &mut World, messages: &mut [Message], now: Timestamp) {
        if self.seen < messages.len() && now - self.c.note.looked >= HOUR {
            self.c.compare(server, now, None);
        }
        for m in messages.iter_mut().skip(self.seen) {
            m.is_calm &= m.digests == self.c.digests();
            for (rule, to) in self.wish(&m.mail) {
                let question = Question {
                    rule,
                    to: &to,
                    received_at: m.at,
                    has_receipt: m.fate.flags.contains(RECEIPT),
                    decided_at: now,
                };
                let meets = |q: &str| Some(m.mail.meets(Query::parse(q, false).0.expr()));
                let ask = |c: &Computer, has_looked| {
                    c.note.whose(&question, &c.device, has_looked, meets)
                };
                let mut answer = ask(&self.c, false);
                if answer == Answer::Look {
                    self.c.compare(server, now, None);
                    answer = ask(&self.c, true);
                }
                let sends = |a: &RuleAction| matches!(a, RuleAction::Forward { to: t } if *t == to);
                let is_wanted = |r: &Rule| r.id == rule && r.enabled && r.actions.iter().any(sends);
                if answer == Answer::Ours
                    && self.c.rules.iter().any(is_wanted)
                    && !goes_in_circles(&m.mail, &to)
                {
                    let filter = self.c.note.key(rule).map(|k| k.key.clone());
                    m.sent.push(Sent {
                        who: self.c.device.clone(),
                        to,
                        filter: filter.unwrap_or_default(),
                    });
                }
            }
            // This computer may only just have heard that a filter is another one now.
            m.is_calm &= m.digests == self.c.digests();
        }
        self.seen = messages.len();
    }
}

fn goes_in_circles(mail: &Mail, to: &str) -> bool {
    !mail.headers.is_empty() || mail.from.1 == to
}

fn random_rule(dice: &mut Dice) -> Rule {
    let query = *dice.pick(&[
        "subject:alpha",
        "subject:beta",
        "from:bob",
        "in:anywhere",
        "subject:alpha -from:bob",
        "gamma",
        // Only computers know that.
        "is:important",
        "subject:alpha is:important",
        "from:bob OR is:important",
        "from:ann -is:important",
    ]);
    let to = |dice: &mut Dice| RuleAction::Forward {
        to: (*dice.pick(&["x@z.test", "y@z.test", "bob@x.test"])).into(),
    };
    let mut actions = Vec::new();
    if !dice.one_in(4) {
        actions.push(to(dice));
        if dice.one_in(4) {
            let another = to(dice);
            if !actions.contains(&another) {
                actions.push(another);
            }
        }
    }
    if actions.is_empty() || dice.one_in(3) {
        actions.push(
            dice.pick(&[RuleAction::Star, RuleAction::Archive, RuleAction::MarkRead])
                .clone(),
        );
    }
    let mut rule = crate::rules::tests::rule(0, query, &actions);
    rule.name = format!("{query} {}", dice.below(100));
    rule.account_id = Some(ACCOUNT);
    rule.stop = dice.one_in(4);
    rule
}

/// The user does something on this computer. Returns what, if it was anything.
fn change(c: &mut Computer, dice: &mut Dice) -> Option<String> {
    let place = dice.below(c.rules.len() + 1);
    let Some(old) = c.rules.get(place).cloned() else {
        let rule = random_rule(dice);
        let text = format!(
            "new {:?} {:?}, stop: {}",
            rule.query, rule.actions, rule.stop
        );
        return (c.rules.len() < 4).then(|| c.save(rule)).map(|_| text);
    };
    Some(match dice.below(6) {
        0 | 1 => {
            c.rules.remove(place);
            format!("without {:?}", old.name)
        }
        2 => {
            let text = format!("{:?} is on: {}", old.name, !old.enabled);
            c.save(Rule {
                enabled: !old.enabled,
                ..old
            });
            text
        }
        3 => {
            let rule = c.rules.remove(place);
            c.rules.insert(0, rule);
            format!("first {:?}", old.name)
        }
        _ => {
            let new = random_rule(dice);
            let text = format!(
                "{:?} becomes {:?} {:?}, stop: {}",
                old.name, new.query, new.actions, new.stop
            );
            c.save(Rule {
                id: old.id,
                name: old.name,
                ..new
            });
            text
        }
    })
}

/// How often something happens.
#[derive(Debug, Default)]
struct Tally {
    messages: usize,
    by_server: usize,
    by_computers: usize,
    calm: usize,
    mistakes: BTreeMap<Mistake, usize>,
}

/// What can go wrong with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mistake {
    /// The server and a computer have sent it to the same address.
    AfterTheServer,
    /// A computer has done that twice.
    ByOneComputer,
    ByBothComputers,
    /// The same, and for the same filter.
    ForOneFilter,
    /// Nobody has changed anything, and still it did not go where it should.
    InPeace,
}

impl Tally {
    /// Two filters send the same message to the same address, each of them is the task of another computer,
    /// and one of them is changed between the moments at which the computers see the message. Then neither
    /// knows that the other one had a reason to send it as well. Nothing else ever happens.
    fn check(&self, rarely: usize) {
        let mut mistakes = self.mistakes.clone();
        let both = mistakes.remove(&Mistake::ByBothComputers).unwrap_or(0);
        assert!(mistakes.is_empty(), "{self:?}");
        assert!(both * rarely <= self.messages, "{self:?}");
    }
}

impl Message {
    fn mistake(&self) -> Option<Mistake> {
        let mut by: BTreeMap<&str, Vec<&Sent>> = BTreeMap::new();
        for sent in &self.sent {
            by.entry(&sent.to).or_default().push(sent);
        }
        if let Some(all) = by.values().find(|all| all.len() > 1) {
            return Some(if all.iter().any(|s| s.who == "server") {
                Mistake::AfterTheServer
            } else if all.iter().all(|s| s.who == all[0].who) {
                Mistake::ByOneComputer
            } else if all.iter().all(|s| s.filter == all[0].filter) {
                Mistake::ForOneFilter
            } else {
                Mistake::ByBothComputers
            });
        }
        let is_right = by.into_keys().eq(self.wish.iter().map(String::as_str));
        (self.is_calm && !is_right).then_some(Mistake::InPeace)
    }
}

fn play(seed: u64, extensions: &str, tally: &mut Tally) {
    let mut dice = Dice(seed);
    let fake = FakeFilters::new(extensions);
    let mut server = fake.world();
    let mut readers = [Reader::new("a"), Reader::new("b")];
    let mut messages: Vec<Message> = Vec::new();
    let (mut now, skew) = (NOW, dice.below(120) as i64 - 60);
    let mut history = Vec::new();
    // Either many changes, or some with peace between them.
    let is_busy = dice.one_in(3);

    for step in 0..60 {
        now += match dice.below(if is_busy { 4 } else { 8 }) {
            0..=2 => dice.below(20) as i64,
            3 => dice.below(1200) as i64,
            4 | 5 => dice.below(4) as i64 * HOUR,
            _ => 24 * HOUR,
        };
        let who = dice.below(2);
        let (r, name) = (&mut readers[who], ["a", "b"][who]);
        match dice.below(if is_busy { 12 } else { 20 }) {
            0..=3 if r.is_on => {
                let Some(what) = change(&mut r.c, &mut dice) else {
                    continue;
                };
                history.push(format!("{now} {name}: {what}"));
                if dice.one_in(10) {
                    // Before the server has heard of it.
                    r.is_on = false;
                    history.push(format!("{now} {name}: off at once"));
                    continue;
                }
                now += 1 + dice.below(5) as i64;
                let end = match dice.below(12) {
                    0 => Some(End::BeforeNote),
                    1 => Some(End::BeforeAnswer),
                    _ => None,
                };
                r.c.compare(&mut server, now, end);
                history.push(format!("{now} {name}: compared, {end:?}"));
            }
            4 => {
                r.is_on = !r.is_on;
                history.push(format!("{now} {name}: on: {}", r.is_on));
                if r.is_on {
                    r.c.compare(&mut server, now, None);
                    r.sync(&mut server, &mut messages, now);
                }
            }
            5..=7 if r.is_on => {
                r.sync(&mut server, &mut messages, now);
                history.push(format!("{now} {name}: synced"));
            }
            _ => {
                let mut mail = Mail::random(&mut dice);
                mail.subject = format!("{} n{step}", mail.subject);
                let lists = readers.each_ref().map(|r| r.c.digests());
                let is_news = readers.iter().any(|r| r.c.office(now).has_news());
                let wish = readers[0].wish(&mail).into_iter().map(|(_, to)| to);
                let wish = wish.filter(|to| !goes_in_circles(&mail, to)).collect();
                let fate = server.apply(&mail);
                history.push(format!("{now} mail {mail:?}, the server: {:?}", fate.sent));
                let by_server = |to: &String| Sent {
                    who: "server".into(),
                    to: to.clone(),
                    filter: String::new(),
                };
                messages.push(Message {
                    sent: fate.sent.iter().map(by_server).collect(),
                    mail,
                    at: now + skew,
                    fate,
                    is_calm: lists[0] == lists[1] && !is_news,
                    digests: lists[0].clone(),
                    wish,
                });
            }
        }
    }
    // In the end, everybody has seen everything.
    for n in [0, 1, 0, 1] {
        now += 60;
        readers[n].c.compare(&mut server, now, None);
        readers[n].sync(&mut server, &mut messages, now);
    }
    // A script can be less careful after a while, and that can be now.
    for n in [0, 1, 0] {
        readers[n].c.compare(&mut server, now, None);
    }

    let script = || serde_json::to_string_pretty(&server.script).unwrap();
    for m in &messages {
        tally.messages += 1;
        tally.by_server += usize::from(!m.fate.sent.is_empty());
        tally.by_computers += usize::from(m.sent.len() > m.fate.sent.len());
        tally.calm += usize::from(m.is_calm);
        if let Some(mistake) = m.mistake() {
            let count = tally.mistakes.entry(mistake).or_default();
            *count += 1;
            if *count == 1 {
                let mail = format!("{:?} at {}, sent: {:?}", m.mail, m.at, m.sent);
                let history = history.join("\n");
                println!("{mistake:?} in {seed}: {mail}\n{history}\n{}", script());
            }
        }
    }

    // They have the same filters, and nobody has anything to say any more.
    let context = format!("{seed}\n{}\n{}", history.join("\n"), script());
    let lists = readers.each_ref().map(|r| r.c.digests());
    assert_eq!(lists[0], lists[1], "{context}");
    let before = server.filters().version;
    for r in &mut readers {
        assert!(!r.c.office(now).has_news(), "{context}");
        r.c.compare(&mut server, now, None);
    }
    assert_eq!(server.filters().version, before, "{context}");
}

/// So many histories, or as many as somebody wants who has more time.
fn seeds(usual: u64) -> u64 {
    let wanted = std::env::var("PR_SEEDS").ok();
    wanted.and_then(|n| n.parse().ok()).unwrap_or(usual)
}

#[test]
fn every_forward_happens_once() {
    let mut tally = Tally::default();
    for seed in 0..seeds(40) {
        play(seed, EVERYTHING, &mut tally);
    }
    println!("{tally:?}");
    // About one message in six hundred, in histories that nobody has in real life.
    tally.check(300);
    assert!(tally.messages > 1000 && tally.calm > 50, "{tally:?}");
    assert!(tally.by_server > 50 && tally.by_computers > 50, "{tally:?}");
}

#[test]
fn where_no_server_can_say_what_it_has_forwarded_computers_do_it() {
    let mut tally = Tally::default();
    for seed in 0..seeds(20) {
        play(seed, &EVERYTHING.replace("imap4flags", ""), &mut tally);
    }
    println!("{tally:?}");
    tally.check(100);
    assert!(
        tally.by_server == 0 && tally.by_computers > 100,
        "{tally:?}"
    );
}
