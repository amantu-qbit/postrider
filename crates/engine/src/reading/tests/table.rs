//! Real, foreign and broken messages on their whole way, from both kinds of server to the screen.

use super::*;
use crate::reading::{attachment_save, source};
use pr_store::StoredMessage;
use pr_testbed::generate::{self, Kind, Mailbox, Options};
use pr_types::Flags;
use pr_types::api::{MessageRef, SaveAttachmentsReq, Warning};
use std::collections::BTreeMap;

/// Everything outside of Trash and Junk, in the order in which it arrived.
async fn stored(b: &Bench) -> Vec<StoredMessage> {
    let (mut all, mut after) = (Vec::new(), MessageId(0));
    loop {
        let ids = b
            .session
            .store
            .messages_after(Some(b.id), None, after, 500)
            .await
            .unwrap();
        let Some(last) = ids.last() else { break };
        after = *last;
        for id in ids {
            all.push(b.session.store.message(id).await.unwrap());
        }
    }
    all.sort_by_key(|m| m.received_at);
    all
}

/// The words of a text, whatever is between them.
fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Nothing in it can run, and nothing is loaded from anywhere but here.
fn is_harmless(b: &Bench, body: &MessageBody, name: &str) {
    let html = body.html.to_lowercase();
    for bad in [
        "<script",
        "<iframe",
        "<object",
        "<embed",
        "<form",
        "<meta",
        "<link",
        "<base",
        "javascript:",
        "vbscript:",
    ] {
        assert!(!html.contains(bad), "{name}: {bad} in {}", body.html);
    }
    let after = |attribute: &str| -> Vec<String> {
        let attribute = format!(" {attribute}=\"");
        let values = html
            .match_indices(&attribute)
            .map(|(at, _)| html[at + attribute.len()..].split('"').next());
        values.map(|v| v.unwrap().to_owned()).collect()
    };
    let base = &b.session.options.resource_base;
    for src in after("src")
        .into_iter()
        .chain(after("background"))
        .chain(after("srcset"))
    {
        assert!(src.starts_with(base.as_str()), "{name}: {src}");
    }
    for href in after("href") {
        assert!(
            href.starts_with("pr-link:") || href.starts_with('#'),
            "{name}: {href}"
        );
    }
    assert!(
        !html.replace(base.as_str(), "").contains("url(http"),
        "{name}"
    );
}

/// No step has given up on any of them, and nobody was asked for anything.
async fn all_is_well(b: &Bench) {
    assert_eq!(
        b.session.store.note(None, "unreadable").await.unwrap(),
        None
    );
    assert!(asked(b).is_empty());
}

/// Save what is listed below a message, and compare it with what is in there.
async fn save_all(b: &Bench, body: &MessageBody, raw: &[u8], name: &str) {
    let listed: Vec<_> = body.attachments.iter().collect();
    if listed.is_empty() {
        return;
    }
    let parts: Vec<String> = listed.iter().map(|a| a.part.clone()).collect();
    let req = SaveAttachmentsReq {
        message_id: body.message_id,
        parts,
        path: None,
    };
    let saved = attachment_save(&b.session, req)
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .paths;
    assert_eq!(saved.len(), listed.len(), "{name}");
    for (path, a) in saved.iter().zip(listed) {
        assert_eq!(
            Path::new(path).parent(),
            Some(downloads(b).as_path()),
            "{name}"
        );
        let expected = pr_mime::part_bytes(raw, &a.part).unwrap();
        assert!(
            std::fs::read(path).unwrap() == expected,
            "{name}: {}",
            a.part
        );
        std::fs::remove_file(path).unwrap();
    }
    assert!(names(&downloads(b)).is_empty(), "{name}");
}

#[test]
fn tricky_messages_say_on_the_screen_what_is_in_them() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mime/tests/fixtures");
    let files = names(&dir.join("mail"));
    let raw: Vec<Bytes> = files
        .iter()
        .map(|f| std::fs::read(dir.join("mail").join(f)).unwrap().into())
        .collect();
    // What a person has found in them. Lines of the text begin with a bar.
    let expected = |file: &str| {
        let all = std::fs::read_to_string(dir.join("expected").join(file.replace(".eml", ".txt")))
            .unwrap();
        let view = |name: &str| {
            let lines = all
                .lines()
                .skip_while(move |l| *l != format!("--- {name}"))
                .skip(1);
            let lines = lines.map_while(|l| l.strip_prefix('|'));
            lines
                .map(|l| l.replace('\u{b7}', " "))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // The design is what is shown, if there is one.
        let html = view("html");
        if html.trim().is_empty() {
            view("text")
        } else {
            pr_mime::html_to_text(&html)
        }
    };
    assert!(files.len() > 30);
    run(async {
        for style in BOTH {
            let b = with(style, raw.clone()).await;
            let all = stored(&b).await;
            assert_eq!(all.len(), files.len());
            for ((file, raw), m) in files.iter().zip(&raw).zip(all) {
                let detail = thread(
                    &b.session,
                    ThreadRef {
                        thread_id: m.thread_id,
                    },
                )
                .await
                .unwrap();
                assert!(detail.messages.iter().any(|d| d.id == m.id), "{file}");
                let body = read(&b, m.id, false)
                    .await
                    .unwrap_or_else(|e| panic!("{file}: {e}"));
                is_harmless(&b, &body, file);
                let shown = plain(&words(&body));
                if file == "inline-pgp.eml" {
                    // Nobody has the key.
                    assert!(body.security.encrypted && !body.security.decrypted);
                } else {
                    for word in expected(file).split_whitespace() {
                        assert!(
                            shown.contains(word),
                            "{style:?} {file}: {word:?} is not in {shown:?}"
                        );
                    }
                }
                save_all(&b, &body, raw, file).await;
                source(&b.session, MessageRef { message_id: m.id })
                    .await
                    .unwrap();
            }
            all_is_well(&b).await;
        }
    });
}

#[test]
fn languages_and_character_sets() {
    let foreign = generate::foreign();
    assert!(foreign.len() > 100);
    run(async {
        for style in BOTH {
            let b = with(style, foreign.iter().map(|f| f.raw.clone().into())).await;
            let all = stored(&b).await;
            assert_eq!(all.len(), foreign.len());
            for (f, m) in foreign.iter().zip(all) {
                let what = format!("{style:?} {} {}", f.charset, f.subject);
                let detail = thread(
                    &b.session,
                    ThreadRef {
                        thread_id: m.thread_id,
                    },
                )
                .await
                .unwrap();
                let shown = detail.messages.iter().find(|d| d.id == m.id).unwrap();
                assert_eq!(
                    (shown.from.name.as_deref(), &shown.subject),
                    (Some(f.name.as_str()), &f.subject),
                    "{what}"
                );
                let body = read(&b, m.id, false).await.unwrap();
                assert_eq!(plain(&words(&body)), plain(&f.text), "{what}");
            }
            all_is_well(&b).await;
        }
    });
}

#[test]
fn broken_and_hostile_messages_are_shown_and_do_nothing() {
    let mut broken = generate::broken();
    // The server of these tests reads a message anew for each of its parts, which takes too long for so
    // many. See `a_message_can_have_thousands_of_parts`.
    broken.retain(|m| m.name != "parts-10000");
    run(async {
        for style in BOTH {
            let b = with(style, broken.iter().map(|m| m.raw.clone().into())).await;
            let all = stored(&b).await;
            assert_eq!(all.len(), broken.len());
            for (sample, m) in broken.iter().zip(all) {
                let detail = thread(
                    &b.session,
                    ThreadRef {
                        thread_id: m.thread_id,
                    },
                )
                .await
                .unwrap();
                assert!(
                    detail.messages.iter().any(|d| d.id == m.id),
                    "{}",
                    sample.name
                );
                let body = read(&b, m.id, false)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {e}", sample.name));
                is_harmless(&b, &body, sample.name);
                // What is to be read in them says so.
                if String::from_utf8_lossy(&sample.raw).contains("Readable") {
                    assert!(
                        words(&body).contains("Readable"),
                        "{style:?} {}: {}",
                        sample.name,
                        body.html
                    );
                }
                save_all(&b, &body, &sample.raw, sample.name).await;
                source(&b.session, MessageRef { message_id: m.id })
                    .await
                    .unwrap();
            }
            all_is_well(&b).await;
        }
    });
}

#[test]
fn a_message_can_have_thousands_of_parts() {
    let texts: Vec<String> = (0..5000).map(|n| text(&format!("Text {n}"))).collect();
    let files: Vec<String> = (0..5000)
        .map(|n| file(&format!("{n}.pdf"), "application/pdf", b"%PDF"))
        .collect();
    let signature = "Content-Type: application/pgp-signature\n\nNone".to_owned();
    // What is signed is read from the complete message.
    let signed = |parts: &[String]| {
        multipart(
            "signed; protocol=\"application/pgp-signature\"",
            &[multipart("mixed", parts), signature.clone()],
        )
    };
    let mails = [
        mail("Subject: Texts", &signed(&texts)),
        mail("Subject: Files", &signed(&files)),
    ];
    run(async move {
        let b = with(Style::Folders, mails).await;
        let body = shown(&b, "Texts").await;
        assert!(words(&body).contains("Text 0") && words(&body).contains("Text 100"));
        let started = std::time::Instant::now();
        let body = shown(&b, "Files").await;
        assert!(body.attachments.len() > 100);
        assert_eq!(message(&b, "Files").await.attachments, body.attachments);
        // One query for each would take much longer than this on any computer.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    });
}

/// How often honest people are doubted. A warning that is usually wrong is worse than none.
#[test]
fn a_mailbox_like_a_real_one_is_read_without_false_alarms() {
    let options = Options {
        broken: false,
        ..Options::new(11, 1_798_000_000, 600).owner("me@example.com")
    };
    let mailbox = Mailbox::new(options);
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            let mut kinds = BTreeMap::new();
            let mut raws = BTreeMap::new();
            for m in mailbox.messages() {
                let folder = match m.folder.as_str() {
                    f @ ("INBOX" | "Sent" | "Archive" | "Junk" | "Trash") => f,
                    "Drafts" => continue,
                    _ => "Work",
                };
                let raw = Bytes::from(m.raw);
                let id = pr_mime::parse_headers(&raw).message_id.unwrap();
                kinds.insert(id.clone(), m.kind);
                raws.insert(id, raw.clone());
                let number = server.deliver_at(folder, raw, m.received_at);
                if m.flags.contains(&"\\Seen") {
                    server.flag(number, Flags::SEEN, Flags::empty());
                }
            }
            let b = begin(server).await;
            let mut warnings: BTreeMap<Kind, Vec<String>> = BTreeMap::new();
            let mut threads: Vec<_> = stored(&b).await.into_iter().map(|m| m.thread_id).collect();
            threads.dedup();
            let mut read_messages = std::collections::BTreeSet::new();
            for thread_id in threads {
                let detail = thread(&b.session, ThreadRef { thread_id }).await.unwrap();
                for m in detail.messages {
                    if !read_messages.insert(m.id) {
                        continue;
                    }
                    let id = b
                        .session
                        .store
                        .message(m.id)
                        .await
                        .unwrap()
                        .headers
                        .message_id
                        .unwrap();
                    // A code host that calls people without a name by their address: that is what the warning is for.
                    let says_so = |w: &Warning| matches!(w, Warning::MisleadingName { claimed } if claimed.contains('@') && m.from.email == "notifications@git.example");
                    let doubts = m
                        .warnings
                        .iter()
                        .filter(|w| !matches!(w, Warning::FirstContact) && !says_so(w));
                    warnings
                        .entry(kinds[&id])
                        .or_default()
                        .extend(doubts.map(|w| {
                            format!(
                                "{} <{}>: {w:?}",
                                m.from.name.clone().unwrap_or_default(),
                                m.from.email
                            )
                        }));
                    let body = read(&b, m.id, false).await.unwrap();
                    is_harmless(&b, &body, &id);
                    let parsed = pr_mime::parse_message(&raws[&id]).body;
                    let content = [parsed.text, parsed.html.map(|h| pr_mime::html_to_text(&h))];
                    assert!(
                        !words(&body).is_empty()
                            || content.into_iter().flatten().all(|t| t.trim().is_empty()),
                        "{id}"
                    );
                    save_all(&b, &body, &raws[&id], &id).await;
                }
            }
            assert!(read_messages.len() > 400, "{}", read_messages.len());
            all_is_well(&b).await;
            for (kind, found) in warnings {
                eprintln!("{style:?} {kind:?}: {} warnings {found:#?}", found.len());
                assert!(
                    kind == Kind::Junk || found.is_empty(),
                    "{kind:?}: {found:#?}"
                );
            }
        }
    });
}
