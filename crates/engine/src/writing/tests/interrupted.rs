//! A request can be dropped wherever it waits, and the program can end at any moment. Whatever was going on is done
//! then, or was never begun.

use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::{
    PNG, empty, files, forward, idle, paste, quiet, raw, raw_of, raw_part, save, start, stored,
    swept_up, up_to_date,
};
use crate::writing::{draft_attach, draft_discard, draft_save, drafts, upload};
use pr_types::api::{AttachReq, AttachSource, ComposeFrom, Draft, DraftRef, SaveDraftReq};
use pr_types::{ErrorKind, Flags, MailboxRole, MessageId};
use std::pin::pin;
use std::task::Poll;

/// More than any of these requests waits. Those that are done earlier are done.
const STEPS: usize = 40;

/// Runs `work` until it has waited this often, and drops it then.
async fn dropped_after<T>(mut waits: usize, work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    std::future::poll_fn(|cx| match work.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending if waits == 0 => Poll::Ready(None),
        Poll::Pending => {
            waits -= 1;
            Poll::Pending
        }
    })
    .await
}

/// What was begun for somebody who is gone now is still done.
async fn done(b: &Bench) {
    // The tasks that do it get their turn first.
    tokio::task::yield_now().await;
    drop(b.session.writing.order.lock().await);
    drop(b.session.writing.entering.lock().await);
    b.session.store.reserve_draft().await.unwrap();
}

fn saving(d: &Draft) -> SaveDraftReq {
    SaveDraftReq {
        draft: d.clone(),
        force: false,
    }
}

#[tokio::test]
async fn a_save() {
    let b = idle().await;
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    let mut finished = false;
    for n in 0..STEPS {
        let before = stored(&b, d.id).await;
        let next = Draft {
            html: format!("<div>Version {n}</div>"),
            // Then a copy on the server has to go first.
            encrypt: !before.encrypt,
            ..before.clone()
        };
        let answer = dropped_after(n, draft_save(&b.session, saving(&next))).await;
        done(&b).await;
        let after = stored(&b, d.id).await;
        if after != before {
            assert_eq!((&after.html, after.encrypt), (&next.html, next.encrypt));
            assert_eq!(after.rev, before.rev + 1);
        }
        finished = answer.is_some_and(|d| d.unwrap().rev == after.rev);
    }
    assert!(finished, "{STEPS} steps are too few");
}

/// The first save of a draft that another program has begun takes the place of that message.
#[tokio::test]
async fn going_on_with_a_draft_of_another_program() {
    let server = FakeServer::new(Style::Folders);
    for n in 0..STEPS {
        let head =
            format!("From: Me <me@example.com>\nSubject: Plan {n}\nMessage-ID: <{n}@elsewhere>");
        let id = server.deliver("Drafts", raw(&head, "Old text"));
        server.flag(id, Flags::DRAFT | Flags::SEEN, Flags::empty());
    }
    let mut b = Bench::new(server).await;
    let boxes = b.session.store.stored_mailboxes(b.id).await.unwrap();
    let is_drafts = |m: &&pr_store::StoredMailbox| m.remote.role == Some(MailboxRole::Drafts);
    let mailbox = boxes.iter().find(is_drafts).unwrap().id;
    let ids = async |b: &Bench| {
        let store = &b.session.store;
        let all = store
            .messages_after(None, Some(mailbox), MessageId(0), 100)
            .await;
        all.unwrap()
    };
    let mut went_on = 0;
    for (n, message_id) in ids(&b).await.into_iter().enumerate() {
        let from = ComposeFrom::Continue { message_id };
        let mut d = start(&b, from).await.unwrap();
        d.html = "<div>New text</div>".into();
        let answer = dropped_after(n, draft_save(&b.session, saving(&d))).await;
        went_on += usize::from(answer.is_some());
    }
    assert!(went_on > 0 && went_on < STEPS, "{went_on}");
    b.restart().await;
    up_to_date(&b).await;
    quiet(&b).await;

    let there: Vec<String> = b
        .server
        .messages("Drafts")
        .iter()
        .map(|m| raw_of(&b.server, m))
        .collect();
    assert_eq!(there.len(), STEPS);
    for n in 0..STEPS {
        let one: Vec<_> = there
            .iter()
            .filter(|raw| raw.contains(&format!("Subject: Plan {n}\r\n")))
            .collect();
        assert_eq!(one.len(), 1, "Plan {n}");
    }
    let new = there.iter().filter(|raw| raw.contains("New text")).count();
    assert!(new >= went_on, "{new} of {went_on}");
    // Each of them can be opened, whatever has become of it.
    let shown = ids(&b).await;
    assert_eq!(shown.len(), STEPS);
    let mut new_here = 0;
    for message_id in shown {
        let d = start(&b, ComposeFrom::Continue { message_id })
            .await
            .unwrap();
        new_here += usize::from(d.html.contains("New text"));
    }
    assert_eq!(new_here, new);
}

/// Another device throws it away while it is open here: it is a conflict, and with `force` the text is stored.
#[tokio::test]
async fn going_on_with_a_draft_that_is_thrown_away_meanwhile() {
    let server = FakeServer::new(Style::Folders);
    let id = server.deliver(
        "Drafts",
        raw(
            "From: Me <me@example.com>\nSubject: Plan\nMessage-ID: <1@elsewhere>",
            "Old text",
        ),
    );
    server.flag(id, Flags::DRAFT | Flags::SEEN, Flags::empty());
    let mut b = Bench::new(server).await;
    let row = b.list(b.role(MailboxRole::Drafts)).await.remove(0);
    let message_id = b.session.store.thread(row.id).await.unwrap().messages[0].id;
    let mut d = start(&b, ComposeFrom::Continue { message_id })
        .await
        .unwrap();
    b.server.move_to(id, "Trash");
    b.until("it is in the trash", || async {
        b.list(b.role(MailboxRole::Trash)).await.len() == 1
    })
    .await;
    d.html = "<div>New text</div>".into();
    let e = draft_save(&b.session, saving(&d)).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict, "{e}");
    let force = SaveDraftReq {
        force: true,
        ..saving(&d)
    };
    draft_save(&b.session, force).await.unwrap();
    assert!(stored(&b, d.id).await.html.contains("New text"));
    b.settled().await;
    assert_eq!(b.server.messages("Drafts").len(), 1);
    assert_eq!(b.server.messages("Trash").len(), 1, "it stays there");
}

#[tokio::test]
async fn attaching() {
    let mut b = idle().await;
    let mut all = Vec::new();
    for n in 0..STEPS {
        let mut d = empty(&b).await;
        d.subject = format!("Plan {n}");
        save(&b, &mut d).await;
        let source = AttachSource::Bytes {
            name: "plan.txt".into(),
            mime: String::new(),
            base64: "dGhlIHBsYW4=".into(),
        };
        let req = AttachReq {
            draft_id: d.id,
            source,
            inline: false,
        };
        dropped_after(n, draft_attach(&b.session, req)).await;
        all.push(d);
    }
    done(&b).await;
    b.restart().await;
    up_to_date(&b).await;
    quiet(&b).await;
    let there: Vec<String> = b
        .server
        .messages("Drafts")
        .iter()
        .map(|m| raw_of(&b.server, m))
        .collect();
    assert_eq!(there.len(), STEPS);
    let mut attached = 0;
    for (n, d) in all.iter().enumerate() {
        let d = stored(&b, d.id).await;
        let raw = there
            .iter()
            .find(|raw| raw.contains(&format!("Subject: Plan {n}\r\n")))
            .unwrap();
        assert!(d.attachments.len() < 2);
        assert_eq!(raw.contains("plan.txt"), d.attachments.len() == 1, "{n}");
        for a in &d.attachments {
            let (_, file) = b.session.store.draft_file(d.id, &a.id).await.unwrap();
            assert_eq!(file.read_all(100).await.unwrap(), b"the plan");
            attached += 1;
        }
    }
    assert!(attached > 0 && attached < STEPS, "{attached}");
}

#[tokio::test]
async fn uploading() {
    for finish in [false, true] {
        let mut b = idle().await;
        for n in 0..STEPS {
            let mut d = empty(&b).await;
            d.subject = format!("Plan {n}");
            paste(&b, &d, "plan.txt", b"the plan").await;
            save(&b, &mut d).await;
            if finish {
                // All of them at once, as when the program ends.
                continue;
            }
            dropped_after(n, upload::upload(&b.session, d.id)).await;
            if n % 3 == 0 {
                d.html = "<div>Later</div>".into();
                let answer = draft_save(&b.session, saving(&d)).await;
                answer.unwrap();
            }
        }
        if finish {
            dropped_after(3 * STEPS, upload::finish(&b.session)).await;
        }
        done(&b).await;
        b.restart().await;
        up_to_date(&b).await;
        quiet(&b).await;
        let there: Vec<String> = b
            .server
            .messages("Drafts")
            .iter()
            .map(|m| raw_of(&b.server, m))
            .collect();
        assert_eq!(there.len(), STEPS);
        for n in 0..STEPS {
            let raw = there
                .iter()
                .find(|raw| raw.contains(&format!("Subject: Plan {n}\r\n")))
                .unwrap_or_else(|| panic!("Plan {n} is missing"));
            assert_eq!(raw.contains("Later"), !finish && n % 3 == 0, "{n}");
            assert!(raw.contains("plan.txt"));
        }
    }
}

#[tokio::test]
async fn discarding() {
    let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
    let mut all = Vec::new();
    for n in 0..STEPS {
        let mut d = empty(&b).await;
        d.subject = format!("Plan {n}");
        save(&b, &mut d).await;
        all.push(d);
    }
    quiet(&b).await;
    b.settled().await;
    assert_eq!(b.server.messages("Drafts").len(), STEPS);
    for (n, d) in all.iter().enumerate() {
        dropped_after(n, draft_discard(&b.session, DraftRef { draft_id: d.id })).await;
    }
    done(&b).await;
    b.restart().await;
    quiet(&b).await;
    b.settled().await;
    // Whatever was begun is finished. Only the first one may not even have begun.
    let mut left = 0;
    for d in &all {
        let is_here = drafts::stored(&b.session, d.id).await.unwrap().is_some();
        left += usize::from(is_here);
    }
    assert!(left <= 1, "{left}");
    assert_eq!(b.server.messages("Drafts").len(), left);
}

/// Files that were copied for a composer that nobody ever saw.
#[tokio::test]
async fn beginning_to_forward() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let part = |name: &str| {
        let header = format!("Content-Disposition: attachment; filename=\"{name}\"");
        raw_part("application/pdf", &header, &PNG.repeat(20))
    };
    let body = format!(
        "--x\nContent-Type: text/plain\n\nThree files\n--x\n{}\n--x\n{}\n--x\n{}\n--x--\n",
        part("1.pdf"),
        part("2.pdf"),
        part("3.pdf")
    );
    let head = "From: Ann <ann@example.org>\nSubject: Files\nMessage-ID: <f@x>\nMIME-Version: 1.0\n\
                Content-Type: multipart/mixed; boundary=x";
    let id = crate::writing::testing::received(&mut b, raw(head, &body), "Files").await;
    // Now everything that is kept of the message is here.
    let d = start(&b, forward(id)).await.unwrap();
    assert_eq!(d.attachments.len(), 3);
    b.restart().await;
    swept_up(&b).await;
    let before = files(&b);
    for n in 0..2 * STEPS {
        dropped_after(n, start(&b, forward(id))).await;
    }
    done(&b).await;
    assert!(files(&b) > before);
    b.restart().await;
    swept_up(&b).await;
    assert_eq!(files(&b), before, "nothing is left of them");
}
