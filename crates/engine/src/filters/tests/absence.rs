//! Computers that were switched off while others have changed the filters many times, or that were restored
//! from a backup, and computers that do not know the same folders.

use super::super::words::State;
use super::computer::Computer;
use super::desk::id;
use super::fake::FakeFilters;
use super::model::{Dice, EVERYTHING};
use super::office::{LATER, forward, from, named, working};
use pr_types::RuleId;
use pr_types::api::{Rule, RuleAction};

/// Changes of somebody else, each of them a script of its own.
fn many_changes(c: &mut Computer, server: &FakeFilters, times: i64) {
    let count = c.save(named("count", "from:nobody", &[RuleAction::Star]));
    for n in 0..times {
        let old = c.rules.iter().find(|r| r.id == count).unwrap().clone();
        c.save(Rule {
            query: format!("from:nobody{n}"),
            ..old
        });
        c.compare(&mut server.world(), LATER + 1000 * n, None);
    }
}

fn queries(c: &Computer) -> Vec<(&str, &str)> {
    let all = c.rules.iter();
    all.map(|r| (r.name.as_str(), r.query.as_str())).collect()
}

/// `a` changes, deletes and adds filters while `b` is switched off, and then goes on for this many changes.
fn holiday(times: i64) -> (Computer, Computer, FakeFilters) {
    let (mut a, server) = working(&[
        named("one", "from:bob", &[RuleAction::Star]),
        named("spy", "from:ann", &[forward("x@z.test")]),
        named("three", "from:carol", &[RuleAction::Star]),
    ]);
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);
    a.save(Rule {
        query: "from:dora".into(),
        ..a.rules[0].clone()
    });
    a.rules.remove(1);
    a.compare(&mut server.world(), LATER, None);
    many_changes(&mut a, &server, times);
    (a, b, server)
}

#[test]
fn whoever_was_away_for_long_brings_nothing_back() {
    for times in [1, 7, 8, 9, 20, 300] {
        let (a, mut b, server) = holiday(times);
        let now = LATER + 1_000_000;
        b.compare(&mut server.world(), now, None);
        assert_eq!(queries(&b), queries(&a), "{times}");
        assert_eq!(server.names(), a.names(), "{times}");
        assert!(server.world().apply(&from("ann@x.test")).sent.is_empty());
    }
}

#[test]
fn what_was_changed_during_a_long_absence_is_all_that_changes() {
    for times in [3, 20, 300] {
        let (mut a, mut b, server) = holiday(times);
        let now = LATER + 1_000_000;
        b.save(Rule {
            query: "from:eve".into(),
            ..b.rules[2].clone()
        });
        b.save(named("new", "from:fay", &[RuleAction::Star]));
        b.compare(&mut server.world(), now, None);
        a.compare(&mut server.world(), now + 1, None);
        let count = format!("from:nobody{}", times - 1);
        let expected = [
            ("one", "from:dora"),
            ("three", "from:eve"),
            ("count", count.as_str()),
            ("new", "from:fay"),
        ];
        let sorted = |c: &Computer| {
            let mut all: Vec<(String, String)> = c
                .rules
                .iter()
                .map(|r| (r.name.clone(), r.query.clone()))
                .collect();
            all.sort();
            all
        };
        let mut wanted = expected.map(|(n, q)| (n.to_owned(), q.to_owned()));
        wanted.sort();
        assert_eq!(sorted(&a), wanted, "{times}");
        assert_eq!(sorted(&b), wanted, "{times}");
    }
}

/// What one computer cannot use for the moment does not stay switched off for all others.
#[test]
fn a_folder_that_one_computer_does_not_know_yet_is_not_the_end_of_a_filter() {
    let work = RuleAction::Move {
        mailbox_id: id("Work"),
    };
    let (mut a, server) = working(&[named("one", "from:bob", &[work])]);
    let mut b = Computer::new("b");
    b.stored.remove(4);
    b.save(named("two", "from:ann", &[RuleAction::Star]));
    b.compare(&mut server.world(), LATER, None);
    let place = || server.world().apply(&from("bob@x.test")).place;
    assert_eq!(place(), None);
    // That one is switched off now, and stays so.
    a.compare(&mut server.world(), LATER + 1, None);
    let states = a.office(LATER + 1).states();
    assert!(
        !matches!(states[&a.rules[0].id], State::There(_)),
        "{states:?}"
    );
    a.compare(&mut server.world(), LATER + 3600, None);
    assert_eq!(place().as_deref(), Some("Work"));
    let states = a.office(LATER + 3600).states();
    assert!(
        matches!(states[&a.rules[0].id], State::There(_)),
        "{states:?}"
    );
}

/// Computers that would write different scripts for the same filters come to rest.
#[test]
fn computers_with_other_settings_do_not_overwrite_each_other_for_ever() {
    // Any number of them can be tried, but it takes its time.
    for seed in 0..super::real::number("PR_ROUNDS", 10) {
        let mut dice = Dice(seed);
        let server = FakeFilters::new(EVERYTHING);
        let mut all = [Computer::new("a"), Computer::new("b"), Computer::new("c")];
        for c in &mut all {
            // Which folders are kept on the device, which are known at all, and which addresses are the user's.
            for m in &mut c.stored {
                m.synced = dice.one_in(2);
            }
            if dice.one_in(3) {
                let email = format!("other{}@example.com", dice.below(3));
                c.accounts[0].identities[0].email = email;
            }
            if dice.one_in(4) {
                c.stored.remove(4 + dice.below(2));
            }
        }
        let folder = |dice: &mut Dice| RuleAction::Move {
            mailbox_id: id(dice.pick(&["Work", "Home", "Archive"])),
        };
        let mut now = LATER;
        for step in 0..8 {
            let who = dice.below(3);
            let deed = match dice.below(3) {
                0 => folder(&mut dice),
                1 => forward("x@z.test"),
                _ => RuleAction::Star,
            };
            let query = *dice.pick(&["from:bob", "is:important", "subject:alpha"]);
            let c = &mut all[who];
            c.save(named(&format!("f{step}"), query, &[deed]));
            c.compare(&mut server.world(), now, None);
            now += dice.below(5000) as i64;
        }
        // Everybody looks once a minute, for days.
        let mut last = 0;
        let before = server.world().filters().version;
        let mut version = before.clone();
        let mut changes = 0;
        for round in 0..40 {
            now += 400;
            for c in &mut all {
                c.compare(&mut server.world(), now, None);
                let new = server.world().filters().version;
                if new != version {
                    (last, version) = (round, new);
                    changes += 1;
                }
            }
        }
        assert!(changes <= 20 && last < 30, "{seed}: {changes}, {last}");
        let rules = |c: &Computer| c.rules.len();
        assert!(all.iter().all(|c| rules(c) <= 8), "{seed}");
    }
}

/// The same computer as it was some time ago.
#[test]
fn a_computer_that_was_restored_from_a_backup_learns_what_has_happened_since() {
    for times in [2, 30] {
        let (mut a, server) = working(&[
            named("one", "from:bob", &[RuleAction::Star]),
            named("spy", "from:ann", &[forward("x@z.test")]),
        ]);
        let mut backup = Computer::new("a");
        backup.rules.clone_from(&a.rules);
        backup.note = a.note.clone();
        a.rules.remove(1);
        a.compare(&mut server.world(), LATER, None);
        many_changes(&mut a, &server, times);
        backup.compare(&mut server.world(), LATER + 1_000_000, None);
        assert_eq!(queries(&backup), queries(&a));
        assert!(backup.rules.iter().all(|r| r.id != RuleId(0)));
        assert_eq!(server.names(), a.names());
    }
}
