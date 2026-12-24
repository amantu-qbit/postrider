//! Opening a conversation, before anything in it has been read.

use super::*;
use crate::reading::{attachment_save, forget};
use crate::testing::server::{Call, Fault};
use pr_types::api::{Action, SaveAttachmentsReq};
use pr_types::{ErrorKind, Flags, ThreadId};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// The nth message of a conversation, with as much in its headers as a real one has.
fn nth(n: usize, entity: &str) -> Bytes {
    let who = [
        "Ann Example <ann@example.org>",
        "Tom Tester <tom@corp.example>",
        "Karin Lindström <karin@praxis.example>",
        "me@example.com",
    ];
    let head = format!(
        "From: {}\nTo: me@example.com, team@lists.example.org\nCc: Bob <bob@example.net>\nSubject: Re: Long\n\
         Message-ID: <{n}@long.example>\nIn-Reply-To: <{}@long.example>\nReferences: <0@long.example>\n\
         {}\nReceived: from a.example by mx.example.com; Wed, 23 Dec 2026 09:00:00 +0000\n\
         DKIM-Signature: v=1; a=rsa-sha256; d=example.org; s=x; h=from:to:subject; bh=aGFzaA==; b=c2lnbmF0dXJl",
        who[n % who.len()],
        n.saturating_sub(1),
        verdict(
            "spf=pass smtp.mailfrom=example.org; dkim=pass header.d=example.org; dmarc=pass header.from=example.org"
        ),
    );
    mail(&head, entity)
}

/// How long this process has had a processor, as far as the system tells. Next to other programs that says
/// more than a clock.
fn busy() -> Duration {
    let threads = std::fs::read_dir("/proc/self/task").into_iter().flatten();
    let one = |thread: std::fs::DirEntry| -> Option<u64> {
        let all = std::fs::read_to_string(thread.path().join("schedstat")).ok()?;
        all.split(' ').next()?.parse().ok()
    };
    Duration::from_nanos(threads.flatten().filter_map(one).sum())
}

/// The budget is 10 ms for what a user has installed. Without optimisation, and next to other tests, it takes
/// longer; one query for each message would take much longer still.
#[test]
fn a_conversation_of_two_hundred_messages_is_there_at_once() {
    run(async {
        for (style, strangers) in [
            (Style::Folders, false),
            (Style::Labels, false),
            (Style::Folders, true),
        ] {
            let all = (0..200).map(|n| {
                let words = text(&format!(
                    "Message {n}. {}",
                    "All of this was said before. ".repeat(40)
                ));
                let plan = file("plan.pdf", "application/pdf", &[b'x'; 300]);
                let raw = nth(
                    n,
                    &if n % 5 == 0 {
                        multipart("mixed", &[words, plan])
                    } else {
                        words
                    },
                );
                if !strangers {
                    return raw;
                }
                // Everybody writes from another place, as in a discussion of many people.
                let (_, rest) = std::str::from_utf8(&raw)
                    .unwrap()
                    .split_once("\r\n")
                    .unwrap();
                format!("From: Somebody {n} <x@participant{n}.example>\r\n{rest}").into()
            });
            let b = with(style, all).await;
            checks_senders(&b);
            contact(&b, "Tom Tester", "tom@corp.example").await;
            let familiar = (0..5000)
                .map(|n| Address::new(None, &format!("info@company-{}.example", n * 7919)))
                .collect();
            b.session
                .store
                .wrote_to(familiar, b.session.now())
                .await
                .unwrap();
            b.session.send(AppEvent::ContactsChanged);
            let id = b.row("Re: Long").await.unwrap().id;
            let first = Instant::now();
            thread(&b.session, ThreadRef { thread_id: id })
                .await
                .unwrap();
            let first = first.elapsed();
            let (mut times, mut store) = (Vec::new(), Vec::new());
            for _ in 0..15 {
                let start = Instant::now();
                b.session.store.thread(id).await.unwrap();
                store.push(start.elapsed());
                let start = Instant::now();
                let t = thread(&b.session, ThreadRef { thread_id: id })
                    .await
                    .unwrap();
                times.push(start.elapsed());
                assert_eq!(t.messages.len(), 200);
                assert!(t.messages.iter().all(|m| m.body_ready));
                assert_eq!(
                    t.messages
                        .iter()
                        .filter(|m| m.attachments.len() == 1)
                        .count(),
                    40
                );
            }
            times.sort();
            store.sort();
            let before = busy();
            for _ in 0..15 {
                thread(&b.session, ThreadRef { thread_id: id })
                    .await
                    .unwrap();
            }
            let work = busy().saturating_sub(before) / 15;
            let shown = |t: &[Duration]| format!("{:?}, at best {:?}", t[7], t[0]);
            println!(
                "{style:?}, strangers: {strangers}: 200 messages in {}. That is {work:?} of work. \
                 The store needs {}. The first time {first:?}",
                shown(&times),
                shown(&store)
            );
            let budget = Duration::from_millis(if cfg!(debug_assertions) { 2000 } else { 10 });
            let in_time = times[0] < budget || !work.is_zero() && work < budget;
            assert!(in_time, "{times:?}, {work:?} of work");
        }
    });
}

#[test]
fn texts_are_fetched_in_the_order_in_which_they_are_read() {
    run(async {
        for style in BOTH {
            let mut b = without_texts(style, (0..6).map(|n| nth(n, &text("Hello")))).await;
            for (n, m) in b.server.messages("INBOX").iter().enumerate() {
                if [1, 2, 4].contains(&n) {
                    b.server.flag(m.id, Flags::SEEN, Flags::empty());
                }
            }
            b.settled().await;
            let before = b.server.count(Call::Fetch);
            let t = conversation(&b, "Re: Long").await;
            assert!(t.messages.iter().all(|m| !m.body_ready));
            let mut order = Vec::new();
            for _ in 0..6 {
                let id = b
                    .event("a text has come", |e| {
                        if let AppEvent::BodyReady { message_id } = e {
                            Some(*message_id)
                        } else {
                            None
                        }
                    })
                    .await;
                order.push(t.messages.iter().position(|m| m.id == id).unwrap());
            }
            // First what is new, the latest of it first.
            assert_eq!(order, [5, 3, 0, 4, 2, 1], "{style:?}");
            assert_eq!(
                b.server.count(Call::Fetch),
                before + 1,
                "all of them in one go"
            );
        }
    });
}

/// The interface asks for a conversation again whenever something in it has changed.
#[test]
fn texts_are_asked_for_once() {
    run(async {
        let b = without_texts(Style::Folders, (0..3).map(|n| nth(n, &text("Hello")))).await;
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Fetch, Fault::Hold(go.clone()));
        let before = b.server.count(Call::Fetch);
        for _ in 0..5 {
            let t = conversation(&b, "Re: Long").await;
            assert!(t.messages.iter().all(|m| !m.body_ready));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(b.server.count(Call::Fetch), before + 1);
        go.notify_one();
        b.until("the texts are here", async || {
            conversation(&b, "Re: Long")
                .await
                .messages
                .iter()
                .all(|m| m.body_ready)
        })
        .await;
        assert_eq!(b.server.count(Call::Fetch), before + 1);
    });
}

#[test]
fn a_conversation_that_has_come_back_takes_its_place_once_it_was_read() {
    run(async {
        let b = with(
            Style::Folders,
            [
                mail("Subject: Later", &text("Hello")),
                mail("Subject: Now", &text("Hello")),
            ],
        )
        .await;
        let until = b.session.now() + 60;
        b.act(b.thread("Later").await, Action::Snooze { until })
            .await;
        assert_eq!(b.inbox().await, ["Now"]);
        let (_, changes) = b.session.store.wake(until).await.unwrap();
        b.session.tell(changes);
        assert_eq!(b.inbox().await, ["Later", "Now"]);
        conversation(&b, "Later").await;
        b.until("it is where it was", async || {
            b.inbox().await == ["Now", "Later"]
        })
        .await;
    });
}

#[test]
fn a_file_that_was_fetched_is_said_to_be_here() {
    run(async {
        for style in BOTH {
            let entity = multipart(
                "mixed",
                &[
                    text("Hello"),
                    file("a.bin", "x/y", b"1"),
                    file("b.bin", "x/y", b"2"),
                ],
            );
            let b = with(style, [mail("Subject: Files", &entity)]).await;
            let here = async || {
                let m = message(&b, "Files").await;
                let of_text = read(&b, m.id, false).await.unwrap().attachments;
                assert_eq!(m.attachments, of_text);
                m.attachments.iter().map(|a| a.local).collect::<Vec<_>>()
            };
            assert_eq!(here().await, [false, false]);
            let m = message(&b, "Files").await;
            let one = SaveAttachmentsReq {
                message_id: m.id,
                parts: vec![m.attachments[1].part.clone()],
                path: None,
            };
            attachment_save(&b.session, one).await.unwrap();
            assert_eq!(here().await, [false, true]);
            forget(&b.session);
            assert_eq!(here().await, [false, true]);
        }
    });
}

/// The interface prints a conversation as one page with the texts of all its messages.
#[test]
fn several_messages_fit_on_one_page() {
    run(async {
        let design = |colour: &str| {
            html(&format!(
                "<style>p {{ color: {colour} }} #top {{ margin: 1px }} .x {{ padding: 2px }}</style>\
                 <p id=\"top\" class=\"x\">In {colour}</p><a href=\"#top\">Up</a><img src=\"https://pictures.example/{colour}.png\">"
            ))
        };
        let b = with(
            Style::Folders,
            [
                nth(0, &design("red")),
                nth(1, &design("green")),
                nth(2, &text("Without colour")),
            ],
        )
        .await;
        let t = conversation(&b, "Re: Long").await;
        let mut ids = Vec::new();
        for m in &t.messages {
            let html = read(&b, m.id, false).await.unwrap().html;
            assert!(!html.contains("pictures.example"), "{html}");
            // Whatever a rule is for, it is for something inside of this message.
            let own = format!(".pr-m{}", m.id);
            for style in html
                .split("<style>")
                .skip(1)
                .map(|s| s.split("</style>").next().unwrap())
            {
                assert!(!style.is_empty());
                for rule in style.split('}').filter(|r| !r.trim().is_empty()) {
                    let selectors = rule.split('{').next().unwrap();
                    assert!(
                        selectors.split(',').all(|s| s.trim().starts_with(&own)),
                        "{rule}"
                    );
                }
            }
            ids.extend(
                html.split(" id=\"")
                    .skip(1)
                    .map(|s| s.split('"').next().unwrap().to_owned()),
            );
        }
        let all = ids.len();
        assert_eq!(all, 2);
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all, "{ids:?}");
    });
}

#[test]
fn a_conversation_that_is_gone() {
    run(async {
        let b = with(Style::Labels, []).await;
        let e = thread(
            &b.session,
            ThreadRef {
                thread_id: ThreadId(4711),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound, "{e:?}");
    });
}
