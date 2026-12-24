//! Whatever is typed, pasted or received, there is an answer.

use super::*;
use crate::testing::block_on;
use pr_types::ErrorKind;
use rand::prelude::*;
use rand::rngs::StdRng;

/// Asks in every way there is.
async fn ask(home: &Home, ids: &[MessageId], query: &str) {
    for preview in [false, true] {
        let view = View::Search {
            query: query.into(),
            account_id: None,
        };
        let req = ListReq {
            view,
            offset: 0,
            limit: 10,
            preview,
        };
        home.store.search(req, ids.to_vec()).await.unwrap();
    }
    let (parsed, _) = Query::parse_at(query, false, NOW);
    let found = home.store.matching_search(&parsed, ids.to_vec()).await;
    let filtered = home.store.matching(&parsed, ids.to_vec()).await;
    match filtered {
        Ok(filtered) => assert_eq!(filtered, found.unwrap(), "{query}"),
        // It names something that does not exist.
        Err(e) => assert!(
            e.kind == ErrorKind::Invalid && found.is_ok(),
            "{query}: {e}"
        ),
    }
    home.store.suggest(query, 10).await.unwrap();
    home.store.remember_search(query).await.unwrap();
}

#[test]
fn no_query_is_too_strange_or_too_long() {
    block_on(async {
        let home = Home::new().await;
        let ids = home
            .add(vec![
                letter("dinner").text("東京 dinner"),
                letter("lunch").at(&["trash"]),
            ])
            .await;
        let words = |f: &dyn Fn(usize) -> String| (0..5000).map(f).collect::<Vec<_>>().join(" ");
        let long = [
            words(&|n| format!("word{n}")),
            words(&|n| format!("-word{n}")),
            words(&|n| format!("word{n} OR")),
            words(&|n| format!("from:somebody{n}@example.com")),
            words(&|n| format!("{{word{n} subject:word{n} -label:l{n}}}")),
            words(&|_| "me".into()),
            format!("\"{}\"", words(&|n| format!("word{n}"))),
            "(".repeat(10_000),
            "-(".repeat(10_000) + "a",
            "(a OR ".repeat(10_000),
            "東".repeat(10_000),
            "a\u{301}".repeat(10_000),
            "x".repeat(100_000),
        ];
        for query in &long {
            ask(&home, &ids, query).await;
        }
        for query in [
            "NEAR(a b, 5)",
            "a AND b",
            "a NOT b",
            "subject : a",
            "{subject text} : a",
            "a*",
            "^a",
            "\"a\" * + b",
            "search MATCH 'a'",
            "'; DROP TABLE message; --",
            "a\0b",
            "\u{e001}anna",
            "\u{e004}x",
            "%",
            "_",
            "\\",
            "larger:99999999999999999999",
            "after:99999999999999",
            "before:-1",
            "older_than:999999999y",
            "rfc822msgid:<>",
            "rfc822msgid:\"",
            "in:\"\"",
            "label:\u{301}",
            "from:@",
            "from:<>",
            "to:@@",
            "is:",
        ] {
            ask(&home, &ids, query).await;
        }
        assert_eq!(home.find("dinner").await, "dinner");
        assert_eq!(home.store.verify().await.unwrap(), [""; 0]);
    });
}

#[test]
fn random_characters_are_a_query_as_well() {
    let parts = [
        "a",
        "dinner",
        "東京",
        "é",
        " ",
        " ",
        "\"",
        "(",
        ")",
        "{",
        "}",
        "-",
        "+",
        "OR",
        "|",
        ":",
        "*",
        "^",
        "@",
        "<",
        ">",
        "from:",
        "to:",
        "in:",
        "label:",
        "is:",
        "subject:",
        "after:",
        "larger:",
        "filename:",
        "list:",
        "2026",
        "/",
        "me",
        "trash",
        "inbox",
        "anywhere",
        "unread",
        "work",
        "5M",
        "\u{202e}",
        "\u{e000}",
        "\n",
        "\0",
        "'",
        ";",
        ",",
        ".",
    ];
    block_on(async {
        let mut dice = StdRng::seed_from_u64(3);
        let home = Home::new().await;
        let ids = home
            .add(vec![
                letter("dinner").text("東京 dinner"),
                letter("lunch").at(&["trash"]),
            ])
            .await;
        for _ in 0..300 {
            let n = dice.random_range(1..15);
            let query: String = (0..n).map(|_| *parts.choose(&mut dice).unwrap()).collect();
            ask(&home, &ids, &query).await;
        }
    });
}

#[test]
fn a_message_can_contain_anything() {
    block_on(async {
        let home = Home::new().await;
        let many = |n: usize, s: &str| s.repeat(n);
        let person =
            |n: usize| Address::new(Some(&format!("Person {n}")), &format!("p{n}@example.com"));
        let ids = home
            .add(vec![
                letter(&many(50_000, "word "))
                    .text(&many(60_000, "text "))
                    .preview("one"),
                letter("two").text(&many(300_000, "x")),
                letter("three")
                    .html(&many(60_000, "<p><a"))
                    .with(|m| m.headers.to = (0..3000).map(person).collect()),
                letter("four \u{e001}anna@example.com \0 \" ' ").from("\"; \u{e002}", "@@<>"),
                letter("").text("").from("", ""),
                letter("six")
                    .text(&many(20_000, "東京都"))
                    .file(&many(2_000, "name ")),
            ])
            .await;
        assert_eq!(home.find("two").await, "two");
        assert!(home.find("text \"text text\"").await.contains("word"));
        assert_eq!(
            home.find("from:anna@example.com four").await,
            "",
            "nobody can pretend to be an address"
        );
        assert_eq!(home.find("京都東").await, "six");
        assert_eq!(home.find("to:p7@example.com").await, "three");
        assert_eq!(home.matching("", &ids).await.matching, ids);
        assert_eq!(home.store.verify().await.unwrap(), [""; 0]);
    });
}
