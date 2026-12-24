//! What servers are asked.

use super::random::something;
use super::{parse, show};
use crate::query::*;
use pr_types::RemoteQuery;
use rand::prelude::*;
use rand::rngs::StdRng;

#[test]
fn a_server_is_asked_what_it_can_answer() {
    let ask = |text: &str| {
        let (q, e) = parse(text, false);
        assert_eq!(e, None, "{text}");
        q.remote()
    };
    let nothing = RemoteQuery::default;
    let list = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(ask(""), nothing());
    assert_eq!(
        ask("dinner \"annual report\" subject:film from:anna to:ben cc:carl"),
        RemoteQuery {
            text: list(&["dinner", "annual report"]),
            subject: list(&["film"]),
            from: list(&["anna"]),
            to: list(&["ben", "carl"]),
            raw: "dinner \"annual report\" subject:film from:anna {to:ben cc:ben bcc:ben} cc:carl"
                .into(),
            ..nothing()
        }
    );
    assert_eq!(
        ask("is:unread is:starred has:attachment larger:1M larger:2M smaller:5M smaller:4M"),
        RemoteQuery {
            unread: Some(true),
            flagged: Some(true),
            has_attachment: Some(true),
            larger: Some(2_000_000),
            smaller: Some(4_000_000),
            raw: "is:unread is:starred has:attachment larger:999999 larger:1999999 smaller:5000001 smaller:4000001".into(),
            ..nothing()
        }
    );
    let day = |text: &str| match parse(text, false).0.root {
        Expr::Is(Term::Since(t) | Term::Before(t)) => t,
        other => panic!("{other:?}"),
    };
    let (a, b) = (day("after:2026/11/01"), day("before:2026/12/01"));
    assert_eq!(
        ask("after:2026/11/01 after:2026/10/01 before:2026/12/01 before:2027/01/01"),
        RemoteQuery {
            since: Some(a),
            before: Some(b),
            raw: format!(
                "after:{} after:{} before:{} before:{}",
                a - 1,
                day("after:2026/10/01") - 1,
                b + 1,
                day("after:2027/01/01") + 1
            ),
            ..nothing()
        }
    );
    // Turned round.
    assert_eq!(
        ask("-is:unread -is:starred -larger:1M -smaller:1K -after:2026/12/01 -before:2026/11/01"),
        RemoteQuery {
            unread: Some(false),
            flagged: Some(false),
            smaller: Some(1_000_000),
            larger: Some(1000),
            before: Some(b),
            since: Some(a),
            raw: format!(
                "is:read -is:starred smaller:1000001 larger:999 before:{} after:{}",
                b + 1,
                a - 1
            ),
            ..nothing()
        }
    );
    // Only Google knows OR and NOT.
    for (text, raw) in [
        ("from:anna OR from:ben", "{from:anna from:ben}"),
        ("-dinner", "-\"dinner\""),
        ("-(dinner film)", "{-\"dinner\" -\"film\"}"),
        ("-(dinner OR film)", "-\"dinner\" -\"film\""),
        ("a OR (b c)", "{a (b c)}"),
        ("-to:ben", "-to:\"ben\" -cc:\"ben\" -bcc:\"ben\""),
        ("a OR -to:ben", "{a (-to:\"ben\" -cc:\"ben\" -bcc:\"ben\")}"),
        ("-in:inbox OR in:sent", "{-in:inbox in:sent}"),
        ("list:dev.example.org", "list:dev.example.org"),
        ("deliveredto:anna", "deliveredto:anna"),
        (
            "rfc822msgid:<a.1@example.com>",
            "rfc822msgid:a.1@example.com",
        ),
        ("from:me", "from:me"),
        ("is:important", "is:important"),
    ] {
        assert_eq!(
            ask(text),
            RemoteQuery {
                raw: raw.into(),
                ..nothing()
            },
            "{text}"
        );
    }
    // Nobody can say this, and so the list it is in cannot be said either.
    for text in [
        "is:snoozed",
        "is:muted",
        "label:work",
        "category:social",
        "in:archive",
        "in:anywhere",
        "is:snoozed OR dinner",
        "-(is:snoozed dinner)",
        "-has:attachment",
        "-filename:pdf",
        "a OR has:attachment OR -has:attachment",
    ] {
        assert_eq!(ask(text), nothing(), "{text}");
    }
    let q = ask("dinner (label:work OR film) -(label:work film) label:home");
    assert_eq!((q.text, q.raw.as_str()), (list(&["dinner"]), "dinner"));
    let q = ask("filename:report.pdf is:read is:unread");
    assert_eq!(
        (q.has_attachment, q.unread, q.raw.as_str()),
        (
            Some(true),
            Some(false),
            "filename:report.pdf is:read is:unread"
        )
    );
    // Nothing typed can end a quotation.
    assert_eq!(ask("\"OR\" 'foo~bar'").raw, "\"OR\" \"foo~bar\"");
}

#[test]
fn a_server_without_or_is_asked_for_one_thing_after_the_other() {
    let ask = |text: &str| {
        let (q, e) = parse(text, false);
        assert_eq!(e, None, "{text}");
        let one = |q: RemoteQuery| {
            assert_eq!(q.raw, "", "{text}");
            let named = |name: &str, all: Vec<String>| {
                all.into_iter()
                    .map(|s| format!("{name}{s}"))
                    .collect::<Vec<_>>()
            };
            let mut said = named("", q.text);
            said.extend(named("from:", q.from));
            said.extend(named("to:", q.to));
            said.extend(named("subject:", q.subject));
            said.extend(
                q.unread
                    .map(|yes| (if yes { "unread" } else { "read" }).to_owned()),
            );
            said.extend(
                q.flagged
                    .map(|yes| (if yes { "starred" } else { "not starred" }).to_owned()),
            );
            said.join(" ")
        };
        q.one_by_one().into_iter().map(one).collect::<Vec<_>>()
    };
    assert_eq!(ask("anna OR ben"), ["anna", "ben"]);
    assert_eq!(
        ask("{from:anna to:ben (subject:film is:unread)}"),
        ["from:anna", "to:ben", "subject:film unread"]
    );
    // The part that cannot be said makes it less, so without it nothing is missing.
    assert_eq!(ask("label:work (anna OR ben)"), ["anna", "ben"]);
    assert_eq!(
        ask("(is:muted OR anna) (ben OR (carl OR dora))"),
        ["ben", "carl", "dora"]
    );
    assert_eq!(ask("-(is:unread is:starred)"), ["read", "not starred"]);
    assert_eq!(ask("-(-anna -ben)"), ["anna", "ben"]);
    // One question is enough for these.
    assert_eq!(ask("anna (ben OR carl)"), ["anna"]);
    // Something would be missing.
    for text in [
        "",
        "label:work",
        "anna OR label:work",
        "-anna",
        "anna OR -ben",
        "anna OR (label:work is:muted)",
    ] {
        assert_eq!(ask(text), [""; 0], "{text}");
    }
    let many = |n: usize| {
        (0..n)
            .map(|n| format!("w{n}"))
            .collect::<Vec<_>>()
            .join(" OR ")
    };
    assert_eq!((ask(&many(8)).len(), ask(&many(9)).len()), (8, 0));
}

#[test]
fn trash_and_spam_are_searched_if_that_is_wanted() {
    let raw = |text: &str| parse(text, false).0.remote().raw;
    assert_eq!(raw("in:anywhere dinner"), "dinner in:anywhere");
    assert_eq!(
        raw("dinner in:anywhere from:anna"),
        "dinner from:anna in:anywhere"
    );
    assert_eq!(raw("in:anywhere (a OR b)"), "{a b} in:anywhere");
    // It says nothing about these.
    for text in ["in:anywhere", "in:anywhere is:muted"] {
        assert_eq!(raw(text), "", "{text}");
    }
    assert_eq!(raw("dinner -in:anywhere"), "dinner");
}

#[test]
fn what_google_is_asked_means_the_same_to_us() {
    // Conditions that lose nothing on the way.
    fn survives(e: &Expr) -> bool {
        match e {
            Expr::All(list) | Expr::Any(list) => list.iter().all(survives),
            Expr::Not(e) => survives(e),
            Expr::Is(t) => matches!(
                t,
                Term::Anywhere(_) | Term::Subject(_) | Term::From(_) | Term::Starred | Term::Cc(_)
            ),
        }
    }
    let mut dice = StdRng::seed_from_u64(3);
    let mut tried = 0;
    while tried < 300 {
        let root = something(&mut dice, 3);
        if !survives(&root) {
            continue;
        }
        tried += 1;
        let q = Query {
            text: String::new(),
            root,
            open: false,
        };
        let (again, e) = parse(&q.remote().raw, false);
        assert_eq!(e, None);
        // Negations have moved to the conditions, so compare what the two of them say of everything
        // that can be.
        let mut words = Vec::new();
        terms(&q.root, &mut words);
        words.truncate(10);
        for world in 0..1u32 << words.len() {
            let truth = |t: &Term| {
                words
                    .iter()
                    .position(|w| w == t)
                    .is_some_and(|n| world & (1 << n) != 0)
            };
            assert_eq!(
                holds(&q.root, &truth),
                holds(&again.root, &truth),
                "{} {}",
                show(&q),
                q.remote().raw
            );
        }
    }
}

fn terms(e: &Expr, out: &mut Vec<Term>) {
    match e {
        Expr::All(list) | Expr::Any(list) => list.iter().for_each(|e| terms(e, out)),
        Expr::Not(e) => terms(e, out),
        Expr::Is(t) if !out.contains(t) => out.push(t.clone()),
        Expr::Is(_) => {}
    }
}

fn holds(e: &Expr, truth: &impl Fn(&Term) -> bool) -> bool {
    match e {
        Expr::All(list) => list.iter().all(|e| holds(e, truth)),
        Expr::Any(list) => list.iter().any(|e| holds(e, truth)),
        Expr::Not(e) => !holds(e, truth),
        Expr::Is(t) => truth(t),
    }
}

#[test]
fn me_can_be_replaced_by_addresses() {
    let own = ["anna@example.com".to_owned(), "a@home.example".to_owned()];
    let with = |text: &str, own: &[String]| show(&parse(text, false).0.with_own(own));
    assert_eq!(
        with("from:me dinner", &own),
        "(from=anna@example.com | from=a@home.example) & dinner"
    );
    assert_eq!(
        with("-to:Me", &own),
        "!(to=anna@example.com | to=a@home.example)"
    );
    assert_eq!(
        with("from:me OR cc:me", &own[..1]),
        "from=anna@example.com | cc=anna@example.com"
    );
    assert_eq!(
        with("from:me OR ben", &own),
        "from=anna@example.com | from=a@home.example | ben"
    );
    assert_eq!(with("from:me", &[]), "from=me");
    assert_eq!(with("me from:melissa", &own), "me & from=melissa");
    let q = parse("from:me to:ben", false).0;
    assert_eq!(q.remote().from, [""; 0]);
    assert_eq!(q.with_own(&own[..1]).remote().from, ["anna@example.com"]);
    assert_eq!(
        q.with_own(&own).remote().from,
        [""; 0],
        "one of two is more than a field can say"
    );
}
