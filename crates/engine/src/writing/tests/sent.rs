//! A draft on its way out. Its copy leaves Drafts on the server, and is there again if the user thinks better of it.

use crate::outbox;
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::writing::draft_discard;
use crate::writing::testing::{empty, paste, person, quiet, raw_of, save, uploaded};
use pr_types::api::{Draft, DraftRef, OutboxRef, SendReq};
use pr_types::{ErrorKind, MailboxRole};
use std::sync::Arc;
use tokio::sync::Notify;

fn undo_period(b: &mut Bench, seconds: u32) {
    b.settings.undo_send_secs = seconds;
    b.session.set_settings(b.settings.clone());
}

async fn send(b: &Bench, draft: &Draft) -> OutboxRef {
    let req = SendReq {
        draft: draft.clone(),
        send_at: None,
        archive: false,
        reveal_files: false,
    };
    let sent = outbox::send(&b.session, req).await.unwrap();
    OutboxRef {
        outbox_id: sent.outbox_id,
    }
}

async fn until_drafts_are_empty(b: &Bench) {
    let is_empty = || b.server.messages("Drafts").is_empty();
    b.until("nothing is left in Drafts", || async { is_empty() })
        .await;
    quiet(b).await;
    assert!(is_empty(), "it came back");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_sent_leaves_drafts_and_comes_back_with_undo() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        undo_period(&mut b, 3600);
        let mut d = empty(&b).await;
        d.bcc = vec![person("Dora", "dora@example.org")];
        paste(&b, &d, "plan.txt", b"the plan").await;
        save(&b, &mut d).await;
        uploaded(&mut b, d.id).await;
        // Only the composer has the last words.
        d.html = "<div>At <b>two</b>?</div>".into();
        let on_its_way = send(&b, &d).await;
        until_drafts_are_empty(&b).await;

        b.restart().await;
        let d = outbox::cancel(&b.session, on_its_way).await.unwrap();
        assert!(d.html.contains("two"), "{d:?}");
        assert_eq!((d.attachments.len(), d.bcc.len()), (1, 1));
        let copy = uploaded(&mut b, d.id).await;
        let raw = raw_of(&b.server, &copy);
        for word in [
            "<b>two</b>",
            "plan.txt",
            "\r\nBcc: Dora <dora@example.org>\r\n",
        ] {
            assert!(raw.contains(word), "{word} in {raw}");
        }
        assert!(b.server.submitted().is_empty());

        undo_period(&mut b, 0);
        send(&b, &d).await;
        b.until("it is sent", || async { b.server.submitted().len() == 1 })
            .await;
        until_drafts_are_empty(&b).await;
        let gone = b.session.store.draft(d.id).await.unwrap_err();
        assert_eq!(gone.kind, ErrorKind::NotFound);
        let all = b.server.submitted();
        let [sent] = &all[..] else {
            panic!("sent twice")
        };
        let raw = String::from_utf8_lossy(&sent.raw);
        assert!(
            raw.contains("<b>two</b>") && raw.contains("plan.txt"),
            "{raw}"
        );
        assert!(!raw.contains("dora"), "{raw}");
        assert_eq!(
            sent.envelope.rcpt_to,
            ["ann@example.org", "dora@example.org"]
        );
    }
}

/// The server may have it already, or get it only now. Nobody goes on with something that was sent or thrown away.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_is_on_its_way_does_not_stay() {
    for style in [Style::Folders, Style::Labels] {
        for n in 0..12 {
            let (has_older, is_sent) = (n % 2 > 0, n % 4 > 1);
            let what = format!("{style:?} {n}");
            let mut b = Bench::new(FakeServer::new(style)).await;
            undo_period(&mut b, 0);
            let mut d = empty(&b).await;
            if has_older {
                save(&b, &mut d).await;
                uploaded(&mut b, d.id).await;
            }
            let gate = Arc::new(Notify::new());
            let fault = match n / 4 {
                0 => Fault::Hold(gate.clone()),
                1 => Fault::After(ErrorKind::Network),
                _ => Fault::Before(ErrorKind::Network),
            };
            let before = b.server.count(Call::Apply);
            b.server.fault(Call::Apply, fault);
            d.html = "<div>At <b>two</b>?</div>".into();
            save(&b, &mut d).await;
            b.until("the copy is on its way", || async {
                b.server.count(Call::Apply) > before
            })
            .await;
            if is_sent {
                send(&b, &d).await;
            } else {
                draft_discard(&b.session, DraftRef { draft_id: d.id })
                    .await
                    .unwrap();
            }
            gate.notify_one();
            b.until("it is sent", || async {
                b.server.submitted().len() == usize::from(is_sent)
            })
            .await;
            until_drafts_are_empty(&b).await;
            let rows = b.list(b.role(MailboxRole::Drafts)).await;
            assert!(rows.is_empty(), "{what}: {rows:?}");
            let sent = b.server.messages("Sent").len();
            assert!(sent <= 1, "{what}");
        }
    }
}
