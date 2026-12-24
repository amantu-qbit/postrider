//! Every question has to be answered from an index, however much mail there is.

use super::*;
use crate::testing::recorded;
use std::collections::HashSet;

/// Tables that grow with the amount of mail, or of its history.
const LARGE: [&str; 17] = [
    "message",
    "message_mailbox",
    "message_detail",
    "body",
    "thread",
    "thread_mailbox",
    "thread_ref",
    "thread_alias",
    "op",
    "action",
    "action_message",
    "action_thread",
    "contact",
    "contact_word",
    "file",
    "file_ref",
    "note",
];

/// Statements that read a whole table on purpose, by a part of their text.
const ON_PURPOSE: &[(&str, &str)] = &[
    ("/* test */", "asked by a test, not by the store"),
    (
        "SELECT name FROM file",
        "once per start, to find files that belong to nobody",
    ),
    (
        "UPDATE op SET parked = 0, failures = 0 WHERE parked = 1",
        "once per start",
    ),
    ("SELECT count(*) FROM", "the diagnostics page"),
    ("ifnull(sum(size), 0) FROM file", "the diagnostics page"),
    (
        "FROM contact c WHERE (c.saved = 1 OR c.written > 0)",
        "the page with all contacts",
    ),
    (
        "FROM contact WHERE blocked <> 0 OR allow_images <> 0",
        "the settings, which list them",
    ),
    (
        "SELECT message_id FROM message_mailbox WHERE mailbox_id = ?1",
        "a label was renamed, and a sync has made a second one of it before the server answered",
    ),
    (
        "FROM action_message WHERE EXISTS",
        "a mailbox is deleted; the table covers a week",
    ),
    (
        "SELECT id FROM action WHERE at < ?1",
        "in the background; one look at a week of clicks and at the queue",
    ),
    (
        "INDEXED BY message_inner WHERE inner_subject IS NOT NULL",
        "a key was deleted; the index has no others",
    ),
    (
        "INDEXED BY thread_muted",
        "a search for muted conversations; the index has no others",
    ),
    (
        "INDEXED BY thread_category WHERE category <> 0",
        "a search in the first tab; the index has only what is in another one",
    ),
    (
        "UPDATE message SET loose = 1, uid = NULL, waiting = ?2",
        "an account is read again from the start",
    ),
    (
        "UPDATE message SET remote_id = NULL, global_id = NULL",
        "an account is read again from the start",
    ),
];

/// What a name in a plan stands for: `m` in `FROM message m`.
fn is_large(sql: &str, name: &str) -> bool {
    const KEYWORDS: [&str; 14] = [
        "as", "where", "set", "on", "join", "left", "order", "indexed", "values", "union", "limit",
        "group", "select", "natural",
    ];
    let words: Vec<String> = sql
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut tables = HashSet::new();
    for (i, w) in words
        .iter()
        .enumerate()
        .filter(|(_, w)| LARGE.contains(&w.as_str()))
    {
        let mut next = words[i + 1..].iter().filter(|w| *w != "as");
        let alias = next.next().filter(|n| !KEYWORDS.contains(&n.as_str()));
        tables.insert(alias.unwrap_or(w).clone());
        tables.insert(w.clone());
    }
    tables.contains(&name.to_lowercase())
}

fn plan(c: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
        .raw_query_plan()
}

trait RawPlan {
    fn raw_query_plan(self) -> rusqlite::Result<Vec<String>>;
}
impl RawPlan for rusqlite::Statement<'_> {
    /// Without values for the parameters, which do not matter for the plan.
    fn raw_query_plan(mut self) -> rusqlite::Result<Vec<String>> {
        let mut rows = self.raw_query();
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(r.get(3)?);
        }
        Ok(out)
    }
}

#[test]
fn no_statement_reads_a_large_table_from_end_to_end() {
    // All other tests, run by a copy of this program that writes down what it asks for.
    let statements: Vec<String> = recorded()
        .into_iter()
        .filter(|s| {
            let first = s.split_whitespace().next().unwrap_or("").to_uppercase();
            ["SELECT", "INSERT", "UPDATE", "DELETE", "REPLACE", "WITH"].contains(&first.as_str())
        })
        .collect();
    assert!(
        statements.len() > 200,
        "only {} statements",
        statements.len()
    );
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.put(
            &(1..=50)
                .map(|n| letter(n).reply_to(n / 2))
                .collect::<Vec<_>>(),
            &["Inbox"],
        )
        .await;
        let wrong = desk
            .store
            .write(Lane::Normal, Commit::Grouped, move |w| {
                let mut wrong = Vec::new();
                for sql in &statements {
                    // Line breaks and indentation are no difference.
                    let text = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                    if ON_PURPOSE.iter().any(|(part, _)| text.contains(part)) {
                        continue;
                    }
                    // Tables that a test has made for itself are not here.
                    let Ok(plan) = plan(w.conn, sql) else {
                        continue;
                    };
                    for step in &plan {
                        let Some(rest) = step.strip_prefix("SCAN ") else {
                            continue;
                        };
                        let name = rest.split_whitespace().next().unwrap_or("");
                        if is_large(sql, name) {
                            wrong.push(format!("{step}\n    {text}\n    {plan:?}"));
                        }
                    }
                }
                Ok(wrong)
            })
            .await
            .unwrap();
        assert!(
            wrong.is_empty(),
            "{} in all\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    });
}

#[test]
fn a_page_of_a_list_is_read_in_order_from_its_index() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.put(&(1..=50).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await;
        let plans = desk
            .store
            .write(Lane::Normal, Commit::Grouped, |w| {
                let mut out = Vec::new();
                for (what, sql) in crate::lists::READ_IN_ORDER {
                    out.push((*what, plan(w.conn, sql)?));
                }
                Ok(out)
            })
            .await
            .unwrap();
        assert!(!plans.is_empty());
        for (what, plan) in plans {
            let first = plan.first().map_or("", String::as_str);
            let found = first.contains("INDEX") || first.contains("PRIMARY KEY");
            assert!(first.starts_with("SEARCH") && found, "{what}: {plan:?}");
            assert!(
                plan.iter().all(|s| !s.contains("TEMP B-TREE")),
                "{what} has to be sorted: {plan:?}"
            );
        }
    });
}
