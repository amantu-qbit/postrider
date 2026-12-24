//! Suggestions while typing.
//!
//! The store knows what the user has: queries, people, labels and conversations. What the search language
//! has to offer for the word at the end of the text is added here. The interface puts such a completion in
//! place of that word, and lets the user go on.

use crate::session::Session;
use pr_types::api::{Contact, Mailbox, SuggestReq, Suggestion};
use pr_types::{Address, MailboxId, Result};
use std::collections::HashSet;
use std::iter::successors;
use std::sync::Arc;

/// More than fits on a screen.
const MOST: u32 = 50;
/// What people type into a search box is shorter.
const LONGEST_WORD: usize = 200;
/// Operators that are offered to somebody who may as well be typing an ordinary word.
const BY_CHANCE: usize = 3;
/// People and mailboxes for a word that may as well be an ordinary one.
const NAMES: usize = 5;
/// Mailboxes in mailboxes.
const DEEPEST: usize = 50;

/// Each of these ends a name in a query, so a name is written without them. The store finds it like that.
const QUOTES: [char; 8] = ['"', '“', '”', '„', '‟', '«', '»', '＂'];

/// Operators with few values.
const VALUES: &[(&str, &str)] = &[
    ("is:unread", "Not read yet"),
    ("is:starred", "With a star"),
    ("is:important", "Marked as important"),
    ("is:read", "Already read"),
    ("is:snoozed", "Snoozed until later"),
    ("is:muted", "Muted conversations"),
    ("has:attachment", "With attachments"),
    ("in:inbox", "In the inbox"),
    ("in:sent", "Sent by you"),
    ("in:drafts", "Not sent yet"),
    ("in:archive", "In the archive"),
    ("in:spam", "In spam"),
    ("in:trash", "In the trash"),
    ("in:anywhere", "Including spam and trash"),
    ("category:primary", "In the first tab of the inbox"),
    ("category:social", "Social networks"),
    ("category:promotions", "Offers and newsletters"),
    ("category:updates", "Confirmations, bills and notices"),
    ("category:forums", "Mailing lists"),
];

/// The others, with what belongs behind the colon.
const OPERATORS: &[(&str, &str)] = &[
    ("from:", "Name or address of the sender"),
    ("to:", "Name or address of a recipient"),
    ("subject:", "Words in the subject"),
    ("label:", "Name of a label or folder"),
    ("filename:", "Name or kind of an attachment"),
    ("after:", "Received since a day, such as 2026/12/01"),
    ("before:", "Received before a day, such as 2026/12/01"),
    ("newer_than:", "Not older than that, such as 7d, 3m or 1y"),
    ("older_than:", "Older than that, such as 7d, 3m or 1y"),
    ("larger:", "At least this size, such as 5M"),
    ("smaller:", "Less than this size, such as 100K"),
    ("cc:", "Name or address in Cc"),
    ("bcc:", "Name or address in Bcc"),
    ("list:", "Name of a mailing list"),
];

const SPANS: &[(&str, &str)] = &[("d", "day"), ("w", "week"), ("m", "month"), ("y", "year")];

/// `search.suggest`
pub(crate) async fn suggest(s: &Arc<Session>, req: SuggestReq) -> Result<Vec<Suggestion>> {
    let limit = req.limit.min(MOST);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let known = s.store.suggest(&req.text, limit).await?;
    let word = Word::at_the_end(&req.text);
    let mut meant = word.values();
    if let Some((name, value)) = word.parts() {
        meant.extend(names(s, word.lead, name, value, limit as usize).await?);
    }
    let mut also = Vec::new();
    // It need not have to do with what is in front of it: "invoice anna", "is:unread anna".
    if word.parts().is_none()
        && word.core.chars().nth(1).is_some()
        && !word.before.trim().is_empty()
    {
        for operator in ["from", "label"] {
            also.extend(names(s, word.lead, operator, word.core, NAMES).await?);
        }
    }
    Ok(merge(&word, known, meant, also, limit as usize))
}

/// What the user is typing at the moment.
struct Word<'a> {
    /// The text in front of it.
    before: &'a str,
    /// Signs and brackets that belong to the search language.
    lead: &'a str,
    /// The rest.
    core: &'a str,
}

impl<'a> Word<'a> {
    fn at_the_end(text: &'a str) -> Self {
        let is_quoted = text.matches('"').count() % 2 == 1;
        // What stands in quotation marks behind an operator belongs to it: `from:"anna sch`.
        let value = text
            .rsplit_once('"')
            .filter(|(before, _)| is_quoted && before.ends_with(':'));
        let head = value.map_or(text, |(before, _)| before);
        let start = head
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8());
        let (before, word) = text.split_at(start);
        let core = word.trim_start_matches(['-', '(', '{']);
        // Everywhere else, everything in them is a word like any other.
        let core = if is_quoted && value.is_none() || word.len() > LONGEST_WORD {
            ""
        } else {
            core
        };
        Self {
            before,
            lead: word.get(..word.len() - core.len()).unwrap_or(word),
            core,
        }
    }

    /// Operator and value.
    fn parts(&self) -> Option<(&'a str, &'a str)> {
        self.core.split_once(':')
    }

    fn suggestion(&self, text: &str, description: &str) -> Suggestion {
        Suggestion::Operator {
            text: format!("{}{text}", self.lead),
            description: description.to_owned(),
        }
    }

    /// For somebody who has typed the colon: everything that can follow, as far as it is a short list.
    fn values(&self) -> Vec<Suggestion> {
        let Some((name, value)) = self.parts() else {
            return Vec::new();
        };
        let mut out: Vec<_> = VALUES
            .iter()
            .filter(|(text, _)| begins(text, self.core) && text.len() > self.core.len())
            .map(|(text, description)| self.suggestion(text, description))
            .collect();
        let name = name.to_ascii_lowercase();
        let number = value.parse::<u16>().ok().filter(|n| *n > 0);
        match (name.as_str(), number) {
            ("newer_than" | "older_than", Some(n)) => {
                out.extend(SPANS.iter().map(|(unit, long)| {
                    let kind = if name == "newer_than" {
                        "Not older than"
                    } else {
                        "Older than"
                    };
                    let many = if n == 1 { "" } else { "s" };
                    self.suggestion(
                        &format!("{name}:{n}{unit}"),
                        &format!("{kind} {n} {long}{many}"),
                    )
                }))
            }
            ("larger" | "smaller", Some(n)) => {
                let kind = if name == "larger" {
                    "At least"
                } else {
                    "Less than"
                };
                let units = [("M", "MB"), ("K", "KB")];
                out.extend(units.map(|(u, long)| {
                    self.suggestion(&format!("{name}:{n}{u}"), &format!("{kind} {n} {long}"))
                }));
            }
            _ => {}
        }
        out
    }

    /// For somebody who may be typing the name of an operator, or a word that is also a value of one.
    fn by_chance(&self) -> Vec<Suggestion> {
        if self.core.len() < 2 || self.core.contains(':') {
            return Vec::new();
        }
        let all = || VALUES.iter().chain(OPERATORS);
        let by_name = all().filter(|(text, _)| begins(text, self.core));
        let by_value = all().filter(|(text, _)| {
            let value = text.split_once(':').map_or("", |(_, value)| value);
            self.core.len() > 2 && begins(value, self.core)
        });
        by_name
            .chain(by_value)
            .take(BY_CHANCE)
            .map(|(t, d)| self.suggestion(t, d))
            .collect()
    }
}

fn begins(text: &str, with: &str) -> bool {
    text.get(..with.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(with))
}

/// People and mailboxes behind an operator that expects them. Before anything else is typed, those that are most
/// likely.
async fn names(
    s: &Session,
    lead: &str,
    operator: &str,
    value: &str,
    most: usize,
) -> Result<Vec<Suggestion>> {
    let operator = operator.to_ascii_lowercase();
    let value = value.trim_start_matches('"');
    let limit = u32::try_from(most).unwrap_or(MOST);
    Ok(match operator.as_str() {
        "from" | "to" | "cc" | "bcc" => {
            let people = if operator == "from" {
                s.store.suggest_senders(value, limit).await?
            } else {
                let people = s.store.suggest_people(value, limit).await?;
                let address = |c: Contact| Address {
                    name: Some(c.name).filter(|n| !n.is_empty()),
                    email: c.email,
                };
                people.into_iter().map(address).collect()
            };
            people
                .into_iter()
                .map(|address| match operator.as_str() {
                    // The interface makes `from:` out of a person.
                    "from" if lead.is_empty() => Suggestion::Contact { address },
                    _ => Suggestion::Operator {
                        text: format!("{lead}{operator}:{}", address.email),
                        description: address.name.unwrap_or_default(),
                    },
                })
                .collect()
        }
        "in" | "label" => {
            let plain = |s: &str| s.replace(['-', '_', '/'], " ").to_lowercase();
            let value = plain(value);
            let all = s.store.mailboxes().await?;
            let mut fitting: Vec<(bool, MailboxId, String)> = all
                .iter()
                .filter(|m| m.selectable && !m.hidden && m.role.is_none())
                .map(|m| {
                    (
                        plain(&m.name).starts_with(&value),
                        m.id,
                        whole_name(&all, m),
                    )
                })
                .filter(|(fits, _, name)| *fits || plain(name).starts_with(&value))
                .collect();
            fitting.sort_by_key(|(fits, ..)| !fits);
            fitting.truncate(most);
            fitting
                .into_iter()
                .map(|(_, mailbox_id, name)| match lead {
                    // Which becomes `label:` in the interface.
                    "" => Suggestion::Label { mailbox_id, name },
                    _ => Suggestion::Operator {
                        text: format!("{lead}{operator}:\"{}\"", name.replace(QUOTES, "")),
                        description: "Label or folder".into(),
                    },
                })
                .collect()
        }
        _ => Vec::new(),
    })
}

/// With the mailboxes it is in, the way the search language understands it: there can be another one of the same
/// name somewhere else.
fn whole_name(all: &[Mailbox], m: &Mailbox) -> String {
    let above = successors(Some(m), |m| all.iter().find(|p| Some(p.id) == m.parent_id));
    let mut names: Vec<&str> = above.take(DEEPEST).map(|m| m.name.as_str()).collect();
    names.reverse();
    names.join("/")
}

/// `known`: from the store, best first. `meant`: what fits an operator that has been typed already, and so
/// comes before everything except for whole queries. `also`: people and mailboxes with the last word alone. They
/// are offered in front of conversations, and so are other operators.
fn merge(
    word: &Word<'_>,
    known: Vec<Suggestion>,
    meant: Vec<Suggestion>,
    also: Vec<Suggestion>,
    limit: usize,
) -> Vec<Suggestion> {
    let by_chance = if meant.is_empty() {
        word.by_chance()
    } else {
        Vec::new()
    };
    let is_recent = |s: &Suggestion| matches!(s, Suggestion::Recent { .. });
    let (recent, known): (Vec<_>, Vec<_>) = known.into_iter().partition(is_recent);
    let (threads, known): (Vec<_>, Vec<_>) = known
        .into_iter()
        .partition(|s| matches!(s, Suggestion::Thread { .. }));
    let room = limit.saturating_sub(by_chance.len());
    let first = recent.into_iter().chain(meant).chain(known).chain(also);

    let mut seen = HashSet::new();
    let mut out: Vec<_> = first
        .filter(|s| seen.insert(key(word, s)))
        .take(room)
        .collect();
    out.extend(
        by_chance
            .into_iter()
            .chain(threads)
            .filter(|s| seen.insert(key(word, s))),
    );
    out.truncate(limit);
    out
}

/// Suggestions with the same one lead to the same place.
fn key(word: &Word<'_>, s: &Suggestion) -> String {
    match s {
        Suggestion::Recent { query } => format!("query {}", query.trim().to_lowercase()),
        Suggestion::Operator { text, .. } => format!("query {}{}", word.before, text)
            .trim()
            .to_lowercase(),
        Suggestion::Contact { address } => format!("person {}", address.email.to_lowercase()),
        Suggestion::Label { mailbox_id, .. } => format!("mailbox {}", mailbox_id.0),
        Suggestion::Thread { thread_id, .. } => format!("conversation {}", thread_id.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lists::tests::{BOTH, mailbox};
    use crate::testing::Bench;
    use crate::testing::server::FakeServer;
    use pr_store::{Expr, Query, Term};
    use pr_types::ThreadId;

    fn texts(all: &[Suggestion]) -> Vec<String> {
        let text = |s: &Suggestion| match s {
            Suggestion::Recent { query } => format!("? {query}"),
            Suggestion::Contact { address } => format!("@ {}", address.email),
            Suggestion::Thread { subject, .. } => format!("# {subject}"),
            Suggestion::Label { name, .. } => format!("/ {name}"),
            Suggestion::Operator { text, .. } => text.clone(),
        };
        all.iter().map(text).collect()
    }
    fn offered(text: &str, known: Vec<Suggestion>, limit: usize) -> Vec<String> {
        let word = Word::at_the_end(text);
        let meant = word.values();
        texts(&merge(&word, known, meant, Vec::new(), limit))
    }

    #[test]
    fn operators_are_completed_with_their_values() {
        let all = |text| offered(text, Vec::new(), 9);
        assert_eq!(
            all("is:"),
            [
                "is:unread",
                "is:starred",
                "is:important",
                "is:read",
                "is:snoozed",
                "is:muted"
            ]
        );
        assert_eq!(all("invoice is:un"), ["is:unread"]);
        assert_eq!(all("HAS:A"), ["has:attachment"]);
        assert_eq!(
            all("a -(is:st"),
            ["-(is:starred"],
            "what is in front of it stays"
        );
        assert_eq!(
            all("older_than:3"),
            [
                "older_than:3d",
                "older_than:3w",
                "older_than:3m",
                "older_than:3y"
            ]
        );
        assert_eq!(all("larger:5"), ["larger:5M", "larger:5K"]);
        assert_eq!(all("ha"), ["has:attachment"]);
        assert_eq!(all("attach"), ["has:attachment"]);
        assert_eq!(all("inv"), [""; 0]);
        // Not more than a few for what is probably an ordinary word.
        assert_eq!(all("in").len(), 3);
        // Nothing for what is complete, quoted, not typed yet, or no word at all.
        for text in [
            "",
            "is:unread",
            "is:unread ",
            "\"what is:",
            "x -",
            "is:\u{0}",
            "is:é",
            ":",
            "older_than:0",
            "larger:x",
        ] {
            assert_eq!(all(text), [""; 0], "{text:?}");
        }
        assert_eq!(all(&"in:".repeat(10_000)), [""; 0]);
    }

    #[test]
    fn everything_that_is_offered_means_something() {
        let numbers = ["older_than:7", "newer_than:12", "larger:5", "smaller:100"];
        let mut all: Vec<String> = VALUES.iter().map(|(t, _)| (*t).to_owned()).collect();
        all.extend(numbers.iter().flat_map(|t| offered(t, Vec::new(), 9)));
        all.extend(OPERATORS.iter().map(|(t, _)| match *t {
            "after:" | "before:" => format!("{t}2026/12/01"),
            "newer_than:" | "older_than:" => format!("{t}7d"),
            "larger:" | "smaller:" => format!("{t}5M"),
            t => format!("{t}anna"),
        }));
        for text in all {
            let (query, error) = Query::parse(&text, false);
            assert_eq!(error, None, "{text}");
            assert!(
                matches!(query.expr(), Expr::Is(term) if !matches!(term, Term::Anywhere(_))),
                "{text}: {query:?}"
            );
        }
    }

    #[test]
    fn nothing_appears_twice_and_the_best_comes_first() {
        let person = |name: &str, email: &str| Suggestion::Contact {
            address: Address {
                name: Some(name.into()),
                email: email.into(),
            },
        };
        let thread = |id| Suggestion::Thread {
            thread_id: ThreadId(id),
            subject: format!("{id}"),
            from: "x".into(),
            date: 0,
        };
        let recent = |query: &str| Suggestion::Recent {
            query: query.into(),
        };
        let operator = |text: &str| Suggestion::Operator {
            text: text.into(),
            description: "from the store".into(),
        };
        let known = vec![
            recent("report is:unread"),
            operator("is:unread"),
            person("Anna", "anna@example.com"),
            person("A.", "Anna@Example.com"),
            Suggestion::Label {
                mailbox_id: MailboxId(1),
                name: "Isle".into(),
            },
            thread(1),
            thread(1),
            thread(2),
        ];
        assert_eq!(
            offered("report is:", known.clone(), 20),
            [
                "? report is:unread",
                "is:starred",
                "is:important",
                "is:read",
                "is:snoozed",
                "is:muted",
                "@ anna@example.com",
                "/ Isle",
                "# 1",
                "# 2"
            ]
        );
        // Whoever types a word gets to see that there is an operator, but not instead of people.
        let many: Vec<_> = (0..20)
            .map(|i| person("H", &format!("{i}@example.com")))
            .chain([thread(1)])
            .collect();
        let all = offered("ha", many, 9);
        assert_eq!(all.len(), 9);
        assert_eq!(&all[7..], ["@ 7@example.com", "has:attachment"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn people_and_mailboxes_are_offered_where_an_operator_expects_them() {
        for style in BOTH {
            let b = Bench::new(FakeServer::new(style)).await;
            let work = mailbox(&b, "Work").await;
            let anna = Address {
                name: Some("Anna Example".into()),
                email: "anna@example.com".into(),
            };
            b.session
                .store
                .import_contacts(vec![anna.clone()])
                .await
                .unwrap();
            b.server.deliver(
                "INBOX",
                "From: Bob <bob@example.com>\r\nSubject: Hello\r\nMessage-ID: <1@b>\r\n\r\nx",
            );
            b.until("the letter is here", async || {
                b.row("Hello").await.is_some()
            })
            .await;
            let ask = async |text: &str| {
                suggest(
                    &b.session,
                    SuggestReq {
                        text: text.into(),
                        limit: 9,
                    },
                )
                .await
                .unwrap()
            };
            assert_eq!(
                ask("from:ann").await,
                [Suggestion::Contact { address: anna }]
            );
            let to = |text: &str| Suggestion::Operator {
                text: text.into(),
                description: "Anna Example".into(),
            };
            assert_eq!(ask("x to:Ann").await, [to("to:anna@example.com")]);
            assert_eq!(ask("-from:ann").await, [to("-from:anna@example.com")]);
            let label = Suggestion::Label {
                mailbox_id: work,
                name: "Work".into(),
            };
            assert_eq!(
                ask("label:wo").await,
                std::slice::from_ref(&label),
                "{style:?}"
            );
            assert_eq!(ask("in:WO").await, [label]);
            assert_eq!(texts(&ask("-label:wo").await), ["-label:\"Work\""]);
            assert_eq!(texts(&ask("in:s").await), ["in:sent", "in:spam"]);
            // Before anything is typed, those that are most likely.
            assert_eq!(
                texts(&ask("from:").await),
                ["@ anna@example.com", "@ bob@example.com"],
                "{style:?}"
            );
            assert_eq!(texts(&ask("from:b").await), ["@ bob@example.com"]);
            assert_eq!(texts(&ask("to:").await), ["to:anna@example.com"]);
            assert_eq!(texts(&ask("label:").await), ["/ Work"]);
            let all = texts(&ask("in:").await);
            assert_eq!(
                (all[0].as_str(), all.last().map(String::as_str)),
                ("in:inbox", Some("/ Work")),
                "{all:?}"
            );
            assert_eq!(ask("subject:").await, []);
            // What was typed before may have nothing to do with it.
            assert_eq!(texts(&ask("invoice ann").await), ["@ anna@example.com"]);
            assert_eq!(texts(&ask("is:unread wo").await), ["/ Work"]);
            assert_eq!(
                texts(&ask("invoice -ann").await),
                ["-from:anna@example.com"]
            );
            assert_eq!(
                texts(&ask("example ann").await),
                ["@ anna@example.com"],
                "not twice"
            );
            assert_eq!(texts(&ask("\"invoice wo").await), [""; 0]);
            // Two of the same name can be told apart.
            for name in ["Clients", "Work/Clients", "Work/Clients/Old"] {
                b.server.create(name);
            }
            b.account().mailboxes_changed();
            b.until("the mailboxes are here", async || {
                b.session.store.mailboxes().await.unwrap().len() == 10
            })
            .await;
            assert_eq!(
                texts(&ask("label:cli").await),
                ["/ Clients", "/ Work/Clients"],
                "{style:?}"
            );
            assert_eq!(
                texts(&ask("label:work/cl").await),
                ["/ Work/Clients", "/ Work/Clients/Old"]
            );
            assert_eq!(texts(&ask("-in:old").await), ["-in:\"Work/Clients/Old\""]);
            // Whatever it is called, the query that is offered finds it.
            b.server.create("Best „of“ \"2024\"");
            b.account().mailboxes_changed();
            b.until("it is here", async || {
                texts(&ask("-in:best").await) == ["-in:\"Best of 2024\""]
            })
            .await;
            let nothing = SuggestReq {
                text: "is:".into(),
                limit: 0,
            };
            assert_eq!(suggest(&b.session, nothing).await.unwrap(), []);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_was_searched_for_is_offered_again() {
        let b = Bench::new(FakeServer::new(BOTH[0])).await;
        b.session
            .store
            .remember_search("invoice is:unread")
            .await
            .unwrap();
        for text in ["", "inv"] {
            let all = suggest(
                &b.session,
                SuggestReq {
                    text: text.into(),
                    limit: 9,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                all.first(),
                Some(&Suggestion::Recent {
                    query: "invoice is:unread".into()
                }),
                "{text:?}"
            );
        }
    }
}
