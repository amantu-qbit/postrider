//! What happens when something goes wrong, or when somebody does not wait.

use super::encrypted::{encrypted, key, knows, owns, signed};
use super::files::{letter, part, save};
use super::*;
use crate::reading::marks::{NOTE, TRIPS};
use crate::reading::parts::complete;
use crate::reading::{DOWNLOADS, attachment_save, decoded, export, forget, resource, source};
use crate::testing::in_time;
use crate::testing::server::{Call, Fault};
use pr_types::ErrorKind;
use pr_types::api::{ExportReq, MessageRef, SaveAttachmentsReq};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// `f`, until it has been woken up so many times.
async fn given_up<T>(times: usize, f: impl Future<Output = T>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    let mut left = times;
    std::future::poll_fn(move |cx| {
        if left == 0 {
            return Poll::Ready(None);
        }
        left -= 1;
        f.as_mut().poll(cx).map(Some)
    })
    .await
}

fn all_parts(id: MessageId) -> SaveAttachmentsReq {
    SaveAttachmentsReq {
        message_id: id,
        parts: Vec::new(),
        path: None,
    }
}

/// Somebody has tidied up, or the disk is going. What the server has comes from there again, and what nobody has
/// any more is said to be damaged.
#[test]
fn what_this_disk_has_lost_is_fetched_again() {
    run(async {
        for style in BOTH {
            let b = with(style, [letter()]).await;
            let (id, report) = part(&b, "Files", "report.pdf").await;
            let files = b.session.options.data_dir.with_file_name("store/files");
            let lose = || {
                let all = names(&files);
                assert!(!all.is_empty());
                for name in all {
                    std::fs::remove_file(files.join(name)).unwrap();
                }
            };
            let content = async || {
                let saved = save(&b, id, &[&report], None).await?;
                Ok::<_, Error>(std::fs::read(&saved.paths[0]).unwrap())
            };
            let whole = async || {
                let m = b.session.store.message(id).await?;
                complete(&b.session, &m).await?.read(1 << 20).await
            };
            assert_eq!(content().await.unwrap(), b"%PDF-1.4 not really");
            lose();
            assert_eq!(content().await.unwrap(), b"%PDF-1.4 not really");
            assert_eq!(b.server.count(Call::Part), 2);

            let raw = whole().await.unwrap();
            lose();
            assert_eq!(whole().await.unwrap(), raw);
            assert_eq!(b.server.count(Call::Raw), 2);
        }
    });
}

/// Where a parser of ours fails, everything else goes on, and it is not asked again.
#[test]
fn a_message_that_makes_a_step_panic_is_tried_once() {
    let designed =
        |plain: &str, design: &str| multipart("alternative", &[text(plain), html(design)]);
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            knows(&b, &ann).await;
            let attached = multipart(
                "mixed",
                &[
                    text("Look: [panic in parse]"),
                    file("plan.pdf", "application/pdf", b"%PDF-1"),
                ],
            );
            for raw in [
                signed(&b, "Subject: Parse", &attached, &ann, |e| e),
                encrypted(
                    &b,
                    "Subject: Decrypted",
                    &text("[panic in decrypted]"),
                    &ann,
                    &me,
                ),
                mail("Subject: Text", &text("[panic in text]")),
                mail(
                    "Subject: Both",
                    &designed("[panic in text]", "[panic in render]"),
                ),
                mail(
                    "Subject: Design",
                    &designed("Plain words", "<p>Bright words</p>[panic in render]"),
                ),
                mail(
                    "Subject: No text",
                    &html("<p>Only a design</p><p>[panic in render]</p>"),
                ),
                mail("Subject: Fine", &text("Nothing is wrong")),
            ] {
                b.server.deliver("INBOX", raw);
            }
            b.settled().await;

            // What it says, or nothing if it is unreadable, and how many attempts that takes.
            let cases: [(&str, Option<&str>, usize); 7] = [
                ("Parse", None, 1),
                ("Decrypted", None, 1),
                ("Text", None, 1),
                ("Both", None, 2),
                ("Design", Some("Plain words"), 1),
                ("No text", Some("Only a design"), 1),
                ("Fine", Some("Nothing is wrong"), 0),
            ];
            let check = async |b: &Bench, again: bool| {
                for (subject, expected, attempts) in cases {
                    let before = TRIPS.load(Ordering::SeqCst);
                    let id = message(b, subject).await.id;
                    for _ in 0..2 {
                        let result = read(b, id, false).await;
                        match (expected, result) {
                            (Some(expected), Ok(body)) => assert!(
                                words(&body).contains(expected),
                                "{style:?} {subject}: {}",
                                body.html
                            ),
                            (None, Err(e)) => {
                                assert_eq!(e.kind, ErrorKind::Unsupported, "{subject}: {e:?}");
                                assert!(e.message.contains("source"), "{e:?}");
                            }
                            (_, r) => panic!("{style:?} {subject}: {r:?}"),
                        }
                        // Somebody closes the program, or opens many other messages.
                        forget(&b.session);
                    }
                    let attempts = if again { attempts } else { 0 };
                    assert_eq!(
                        TRIPS.load(Ordering::SeqCst) - before,
                        attempts,
                        "{style:?} {subject}"
                    );
                }
            };
            check(&b, true).await;
            b.restart().await;
            check(&b, false).await;

            // Everything else about these messages is there.
            for (subject, ..) in cases {
                let m = message(&b, subject).await;
                let shown = source(&b.session, MessageRef { message_id: m.id })
                    .await
                    .unwrap();
                assert!(
                    shown.source.contains(&format!("Subject: {subject}")),
                    "{}",
                    shown.source
                );
                let saved = export(
                    &b.session,
                    ExportReq {
                        message_id: m.id,
                        path: None,
                    },
                )
                .await
                .unwrap();
                assert_eq!(saved.paths.len(), 1);
            }
            let m = message(&b, "Parse").await;
            assert_eq!(
                m.attachments
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>(),
                ["plan.pdf"]
            );
            let saved = attachment_save(&b.session, all_parts(m.id)).await.unwrap();
            assert_eq!(std::fs::read(&saved.paths[0]).unwrap(), b"%PDF-1");

            // Another version of the program may know better.
            let note = b.session.store.note(None, NOTE).await.unwrap().unwrap();
            let version = &b.session.options.version;
            assert!(note.contains(version.as_str()));
            b.session
                .store
                .set_note(None, NOTE, Some(&note.replace(version.as_str(), "0.0.1")))
                .await
                .unwrap();
            b.restart().await;
            check(&b, true).await;
        }
    });
}

/// A conversation is shown even if one of its messages is too much for us.
#[test]
fn a_header_that_makes_us_panic_costs_only_what_would_be_said_about_it() {
    run(async {
        for (subject, warned) in [
            ("[panic in sender]", true),
            ("[panic in warnings]", false),
            ("Harmless", true),
        ] {
            let one = |n: u32| {
                let head = format!(
                    "Subject: {subject}\nMessage-ID: <{n}@example.org>\nReferences: <1@example.org>"
                );
                mail(
                    &format!("{head}\nReply-To: other@elsewhere.example"),
                    &text("Hello"),
                )
            };
            let b = with(Style::Folders, [one(1), one(2)]).await;
            let t = conversation(&b, subject).await;
            assert_eq!(t.messages.len(), 2, "{subject}");
            for m in &t.messages {
                assert_eq!(!m.warnings.is_empty(), warned, "{subject}");
                assert!(read(&b, m.id, false).await.is_ok());
            }
        }
    });
}

/// Whoever turns the pages does not wait for each of them.
#[test]
fn requests_can_be_dropped_at_any_moment() {
    const STEPS: [usize; 9] = [0, 1, 2, 3, 4, 6, 9, 14, 22];
    run(async {
        for style in BOTH {
            let picture = file_with(
                "Content-ID: <dot>\nContent-Disposition: inline; filename=dot.png",
                "image/png",
                PNG,
            );
            let related = multipart(
                "related",
                &[html("<p>Dot</p><img src=\"cid:dot\">"), picture],
            );
            let mixed = multipart(
                "mixed",
                &[
                    related,
                    file("one.bin", "application/octet-stream", &[7; 100_000]),
                ],
            );
            let mut b = without_texts(style, []).await;
            let ann = key(&b, "ann@example.org");
            knows(&b, &ann).await;
            // What is signed is needed complete, which is another path.
            for n in STEPS {
                b.server.deliver_at(
                    "INBOX",
                    mail(&format!("Subject: Plain {n}"), &mixed),
                    LONG_AGO,
                );
                b.server.deliver_at(
                    "INBOX",
                    signed(&b, &format!("Subject: Signed {n}"), &mixed, &ann, |e| e),
                    LONG_AGO + 60,
                );
            }
            b.settled().await;
            for (kind, picture) in [("Plain", "1.2"), ("Signed", "1.1.2")] {
                // Each time from the start, and as far as these steps lead.
                for times in STEPS {
                    let subject = format!("{kind} {times}");
                    let (row, id) = (b.row(&subject).await.unwrap().id, id_of(&b, &subject).await);
                    let (s, address) = (&b.session, format!("/part/{id}/{picture}"));
                    for _ in 0..2 {
                        given_up(times, thread(s, ThreadRef { thread_id: row })).await;
                        given_up(times, read(&b, id, false)).await;
                        given_up(times, resource(s, &address)).await;
                        given_up(times, source(s, MessageRef { message_id: id })).await;
                        given_up(times, attachment_save(s, all_parts(id))).await;
                        given_up(
                            times,
                            export(
                                s,
                                ExportReq {
                                    message_id: id,
                                    path: None,
                                },
                            ),
                        )
                        .await;
                        forget(s);
                    }
                    let at_last = tokio::time::timeout(Duration::from_secs(10), async {
                        assert!(words(&read(&b, id, false).await.unwrap()).starts_with("Dot"));
                        assert_eq!(resource(s, &address).await.body, PNG, "{style:?} {subject}");
                        attachment_save(s, all_parts(id)).await.unwrap()
                    });
                    let saved = at_last
                        .await
                        .expect("somebody has kept what the others need");
                    assert_eq!(
                        std::fs::read(saved.paths.last().unwrap()).unwrap(),
                        [7; 100_000]
                    );
                }
            }
            let r = &b.session.reading;
            b.until("nothing is under way", async || {
                r.decoding.under_way() + r.downloads.under_way() + r.whole.under_way() == 0
            })
            .await;
            assert_eq!(
                (r.serving.available_permits(), r.cutting.available_permits()),
                (DOWNLOADS, 1)
            );
            // Everything in the folder is complete.
            for name in names(&downloads(&b)) {
                let len = std::fs::metadata(downloads(&b).join(&name)).unwrap().len();
                let expected = [(".bin", 100_000), (".png", PNG.len() as u64)]
                    .iter()
                    .find(|(end, _)| name.ends_with(end))
                    .map(|e| e.1);
                assert!(
                    expected.map_or(name.ends_with(".eml") && len > 100_000, |e| e == len),
                    "{name}: {len}"
                );
            }
        }
    });
}

#[test]
fn what_many_want_at_the_same_time_is_fetched_once() {
    run(async {
        for style in BOTH {
            let parts = [
                text("Hello"),
                file("one.bin", "application/octet-stream", &[7; 5000]),
            ];
            let b = without_texts(
                style,
                [mail("Subject: Popular", &multipart("mixed", &parts))],
            )
            .await;
            let (row, id) = (
                b.row("Popular").await.unwrap().id,
                id_of(&b, "Popular").await,
            );
            let before = (
                b.server.count(Call::Fetch),
                b.server.count(Call::Part),
                b.server.count(Call::Raw),
            );
            let go = Arc::new(Notify::new());
            b.server.fault(Call::Fetch, Fault::Hold(go.clone()));
            b.server.fault(Call::Part, Fault::Hold(go.clone()));
            let s = &b.session;
            let ask = async || {
                let req = ThreadRef { thread_id: row };
                let (t, one, two, saved) = tokio::join!(
                    thread(s, req),
                    read(&b, id, false),
                    decoded(s, id),
                    attachment_save(s, all_parts(id))
                );
                assert_eq!(t.unwrap().messages.len(), 1);
                assert_eq!(words(&one.unwrap()), "Hello");
                assert_eq!(two.unwrap().text.as_deref().map(str::trim), Some("Hello"));
                assert_eq!(std::fs::read(&saved.unwrap().paths[0]).unwrap(), [7; 5000]);
            };
            let open = async {
                for _ in 0..2 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    go.notify_one();
                }
            };
            tokio::join!(ask(), ask(), ask(), open);
            let after = (
                b.server.count(Call::Fetch),
                b.server.count(Call::Part),
                b.server.count(Call::Raw),
            );
            assert_eq!(after, (before.0 + 1, before.1 + 1, before.2), "{style:?}");
            // Three files all the same: each request is one of the user's.
            assert_eq!(names(&downloads(&b)).len(), 3);
        }
    });
}

#[test]
fn nothing_stays_in_memory_when_the_interface_is_locked_meanwhile() {
    run(async {
        let b = without_texts(Style::Folders, [mail("Subject: Secret", &text("Hello"))]).await;
        let id = id_of(&b, "Secret").await;
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Fetch, Fault::Hold(go.clone()));
        let ((), first) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                // What `app.lock` does.
                forget(&b.session);
                go.notify_one();
            },
            read(&b, id, false)
        );
        // Whether the interface still gets this is decided in `app.rs`.
        assert!(first.is_ok());
        assert_eq!(b.session.reading.recent.weight(), 0);
        read(&b, id, false).await.unwrap();
        assert!(b.session.reading.recent.weight() > 0);
        forget(&b.session);
        assert_eq!(b.session.reading.recent.weight(), 0);
    });
}

#[test]
fn without_a_connection_there_is_what_was_read_before() {
    run(async {
        for style in BOTH {
            let entity = multipart(
                "mixed",
                &[
                    text("Hello"),
                    file("one.bin", "application/octet-stream", b"1"),
                ],
            );
            let b = without_texts(
                style,
                [
                    mail("Subject: Read", &entity),
                    mail("Subject: New", &entity),
                ],
            )
            .await;
            let id = message(&b, "Read").await.id;
            b.until("its text is here", async || {
                message(&b, "Read").await.body_ready
            })
            .await;
            let new = id_of(&b, "New").await;
            b.server.offline(true);
            assert_eq!(words(&read(&b, id, false).await.unwrap()), "Hello");
            for failed in [
                attachment_save(&b.session, all_parts(id)).await.map(|_| ()),
                source(&b.session, MessageRef { message_id: id })
                    .await
                    .map(|_| ()),
                export(
                    &b.session,
                    ExportReq {
                        message_id: new,
                        path: None,
                    },
                )
                .await
                .map(|_| ()),
                read(&b, new, false).await.map(|_| ()),
            ] {
                assert_eq!(failed.unwrap_err().kind, ErrorKind::Network, "{style:?}");
            }
            assert!(names(&downloads(&b)).is_empty());
            // The conversation is there, with everything except the text.
            assert_eq!(message(&b, "New").await.attachments.len(), 1);

            b.server.offline(false);
            b.account().wake();
            // Nobody has to ask again.
            b.until("the text has come", async || {
                message(&b, "New").await.body_ready
            })
            .await;
            assert_eq!(words(&read(&b, new, false).await.unwrap()), "Hello");
            assert!(attachment_save(&b.session, all_parts(new)).await.is_ok());
        }
    });
}

#[test]
fn a_message_that_was_moved_elsewhere_can_be_read() {
    run(async {
        for style in BOTH {
            let entity = multipart(
                "mixed",
                &[
                    text("Hello"),
                    file("one.bin", "application/octet-stream", b"1"),
                ],
            );
            let b = without_texts(
                style,
                [
                    mail("Subject: Moved", &entity),
                    mail("Subject: Deleted", &entity),
                ],
            )
            .await;
            let (moved, deleted) = (id_of(&b, "Moved").await, id_of(&b, "Deleted").await);
            // On the phone, a moment ago: nobody has told us yet.
            let there = b.server.messages("INBOX");
            let id = |subject: &str| there.iter().find(|m| m.subject == subject).unwrap().id;
            b.server.move_to(id("Moved"), "Work");
            b.server.delete(id("Deleted"));
            assert_eq!(
                words(&read(&b, moved, false).await.unwrap()),
                "Hello",
                "{style:?}"
            );
            assert!(
                attachment_save(&b.session, all_parts(moved)).await.is_ok(),
                "{style:?}"
            );
            assert_eq!(
                read(&b, deleted, false).await.unwrap_err().kind,
                ErrorKind::NotFound,
                "{style:?}"
            );
        }
    });
}

#[test]
fn nobody_waits_for_what_was_lost_while_the_computer_was_asleep() {
    run(async {
        for style in BOTH {
            let entity = multipart("mixed", &[text("Hello"), file("a.bin", "x/y", b"1")]);
            let b = without_texts(style, [mail("Subject: Late", &entity)]).await;
            let id = id_of(&b, "Late").await;
            let calls = [Call::Raw, Call::Part];
            for call in calls {
                b.server.fault(call, Fault::Hold(Arc::new(Notify::new())));
            }
            let before = calls.map(|c| b.server.count(c));
            let wake = async {
                b.until("the server is asked", async || {
                    calls
                        .iter()
                        .zip(before)
                        .all(|(c, n)| b.server.count(*c) > n)
                })
                .await;
                b.account().wake();
            };
            let both = async {
                tokio::join!(
                    source(&b.session, MessageRef { message_id: id }),
                    attachment_save(&b.session, all_parts(id)),
                    wake
                )
            };
            let (original, saved, ()) = in_time("they hear of it", both).await;
            assert_eq!(original.unwrap_err().kind, ErrorKind::Network, "{style:?}");
            assert_eq!(saved.unwrap_err().kind, ErrorKind::Network, "{style:?}");
            // The next attempt gets a new connection.
            source(&b.session, MessageRef { message_id: id })
                .await
                .unwrap();
            attachment_save(&b.session, all_parts(id)).await.unwrap();
        }
    });
}

#[test]
fn nobody_waits_for_a_program_that_has_ended() {
    run(async {
        for style in BOTH {
            let b = without_texts(
                style,
                [mail(
                    "Subject: Late",
                    &multipart("mixed", &[text("Hello"), file("a.bin", "x/y", b"1")]),
                )],
            )
            .await;
            let id = id_of(&b, "Late").await;
            for call in [Call::Fetch, Call::Raw, Call::Part] {
                b.server.fault(call, Fault::Hold(Arc::new(Notify::new())));
            }
            let start = Instant::now();
            let (text, original, saved, end) = tokio::join!(
                read(&b, id, false),
                source(&b.session, MessageRef { message_id: id }),
                attachment_save(&b.session, all_parts(id)),
                async {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    b.session.end().await
                }
            );
            assert!(
                text.is_err() && original.is_err() && saved.is_err(),
                "{style:?}"
            );
            end.unwrap();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                start.elapsed()
            );
            assert!(names(&downloads(&b)).is_empty());
        }
    });
}
