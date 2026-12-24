//! Whatever is typed, however much of it.

use super::{count, parse, show};
use crate::query::*;
use crate::testing::cpu_time;
use rand::prelude::*;
use rand::rngs::StdRng;

fn depth(e: &Expr) -> usize {
    match e {
        Expr::All(list) | Expr::Any(list) => 1 + list.iter().map(depth).max().unwrap_or(0),
        Expr::Not(e) => 1 + depth(e),
        Expr::Is(_) => 1,
    }
}

/// What the types promise, whatever was typed.
fn check(q: &Query, e: Option<&QueryError>) {
    let mut leaves = 0;
    count(&q.root, &mut leaves);
    assert!(leaves <= 200, "{leaves} conditions");
    assert!(depth(&q.root) <= 64, "{} levels", depth(&q.root));
    if let Some(e) = e {
        assert!(q.text.is_char_boundary(e.at), "{e:?}");
        assert!(e.message.len() < 100, "{e:?}");
    }
    // Lists of one, or inside another of the same kind, are found by this.
    show(q);
    q.remote();
}

#[test]
fn a_novel_or_ten_thousand_brackets_do_no_harm() {
    let word = "The quick brown fox jumps over the lazy dog. ";
    let cases = [
        word.repeat(20_000),
        "東京都".repeat(20_000),
        "x".repeat(1_000_000),
        "\u{301}".repeat(100_000),
        "(".repeat(10_000),
        ")".repeat(10_000),
        "{".repeat(10_000),
        format!("{}a{}", "(".repeat(3000), ")".repeat(3000)),
        "(a ".repeat(3000),
        "a OR ".repeat(2000),
        "OR ".repeat(3000),
        "-(".repeat(4000),
        "-".repeat(10_000),
        "-+".repeat(4000),
        "- ".repeat(4000),
        "from:".repeat(2000),
        "from:(".repeat(2000),
        "from: ".repeat(2000),
        "-from:{a -(".repeat(1000),
        "\"".repeat(10_001),
        "\"a".repeat(5001),
        "a:".repeat(5000),
        "|".repeat(10_000),
        format!("older_than:{}y", "9".repeat(5000)),
        format!("larger:0.{}G", "9".repeat(5000)),
        format!("after:{}", "1/".repeat(4000)),
        format!("rfc822msgid:{}", "(".repeat(8000)),
    ];
    for text in cases {
        for typing in [false, true] {
            let started = cpu_time();
            let (q, e) = parse(&text, typing);
            check(&q, e.as_ref());
            assert!((cpu_time() - started).as_secs() < 5, "{:.40}", text);
        }
    }
    let (q, e) = parse(&word.repeat(20_000), false);
    assert_eq!(
        e.unwrap().message,
        "The search is too long, only its beginning counts"
    );
    assert!(show(&q).starts_with("The & quick & brown"));
    // What is cut off is not what is being typed.
    assert!(!show(&parse(&"foo ".repeat(5000), true).0).contains('*'));
}

#[test]
fn two_hundred_addresses_fit() {
    let list: Vec<String> = (0..200)
        .map(|n| format!("someone.{n}@department.example.com"))
        .collect();
    let (q, e) = parse(&format!("from:({})", list.join(" OR ")), false);
    assert_eq!(e, None);
    assert!(matches!(q.expr(), Expr::Any(l) if l.len() == 200));
}

#[test]
fn nothing_that_can_be_typed_makes_it_fail() {
    const PIECES: &[&str] = &[
        "a",
        "foo",
        "é",
        "東",
        "ก็",
        "🎉",
        "\u{301}",
        " ",
        "  ",
        "\n",
        "\0",
        "\"",
        "“",
        "«",
        "(",
        ")",
        "{",
        "}",
        "|",
        "-",
        "+",
        ":",
        "：",
        "/",
        "\\",
        ".",
        ",",
        "@",
        "<",
        ">",
        "*",
        "'",
        "OR",
        "AND",
        "AROUND",
        "NOT",
        "from:",
        "to:",
        "subject:",
        "in:",
        "is:",
        "has:",
        "label:",
        "larger:",
        "after:",
        "older_than:",
        "filename:",
        "rfc822msgid:",
        "list:",
        "category:",
        "foo:",
        "unread",
        "inbox",
        "10M",
        "2026/12/01",
        "3d",
        "0",
        "9999999999",
        "me",
    ];
    let mut dice = StdRng::seed_from_u64(1);
    for _ in 0..30_000 {
        let n = dice.random_range(1..12);
        let text: String = (0..n).map(|_| *PIECES.choose(&mut dice).unwrap()).collect();
        for typing in [false, true] {
            let (q, e) = parse(&text, typing);
            check(&q, e.as_ref());
            // What a user cannot see makes no difference.
            let (again, _) = parse(&format!("{}\t", text.trim_end()), false);
            assert_eq!(parse(text.trim_end(), false).0.root, again.root, "{text:?}");
        }
    }
}

#[test]
fn a_query_that_is_written_down_is_read_as_the_same() {
    let mut dice = StdRng::seed_from_u64(2);
    for _ in 0..5000 {
        let root = something(&mut dice, 4);
        let text = written(&root, &mut dice);
        let (q, e) = parse(&text, false);
        assert_eq!((&q.root, e), (&root, None), "{text}");
        // Spaces, and brackets around the whole.
        let (q, e) = parse(&format!(" ( {}  )", text.replace(' ', "   ")), false);
        assert_eq!((&q.root, e), (&root, None), "{text}");
    }
}

/// An expression as the parser would make it.
pub(super) fn something(dice: &mut StdRng, deep: u32) -> Expr {
    let word = |dice: &mut StdRng| {
        (*["dinner", "Müller", "x", "42", "東京", "foo-bar"]
            .choose(dice)
            .unwrap())
        .to_owned()
    };
    let list = |dice: &mut StdRng, all: bool| {
        let n = dice.random_range(2..5);
        let mut out = Vec::new();
        while out.len() < n {
            match something(dice, deep - 1) {
                Expr::All(_) if all => {}
                Expr::Any(_) if !all => {}
                e => out.push(e),
            }
        }
        out
    };
    match dice.random_range(0..if deep == 0 { 20 } else { 32 }) {
        20..24 => Expr::All(list(dice, true)),
        24..28 => Expr::Any(list(dice, false)),
        28.. => match something(dice, deep - 1) {
            Expr::Not(e) => *e,
            e => Expr::Not(Box::new(e)),
        },
        n => Expr::Is(match n {
            0..6 => Term::Anywhere(Phrase {
                text: word(dice),
                prefix: false,
            }),
            6 => Term::Anywhere(Phrase {
                text: format!("{} {}", word(dice), word(dice)),
                prefix: false,
            }),
            7 => Term::Subject(Phrase {
                text: word(dice),
                prefix: false,
            }),
            8 => Term::From(word(dice)),
            9 => Term::To(word(dice)),
            10 => Term::Cc(word(dice)),
            11 => Term::Mailbox(word(dice)),
            12 => Term::Role(MailboxRole::Inbox),
            13 => Term::Unread(dice.random()),
            14 => Term::Starred,
            15 => Term::HasAttachment,
            16 => Term::Larger(dice.random_range(0..1 << 40)),
            17 => Term::Since(dice.random_range(100_000_000..5_000_000_000)),
            18 => Term::Category(*Category::ALL.choose(dice).unwrap()),
            _ => Term::Filename("report.pdf".into()),
        }),
    }
}

fn written(e: &Expr, dice: &mut StdRng) -> String {
    let inside = |e: &Expr, dice: &mut StdRng| {
        let text = written(e, dice);
        if matches!(e, Expr::All(_)) || matches!(e, Expr::Any(_)) && !text.starts_with('{') {
            format!("({text})")
        } else {
            text
        }
    };
    let quoted = |s: &str| {
        if s.contains(' ') {
            format!("\"{s}\"")
        } else {
            s.to_owned()
        }
    };
    match e {
        Expr::All(list) => list
            .iter()
            .map(|e| inside(e, dice))
            .collect::<Vec<_>>()
            .join(if dice.random() { " " } else { " AND " }),
        Expr::Any(list) => {
            let braces = dice.random_bool(0.5);
            let list: Vec<String> = list.iter().map(|e| inside(e, dice)).collect();
            if braces {
                format!("{{{}}}", list.join(" "))
            } else {
                list.join([" OR ", "|"].choose(dice).unwrap())
            }
        }
        Expr::Not(e) => format!("-{}", inside(e, dice)),
        Expr::Is(term) => match term {
            Term::Anywhere(p) => quoted(&p.text),
            Term::Subject(p) => format!("subject:{}", quoted(&p.text)),
            Term::From(s) => format!("FROM:{s}"),
            Term::To(s) => format!("to:{s}"),
            Term::Cc(s) => format!("Cc: {s}"),
            Term::Mailbox(s) => format!("label:{s}"),
            Term::Role(_) => "in:inbox".into(),
            Term::Unread(true) => "is:unread".into(),
            Term::Unread(false) => "is:read".into(),
            Term::Starred => "has:star".into(),
            Term::HasAttachment => "has:attachment".into(),
            Term::Larger(n) => format!("size:{n}"),
            Term::Since(t) => format!("after:{t}"),
            Term::Category(c) => format!("category:{}", format!("{c:?}").to_lowercase()),
            Term::Filename(s) => format!("filename:{s}"),
            _ => unreachable!(),
        },
    }
}
