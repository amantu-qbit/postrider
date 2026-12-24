//! From the composer into the outbox.

use super::*;
use pr_store::NewAttachment;
use pr_types::{ErrorKind, Flags, IdentityId, MailboxRole};
use std::time::Instant;
use tokio::io::AsyncWriteExt;

#[test]
fn a_message_goes_out_when_it_can_no_longer_be_taken_back() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let mut ears = Ears::of(&mut b);
            let before = b.session.now();
            let mut d = draft(&b, &[ANN, BOB], "Lunch").await;
            d.bcc = people(&["boss@example.org"]);
            let res = send(&b.session, request(d)).await.unwrap();
            assert!(
                (before + 10..=before + 12).contains(&res.undo_until),
                "{res:?}"
            );
            let i = item(&b, res.outbox_id).await.unwrap();
            assert_eq!(
                (i.state, i.send_at),
                (OutboxState::Scheduled, res.undo_until)
            );
            assert_eq!((i.thread_id, i.subject.as_str()), (res.thread_id, "Lunch"));

            pass(&b, 8);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(b.server.count(Call::Submit), 0, "{style:?}");
            pass(&b, 4);
            at_rest(&b).await;

            let all = b.server.submitted();
            assert_eq!(all.len(), 1);
            let (envelope, raw) = (&all[0].envelope, String::from_utf8_lossy(&all[0].raw));
            assert_eq!(envelope.mail_from, "me@example.com");
            assert_eq!(envelope.rcpt_to, [ANN, BOB, "boss@example.org"]);
            assert!(!raw.contains("boss@") && !raw.to_lowercase().contains("\nbcc"));
            // The user can see in Sent whom they have written to.
            assert_eq!(b.server.subjects("Sent"), ["Lunch"]);
            let copy = b.server.messages("Sent").remove(0);
            assert!(copy.flags.contains(Flags::SEEN));
            let raw = b.server.raw(copy.id).unwrap();
            assert!(String::from_utf8_lossy(&raw).contains("\r\nBcc: boss@example.org\r\n"));
            assert_eq!(b.subjects(b.role(MailboxRole::Sent)).await, ["Lunch"]);
            assert!(ears.all().await.is_empty());
        }
    });
}

#[test]
fn every_state_on_the_way_is_told() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
        let id = sent(&b, &[ANN], "Lunch").await;
        let state = |e: &AppEvent| match e {
            AppEvent::Outbox { item } if item.id == id => Some(item.state),
            _ => None,
        };
        // One that is followed quickly by another may not be told at all, so nothing goes on before it is.
        assert_eq!(b.event("scheduled", state).await, OutboxState::Scheduled);
        pass(&b, 12);
        assert_eq!(b.event("sending", state).await, OutboxState::Sending);
        gate.notify_one();
        assert_eq!(b.event("sent", state).await, OutboxState::Sent);
    });
}

#[test]
fn what_cannot_be_sent_stays_a_draft() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let refused = async |d: Draft| send(&b.session, request(d)).await.unwrap_err();

        let nobody = draft(&b, &[], "a").await;
        assert_eq!(refused(nobody).await.kind, ErrorKind::Invalid);
        for nonsense in [
            "ann",
            "ann@",
            "ann@example.org\r\nBcc: x@y.z",
            "a b@example.org",
            "",
        ] {
            let mut d = draft(&b, &[ANN], "b").await;
            d.cc = people(&[nonsense]);
            let e = refused(d).await;
            assert_eq!(e.kind, ErrorKind::Invalid, "{nonsense:?}");
            assert!(!e.message.contains("ann"), "{e}");
        }
        let mut d = draft(&b, &[ANN], "c").await;
        d.identity_id = IdentityId(99);
        assert_eq!(refused(d).await.kind, ErrorKind::NotFound);
        let mut d = draft(&b, &[ANN], "d").await;
        d.account_id = AccountId(99);
        assert_eq!(refused(d).await.kind, ErrorKind::NotFound);
        let mut far = request(draft(&b, &[ANN], "e").await);
        // Milliseconds.
        far.send_at = Some(b.session.now() * 1000);
        assert_eq!(
            send(&b.session, far).await.unwrap_err().kind,
            ErrorKind::Invalid
        );

        assert!(list(&b.session).await.unwrap().is_empty());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(b.server.count(Call::Submit), 0);
    });
}

#[test]
fn nothing_is_sent_from_an_account_that_is_switched_off() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let d = draft(&b, &[ANN], "a").await;
        let off = pr_store::AccountSettings {
            enabled: Some(false),
            ..Default::default()
        };
        b.session.store.update_account(b.id, off).await.unwrap();
        let e = send(&b.session, request(d)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid);
        assert!(list(&b.session).await.unwrap().is_empty());
    });
}

#[test]
fn only_the_version_that_the_user_sees_is_sent() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let first = draft(&b, &[ANN], "one").await;
        let (saved, _) = b
            .session
            .store
            .save_draft(first.clone(), false)
            .await
            .unwrap();
        let first = Draft {
            rev: saved.rev,
            ..first
        };
        // On another device, or in another window.
        let other = Draft {
            subject: "two".into(),
            ..first.clone()
        };
        let (saved, _) = b
            .session
            .store
            .save_draft(other.clone(), false)
            .await
            .unwrap();
        let e = send(&b.session, request(first)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        assert!(list(&b.session).await.unwrap().is_empty());
        assert_eq!(
            b.session.store.draft(other.id).await.unwrap().subject,
            "two"
        );

        // What was typed since it was saved goes along.
        let last = Draft {
            rev: saved.rev,
            subject: "three".into(),
            ..other
        };
        send(&b.session, request(last)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["three"]);
    });
}

#[test]
fn what_was_encrypted_does_not_go_out_readable() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let store = &b.session.store;
        let mut d = draft(&b, &[ANN], "secret").await;
        d.quote_html = Some("<blockquote>the code is 1234</blockquote>".into());
        d.quote_encrypted = true;
        let (saved, _) = store.save_draft(d.clone(), false).await.unwrap();
        // The composer has forgotten about it.
        let forgetful = Draft {
            rev: saved.rev,
            quote_encrypted: false,
            ..d
        };
        let e = send(&b.session, request(forgetful)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Crypto, "{e}");

        let d = draft(&b, &[ANN], "secret file").await;
        let (saved, _) = store.save_draft(d.clone(), false).await.unwrap();
        let mut file = store.create_file().unwrap();
        file.write_all(b"the code is 1234").await.unwrap();
        let file = file.finish(false).await.unwrap();
        let about = NewAttachment {
            name: "code.txt".into(),
            mime: "text/plain".into(),
            was_encrypted: true,
            ..Default::default()
        };
        store.attach(d.id, about, file).await.unwrap();
        let d = Draft {
            rev: saved.rev,
            ..d
        };
        let mut req = request(d);
        let e = send(&b.session, req.clone()).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Crypto, "{e}");
        assert!(!e.message.contains("code"));
        assert!(list(&b.session).await.unwrap().is_empty());

        // Unless the user was asked and wants just that.
        req.reveal_files = true;
        send(&b.session, req).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["secret file"]);
    });
}

#[test]
fn pressing_the_key_twice_sends_one_message() {
    run(async {
        for _ in 0..10 {
            let b = hasty(FakeServer::new(Style::Folders)).await;
            let req = request(draft(&b, &[ANN], "Lunch").await);
            let (first, second) =
                tokio::join!(send(&b.session, req.clone()), send(&b.session, req.clone()));
            assert_eq!(first.unwrap(), second.unwrap());
            // Somewhat later it is too late to say that it was sent, but not to send it twice.
            let late = send(&b.session, req).await.unwrap_err();
            assert_eq!(late.kind, ErrorKind::Conflict, "{late}");
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["Lunch"]);
        }
    });
}

#[test]
fn a_request_that_is_dropped_leaves_a_draft_or_a_message() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let whole = Instant::now();
        sent(&b, &[ANN], "whole").await;
        let whole = whole.elapsed();
        let mut all = Vec::new();
        for n in 0..40 {
            let d = draft(&b, &[ANN], &format!("n {n}")).await;
            let (saved, _) = b.session.store.save_draft(d.clone(), false).await.unwrap();
            let d = Draft {
                rev: saved.rev,
                ..d
            };
            let patience = whole.mul_f64(f64::from(n) / 25.0);
            let res = tokio::time::timeout(patience, send(&b.session, request(d.clone()))).await;
            if let Ok(res) = res {
                res.unwrap();
                assert!(b.session.store.draft(d.id).await.is_err(), "{n}");
            }
            all.push((d.id, d.subject));
        }
        // The last step goes on without those who have asked for it.
        b.until("each is either a draft or a message", || async {
            let mut expected = vec!["whole".to_owned()];
            for (id, subject) in &all {
                if b.session.store.draft(*id).await.is_err() {
                    expected.push(subject.clone());
                }
            }
            let mut got = subjects(&b.server);
            got.sort();
            expected.sort();
            got == expected
        })
        .await;
        at_rest(&b).await;
        let got = subjects(&b.server);
        let once: std::collections::BTreeSet<_> = got.iter().collect();
        assert_eq!(once.len(), got.len(), "{got:?}");
        println!("{} of 40 were sent", got.len() - 1);
    });
}

#[test]
fn a_message_that_is_too_large_is_refused_before_the_user_goes_away() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders).with(|o| o.max_size = 3_200_000)).await;
        let large = |megabytes: usize| "word ".repeat(megabytes * 100_000);
        let mut d = draft(&b, &[ANN], "large").await;
        d.plain_text = true;
        d.html = format!("<div>{}</div>", large(7));
        let e = send(&b.session, request(d.clone())).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Quota);
        assert!(
            e.message.contains(" MB") && e.message.ends_with("at most 3.2 MB"),
            "{e}"
        );
        assert!(b.session.store.draft(d.id).await.is_ok(), "nothing is lost");
        let asked = b.server.count(Call::Ready);
        assert_eq!(asked, 1);

        // Known by now, and also after a restart without a connection.
        b.server.offline(true);
        b.restart().await;
        let e = send(&b.session, request(d.clone())).await.unwrap_err();
        assert_eq!(
            e.kind,
            ErrorKind::Conflict,
            "it was saved with another number: {e}"
        );
        let d = b.session.store.draft(d.id).await.unwrap();
        let e = send(&b.session, request(d)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Quota, "{e}");
        assert_eq!(b.server.count(Call::Submit), 0);
    });
}

#[test]
fn a_scheduled_message_goes_out_at_its_time_and_bears_it() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
        let at = b.session.now() + 5 * HOUR;
        let mut req = request(draft(&b, &[ANN], "later").await);
        req.send_at = Some(at);
        let res = send(&b.session, req).await.unwrap();
        assert_eq!(res.undo_until, at);
        // The program may end in between.
        b.restart().await;
        pass(&b, 5 * HOUR - 100);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(state(&b, res.outbox_id).await, Some(OutboxState::Scheduled));
        assert_eq!(b.server.count(Call::Submit), 0);
        pass(&b, 101);
        at_rest(&b).await;
        let raw = b.server.submitted().remove(0).raw;
        assert_eq!(pr_mime::parse_headers(&raw).date, Some(at));
    });
}

#[test]
fn an_answer_archives_the_conversation_and_marks_what_it_answers() {
    run(async {
        for (kind, flag) in [
            (DraftKind::Reply, Flags::ANSWERED),
            (DraftKind::Forward, Flags::FORWARDED),
        ] {
            let b = Bench::new(FakeServer::new(Style::Folders)).await;
            b.server.deliver(
                "INBOX",
                crate::testing::server::mail("Ann <ann@example.org>", "Lunch?", "At one?"),
            );
            settled(&b).await;
            let row = b.row("Lunch?").await.unwrap();
            let detail = b.session.store.thread(row.id).await.unwrap().detail;
            let mut d = draft(&b, &[ANN], "Re: Lunch?").await;
            (d.kind, d.related, d.thread_id) = (kind, Some(detail.messages[0].id), Some(row.id));
            let mut req = request(d);
            req.archive = true;
            let res = send(&b.session, req).await.unwrap();
            assert_eq!(res.thread_id, row.id);
            assert!(b.inbox().await.is_empty(), "at once");
            assert!(
                b.server
                    .messages("INBOX")
                    .iter()
                    .all(|m| !m.flags.contains(flag))
            );
            pass(&b, 12);
            at_rest(&b).await;
            assert!(
                b.server.messages("Archive")[0].flags.contains(flag),
                "{kind:?}"
            );
            // The answer is in the same conversation.
            let detail = b.session.store.thread(row.id).await.unwrap().detail;
            assert_eq!(detail.messages.len(), 2);
            assert!(detail.messages.iter().all(|m| m.outbox.is_none()));
        }
    });
}

#[test]
fn whoever_was_written_to_is_suggested_from_then_on() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        sent(&b, &[ANN], "Lunch").await;
        at_rest(&b).await;
        let found = b.session.store.suggest_people("ann", 5).await.unwrap();
        assert!(found.iter().any(|c| c.email == ANN), "{found:?}");
    });
}
