//! What queries mean, by example and in general.

mod random;
mod remote;

use super::*;
use jiff::civil::date;

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

/// The moment at which the examples are read.
fn christmas_eve() -> ZonedDateTime {
    date(2026, 12, 24)
        .at(15, 30, 0, 0)
        .to_zoned_datetime(zone("Europe/Berlin"))
        .unwrap()
}

fn parse(text: &str, typing: bool) -> (Query, Option<QueryError>) {
    Query::parse_in(text, typing, &christmas_eve())
}

/// As in `examples.txt`.
fn show(q: &Query) -> String {
    let mut leaves = 0;
    count(&q.root, &mut leaves);
    let mut out = if q.is_empty() {
        String::new()
    } else {
        write(&q.root, q.open, &mut leaves)
    };
    if out.starts_with('(') && matches!(q.root, Expr::All(_) | Expr::Any(_)) {
        out = out[1..out.len() - 1].to_owned();
    }
    out
}

fn count(e: &Expr, leaves: &mut usize) {
    match e {
        Expr::All(list) | Expr::Any(list) => list.iter().for_each(|e| count(e, leaves)),
        Expr::Not(e) => count(e, leaves),
        Expr::Is(_) => *leaves += 1,
    }
}

fn write(e: &Expr, open: bool, leaves: &mut usize) -> String {
    let mut list = |list: &[Expr], sign: &str| {
        assert!(list.len() > 1, "a list of {}", list.len());
        let list: Vec<String> = list.iter().map(|e| write(e, open, leaves)).collect();
        format!("({})", list.join(sign))
    };
    match e {
        Expr::All(l) => list(l, " & "),
        Expr::Any(l) => list(l, " | "),
        Expr::Not(e) => format!("!{}", write(e, open, leaves)),
        Expr::Is(term) => {
            *leaves -= 1;
            name(term, open && *leaves == 0)
        }
    }
}

fn name(term: &Term, open: bool) -> String {
    let text = |s: &str, open: bool| {
        let s = format!("{s}{}", if open { "*" } else { "" });
        if s.contains(' ') {
            format!("\"{s}\"")
        } else {
            s
        }
    };
    let time = |t: Timestamp| {
        let t = jiff::Timestamp::from_second(t)
            .unwrap()
            .to_zoned_datetime(zone("Europe/Berlin"))
            .datetime();
        let short = if t.time() == jiff::civil::Time::midnight() {
            "%Y-%m-%d"
        } else {
            "%Y-%m-%dT%H:%M"
        };
        t.strftime(short).to_string()
    };
    match term {
        Term::Anywhere(p) => text(&p.text, p.prefix),
        Term::Subject(p) => format!("subject={}", text(&p.text, p.prefix)),
        Term::From(s) => format!("from={}", text(s, open)),
        Term::To(s) => format!("to={}", text(s, open)),
        Term::Cc(s) => format!("cc={}", text(s, open)),
        Term::Bcc(s) => format!("bcc={}", text(s, open)),
        Term::DeliveredTo(s) => format!("deliveredto={}", text(s, open)),
        Term::List(s) => format!("list={}", text(s, open)),
        Term::Filename(s) => format!("file={}", text(s, open)),
        Term::Mailbox(s) => format!("box={}", text(s, open)),
        Term::MessageId(s) => format!("id={s}"),
        Term::Role(r) => format!("role={}", r.as_str()),
        Term::Category(c) => format!("category={}", format!("{c:?}").to_lowercase()),
        Term::Everywhere => "everywhere".into(),
        Term::Unread(true) => "unread".into(),
        Term::Unread(false) => "read".into(),
        Term::Starred => "starred".into(),
        Term::Important => "important".into(),
        Term::Snoozed => "snoozed".into(),
        Term::Muted => "muted".into(),
        Term::HasAttachment => "attachment".into(),
        Term::Larger(n) => format!("larger={n}"),
        Term::Smaller(n) => format!("smaller={n}"),
        Term::Since(t) => format!("since={}", time(*t)),
        Term::Before(t) => format!("before={}", time(*t)),
    }
}

/// Line, query, whether it is being typed, meaning, error.
fn examples() -> Vec<(usize, String, bool, &'static str, &'static str)> {
    let mut typing = false;
    let mut out = Vec::new();
    for (n, line) in include_str!("../examples.txt").lines().enumerate() {
        typing |= line.starts_with("# ====");
        let Some((text, expected)) = line.split_once("  =>  ") else {
            assert!(
                line.is_empty() || line.starts_with('#'),
                "line {}: {line}",
                n + 1
            );
            continue;
        };
        let (meaning, error) = expected.split_once("  ! ").unwrap_or((expected, ""));
        out.push((
            n + 1,
            text.strip_suffix('·').unwrap_or(text).to_owned(),
            typing,
            meaning,
            error,
        ));
    }
    out
}

#[test]
fn queries_mean_what_the_examples_say() {
    let mut wrong = Vec::new();
    let examples = examples();
    assert!(examples.len() > 500);
    for (n, text, typing, meaning, error) in examples {
        let (q, e) = parse(&text, typing);
        let e = e.map_or(String::new(), |e| format!("{} {}", e.at, e.message));
        if show(&q) != meaning || e != error {
            wrong.push(format!(
                "{n}: {text}\n  expected {meaning} ! {error}\n  got      {} ! {e}",
                show(&q)
            ));
        }
        assert_eq!(q.text(), text);
        assert_eq!(q.is_empty(), meaning.is_empty(), "{text}");
    }
    assert!(
        wrong.is_empty(),
        "{} are different:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn days_begin_when_the_calendar_says() {
    let read = |text: &str, zone_name: &str| {
        let now = christmas_eve().with_time_zone(zone(zone_name));
        match Query::parse_in(text, false, &now) {
            (
                Query {
                    root: Expr::Is(Term::Since(t) | Term::Before(t)),
                    ..
                },
                None,
            ) => {
                let t = jiff::Timestamp::from_second(t)
                    .unwrap()
                    .to_zoned_datetime(zone(zone_name));
                (
                    t.to_string().split('[').next().unwrap().to_owned(),
                    t.timestamp().as_second(),
                )
            }
            other => panic!("{text}: {other:?}"),
        }
    };
    let day = |a: &str, b: &str, zone: &str| (read(b, zone).1 - read(a, zone).1) / 3600;
    assert_eq!(
        read("after:2026/12/01", "Asia/Tokyo").0,
        "2026-12-01T00:00:00+09:00"
    );
    assert_eq!(
        read("after:2026/12/01", "America/Los_Angeles").0,
        "2026-12-01T00:00:00-08:00"
    );
    // The clocks change.
    assert_eq!(
        day("after:2026/03/29", "after:2026/03/30", "Europe/Berlin"),
        23
    );
    assert_eq!(
        day("after:2026/10/25", "after:2026/10/26", "Europe/Berlin"),
        25
    );
    // There is no midnight on this day, and on that one there are two.
    assert_eq!(
        read("after:2024/09/08", "America/Santiago").0,
        "2024-09-08T01:00:00-03:00"
    );
    assert_eq!(
        read("after:2026/11/01", "America/Havana").0,
        "2026-11-01T00:00:00-04:00"
    );
    // This one did not exist at all.
    assert_eq!(
        read("before:2011/12/30", "Pacific/Apia"),
        read("before:2011/12/31", "Pacific/Apia")
    );
}

#[test]
fn time_spans_follow_the_calendar() {
    let ago = |text: &str, now: &str| {
        let now: ZonedDateTime = now.parse().unwrap();
        match Query::parse_in(text, false, &now).0.root {
            Expr::Is(Term::Since(t)) => {
                let t = jiff::Timestamp::from_second(t)
                    .unwrap()
                    .to_zoned_datetime(now.time_zone().clone());
                t.to_string().split('[').next().unwrap().to_owned()
            }
            other => panic!("{other:?}"),
        }
    };
    let monday = "2026-03-30T08:00:00+02:00[Europe/Berlin]";
    assert_eq!(ago("newer_than:1d", monday), "2026-03-29T08:00:00+02:00");
    assert_eq!(ago("newer_than:2d", monday), "2026-03-28T08:00:00+01:00");
    assert_eq!(ago("newer_than:48h", monday), "2026-03-28T07:00:00+01:00");
    assert_eq!(ago("newer_than:1m", monday), "2026-02-28T08:00:00+01:00");
    assert_eq!(
        ago("newer_than:1y", "2028-02-29T08:00:00+01:00[Europe/Berlin]"),
        "2027-02-28T08:00:00+01:00"
    );
}

#[test]
fn before_all_time_is_before_all_mail() {
    for text in [
        "newer_than:99999y",
        "newer_than:99999999999999999999d",
        "newer_than:900000000h",
    ] {
        let (q, e) = parse(text, false);
        assert!(
            matches!(q.root, Expr::Is(Term::Since(t)) if t < 0),
            "{text} {q:?}"
        );
        assert_eq!(e, None);
    }
}

#[test]
fn the_time_can_be_given() {
    let (q, _) = Query::parse_at("newer_than:3h", false, 1_000_000);
    assert_eq!(q.root, Expr::Is(Term::Since(1_000_000 - 3 * 3600)));
    let (q, _) = Query::parse_at("newer_than:3h", false, i64::MAX);
    assert!(matches!(q.root, Expr::Is(Term::Since(_))));
    let (q, e) = Query::parse("after:2026/12/01 dinner", false);
    assert!(
        matches!(&q.root, Expr::All(list) if list.len() == 2),
        "{q:?}"
    );
    assert_eq!(e, None);
}
