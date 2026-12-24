//! How long lists and actions take with 100 000 messages, and what a large action does to a list that is read
//! meanwhile. `testbed/bench` measures the same through the interface, with a real server. This needs none, and
//! counts processor time as well, which does not depend on what else the computer is doing.

use super::*;
use crate::actions::{apply, undo};
use crate::search::suggest;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use pr_types::Timestamp;
use pr_types::api::{Action, ActionReq, SuggestReq, Target, UndoReq};

const BEGIN: Timestamp = 1_700_000_000;

/// Conversations of five messages.
fn message(n: u32) -> bytes::Bytes {
    let (first, who) = (n - n % 5, n * 7919 % 3000);
    let (re, answers) = if n == first {
        ("", String::new())
    } else {
        (
            "Re: ",
            format!("In-Reply-To: <{first}@example.org>\r\nReferences: <{first}@example.org>\r\n"),
        )
    };
    let text = "We should talk about this before the end of the week. ".repeat(1 + n as usize % 20);
    format!(
        "From: Person {who} <p{who}@example.org>\r\nTo: Me <me@example.com>\r\nSubject: {re}Plan {first}\r\n\
         Message-ID: <{n}@example.org>\r\n{answers}Content-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n"
    )
    .into()
}

/// Of this process, where Linux counts it.
fn processor_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let numbers = stat
        .rsplit(')')
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let ticks: u64 = numbers
        .skip(11)
        .take(2)
        .filter_map(|n| n.parse::<u64>().ok())
        .sum();
    Duration::from_millis(ticks * 10)
}

struct Row {
    what: &'static str,
    /// Milliseconds.
    budget: Option<u32>,
    times: Vec<Duration>,
    processor: Duration,
}

#[derive(Default)]
struct Times(Vec<Row>);

impl Times {
    async fn of<T>(
        &mut self,
        what: &'static str,
        budget: Option<u32>,
        work: impl Future<Output = Result<T>>,
    ) -> T {
        let (start, before) = (Instant::now(), processor_time());
        let done = work.await.unwrap();
        let (took, processor) = (start.elapsed(), processor_time() - before);
        match self.0.iter_mut().find(|r| r.what == what) {
            Some(r) => {
                r.times.push(took);
                // Counted in steps of 10 ms, which even out.
                r.processor += processor;
            }
            None => self.0.push(Row {
                what,
                budget,
                times: vec![took],
                processor,
            }),
        }
        done
    }

    /// Returns what has taken longer than it may.
    fn print(self) -> Vec<&'static str> {
        let mut late = Vec::new();
        for Row {
            what,
            budget,
            mut times,
            processor,
        } in self.0
        {
            times.sort();
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            let at = |percent: usize| ms(times[(times.len() - 1) * percent / 100]);
            let processor = ms(processor) / times.len() as f64;
            let budget = budget.map_or(String::new(), |most| {
                if at(50).min(processor) > f64::from(most) {
                    late.push(what);
                }
                format!(", budget {most} ms")
            });
            println!(
                "  {what}: half of them {:.2} ms, 95 % {:.2} ms, longest {:.2} ms, processor {processor:.2} ms, {} times{budget}",
                at(50),
                at(95),
                at(100),
                times.len()
            );
        }
        late
    }
}

/// ```sh
/// CARGO_PROFILE_DEV_OPT_LEVEL=2 cargo test -p pr-engine --lib timing -- --ignored --nocapture
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "takes minutes, and means nothing without an optimised build"]
async fn a_hundred_thousand_messages_make_nothing_slow() {
    let messages = std::env::var("MESSAGES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(100_000);
    for style in [Style::Folders, Style::Labels] {
        println!("{style:?}, {messages} messages");
        let mut times = Times::default();
        let server = FakeServer::new(style).with(|o| o.page = 1000);
        for n in 0..messages {
            // Half of the conversations are in the inbox.
            let place =
                ["INBOX", "Archive", "INBOX", "Work", "INBOX", "Archive"][n as usize / 5 % 6];
            server.deliver_at(place, message(n), BEGIN + i64::from(n) * 600);
        }
        let b = Bench::idle(server).await;
        let s = &b.session;
        let ask = |view: &View, offset| ListReq {
            view: view.clone(),
            offset,
            limit: 100,
            preview: false,
        };
        let inbox = View::Role {
            role: MailboxRole::Inbox,
            account_id: None,
            category: None,
        };
        let start = Instant::now();
        s.begin().await.unwrap();
        loop {
            let page = times
                .of(
                    "a list while mail is being fetched",
                    None,
                    list(s, ask(&inbox, 0)),
                )
                .await;
            if !page.items.is_empty() && page.coverage == Coverage::Complete {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(1200),
                "{:?}",
                b.account().status()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        println!("  everything is here after {:.1?}", start.elapsed());

        let work = crate::lists::tests::mailbox(&b, "Work").await;
        let views = [
            inbox.clone(),
            View::All { account_id: None },
            View::All {
                account_id: Some(b.id),
            },
            View::Role {
                role: MailboxRole::Archive,
                account_id: Some(b.id),
                category: None,
            },
            View::Mailbox { mailbox_id: work },
            View::Starred { account_id: None },
        ];
        for view in &views {
            for offset in [0, 100, 1000, 9000] {
                for _ in 0..5 {
                    times
                        .of(
                            "a list of 100 conversations",
                            Some(5),
                            list(s, ask(view, offset)),
                        )
                        .await;
                }
            }
        }
        for query in [
            "plan",
            "from:person subject:plan",
            "is:unread -is:starred person",
        ] {
            let view = View::Search {
                query: query.into(),
                account_id: None,
            };
            // Without the server, which looks through its messages in this process.
            let req = || ListReq {
                preview: true,
                ..ask(&view, 0)
            };
            for _ in 0..10 {
                times
                    .of(
                        "a search for a word that is everywhere",
                        Some(50),
                        list(s, req()),
                    )
                    .await;
            }
        }
        for text in ["p", "plan 1", "person 1", "from:pers", "is:"] {
            for _ in 0..10 {
                let req = SuggestReq {
                    text: text.into(),
                    limit: 9,
                };
                times.of("suggestions", Some(10), suggest(s, req)).await;
            }
        }
        let rows = list(s, ask(&inbox, 0)).await.unwrap().items;
        for row in rows.iter().take(40) {
            let target = || Target::Threads {
                ids: vec![row.id],
                view: Some(inbox.clone()),
            };
            let mut act = async |action| {
                let req = ActionReq {
                    target: target(),
                    action,
                };
                let done = times
                    .of("an action on a conversation", Some(10), apply(s, req))
                    .await;
                times
                    .of("the list after it", Some(5), list(s, ask(&inbox, 0)))
                    .await;
                done.undo
            };
            act(Action::Star).await;
            act(Action::Move { mailbox_id: work }).await;
            if let Some(action_id) = act(Action::Archive).await {
                times
                    .of("undoing it", Some(10), undo(s, UndoReq { action_id }))
                    .await;
            }
        }
        let view = View::Mailbox { mailbox_id: work };
        let page = list(s, ask(&view, 0)).await.unwrap();
        let req = ActionReq {
            target: Target::Everything {
                view,
                up_to: page.up_to,
            },
            action: Action::Star,
        };
        let all = tokio::spawn({
            let s = s.clone();
            async move {
                let start = Instant::now();
                apply(&s, req).await.unwrap();
                start.elapsed()
            }
        });
        while !all.is_finished() {
            times
                .of(
                    "a list during an action on everything",
                    None,
                    list(s, ask(&inbox, 0)),
                )
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        println!(
            "  an action on {} conversations takes {:.1?}",
            page.total,
            all.await.unwrap()
        );
        assert_eq!(times.print(), [""; 0], "{style:?}: these take too long");
    }
}
