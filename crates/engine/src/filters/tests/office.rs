//! What is decided when this computer sees what is on the server.

use super::super::note::Marker;
use super::super::shared::Shared;
use super::super::slots::{Taken, arrange};
use super::computer::Computer;
use super::desk::{ACCOUNT, NOW, account, id, me, shown, stored, stored_of};
use super::fake::FakeFilters;
use super::model::{Dice, EVERYTHING, Mail};
use crate::rules::tests::rule;
use pr_sieve::Condition;
use pr_types::api::{Mailbox, Rule, RuleAction};
use pr_types::{AccountId, MailboxId, RuleId};

const OTHER: AccountId = AccountId(2);
pub(super) const LATER: i64 = NOW + 10_000;

/// A rule as `pr-sieve` gives it back, whatever else it does.
pub(super) fn there(key: &str, shared: &Shared) -> pr_sieve::Rule {
    pr_sieve::Rule {
        id: key.into(),
        name: shared.name.clone(),
        condition: Condition::OnlyHere("what this filter means".into()),
        actions: Vec::new(),
        stop: false,
        source: shared.write(),
    }
}

pub(super) fn marker() -> pr_sieve::Rule {
    Marker::new([], NOW - 1000, Default::default()).rule()
}

pub(super) fn named(name: &str, query: &str, actions: &[RuleAction]) -> Rule {
    Rule {
        name: name.into(),
        ..rule(0, query, actions)
    }
}

pub(super) fn forward(to: &str) -> RuleAction {
    RuleAction::Forward { to: to.into() }
}

pub(super) fn from(who: &str) -> Mail {
    Mail {
        from: (String::new(), who.into()),
        subject: "hello".into(),
        ..Mail::default()
    }
}

/// A computer with these filters, and a server that has heard of them.
pub(super) fn working(rules: &[Rule]) -> (Computer, FakeFilters) {
    let (mut c, server) = (Computer::new("a"), FakeFilters::new(EVERYTHING));
    for rule in rules {
        c.save(rule.clone());
    }
    c.compare(&mut server.world(), NOW, None);
    (c, server)
}

// ── Computers that come and go ──

#[test]
fn a_new_computer_gets_what_is_there_and_changes_nothing() {
    let work = RuleAction::Move {
        mailbox_id: id("Work"),
    };
    let filters = [
        named("one", "from:bob", &[work, RuleAction::MarkRead]),
        named("two", "is:important", &[RuleAction::Star]),
        Rule {
            enabled: false,
            stop: true,
            ..named("three", "subject:alpha", &[RuleAction::Trash])
        },
    ];
    let (a, server) = working(&filters);
    let version = server.world().filters().version;
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);
    assert_eq!(b.names(), ["one", "two", "three"]);
    let without_id = |r: &Rule| Rule {
        id: RuleId(0),
        account_id: None,
        ..r.clone()
    };
    assert!(
        b.rules
            .iter()
            .map(without_id)
            .eq(a.rules.iter().map(without_id))
    );
    // What was for all accounts there is only known to be for this one.
    assert!(b.rules.iter().all(|r| r.account_id == Some(ACCOUNT)));
    assert_eq!(server.world().filters().version, version);
}

#[test]
fn whoever_has_no_filters_leaves_the_server_alone() {
    let server = FakeFilters::new(EVERYTHING);
    let mut c = Computer::new("a");
    c.compare(&mut server.world(), NOW, None);
    assert!(server.world().script.is_none());
    // There may be an automatic reply of ours, which is no filter.
    server.world().put(Some(Vec::new()));
    let version = server.world().filters().version;
    c.compare(&mut server.world(), LATER, None);
    assert_eq!(server.world().filters().version, version);
}

#[test]
fn a_script_without_filters_is_something_else_than_none() {
    let (mut a, server) = working(&[named("one", "from:bob", &[RuleAction::Star])]);
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);

    // Somebody has tidied up, and nobody knows why.
    server.world().put(None);
    a.compare(&mut server.world(), LATER, None);
    assert_eq!(server.names(), ["one"]);
    assert_eq!(a.names(), ["one"]);
    b.compare(&mut server.world(), LATER + 1, None);
    assert_eq!(b.names(), ["one"]);

    // The user has deleted the last one.
    a.rules.clear();
    a.compare(&mut server.world(), LATER + 2, None);
    assert!(server.names().is_empty() && !server.world().filters().applied);
    b.compare(&mut server.world(), LATER + 3, None);
    assert!(b.rules.is_empty());
}

#[test]
fn both_sides_have_changed_something() {
    let filters = ["one", "two", "three"].map(|n| named(n, "from:bob", &[RuleAction::Star]));
    let (mut a, server) = working(&filters);
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);

    // On the first computer, without a connection: another condition, one more, one less.
    a.save(Rule {
        query: "from:ann".into(),
        ..a.rules[0].clone()
    });
    a.rules.remove(1);
    a.save(named("four", "from:carol", &[RuleAction::MarkRead]));
    // On the second one: the same filter in another way, and the last one.
    b.save(Rule {
        query: "from:dora".into(),
        ..b.rules[0].clone()
    });
    b.save(Rule {
        name: "THREE".into(),
        ..b.rules[2].clone()
    });
    b.compare(&mut server.world(), LATER + 1, None);
    a.compare(&mut server.world(), LATER + 2, None);
    b.compare(&mut server.world(), LATER + 3, None);
    for c in [&a, &b] {
        assert_eq!(c.names(), ["one", "THREE", "four"]);
        // Whoever comes last sees his own change.
        assert_eq!(c.rules[0].query, "from:ann");
    }
}

#[test]
fn the_same_filter_made_twice_is_one() {
    let filter = named("one", "from:bob", &[RuleAction::Star]);
    let (_, server) = working(std::slice::from_ref(&filter));
    let mut b = Computer::new("b");
    b.save(filter);
    b.save(named("two", "from:ann", &[RuleAction::Star]));
    b.compare(&mut server.world(), LATER, None);
    assert_eq!(b.names(), ["one", "two"]);
    assert_eq!(server.names(), ["one", "two"]);
}

// ── Several accounts ──

/// A list for two accounts, and what it does in one of them.
fn effect(
    rules: &[Rule],
    account: AccountId,
    mailboxes: &[Mailbox],
) -> Vec<(String, Vec<RuleAction>, bool)> {
    let is_foreign = |id: &MailboxId| {
        mailboxes
            .iter()
            .any(|m| m.id == *id && m.account_id != account)
    };
    let applies = |a: &&RuleAction| match a {
        RuleAction::Move { mailbox_id } | RuleAction::AddLabel { mailbox_id } => {
            !is_foreign(mailbox_id)
        }
        _ => true,
    };
    let own = rules
        .iter()
        .filter(|r| r.account_id.is_none_or(|a| a == account));
    let one = |r: &Rule| {
        let actions: Vec<RuleAction> = r.actions.iter().filter(applies).cloned().collect();
        (format!("{} {}", r.name, r.query), actions, r.stop)
    };
    own.map(one)
        .filter(|(_, actions, stop)| *stop || !actions.is_empty())
        .collect()
}

#[test]
fn what_happens_on_one_server_does_not_reach_other_accounts() {
    let accounts = [me(), account(OTHER, "me@other.example")];
    let mailboxes = shown(&[stored(), stored_of(OTHER)].concat());
    let (mut splits, mut unchanged) = (0, 0);
    for seed in 0..20_000 {
        let mut dice = Dice(seed);
        let random = |dice: &mut Dice, n: i64, of: Option<AccountId>| {
            let mut actions = vec![RuleAction::Star];
            // A folder of this account or of the other one.
            for account in 0..2 {
                if dice.one_in(3) {
                    let mailbox_id = MailboxId(account * 100 + 5);
                    actions = vec![RuleAction::Move { mailbox_id }];
                }
            }
            let of = of.or_else(|| *dice.pick(&[None, Some(ACCOUNT), Some(OTHER)]));
            Rule {
                name: format!("f{n}"),
                account_id: of,
                stop: dice.one_in(4),
                position: n as u32,
                ..rule(n, "from:bob", &actions)
            }
        };
        let rules: Vec<Rule> = (1..=dice.below(6) as i64)
            .map(|n| random(&mut dice, n, None))
            .collect();
        // As the server has it now: some are gone, changed, new or somewhere else.
        let (mut taken, mut gone, mut wanted) = (Vec::new(), Vec::new(), Vec::new());
        let mut own: Vec<Rule> = rules
            .iter()
            .filter(|r| r.account_id != Some(OTHER))
            .cloned()
            .collect();
        own.retain(|r| !effect(std::slice::from_ref(r), ACCOUNT, &mailboxes).is_empty());
        if dice.one_in(2) && own.len() > 1 {
            let at = dice.below(own.len());
            let moved = own.remove(at);
            own.insert(dice.below(own.len() + 1), moved);
        }
        for r in own {
            if dice.one_in(6) {
                let new = random(&mut dice, 50 + r.id.0, Some(ACCOUNT));
                if effect(std::slice::from_ref(&new), ACCOUNT, &mailboxes).len() == 1 {
                    wanted.push(new.clone());
                    taken.push(Taken::New(
                        Default::default(),
                        Rule {
                            id: RuleId(0),
                            ..new
                        },
                    ));
                }
            }
            match dice.below(6) {
                0 => gone.push(r.id),
                1 => {
                    let new = Rule {
                        query: "from:ann".into(),
                        account_id: Some(ACCOUNT),
                        ..r
                    };
                    wanted.push(new.clone());
                    taken.push(Taken::Changed(new));
                }
                _ => {
                    wanted.push(r.clone());
                    taken.push(Taken::Same(r.id));
                }
            }
        }
        let result = arrange(&rules, ACCOUNT, &accounts, &mailboxes, taken, &gone);
        let Some((slots, deleted)) = result else {
            assert_eq!(
                effect(&rules, ACCOUNT, &mailboxes),
                effect(&wanted, ACCOUNT, &mailboxes),
                "{seed}"
            );
            unchanged += 1;
            continue;
        };
        let list: Vec<Rule> = slots.iter().map(|s| s.rule.clone()).collect();
        let context = || format!("{seed}: {rules:#?}\nwanted {wanted:#?}\n{list:#?}");
        for (list, before) in [(ACCOUNT, &wanted), (OTHER, &rules)] {
            assert_eq!(
                effect(&slots_of(&slots), list, &mailboxes),
                effect(before, list, &mailboxes),
                "{}",
                context()
            );
        }
        // Nothing appears twice, and nothing is lost that was not deleted.
        for r in &rules {
            let count = list.iter().filter(|l| l.id == r.id).count();
            assert_eq!(
                count,
                usize::from(!deleted.contains(&r.id)),
                "{}",
                context()
            );
        }
        for slot in slots.iter().filter(|s| !s.is_changed) {
            assert!(rules.contains(&slot.rule), "{}", context());
        }
        splits += usize::from(slots.iter().any(|s| s.instead_of.is_some()));
    }
    assert!(splits > 1000 && unchanged > 1000, "{splits} {unchanged}");
}

fn slots_of(slots: &[super::super::slots::Slot]) -> Vec<Rule> {
    slots.iter().map(|s| s.rule.clone()).collect()
}

#[test]
fn a_filter_for_all_accounts_stays_one_until_a_server_says_otherwise() {
    let mut a = Computer::new("a");
    a.accounts.push(account(OTHER, "me@other.example"));
    a.stored.extend(stored_of(OTHER));
    let server = FakeFilters::new(EVERYTHING);
    // One folder for each of them.
    let both = [MailboxId(5), MailboxId(105)].map(|mailbox_id| RuleAction::Move { mailbox_id });
    a.save(named("both", "from:bob", &both));
    // This one says nothing about the account.
    a.save(named("other", "from:bob", &both[1..]));
    a.compare(&mut server.world(), NOW, None);
    assert_eq!(server.names(), ["both"]);
    assert_eq!(
        server.world().apply(&from("bob@x.test")).place.as_deref(),
        Some("Work")
    );
    assert!(a.rules.iter().all(|r| r.account_id.is_none()));

    // Another computer, which only knows this account, sends the mail somewhere else.
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);
    let home = RuleAction::Move {
        mailbox_id: id("Home"),
    };
    b.save(Rule {
        actions: vec![home.clone()],
        ..b.rules[0].clone()
    });
    b.compare(&mut server.world(), LATER + 1, None);
    a.compare(&mut server.world(), LATER + 2, None);
    let seen: Vec<_> = a
        .rules
        .iter()
        .map(|r| (r.name.as_str(), r.account_id, r.actions.as_slice()))
        .collect();
    let expected = [
        ("both", Some(OTHER), &both[1..]),
        ("both", Some(ACCOUNT), std::slice::from_ref(&home)),
        ("other", None, &both[1..]),
    ];
    assert_eq!(seen, expected);
}

// ── Folders ──

#[test]
fn a_filter_waits_for_its_folder() {
    let work = RuleAction::Move {
        mailbox_id: id("Work"),
    };
    let (mut a, server) = working(&[named("one", "from:bob", &[work])]);
    // This computer has not heard of the folder yet.
    let mut b = Computer::new("b");
    let folder = b.stored.remove(4);
    assert_eq!(folder.remote.remote_id, "Work");
    b.save(named("two", "from:ann", &[RuleAction::Star]));
    b.compare(&mut server.world(), LATER, None);
    assert_eq!(b.names(), ["two"]);
    assert_eq!(b.missing, ["Work"]);
    // It is still there for others, but mail does not go where the user cannot see it.
    assert_eq!(server.names(), ["one", "two"]);
    assert_eq!(server.world().apply(&from("bob@x.test")).place, None);

    b.stored.push(folder);
    assert!(b.office(LATER + 1).has_news());
    b.compare(&mut server.world(), LATER + 1, None);
    assert_eq!(b.names(), ["one", "two"]);
    assert_eq!(
        server.world().apply(&from("bob@x.test")).place.as_deref(),
        Some("Work")
    );
    a.compare(&mut server.world(), LATER + 2, None);
    assert_eq!(a.names(), ["one", "two"]);
}

#[test]
fn a_script_follows_its_folder() {
    let work = RuleAction::Move {
        mailbox_id: id("Work"),
    };
    let (mut c, server) = working(&[named("one", "from:bob", &[work, RuleAction::Star])]);
    assert!(!c.office(LATER).has_news());
    c.stored[4].remote.remote_id = "Projects/Work".into();
    assert!(c.office(LATER).has_news());
    c.compare(&mut server.world(), LATER, None);
    assert_eq!(
        server.world().apply(&from("bob@x.test")).place.as_deref(),
        Some("Projects/Work")
    );
    // It is deleted. The rest of the filter goes on.
    c.stored.remove(4);
    assert!(c.office(LATER + 1).has_news());
    c.compare(&mut server.world(), LATER + 1, None);
    let fate = server.world().apply(&from("bob@x.test"));
    assert!(
        fate.place.is_none() && fate.flags.contains("\\Flagged"),
        "{fate:?}"
    );
}
