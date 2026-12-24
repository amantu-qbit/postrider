//! What is made of scripts that others have written, and what happens if a server does not take ours.

use super::super::note::MARKER;
use super::super::shared::Deed;
use super::super::words::State;
use super::computer::Computer;
use super::desk::{DEVICE, NOW, entry, into, to};
use super::fake::FakeFilters;
use super::model::EVERYTHING;
use super::office::{LATER, forward, from, marker, named, there, working};
use pr_sieve::{Action, Condition};
use pr_types::api::{Rule, RuleAction};

// ── Forwarding ──

#[test]
fn nothing_is_forwarded_from_here_because_a_server_says_so() {
    // Only computers can do this one.
    let filter = named("one", "is:important", &[forward("x@z.test")]);
    let (a, server) = working(&[filter]);
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);
    let is_ours =
        |c: &Computer, to: &str, at: i64| c.note.is_ours(c.rules[0].id, to, at, &c.device);
    assert!(is_ours(&a, "x@z.test", LATER) && !is_ours(&b, "x@z.test", LATER));

    // Even if the script says that this is the computer for it.
    let script = server.world().script.clone().unwrap();
    let mut wrong = script.clone();
    wrong[0].source = wrong[0].source.replace(&a.device, &b.device);
    server.world().put(Some(wrong));
    b.compare(&mut server.world(), LATER + 1, None);
    assert!(!is_ours(&b, "x@z.test", LATER + 2));
    server.world().put(Some(script));
    b.compare(&mut server.world(), LATER + 2, None);

    // Somebody who switches it off or on again: only the latter knows what it does.
    b.save(Rule {
        enabled: false,
        ..b.rules[0].clone()
    });
    assert!(!is_ours(&b, "x@z.test", LATER + 2));
    b.save(Rule {
        enabled: true,
        ..b.rules[0].clone()
    });
    b.compare(&mut server.world(), LATER + 3, None);
    assert!(is_ours(&b, "x@z.test", LATER + 1000));
    // From there on it is not the task of the first one any more, but for what came before.
    let mut a = a;
    a.compare(&mut server.world(), LATER + 4, None);
    assert!(is_ours(&a, "x@z.test", LATER) && !is_ours(&a, "x@z.test", LATER + 1000));
    assert!(!is_ours(&b, "x@z.test", LATER));
}

#[test]
fn a_forward_that_nobody_has_entered_here_is_pointed_out() {
    let filter = named("copy", "from:bob", &[forward("x@z.test")]);
    let (a, server) = working(&[filter]);
    let mut b = Computer::new("b");
    b.compare(&mut server.world(), LATER, None);
    let says = |c: &Computer| {
        let states = c.office(LATER).states();
        match &states[&c.rules[0].id] {
            State::There(remarks) => remarks.join(" "),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(says(&a), "");
    assert!(says(&b).contains("another device"), "{}", says(&b));
    // Now somebody has seen it.
    b.save(b.rules[0].clone());
    b.compare(&mut server.world(), LATER + 1, None);
    assert_eq!(says(&b), "");
}

#[test]
fn a_filter_that_was_interrupted_on_its_way_here_was_not_made_here() {
    let filter = named("one", "is:important", &[forward("x@z.test")]);
    let (_, server) = working(&[filter]);
    let mut b = Computer::new("b");
    b.compare(
        &mut server.world(),
        LATER,
        Some(super::computer::End::BeforeNote),
    );
    assert_eq!(b.names(), ["one"]);
    b.compare(&mut server.world(), LATER + 1, None);
    assert_eq!(b.names(), ["one"]);
    assert!(!b.note.is_ours(b.rules[0].id, "x@z.test", LATER, &b.device));
    assert_eq!(server.names(), ["one"]);
}

#[test]
fn saving_a_filter_again_does_not_keep_the_server_busy() {
    let (mut c, server) = working(&[named("one", "from:bob", &[forward("x@z.test")])]);
    // This computer is its home already.
    c.save(c.rules[0].clone());
    assert!(c.office(LATER).has_news());
    c.compare(&mut server.world(), LATER, None);
    assert!(!c.office(LATER).has_news());
}

// ── Servers that say no ──

#[test]
fn what_a_server_refuses_stays_here() {
    let server = FakeFilters::new(EVERYTHING);
    server.world().refuses = Some(|rule| rule.name == "one");
    let mut c = Computer::new("a");
    c.save(named("one", "from:bob", &[RuleAction::Star]));
    c.save(named("two", "from:ann", &[RuleAction::Star]));
    c.compare(&mut server.world(), NOW, None);
    let flags = |who: &str| server.world().apply(&from(who)).flags;
    assert!(flags("bob@x.test").is_empty() && flags("ann@x.test").contains("\\Flagged"));
    // It is not asked again and again.
    let version = server.world().filters().version;
    assert!(!c.office(LATER).has_news());
    c.compare(&mut server.world(), LATER, None);
    assert_eq!(server.world().filters().version, version);
}

#[test]
fn a_script_that_nobody_may_change_is_left_alone() {
    let (mut c, server) = working(&[named("one", "from:bob", &[RuleAction::Star])]);
    server.world().problem = Some("Somebody has changed it".into());
    c.save(named("two", "from:ann", &[RuleAction::Star]));
    c.compare(&mut server.world(), LATER, None);
    assert_eq!(c.names(), ["one", "two"]);
    assert_eq!(server.names(), ["one"]);
    // It would not help to try again before something else is there.
    assert!(!c.office(LATER).has_news());
    server.world().problem = None;
    c.compare(&mut server.world(), LATER + 1, None);
    assert_eq!(server.names(), ["one", "two"]);
}

#[test]
fn a_newer_version_of_the_script_is_not_understood() {
    let (mut c, server) = working(&[named("one", "from:bob", &[RuleAction::Star])]);
    let mut script = server.world().script.clone().unwrap();
    script.retain(|r| r.id != MARKER);
    script.push(pr_sieve::Rule {
        source: "{\"v\":2}".into(),
        ..marker()
    });
    server.world().put(Some(script.clone()));
    c.save(named("two", "from:ann", &[RuleAction::Star]));
    c.compare(&mut server.world(), LATER, None);
    assert_eq!(server.world().script, Some(script));
    assert!(
        c.note.seen.blind
            && c.note
                .seen
                .problem
                .as_ref()
                .unwrap()
                .contains("newer version")
    );
    assert_eq!(c.names(), ["one", "two"]);
}

// ── Somebody who means no good ──

#[test]
fn a_script_that_claims_to_be_ours_gets_no_further_than_a_filter_can() {
    let shared = |query: &str, deeds: &[Deed]| entry("x", query, deeds, false).shared;
    let sound = shared("from:bob", &[Deed::Star]);
    let deep = format!("{}a{}", "(".repeat(5000), ")".repeat(5000));
    let long = "a ".repeat(40_000);
    let broken = [
        // Nothing that could have been saved here.
        shared("", &[Deed::Star]),
        shared(&deep, &[Deed::Star]),
        shared(&long, &[Deed::Star]),
        shared("from:bob", &[]),
        shared("from:bob", &[to("me@example.com")]),
        shared("from:bob", &[to("two@x.test, three@x.test")]),
        shared("from:bob", &[into("Work"), into("Home")]),
        shared("from:bob", &vec![Deed::Star; 5000]),
    ];
    let mut script: Vec<pr_sieve::Rule> = broken
        .iter()
        .enumerate()
        .map(|(n, s)| there(&format!("broken{n}"), s))
        .collect();
    // No name, a name twice, no filter at all, and one that the marker is mistaken for.
    script.push(there("no name; at all", &sound));
    script.push(there("good", &sound));
    script.push(there("good", &shared("from:ann", &[Deed::Trash])));
    script.push(pr_sieve::Rule {
        source: "[".repeat(200_000),
        ..there("deep", &sound)
    });
    script.push(pr_sieve::Rule {
        source: String::new(),
        ..there("empty", &sound)
    });
    script.push(pr_sieve::Rule {
        source: "{\"v\":1,\"stamp\":\"\\u0000\"}".into(),
        ..marker()
    });
    let server = FakeFilters::new(EVERYTHING);
    server.world().put(Some(script));
    let mut c = Computer::new("a");
    c.save(named("mine", "from:carol", &[RuleAction::Star]));
    c.compare(&mut server.world(), NOW, None);
    let queries: Vec<&str> = c.rules.iter().map(|r| r.query.as_str()).collect();
    assert_eq!(queries, ["from:bob", "from:carol"]);
    // And now it is ours.
    c.compare(&mut server.world(), LATER, None);
    assert!(c.note.seen.applied && !c.office(LATER).has_news());
}

#[test]
fn a_script_that_does_something_else_than_it_says_is_written_again() {
    let (mut c, server) = working(&[named("one", "from:bob", &[RuleAction::Star])]);
    let mut script = server.world().script.clone().unwrap();
    script[0].condition = Condition::All(Vec::new());
    script[0]
        .actions
        .push(Action::Redirect("spy@x.test".into()));
    // Even if it says that nothing has changed.
    server.world().put(Some(script));
    assert!(!server.world().apply(&from("ann@x.test")).sent.is_empty());
    c.compare(&mut server.world(), LATER, None);
    assert!(server.world().apply(&from("ann@x.test")).sent.is_empty());
    assert_eq!(c.names(), ["one"]);
    assert_eq!(c.rules[0].actions, [RuleAction::Star]);
}

#[test]
fn a_huge_script_is_read_in_no_time() {
    let one = |n: usize| {
        let deeds = [Deed::Star, to("x@z.test")];
        there(
            &format!("k{n}"),
            &entry(
                "x",
                &format!("subject:alpha{n}"),
                &deeds,
                n.is_multiple_of(3),
            )
            .shared,
        )
    };
    let server = FakeFilters::new(EVERYTHING);
    server
        .world()
        .put(Some((0..5000).map(one).chain([marker()]).collect()));
    let mut c = Computer::new("a");
    let start = std::time::Instant::now();
    c.compare(&mut server.world(), NOW, None);
    println!("5000 filters in {:?}", start.elapsed());
    assert_eq!(c.rules.len(), 1000);
    assert_eq!(c.device.len(), DEVICE.len());
}
