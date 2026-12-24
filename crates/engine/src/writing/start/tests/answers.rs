//! Answering and forwarding messages that a server has.

use super::*;
use crate::testing::server::{Call, Fault};
use crate::writing::testing::{END, PNG, bytes, files, long_table, message, raw_part};
use crate::writing::{draft_discard, draft_get};
use pr_types::MessageSource;
use pr_types::api::{AppEvent, DraftRef};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HEADER: &str = "From: Ann <ann@example.org>\nTo: me@example.com, Bob <bob@example.org>\nSubject: Plans\n\
                      Message-ID: <plans@example.org>\nDate: Wed, 23 Dec 2026 09:00:00 +0000\nMIME-Version: 1.0";

fn simple(text: &str) -> String {
    raw(
        &format!("{HEADER}\nContent-Type: text/plain; charset=utf-8"),
        text,
    )
}

/// A text with a picture in it, a file, and a message.
fn with_files() -> String {
    let picture = raw_part(
        "image/png",
        "Content-ID: <logo@example.org>\nContent-Disposition: inline",
        PNG,
    );
    let file = raw_part(
        "application/pdf",
        "Content-Disposition: attachment; filename=\"Räum plan.pdf\"",
        &[7; 5000],
    );
    let inner = "From: cid@example.org\nSubject: Inner\n\nInner text\n";
    raw(
        &format!("{HEADER}\nContent-Type: multipart/mixed; boundary=m"),
        &format!(
            "--m\nContent-Type: multipart/related; boundary=r\n\n--r\nContent-Type: text/html; charset=utf-8\n\n\
             <p>See <img src=\"cid:logo@example.org\"> the plan</p><script>x()</script>\n--r\n{picture}\n--r--\n\
             --m\n{file}\n--m\nContent-Type: message/rfc822\n\n{inner}\n--m--\n"
        ),
    )
}

async fn file(b: &Bench, d: &Draft, n: usize) -> Vec<u8> {
    let (_, file) = b
        .session
        .store
        .draft_file(d.id, &d.attachments[n].id)
        .await
        .unwrap();
    let source: Arc<dyn MessageSource> = Arc::new(file);
    bytes(&source).await.to_vec()
}

#[tokio::test]
async fn an_answer() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        sign_with(&b, "Me").await;
        let id = received(&mut b, simple("Shall we <meet>?\n"), "Plans").await;
        let thread = b.session.store.message(id).await.unwrap().thread_id;
        // The first one may have to fetch the text, and the list then shows how it begins.
        start(&b, reply(id)).await.unwrap();
        b.settled().await;
        while tokio::time::timeout(Duration::from_millis(200), b.events.next())
            .await
            .is_ok()
        {}
        let (one, all) = tokio::join!(start(&b, reply(id)), start(&b, reply_all(id)));
        let (one, all) = (one.unwrap(), all.unwrap());
        assert_ne!(one.id, all.id);
        assert_eq!(
            (one.kind, all.kind),
            (DraftKind::Reply, DraftKind::ReplyAll)
        );
        assert_eq!(one.to, [person("Ann", "ann@example.org")]);
        assert_eq!(
            all.to,
            [
                person("Ann", "ann@example.org"),
                person("Bob", "bob@example.org")
            ]
        );
        for d in [&one, &all] {
            assert_eq!(
                (d.subject.as_str(), d.related, d.thread_id),
                ("Re: Plans", Some(id), Some(thread))
            );
            assert_eq!(
                d.html,
                "<div><br></div><div><br></div><div class=\"pr-signature\">Me</div>"
            );
            let quote = d.quote_html.as_deref().unwrap();
            assert!(
                quote.contains("Shall we &lt;meet&gt;?") && quote.contains("gmail_quote"),
                "{quote}"
            );
            assert!(!d.quote_encrypted && !d.encrypt && !d.on_server && d.rev == 0);
        }
        // Nothing of it can be seen anywhere.
        assert!(stored_drafts(&b).await.is_empty());
        assert_eq!(b.server.messages("INBOX").len(), 1);
        let seen = tokio::time::timeout(Duration::from_millis(200), b.events.next()).await;
        assert!(
            !matches!(
                seen,
                Ok(Some(
                    AppEvent::ThreadsChanged { .. } | AppEvent::DraftChanged { .. }
                ))
            ),
            "{seen:?}"
        );

        // With the first save it becomes part of the conversation.
        let mut one = one;
        save(&b, &mut one).await;
        assert_eq!(one.thread_id, Some(thread));
        let detail = b.session.store.thread(thread).await.unwrap().detail;
        assert_eq!(detail.drafts.len(), 1);
    }
}

#[tokio::test]
async fn the_list_that_a_message_came_through() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let list = "List-Id: Talk <talk.lists.example.org>\nList-Post: <mailto:talk@lists.example.org>";
    for (n, header, want) in [
        (
            1,
            format!("To: me@example.com\n{list}"),
            &["ann@example.org"][..],
        ),
        (
            2,
            format!("To: Talk <talk@lists.example.org>\n{list}"),
            &["ann@example.org", "talk@lists.example.org"],
        ),
        (
            3,
            format!("To: me@example.com\nReply-To: bob@example.org\n{list}"),
            &["bob@example.org"],
        ),
        (
            4,
            "To: me@example.com\nList-Post: NO".to_owned(),
            &["ann@example.org"],
        ),
    ] {
        let subject = format!("List {n}");
        let mail = raw(
            &format!("From: ann@example.org\n{header}\nSubject: {subject}\nMessage-ID: <{n}@l>"),
            "x",
        );
        let id = received(&mut b, mail, &subject).await;
        let d = start(&b, reply_all(id)).await.unwrap();
        let to: Vec<_> = d.to.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(to, want, "{subject}");
        let cc: Vec<_> = d.cc.iter().map(|a| a.email.as_str()).collect();
        // Only where nothing else leads to the list.
        assert_eq!(
            cc,
            if n == 1 {
                vec!["talk@lists.example.org"]
            } else {
                vec![]
            },
            "{subject}"
        );
        assert_eq!(start(&b, reply(id)).await.unwrap().cc, []);
    }
}

#[tokio::test]
async fn an_answer_from_another_account_begins_a_conversation_there() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let other = b
        .add_account("other@example.com", &FakeServer::new(Style::Labels))
        .await;
    let mail = raw(
        "From: ann@example.org\nTo: other@example.com\nSubject: Forwarded\nMessage-ID: <1@f>",
        "x",
    );
    let id = received(&mut b, mail, "Forwarded").await;
    let mut d = start(&b, reply(id)).await.unwrap();
    assert_eq!(
        (d.account_id, d.thread_id, d.related),
        (other, None, Some(id))
    );
    save(&b, &mut d).await;
    assert!(d.thread_id.is_some());
}

#[tokio::test]
async fn a_forward_takes_everything_with_it() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let id = received(&mut b, with_files(), "Plans").await;
        let mut d = start(&b, forward(id)).await.unwrap();
        assert_eq!(
            (d.kind, d.subject.as_str(), d.to.len()),
            (DraftKind::Forward, "Fwd: Plans", 0)
        );
        let quote = d.quote_html.clone().unwrap();
        assert!(
            quote.contains("Forwarded message") && quote.contains("bob@example.org"),
            "{quote}"
        );
        assert!(
            quote.contains(&format!("pr-resource://localhost/part/{id}/"))
                && !quote.contains("x()"),
            "{quote}"
        );
        // The picture is in the text already.
        let names: Vec<_> = d
            .attachments
            .iter()
            .map(|a| (a.name.as_str(), a.mime.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("Räum plan.pdf", "application/pdf"),
                ("Inner.eml", "message/rfc822")
            ],
            "{style:?}"
        );
        assert_eq!(file(&b, &d, 0).await, [7; 5000]);
        let inner = String::from_utf8(file(&b, &d, 1).await).unwrap();
        assert!(
            inner.starts_with("From: cid@example.org") && inner.contains("Inner text"),
            "{inner}"
        );
        assert!(d.attachments.iter().all(|a| !a.was_encrypted));
        save(&b, &mut d).await;
        let again = draft_get(&b.session, DraftRef { draft_id: d.id })
            .await
            .unwrap();
        assert_eq!(
            (again.attachments, again.quote_html),
            (d.attachments, d.quote_html)
        );
    }
}

/// How many files the store keeps for the message itself.
async fn kept(b: &Bench, id: MessageId) -> usize {
    let store = &b.session.store;
    let mut all = usize::from(store.raw(id).await.unwrap().is_some());
    for p in store.message(id).await.unwrap().parts {
        all += usize::from(store.part(id, &p.id).await.unwrap().is_some());
    }
    all
}

#[tokio::test]
async fn a_forward_without_one_of_its_files_is_an_error() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let id = received(&mut b, with_files(), "Plans").await;
    // The text is here, the files are not.
    start(&b, reply(id)).await.unwrap();
    let before = files(&b);
    b.server.offline(true);
    let e = start(&b, forward(id)).await.unwrap_err();
    assert!(!e.message.contains("plan"), "{}", e.message);
    b.server.heal();
    b.until("it works again", || async {
        start(&b, forward(id)).await.is_ok()
    })
    .await;
    assert!(files(&b) > before);

    for (n, fault) in [
        None,
        Some(Fault::Before(ErrorKind::NotFound)),
        Some(Fault::Before(ErrorKind::Protocol)),
        Some(Fault::After(ErrorKind::Protocol)),
    ]
    .into_iter()
    .enumerate()
    {
        // Another one, because the files of the first are here now.
        let subject = format!("Plans {n}");
        let mail = with_files()
            .replace("Subject: Plans", &format!("Subject: {subject}"))
            .replace("Message-ID: <", &format!("Message-ID: <{n}"));
        let id = received(&mut b, mail, &subject).await;
        start(&b, reply(id)).await.unwrap();
        let before = files(&b) - kept(&b, id).await;
        if let Some(fault) = &fault {
            for call in [Call::Part, Call::Raw] {
                b.server.fault(call, fault.clone());
            }
            let e = start(&b, forward(id)).await.unwrap_err();
            let why = "could not be copied";
            assert!(e.message.contains(why), "{fault:?}: {}", e.message);
            b.server.heal();
        }
        let d = start(&b, forward(id)).await.unwrap();
        assert_eq!(d.attachments.len(), 2, "{fault:?}");
        draft_discard(&b.session, DraftRef { draft_id: d.id })
            .await
            .unwrap();
        // The store deletes a file after it has said that it is gone.
        b.until("whatever was copied before it failed is gone", || async {
            files(&b) - kept(&b, id).await == before
        })
        .await;
    }
}

#[tokio::test]
async fn the_whole_message_as_a_file() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let mail = with_files();
        let id = received(&mut b, mail.clone(), "Plans").await;
        let d = start(&b, enclose(id)).await.unwrap();
        assert_eq!(
            (d.kind, d.subject.as_str(), &d.quote_html),
            (DraftKind::Forward, "Fwd: Plans", &None)
        );
        assert_eq!(d.attachments.len(), 1);
        let a = &d.attachments[0];
        assert_eq!(
            (a.name.as_str(), a.mime.as_str()),
            ("Plans.eml", "message/rfc822")
        );
        assert_eq!(String::from_utf8(file(&b, &d, 0).await).unwrap(), mail);
    }
}

#[tokio::test]
async fn an_invitation_is_not_lost() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let calendar =
        "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:1\nEND:VEVENT\nEND:VCALENDAR";
    let mail = raw(
        &format!("{HEADER}\nContent-Type: multipart/alternative; boundary=a"),
        &format!(
            "--a\nContent-Type: text/plain\n\nLunch at one\n--a\n\
             Content-Type: text/calendar; method=REQUEST; charset=utf-8\n\n{calendar}\n--a--\n"
        ),
    );
    let id = received(&mut b, mail, "Plans").await;
    let d = start(&b, forward(id)).await.unwrap();
    let files: Vec<_> = d.attachments.iter().map(|a| a.mime.as_str()).collect();
    assert_eq!(files, ["text/calendar"]);
    assert!(
        String::from_utf8(file(&b, &d, 0).await)
            .unwrap()
            .contains("METHOD:REQUEST")
    );
}

#[tokio::test]
async fn beginnings_that_nobody_wants_go_away() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let id = received(&mut b, with_files(), "Plans").await;
    let d = start(&b, forward(id)).await.unwrap();
    let a = d.attachments[0].id.clone();
    b.session.store.draft_file(d.id, &a).await.unwrap();
    draft_discard(&b.session, DraftRef { draft_id: d.id })
        .await
        .unwrap();
    assert_eq!(
        b.session.store.draft_file(d.id, &a).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(message(&b, "Plans").await, id);
}

#[tokio::test]
async fn messages_that_are_gone() {
    let b = Bench::new(FakeServer::new(Style::Folders)).await;
    for from in [reply, reply_all, forward, enclose] {
        let e = start(&b, from(MessageId(4711))).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound);
    }
}

/// Whoever takes a text apart stops after so many elements.
#[tokio::test]
async fn a_long_original_is_passed_on_to_its_end_or_not_at_all() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    for (rows, fits) in [(60_000, true), (100_000, false)] {
        let subject = format!("Rows {rows}");
        let header = format!(
            "From: ann@example.org\nSubject: {subject}\nMessage-ID: <{rows}@e>\nMIME-Version: 1.0\n\
             Content-Type: text/html; charset=utf-8"
        );
        let id = received(&mut b, raw(&header, &long_table(rows)), &subject).await;
        for from in [forward(id), ComposeFrom::EditAsNew { message_id: id }] {
            match start(&b, from).await {
                Ok(d) => {
                    let text = d.quote_html.as_ref().unwrap_or(&d.html);
                    assert!(fits && text.contains(END), "{subject} {:?}", d.kind);
                }
                Err(e) => assert!(!fits && e.kind == ErrorKind::Quota, "{subject}: {e:?}"),
            }
        }
        // What an answer quotes need not be complete, and as a file everything is there.
        for from in [reply(id), enclose(id)] {
            start(&b, from).await.unwrap();
        }
    }
}

// ── What strangers can do ──

#[tokio::test]
async fn hostile_originals_are_answered_in_time() {
    let people: String = (0..100_000)
        .map(|n| format!("p{n}@example.org,\n "))
        .collect();
    let deep = "<div>".repeat(200_000) + "deep";
    let long = "<p>All work and no play makes Jack a dull boy.</p>\n".repeat(600_000);
    let nested = (0..200).fold("x".to_owned(), |inner, n| {
        format!("--b{n}\nContent-Type: message/rfc822\n\nSubject: {n}\nContent-Type: multipart/mixed; boundary=b{}\n\n{inner}\n--b{n}--", n + 1)
    });
    let not_a_picture = raw_part(
        "image/png",
        "Content-ID: <logo@example.org>\nContent-Disposition: inline",
        b"<script>x()</script>",
    );
    let html = "Content-Type: text/html; charset=utf-8";
    for (n, (what, header, body)) in [
        (
            "many people",
            format!("To: {people}me@example.com\nContent-Type: text/plain"),
            "x".to_owned(),
        ),
        ("deep", html.to_owned(), deep),
        ("long", html.to_owned(), long),
        (
            "nested",
            "Content-Type: multipart/mixed; boundary=b199".to_owned(),
            nested,
        ),
        (
            "no picture",
            "Content-Type: multipart/related; boundary=r".to_owned(),
            format!(
                "--r\n{html}\n\n<img src=\"cid:logo@example.org\">\n--r\n{not_a_picture}\n--r--"
            ),
        ),
        ("nothing", String::new(), String::new()),
        (
            "not a type",
            "Content-Type: \u{fffd}\u{0}/;;;===\nContent-Transfer-Encoding: rot13".to_owned(),
            "x".into(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let header = format!(
            "From: ann@example.org\nSubject: Hostile {n}\nMessage-ID: <h{n}@e>\nMIME-Version: 1.0\n{header}"
        );
        // Copies of these drafts would be on their way for a while.
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let id = received(&mut b, raw(&header, &body), &format!("Hostile {n}")).await;
        for from in [reply(id), reply_all(id), forward(id), enclose(id)] {
            let started = Instant::now();
            let d = start(&b, from.clone()).await;
            // Seconds on a machine that has time. Whatever takes longer the longer it is would take hours.
            assert!(
                started.elapsed() < Duration::from_secs(300),
                "{what} {from:?}: {:?}",
                started.elapsed()
            );
            let Ok(mut d) = d else {
                let is_all = matches!(from, ComposeFrom::Reply { all: true, .. });
                assert!(
                    matches!(from, ComposeFrom::Forward { .. }) || is_all && what == "many people",
                    "{what} {from:?}: {d:?}"
                );
                continue;
            };
            assert!(d.to.len() + d.cc.len() <= 2000, "{what}");
            let quote = d.quote_html.as_ref().map_or(0, String::len);
            assert!(quote < 32 << 20, "{what} {quote}");
            save(&b, &mut d).await;
        }
    }
}
