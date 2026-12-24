//! Who hears that a message was read.

use super::encrypted::{encrypted, key, owns};
use super::*;
use crate::reading::send_receipt;
use pr_types::api::{MessageRef, ReceiptPolicy};
use pr_types::{ErrorKind, Flags};

/// `back` is where errors go, and where a receipt may go without a question.
fn wants_receipt(subject: &str, to: &str, back: &str) -> Bytes {
    mail(
        &format!("Return-Path: <{back}>\nSubject: {subject}\nDisposition-Notification-To: {to}"),
        &text("Did you get this?"),
    )
}

async fn receipt(b: &Bench, message_id: MessageId) -> Result<()> {
    send_receipt(&b.session, MessageRef { message_id }).await
}

#[test]
fn a_receipt_goes_out_once() {
    run(async {
        for style in BOTH {
            let mut b = with(
                style,
                [wants_receipt(
                    "In",
                    "Ann <ann@example.org>",
                    "bounces@example.org",
                )],
            )
            .await;
            alias(&b, "Sales", "sales@example.com").await;
            let m = message(&b, "In").await;
            assert_eq!(m.receipt_to.as_deref(), Some("ann@example.org"));
            let b_ref = &b;
            let all = futures(5, |_| receipt(b_ref, m.id)).await;
            assert!(all.iter().all(Result::is_ok));
            let mut out = posted(&b).await;
            assert_eq!(out.len(), 1);
            let (letter, sent) = out.pop().unwrap();
            // Whatever answers this has nowhere to send it.
            assert_eq!(letter.envelope.mail_from, "");
            assert_eq!(letter.envelope.rcpt_to, ["ann@example.org"]);
            assert_eq!(
                (letter.keep, letter.related),
                (false, Some((m.id, Flags::MDN_SENT)))
            );
            assert_eq!(sent.headers.from[0].email, "me@example.com");
            assert!(sent.headers.auto_submitted);
            assert_eq!(
                sent.headers.content_type.as_deref(),
                Some("multipart/report")
            );
            assert_eq!(message(&b, "In").await.receipt_to, None);
            // Also after a restart, although no server knows of it yet.
            b.restart().await;
            assert_eq!(message(&b, "In").await.receipt_to, None);
            receipt(&b, m.id).await.unwrap();
            assert!(posted(&b).await.is_empty());
        }
    });
}

/// Several of the same at once.
async fn futures<T, F: Future<Output = T>>(n: usize, f: impl Fn(usize) -> F) -> Vec<T> {
    let mut all: Vec<_> = (0..n).map(|i| Box::pin(f(i))).collect();
    let mut out = Vec::new();
    std::future::poll_fn(|cx| {
        all.retain_mut(|f| match f.as_mut().poll(cx) {
            std::task::Poll::Ready(t) => {
                out.push(t);
                false
            }
            std::task::Poll::Pending => true,
        });
        if all.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    out
}

#[test]
fn who_gets_a_receipt_without_a_question() {
    let ann = "ann@example.org";
    let from = |from: &str, subject: &str, to: &str, back: &str| {
        wants_receipt(&format!("{subject}\nFrom: {from}"), to, back)
    };
    let passed = |subject: &str, of: &str| {
        format!(
            "{subject}\n{}",
            verdict(&format!("dmarc=pass header.from={of}"))
        )
    };
    let failed = format!("Forged\n{}", verdict("dmarc=fail header.from=example.org"));
    // Where they lie, their flags, who would get the receipt, and whether it goes out by itself if the user
    // wants that.
    let (new, seen) = (Flags::empty(), Flags::SEEN);
    let cases = [
        (
            "Honest",
            "INBOX",
            new,
            wants_receipt("Honest", ann, ann),
            Some(ann),
            true,
        ),
        (
            "Capital",
            "INBOX",
            new,
            wants_receipt("Capital", "Ann <Ann@Example.org>", ann),
            Some(ann),
            true,
        ),
        (
            "Confirmed",
            "INBOX",
            new,
            wants_receipt(&passed("Confirmed", "example.org"), ann, ann),
            Some(ann),
            true,
        ),
        (
            "Elsewhere",
            "INBOX",
            new,
            wants_receipt("Elsewhere", "victim@example.net", ann),
            Some("victim@example.net"),
            false,
        ),
        (
            "Bounces",
            "INBOX",
            new,
            wants_receipt("Bounces", ann, "bounces+1@example.org"),
            Some(ann),
            false,
        ),
        (
            "Not the author",
            "INBOX",
            new,
            from("Tom <tom@corp.example>", "Not the author", ann, ann),
            Some(ann),
            false,
        ),
        (
            "No path",
            "INBOX",
            new,
            mail(
                "Subject: No path\nDisposition-Notification-To: ann@example.org",
                &text("x"),
            ),
            Some(ann),
            false,
        ),
        (
            "Empty path",
            "INBOX",
            new,
            wants_receipt("Empty path", ann, ""),
            Some(ann),
            false,
        ),
        (
            "Forged",
            "INBOX",
            new,
            wants_receipt(&failed, ann, ann),
            Some(ann),
            false,
        ),
        (
            "Junk",
            "Junk",
            new,
            wants_receipt("Junk", ann, ann),
            Some(ann),
            false,
        ),
        (
            "Read before",
            "INBOX",
            seen,
            wants_receipt("Read before", ann, ann),
            Some(ann),
            false,
        ),
        (
            "Two",
            "INBOX",
            new,
            wants_receipt("Two", "ann@example.org, victim@example.net", ann),
            None,
            false,
        ),
        (
            "Nobody asks",
            "INBOX",
            new,
            mail(
                "Return-Path: <ann@example.org>\nSubject: Nobody asks",
                &text("x"),
            ),
            None,
            false,
        ),
        (
            "Declined elsewhere",
            "INBOX",
            Flags::MDN_SENT,
            wants_receipt("Declined elsewhere", ann, ann),
            None,
            false,
        ),
        (
            "Mine",
            "Sent",
            seen,
            from(
                "Me <me@example.com>",
                "Mine",
                "me@example.com",
                "me@example.com",
            ),
            None,
            false,
        ),
        (
            "Mine, from elsewhere",
            "INBOX",
            new,
            from(
                "Me <me@example.com>",
                &passed("Mine, from elsewhere", "example.com"),
                "me@example.com",
                "me@example.com",
            ),
            None,
            false,
        ),
    ];
    run(async move {
        for style in BOTH {
            let server = FakeServer::new(style);
            for (_, folder, flags, raw, ..) in &cases {
                let id = server.deliver(folder, raw.clone());
                server.flag(id, *flags, Flags::empty());
            }
            let b = Bench::new(server).await;
            checks_senders(&b);
            let offered = async |subject| {
                message(&b, subject)
                    .await
                    .receipt_to
                    .map(|a| a.to_lowercase())
            };
            for (subject, .., to, by_itself) in &cases {
                let what = format!("{style:?} {subject}");
                for policy in [
                    ReceiptPolicy::Never,
                    ReceiptPolicy::Ask,
                    ReceiptPolicy::Always,
                ] {
                    set(&b, |s| s.send_read_receipts = policy);
                    let asks = policy == ReceiptPolicy::Ask
                        || policy == ReceiptPolicy::Always && !by_itself;
                    assert_eq!(
                        offered(subject).await.as_deref(),
                        to.filter(|_| asks),
                        "{what}, {policy:?}"
                    );
                }
                confirmed(&b, subject).await;
                assert_eq!(posted(&b).await.len(), usize::from(*by_itself), "{what}");
                assert_eq!(
                    offered(subject).await.as_deref(),
                    to.filter(|_| !by_itself),
                    "{what}, when it was read"
                );
                if *by_itself {
                    // The flag comes to the store a moment after the receipt is out.
                    let id = message(&b, subject).await.id;
                    b.until("the receipt is noted", || async {
                        let m = b.session.store.message(id).await.unwrap();
                        m.flags.contains(Flags::MDN_SENT)
                    })
                    .await;
                }
                confirmed(&b, subject).await;
                assert!(posted(&b).await.is_empty(), "{what}, read again");
                // The user has decided.
                if let Some(to) = to.filter(|_| !by_itself) {
                    receipt(&b, message(&b, subject).await.id).await.unwrap();
                    let sent = posted(&b).await.pop().unwrap().0.envelope.rcpt_to;
                    assert_eq!(sent, [to], "{what}");
                    assert_eq!(offered(subject).await, None, "{what}, when it was answered");
                }
            }
        }
    });
}

#[test]
fn reading_says_nothing_to_anybody_unless_the_settings_do() {
    run(async {
        for policy in [ReceiptPolicy::Ask, ReceiptPolicy::Never] {
            let b = with(
                Style::Folders,
                [wants_receipt("In", "ann@example.org", "ann@example.org")],
            )
            .await;
            set(&b, |s| s.send_read_receipts = policy);
            confirmed(&b, "In").await;
            assert!(posted(&b).await.is_empty());
            // It was read before the user had other wishes, so this is not the moment to confirm it.
            set(&b, |s| s.send_read_receipts = ReceiptPolicy::Always);
            assert_eq!(
                message(&b, "In").await.receipt_to.as_deref(),
                Some("ann@example.org")
            );
            confirmed(&b, "In").await;
            assert!(posted(&b).await.is_empty(), "{policy:?}");
        }
    });
}

#[test]
fn a_receipt_that_cannot_go_out_by_itself_is_offered() {
    run(async {
        // No server would take mail for this address.
        let nobody = "ann@example..org";
        let mut b = with(Style::Folders, [mail(&format!("From: {nobody}\nReturn-Path: <{nobody}>\nSubject: In\nDisposition-Notification-To: {nobody}"), &text("x"))]).await;
        set(&b, |s| s.send_read_receipts = ReceiptPolicy::Always);
        let m = message(&b, "In").await;
        assert_eq!(m.receipt_to, None);
        b.settled().await;
        confirmed(&b, "In").await;
        b.event("the conversation has changed", |e| {
            matches!(e, AppEvent::ThreadsChanged { .. }).then_some(())
        })
        .await;
        assert_eq!(message(&b, "In").await.receipt_to.as_deref(), Some(nobody));
        assert_eq!(
            receipt(&b, m.id).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        assert_eq!(message(&b, "In").await.receipt_to.as_deref(), Some(nobody));
        assert!(posted(&b).await.is_empty());
    });
}

#[test]
fn a_message_that_stays_closed_has_not_been_read() {
    run(async {
        let mut b = with(Style::Folders, []).await;
        let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
        let head = "Return-Path: <ann@example.org>\nSubject: In\nDisposition-Notification-To: ann@example.org";
        b.server
            .deliver("INBOX", encrypted(&b, head, &text("At noon."), &ann, &me));
        b.settled().await;
        set(&b, |s| s.send_read_receipts = ReceiptPolicy::Always);
        assert!(!shown(&b, "In").await.security.decrypted);
        owns(&b, &me).await;
        // Whatever was going to be sent for the first look has been sent by now.
        confirmed(&b, "In").await;
        assert_eq!(b.session.reading.confirmed.load(Ordering::SeqCst), 1);
        assert_eq!(posted(&b).await.len(), 1);
    });
}

/// Show the text of this message, and wait until it is decided whether its sender hears of that.
async fn confirmed(b: &Bench, subject: &str) {
    let m = message(b, subject).await;
    let stored = b.session.store.message(m.id).await.unwrap();
    let asks = !stored.headers.disposition_notification_to.is_empty()
        && !stored.flags.contains(Flags::MDN_SENT);
    let count = || b.session.reading.confirmed.load(Ordering::SeqCst);
    let before = count();
    read(b, m.id, false).await.unwrap();
    b.until("it is decided", || async {
        count() == before + usize::from(asks)
    })
    .await;
}

#[test]
fn the_interface_marks_a_message_as_read_before_its_text_arrives() {
    use pr_types::api::Action;
    run(async {
        for style in BOTH {
            let mut b = with(
                style,
                [
                    wants_receipt("In", "ann@example.org", "ann@example.org"),
                    wants_receipt("Old", "ann@example.org", "ann@example.org"),
                ],
            )
            .await;
            let old = b
                .server
                .messages("INBOX")
                .iter()
                .find(|m| m.subject == "Old")
                .unwrap()
                .id;
            b.server.flag(old, Flags::SEEN, Flags::empty());
            b.settled().await;
            set(&b, |s| s.send_read_receipts = ReceiptPolicy::Always);
            for (subject, expected) in [("In", 1), ("Old", 0)] {
                message(&b, subject).await;
                b.act(b.thread(subject).await, Action::MarkRead).await;
                assert!(!message(&b, subject).await.unread);
                confirmed(&b, subject).await;
                assert_eq!(posted(&b).await.len(), expected, "{subject}");
            }
        }
    });
}

#[test]
fn a_message_that_wants_nothing_gets_nothing() {
    run(async {
        let b = with(Style::Folders, [mail("Subject: In", &text("x"))]).await;
        let id = message(&b, "In").await.id;
        assert_eq!(receipt(&b, id).await.unwrap_err().kind, ErrorKind::Invalid);
        assert_eq!(
            receipt(&b, MessageId(999)).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert!(posted(&b).await.is_empty());
    });
}
