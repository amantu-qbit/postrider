//! Sent messages that are used again, and drafts of other programs.

use super::*;
use crate::testing::server::Seen;
use crate::writing::testing::{PNG, paste, quiet, raw_of, raw_part, shared, uploaded};
use crate::writing::{draft_discard, draft_save};
use pr_types::api::{DraftRef, SaveDraftReq};
use pr_types::{Flags, ThreadId};

fn edit_as_new(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::EditAsNew { message_id }
}

fn go_on(message_id: MessageId) -> ComposeFrom {
    ComposeFrom::Continue { message_id }
}

/// As another program would have written it.
fn written(subject: &str, id: &str, more: &str) -> String {
    let picture = raw_part(
        "image/png",
        "Content-ID: <cat@phone>\nContent-Disposition: inline; filename=cat.png",
        PNG,
    );
    let file = raw_part(
        "text/plain",
        "Content-Disposition: attachment; filename=\"notes.txt\"",
        b"the notes",
    );
    raw(
        &format!(
            "From: Me <me@example.com>\nTo: Ann <ann@example.org>\nCc: cid@example.org\nBcc: dora@example.org\n\
             Subject: {subject}\nMessage-ID: <{id}>\nDate: Wed, 23 Dec 2026 09:00:00 +0000\n{more}\
             MIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=m"
        ),
        &format!(
            "--m\nContent-Type: multipart/related; boundary=r\n\n--r\nContent-Type: text/html; charset=utf-8\n\n\
             <div>My <b>text</b> <img src=\"cid:cat@phone\"></div><br><div class=\"gmail_quote\">\
             <div class=\"gmail_attr\">On Monday Ann wrote:</div><blockquote class=\"gmail_quote\">Her text</blockquote>\
             </div>\n--r\n{picture}\n--r--\n--m\n{file}\n--m--\n"
        ),
    )
}

async fn left_in_drafts(b: &mut Bench, raw: String, subject: &str) -> (MessageId, ThreadId) {
    let n = b.server.deliver("Drafts", raw);
    b.server.flag(n, Flags::DRAFT | Flags::SEEN, Flags::empty());
    b.settled().await;
    let row = b
        .list(b.role(MailboxRole::Drafts))
        .await
        .into_iter()
        .find(|t| t.subject == subject)
        .unwrap();
    let all = b.session.store.thread(row.id).await.unwrap().messages;
    (
        all.iter()
            .rev()
            .find(|m| m.flags.contains(Flags::DRAFT))
            .unwrap()
            .id,
        row.id,
    )
}

fn check(d: &Draft) {
    let show = |l: &[pr_types::Address]| {
        l.iter()
            .map(|a| a.email.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    assert_eq!(
        [show(&d.to), show(&d.cc), show(&d.bcc)],
        ["ann@example.org", "cid@example.org", "dora@example.org"]
    );
    assert!(
        d.html.contains("My <b>text</b>") && !d.html.contains("Her text"),
        "{}",
        d.html
    );
    assert!(d.quote_html.as_deref().unwrap().contains("Her text"));
    let mut files: Vec<_> = d
        .attachments
        .iter()
        .map(|a| (a.name.as_str(), a.content_id.is_some()))
        .collect();
    files.sort();
    assert_eq!(files, [("cat.png", true), ("notes.txt", false)]);
    let cat = d.attachments.iter().find(|a| a.name == "cat.png").unwrap();
    assert!(
        d.html
            .contains(&format!("cid:{}\"", cat.content_id.as_deref().unwrap())),
        "{}",
        d.html
    );
    assert!(cat.preview_url.is_some());
}

#[tokio::test]
async fn a_sent_message_is_used_again() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        sign_with(&b, "Me").await;
        b.server.deliver(
            "Sent",
            written("Offer", "1@phone", "In-Reply-To: <0@example.org>\n"),
        );
        b.settled().await;
        let row = b.row("Offer").await.unwrap();
        let id = b.session.store.thread(row.id).await.unwrap().messages[0].id;
        let mut d = start(&b, edit_as_new(id)).await.unwrap();
        check(&d);
        assert_eq!((d.kind, d.subject.as_str()), (DraftKind::New, "Offer"));
        assert_eq!(
            (d.related, d.thread_id, d.on_server),
            (None, None, false),
            "it is a message of its own"
        );
        assert!(
            !d.html.contains("pr-signature"),
            "it has the signature that it was sent with"
        );
        save(&b, &mut d).await;
        assert_ne!(d.thread_id, Some(row.id));
        assert_eq!(b.server.messages("Sent").len(), 1);
    }
}

#[tokio::test]
async fn opening_a_draft_of_another_program_changes_nothing() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, thread) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let before = b.server.messages("Drafts");
        let d = start(&b, go_on(id)).await.unwrap();
        check(&d);
        assert_eq!((d.rev, d.thread_id, d.on_server), (0, Some(thread), true));
        quiet(&b).await;
        assert_eq!(b.server.messages("Drafts"), before);
        assert_eq!(stored_drafts(&b).await, ["Offer"]);

        // Once more, because the first composer was closed. Its first save takes the place of the message.
        let mut d = start(&b, go_on(id)).await.unwrap();
        d.html = "<div>My new text</div>".into();
        save(&b, &mut d).await;
        assert_eq!(d.thread_id, Some(thread));
        let m = uploaded(&mut b, d.id).await;
        assert_eq!(b.server.messages("Drafts").len(), 1, "{style:?}");
        assert!(raw_of(&b.server, &m).contains("My new text"));
        assert_eq!(stored_drafts(&b).await.len(), 1);
    }
}

#[tokio::test]
async fn our_own_copy_is_our_draft() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let mut d = crate::writing::testing::empty(&b).await;
    let a = paste(&b, &d, "a.txt", b"a").await;
    save(&b, &mut d).await;
    uploaded(&mut b, d.id).await;
    let boxes = b.session.store.stored_mailboxes(b.id).await.unwrap();
    let drafts = boxes
        .iter()
        .find(|m| m.remote.role == Some(MailboxRole::Drafts))
        .unwrap()
        .id;
    let all = b
        .session
        .store
        .messages_after(None, Some(drafts), MessageId(0), 10)
        .await
        .unwrap();
    let [id] = all[..] else { panic!("{all:?}") };
    let same = start(&b, go_on(id)).await.unwrap();
    assert_eq!(
        (same.id, same.rev, same.html, same.attachments),
        (d.id, d.rev, d.html, vec![a])
    );
}

#[tokio::test]
async fn a_draft_that_goes_away_while_it_is_open() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let d = start(&b, go_on(id)).await.unwrap();
        b.server.delete(b.server.messages("Drafts")[0].id);
        b.settled().await;
        let req = |force| SaveDraftReq {
            draft: d.clone(),
            force,
        };
        let e = draft_save(&b.session, req(false)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict, "{style:?} {e:?}");
        // The user wants it all the same.
        draft_save(&b.session, req(true)).await.unwrap();
        uploaded(&mut b, d.id).await;
        assert_eq!(b.server.subjects("Drafts"), ["Offer"]);
    }
}

#[tokio::test]
async fn a_draft_of_another_device_that_was_only_looked_at_stays() {
    for style in [Style::Folders, Style::Labels] {
        for refused in [false, true] {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
            let d = start(&b, go_on(id)).await.unwrap();
            let a = paste(&b, &d, "a.txt", b"a").await;
            if refused {
                // The store has made it the draft of that message by then.
                let mut draft = d.clone();
                draft.rev = 7;
                let force = false;
                let e = draft_save(&b.session, SaveDraftReq { draft, force });
                assert_eq!(e.await.unwrap_err().kind, ErrorKind::Conflict);
            }
            let done = draft_discard(&b.session, DraftRef { draft_id: d.id })
                .await
                .unwrap();
            assert_eq!((done.count, done.undo), (0, None));
            for a in d.attachments.iter().chain([&a]) {
                let file = b.session.store.draft_file(d.id, &a.id).await;
                assert_eq!(file.err().map(|e| e.kind), Some(ErrorKind::NotFound));
            }
            b.settled().await;
            assert_eq!(b.server.subjects("Drafts"), ["Offer"], "{style:?}");
            assert!(b.server.subjects("Trash").is_empty(), "{style:?}");
            // And it can be opened again.
            let again = start(&b, go_on(id)).await.unwrap();
            assert_eq!(again.subject, "Offer");
        }
    }
}

#[tokio::test]
async fn a_draft_of_another_device_can_be_thrown_away() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let draft = start(&b, go_on(id)).await.unwrap();
        let draft_id = draft.id;
        // First it becomes one of ours, so that it can come back as a whole.
        draft_save(&b.session, SaveDraftReq { draft, force: true })
            .await
            .unwrap();
        let done = draft_discard(&b.session, DraftRef { draft_id })
            .await
            .unwrap();
        assert_eq!(done.count, 1);
        b.settled().await;
        assert!(b.server.subjects("Drafts").is_empty(), "{style:?}");
        b.undo(done.undo.unwrap()).await;
        uploaded(&mut b, draft_id).await;
        assert_eq!(b.server.subjects("Drafts"), ["Offer"], "{style:?}");
    }
}

#[tokio::test]
async fn an_answer_that_was_begun_elsewhere_stays_one() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let mail = raw(
        "From: ann@example.org\nTo: me@example.com\nSubject: Offer\nMessage-ID: <0@example.org>",
        "Her text",
    );
    let first = received(&mut b, mail, "Offer").await;
    let answer = written(
        "Re: Offer",
        "1@phone",
        "In-Reply-To: <0@example.org>\nReferences: <0@example.org>\n",
    );
    let n = b.server.deliver("Drafts", answer);
    b.server.flag(n, Flags::DRAFT | Flags::SEEN, Flags::empty());
    b.settled().await;
    let thread = b.session.store.message(first).await.unwrap().thread_id;
    let all = b.session.store.thread(thread).await.unwrap().messages;
    let id = all
        .iter()
        .find(|m| m.flags.contains(Flags::DRAFT))
        .unwrap()
        .id;
    let mut d = start(&b, go_on(id)).await.unwrap();
    assert_eq!((d.kind, d.related), (DraftKind::ReplyAll, Some(first)));
    d.html = "<div>changed</div>".into();
    save(&b, &mut d).await;
    let m = uploaded(&mut b, d.id).await;
    let raw = raw_of(&b.server, &m);
    assert!(raw.contains("In-Reply-To: <0@example.org>"), "{raw}");
}

// ── Two devices with this program ──

async fn copies(server: &FakeServer) -> Vec<String> {
    server
        .messages("Drafts")
        .iter()
        .map(|m: &Seen| raw_of(server, m))
        .collect()
}

async fn draft_here(b: &Bench) -> MessageId {
    let row = b.list(b.role(MailboxRole::Drafts)).await.remove(0);
    b.session
        .store
        .thread(row.id)
        .await
        .unwrap()
        .messages
        .last()
        .unwrap()
        .id
}

#[tokio::test]
async fn a_draft_wanders_between_two_devices() {
    for style in [Style::Folders, Style::Labels] {
        let server = shared(style);
        let mut a = Bench::new(server.clone()).await;
        let mut b = Bench::new(server.clone()).await;
        let mut d = crate::writing::testing::empty(&a).await;
        paste(&a, &d, "plan.txt", b"the plan").await;
        save(&a, &mut d).await;
        uploaded(&mut a, d.id).await;
        b.settled().await;

        let mut there = start(&b, go_on(draft_here(&b).await)).await.unwrap();
        assert_eq!(
            (there.html.as_str(), there.attachments.len()),
            (d.html.as_str(), 1),
            "{style:?}"
        );
        there.html = "<div>from the second device</div>".into();
        save(&b, &mut there).await;
        uploaded(&mut b, there.id).await;
        a.until("the first device lets go of its version", || async {
            a.session.store.draft(d.id).await.is_err()
        })
        .await;
        quiet(&a).await;
        a.settled().await;

        let mut back = start(&a, go_on(draft_here(&a).await)).await.unwrap();
        assert_eq!(back.html, there.html, "{style:?}");
        back.html = "<div>and back again</div>".into();
        save(&a, &mut back).await;
        uploaded(&mut a, back.id).await;
        quiet(&b).await;
        b.settled().await;
        let all = copies(&server).await;
        assert!(
            all.len() == 1 && all[0].contains("and back again") && all[0].contains("plan.txt"),
            "{style:?} {all:?}"
        );
        assert_eq!(stored_drafts(&b).await.len(), 1);
    }
}

#[tokio::test]
async fn both_devices_write_at_the_same_time() {
    for style in [Style::Folders, Style::Labels] {
        for offline in [false, true] {
            let server = shared(style);
            let mut a = Bench::new(server.clone()).await;
            let mut b = Bench::new(server.clone()).await;
            let mut d = crate::writing::testing::empty(&a).await;
            save(&a, &mut d).await;
            uploaded(&mut a, d.id).await;
            b.settled().await;
            let mut there = start(&b, go_on(draft_here(&b).await)).await.unwrap();
            if offline {
                server.offline(true);
            }
            d.html = "<div>one way</div>".into();
            there.html = "<div>the other way</div>".into();
            let (one, two) = (d.clone(), there.clone());
            tokio::join!(
                async {
                    draft_save(
                        &a.session,
                        SaveDraftReq {
                            draft: one,
                            force: false,
                        },
                    )
                    .await
                    .unwrap()
                },
                async {
                    draft_save(
                        &b.session,
                        SaveDraftReq {
                            draft: two,
                            force: false,
                        },
                    )
                    .await
                    .unwrap()
                },
            );
            if offline {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                server.heal();
            }
            a.until("both ways are there", || async {
                let all = copies(&server).await.join("\n");
                all.contains("one way") && all.contains("the other way")
            })
            .await;
            quiet(&a).await;
            quiet(&b).await;
            a.settled().await;
            b.settled().await;
            let all = copies(&server).await;
            assert_eq!(
                all.len(),
                2,
                "{style:?} {offline}: nothing older is left {all:?}"
            );
            assert_eq!(stored(&a, d.id).await.html, "<div>one way</div>");
            assert_eq!(stored(&b, there.id).await.html, "<div>the other way</div>");
        }
    }
}
