//! What a server does with the filters, compared with what this computer would have done.

use super::super::already::{Came, There, leave_out, left_there, observe};
use super::super::compose::{Entry, Plan, Site, compose};
use super::super::forwards::{Ledger, RECEIPT};
use super::super::merge::{Base, LeftOut};
use super::super::note::{Known, Note, Seen};
use super::super::shared::{Deed, Shared};
use super::desk::{
    ACCOUNT, LONG_AGO, NOW, entry, id, into, me, name, names, shown, site, stored, to,
};
use super::model::{Dice, EVERYTHING, Fate, Mail, caps, deliver, outcomes, query};
use crate::rules::{Boxes, Place, Wish};
use pr_sieve::{Action, Condition};
use pr_store::Query;
use pr_types::api::{Rule, RuleAction};
use pr_types::{Address, Category, MessageHeaders, RuleId};
use std::collections::BTreeSet;

fn boxes() -> Boxes {
    Boxes::new(&shown(&stored()), ACCOUNT, false)
}

/// What this computer would do.
fn wish(entries: &[Entry], mail: &Mail) -> (Wish, Vec<RuleId>) {
    let (mut wish, mut meant) = (Wish::default(), Vec::new());
    for (n, e) in entries.iter().enumerate().filter(|(_, e)| e.shared.on) {
        let query = Query::parse(&e.shared.query, false).0;
        if mail.meets(query.expr()) {
            wish.add(&rule(n, e), &boxes());
            meant.push(RuleId(n as i64 + 1));
            if e.shared.stop {
                break;
            }
        }
    }
    (wish, meant)
}

fn rule(n: usize, e: &Entry) -> Rule {
    let id = RuleId(n as i64 + 1);
    e.shared.rule(id, ACCOUNT, &names(), 0).unwrap()
}

/// The same in the words of the model, without what exists only here.
fn fate(wish: &Wish) -> Fate {
    let mut flags = BTreeSet::new();
    flags.extend(wish.read.then(|| "\\Seen".to_owned()));
    flags.extend(wish.star.then(|| "\\Flagged".to_owned()));
    flags.extend(wish.important.then(|| "$Important".to_owned()));
    for label in &wish.labels {
        flags.extend(name(*label).strip_prefix("kw:").map(str::to_owned));
    }
    Fate {
        flags,
        place: match wish.place {
            Place::Unsaid | Place::Inbox => None,
            Place::Archive => Some("Archive".into()),
            Place::Trash => Some("Trash".into()),
            Place::Junk(id) | Place::Mailbox(id) => Some(name(id)),
        },
        sent: wish.forward.iter().map(|(_, to)| to.clone()).collect(),
    }
}

fn goes_in_circles(mail: &Mail, to: &str) -> bool {
    !mail.headers.is_empty() || mail.from.1 == to
}

fn composed(entries: &[Entry], site: &Site) -> Plan {
    compose(entries, site, &Ledger::default(), NOW)
}

/// The names of the parts that the server applies, with what they do.
fn parts(plan: &Plan) -> Vec<String> {
    let real = plan
        .rules
        .iter()
        .filter(|r| !matches!(r.condition, Condition::OnlyHere(_)));
    let one = |r: &pr_sieve::Rule| {
        let actions: Vec<String> = r
            .actions
            .iter()
            .map(|a| match a {
                Action::File(n) => format!("into {n}"),
                Action::Trash(n) => format!("trash {n}"),
                Action::Keep => "keep".into(),
                Action::Flag(f) => f.clone(),
                Action::Redirect(to) => format!("to {to}"),
                other => format!("{other:?}"),
            })
            .collect();
        let stop = if r.stop { "!" } else { "" };
        format!("{}: {}{stop}", r.id, actions.join(", "))
    };
    real.map(one).collect()
}

#[test]
fn a_simple_filter_is_a_simple_rule() {
    let filters = [
        entry("a", "from:bob", &[Deed::Archive, Deed::Read], false),
        entry(
            "b",
            "subject:alpha",
            &[into("Work"), Deed::Star, Deed::Label("kw:urgent".into())],
            false,
        ),
        entry("c", "subject:beta", &[Deed::Trash], false),
    ];
    let plan = composed(&filters, &site(EVERYTHING));
    // `b` wins over `a`, whoever comes last, but not over `c`: there the order counts, and it is the
    // other way round in a script.
    let expected = [
        "a/place: into Archive",
        "c/place: trash Trash",
        "b/place: into Work",
        "a: \\Seen",
        "b: \\Flagged, urgent",
    ];
    assert_eq!(parts(&plan), expected);
    // Everything can be read again, whatever the server does with it.
    let sources: Vec<Shared> = plan
        .rules
        .iter()
        .filter(|r| !r.id.contains('/'))
        .map(|r| Shared::read(&r.source).unwrap())
        .collect();
    assert_eq!(sources, filters.each_ref().map(|e| e.shared.clone()));
    assert!(
        plan.verdicts
            .iter()
            .all(|v| v.whole && v.exact && v.remarks.is_empty())
    );

    // With an end after each of them, or a single place, one rule each is enough.
    let mut ending = filters.clone();
    ending.iter_mut().for_each(|e| e.shared.stop = true);
    let expected = [
        "a: \\Seen, into Archive!",
        "b: \\Flagged, urgent, into Work!",
        "c: trash Trash!",
    ];
    assert_eq!(parts(&composed(&ending, &site(EVERYTHING))), expected);
    let expected = ["a: \\Seen, into Archive", "b: \\Flagged, urgent, into Work"];
    assert_eq!(parts(&composed(&filters[..2], &site(EVERYTHING))), expected);
}

#[test]
fn what_stays_here_says_why() {
    let cases: &[(&str, &[Deed], &str)] = &[
        (
            "is:important",
            &[Deed::Star],
            "The server does not know which messages are important.",
        ),
        (
            "from:bob",
            &[Deed::NeverJunk],
            "The server cannot bring mail back from Junk.",
        ),
        (
            "newer_than:3d",
            &[Deed::Star],
            "The server does not know how old a message is when a filter looks at it.",
        ),
    ];
    for (query, deeds, why) in cases {
        let plan = composed(&[entry("a", query, deeds, false)], &site(EVERYTHING));
        assert_eq!(plan.verdicts[0].remarks, [*why], "{query}");
        assert!(
            !plan.verdicts[0].whole && parts(&plan).is_empty(),
            "{query}"
        );
        assert_eq!(plan.rules.len(), 1);
    }
    // One that is switched off is only kept.
    let mut off = entry("a", "from:bob", &[Deed::Star], true);
    off.shared.on = false;
    let plan = composed(
        &[off, entry("b", "from:bob", &[Deed::Read], false)],
        &site(EVERYTHING),
    );
    assert_eq!(parts(&plan), ["b: \\Seen"]);
    // The words are the server's own where it is the one that refuses.
    let plan = composed(
        &[entry("a", "from:bob", &[into("Work")], false)],
        &site("imap4flags variables regex body mime"),
    );
    assert!(
        plan.verdicts[0].remarks[0].contains("cannot move"),
        "{:?}",
        plan.verdicts
    );
}

#[test]
fn a_filter_that_only_runs_here_stops_those_behind_it_there_too() {
    let after = entry("b", "from:bob", &[into("Work")], false);
    // It could mean any message.
    let first = entry("a", "is:important", &[Deed::Star], true);
    let plan = composed(&[first, after.clone()], &site(EVERYTHING));
    assert_eq!(parts(&plan), Vec::<String>::new());
    assert!(plan.verdicts[1].remarks[0].starts_with("“filter a” comes first"));

    // It means only some, and those are left alone.
    let first = entry("a", "subject:alpha is:important", &[Deed::Star], true);
    let plan = composed(&[first, after.clone()], &site(EVERYTHING));
    assert_eq!(parts(&plan), ["b: into Work"]);
    let mail = |subject: &str| Mail {
        from: ("Bob".into(), "bob@x.test".into()),
        subject: subject.into(),
        ..Mail::default()
    };
    let there = outcomes(&plan.rules, &caps(EVERYTHING));
    assert_eq!(deliver(&plan.rules, &there, &mail("alpha")).place, None);
    assert_eq!(
        deliver(&plan.rules, &there, &mail("beta")).place.as_deref(),
        Some("Work")
    );

    // One that is switched off or has a mistake stops nobody here, and nobody there.
    for query in ["is:nothing", "is:important"] {
        let mut first = entry("a", query, &[Deed::Star], true);
        first.shared.on = query == "is:nothing";
        let plan = composed(&[first, after.clone()], &site(EVERYTHING));
        assert_eq!(parts(&plan), ["b: into Work"], "{query}");
    }
}

#[test]
fn forwarding_leaves_a_receipt_or_stays_here() {
    let filter = entry("a", "from:bob", &[to("x@z.test"), into("Work")], false);
    let plan = composed(std::slice::from_ref(&filter), &site(EVERYTHING));
    assert_eq!(
        parts(&plan),
        ["a/forward0: $Forwarded, to x@z.test", "a: into Work"]
    );
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].to, ["x@z.test"]);

    for without in ["imap4flags", "copy"] {
        let plan = composed(
            std::slice::from_ref(&filter),
            &site(&EVERYTHING.replace(without, "")),
        );
        assert_eq!(parts(&plan), ["a: into Work"], "{without}");
        assert!(plan.steps.is_empty() && !plan.verdicts[0].whole);
        assert_eq!(
            plan.verdicts[0].remarks,
            ["The server cannot tell which mail it has forwarded."]
        );
    }
}

#[test]
fn mail_is_not_hidden_in_folders_that_nobody_reads_here() {
    let mut boxes = stored();
    boxes
        .iter_mut()
        .filter(|b| b.remote.remote_id == "Work")
        .for_each(|b| b.synced = false);
    let site = Site::new(caps(EVERYTHING), &me(), &boxes);
    let filing = entry("a", "from:bob", &[into("Work")], false);
    assert_eq!(
        parts(&composed(std::slice::from_ref(&filing), &site)),
        ["a: into Work"]
    );
    // This one has to see it.
    let sending = entry("b", "is:important", &[to("x@z.test")], false);
    let plan = composed(&[filing, sending], &site);
    assert_eq!(parts(&plan), Vec::<String>::new());
    assert!(plan.verdicts[0].remarks[0].contains("not kept on this device"));
}

/// Or the server would make the old one again.
#[test]
fn what_gets_another_name_is_left_alone_meanwhile() {
    let mut site = site(EVERYTHING);
    site.moving = ["Work", "kw:urgent", "Archive"].map(str::to_owned).into();
    let label = Deed::Label("kw:urgent".into());
    let filters = [
        entry("a", "from:bob", &[into("Work"), Deed::Star], false),
        entry("b", "subject:alpha", &[label, Deed::Read], false),
        entry("c", "subject:beta", &[Deed::Archive, to("x@z.test")], false),
    ];
    let plan = composed(&filters, &site);
    let all = parts(&plan).join("\n");
    for what in ["\\Flagged", "\\Seen", "x@z.test"] {
        assert!(all.contains(what), "{all}");
    }
    for name in ["Work", "urgent", "Archive"] {
        assert!(!all.contains(name), "{all}");
    }
    for verdict in &plan.verdicts {
        let says_so = verdict.remarks[0].contains("another name");
        assert!(says_so && !verdict.whole, "{verdict:?}");
    }
}

/// Any filters, any mail: the server does nothing that this computer would not do, and together they do
/// all of it. If every filter can run there, there is nothing left to do here.
#[test]
fn both_together_do_what_one_would_have_done() {
    let deeds = [
        Deed::Archive,
        Deed::Read,
        Deed::Star,
        Deed::Important,
        Deed::Label("kw:urgent".into()),
        into("Work"),
        into("Home"),
        into("INBOX"),
        into("Junk"),
        Deed::Trash,
        to("x@z.test"),
        to("bob@x.test"),
        Deed::NeverJunk,
        Deed::Tab(Category::Social),
        Deed::Quiet,
    ];
    let without = ["variables", "copy", "imap4flags", "mime", "body", "regex"];
    let (mut alone, mut together) = (0, 0);
    for seed in 0..6000 {
        let mut dice = Dice(seed);
        let known = dice.one_in(2);
        let entries: Vec<Entry> = (0..=dice.below(5))
            .map(|n| {
                let query = query(&mut dice, 2, known);
                let mut some = Vec::new();
                for _ in 0..=dice.below(3) {
                    let deed = dice.pick(&deeds).clone();
                    let is_place = |d: &Deed| matches!(d, Deed::Move(_) | Deed::Trash);
                    if !some.contains(&deed) && !(is_place(&deed) && some.iter().any(is_place)) {
                        some.push(deed);
                    }
                }
                let mut e = entry(&format!("k{n}"), &query, &some, dice.one_in(3));
                e.shared.on = !dice.one_in(8);
                e
            })
            .collect();
        let extensions = match dice.below(3) {
            0 => EVERYTHING.replace(*dice.pick(&without), ""),
            _ => EVERYTHING.to_owned(),
        };
        let site = site(&extensions);
        let plan = composed(&entries, &site);
        let there = outcomes(&plan.rules, &site.caps);
        // Nothing is refused that was not expected to be.
        for (rule, outcome) in plan.rules.iter().zip(&there) {
            let is_stored = matches!(rule.condition, Condition::OnlyHere(_));
            assert_eq!(
                outcome.on_server, !is_stored,
                "{seed}: {rule:?} {outcome:?}"
            );
        }
        let mut ledger = Ledger::default();
        ledger.begin(plan.steps.clone(), LONG_AGO);
        let known = |(n, e): (usize, &Entry)| Known {
            id: RuleId(n as i64 + 1),
            key: e.key.clone(),
            ..Known::default()
        };
        let mut note = Note {
            known: entries.iter().enumerate().map(known).collect(),
            seen: Seen {
                stamp: "s".into(),
                applied: true,
                since: LONG_AGO,
                filters: observe(&entries, &plan, &plan.rules, &there, &site),
                ..Seen::default()
            },
            ..Note::default()
        };
        note.remember(Base::of("s", &entries, &LeftOut::new()));
        let known_there = There::new(&note, &entries, &names(), ACCOUNT);

        for _ in 0..8 {
            let mail = Mail::random(&mut dice);
            let context = || format!("{seed}: {mail:?}\n{entries:#?}\n{:#?}", plan.rules);
            let server = deliver(&plan.rules, &there, &mail);
            let (wish, meant) = wish(&entries, &mail);
            let mut wanted = fate(&wish);
            wanted.sent.retain(|to| !goes_in_circles(&mail, to));

            // A receipt says for which filters something was sent, and there is none without it.
            let meets = |q: &str| Some(mail.meets(Query::parse(q, false).0.expr()));
            let done = ledger.done(NOW, meets);
            let mut sent: BTreeSet<String> = done.iter().flat_map(|s| s.to.clone()).collect();
            sent.retain(|to| !goes_in_circles(&mail, to));
            if server.flags.contains(RECEIPT) {
                assert_eq!(server.sent, sent, "{}", context());
                assert!(sent.is_subset(&wanted.sent), "{sent:?} {}", context());
            } else {
                assert!(server.sent.is_empty(), "{}", context());
            }
            let mut flags = server.flags.clone();
            flags.remove(RECEIPT);
            assert!(
                flags.is_subset(&wanted.flags),
                "{server:?} {wanted:?} {}",
                context()
            );

            // Now it comes here.
            let came = Came {
                at: NOW,
                unusual: false,
            };
            let done = known_there.done(&meant, &boxes(), came);
            let mailbox = |place: Place| match place {
                Place::Unsaid | Place::Inbox => None,
                Place::Archive => Some(id("Archive")),
                Place::Trash => Some(id("Trash")),
                Place::Junk(id) | Place::Mailbox(id) => Some(id),
            };
            let mut left = wish.clone();
            let mut end = server.clone();
            end.flags.remove(RECEIPT);
            match &server.place {
                None => {
                    leave_out(&mut left, &done);
                    // What is sure to be done is done.
                    let nobody_moved_it = done.stays() || done.place != wish.place;
                    assert!(nobody_moved_it, "{done:?} {}", context());
                }
                Some(folder) => {
                    let possible = known_there.possible(&meant, &boxes());
                    left = left_there(&wish, &possible, &done, id(folder), mailbox)
                        .unwrap_or_else(|| panic!("{possible:?} {server:?} {}", context()));
                }
            }
            let rest = fate(&left);
            end.flags.extend(rest.flags.clone());
            match left.place {
                Place::Unsaid => {}
                Place::Inbox => end.place = None,
                _ => end.place = rest.place.clone(),
            }
            end.sent = wanted.sent.clone();
            assert_eq!(end, wanted, "left: {left:?}, done: {done:?} {}", context());

            let everything_there = entries
                .iter()
                .zip(&plan.verdicts)
                .all(|(e, v)| !e.shared.on || v.whole && v.exact);
            if everything_there {
                alone += 1;
                assert!(
                    rest.flags.is_empty() && left.place == Place::Unsaid,
                    "{}",
                    context()
                );
            } else {
                together += 1;
            }
        }
    }
    assert!(alone > 5000 && together > 5000, "{alone} {together}");
}

#[test]
fn a_server_is_not_trusted_with_headers_that_it_may_read_in_another_way() {
    let somebody = |n: usize| Address {
        name: None,
        email: format!("guest{n}@x.test"),
    };
    let plain = MessageHeaders {
        from: vec![somebody(0)],
        to: (1..20).map(somebody).collect(),
        subject: "Grüezi".into(),
        ..MessageHeaders::default()
    };
    let is_unusual = |h: &MessageHeaders| Came::new(NOW, h).unusual;
    assert!(!is_unusual(&plain));
    for strange in [
        // Then the sender counts here, and nobody on the server.
        MessageHeaders {
            from: Vec::new(),
            sender: Some(somebody(0)),
            ..plain.clone()
        },
        MessageHeaders {
            cc: (20..500).map(somebody).collect(),
            ..plain.clone()
        },
        MessageHeaders {
            subject: "Straße".into(),
            ..plain.clone()
        },
        MessageHeaders {
            bcc: vec![Address {
                name: Some("Søren".into()),
                ..somebody(21)
            }],
            ..plain.clone()
        },
    ] {
        assert!(is_unusual(&strange), "{strange:?}");
    }
}

#[test]
fn rules_are_written_with_the_names_of_the_server() {
    let actions = [
        RuleAction::Move {
            mailbox_id: id("Work"),
        },
        RuleAction::AddLabel {
            mailbox_id: id("kw:urgent"),
        },
        RuleAction::Forward {
            to: "x@z.test".into(),
        },
        RuleAction::SetCategory {
            category: Category::Forums,
        },
    ];
    let mut rule = crate::rules::tests::rule(7, "from:bob", &actions);
    rule.name = "Bob".into();
    let shared = Shared::of(&rule, &names(), Vec::new()).unwrap();
    assert_eq!(
        shared.deeds,
        [
            into("Work"),
            Deed::Label("kw:urgent".into()),
            to("x@z.test"),
            Deed::Tab(Category::Forums)
        ]
    );
    let back = shared.rule(RuleId(7), ACCOUNT, &names(), 0).unwrap();
    assert_eq!(back.actions, actions);
    assert_eq!(back.account_id, Some(ACCOUNT));
}
