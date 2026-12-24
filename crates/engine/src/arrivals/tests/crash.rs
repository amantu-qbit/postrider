//! The program ends, or something fails, at every point between the arrival of a message and the moment
//! at which everything about it is done. Afterwards all of it has happened, and nothing twice.

use super::*;
use pr_types::Flags;
use pr_types::api::RuleAction;
use std::collections::BTreeSet;

const POINTS: [At; 6] = [
    At::Read,
    At::Judged,
    At::Ordered,
    At::Settled,
    At::Fetched,
    At::Posted,
];

async fn with_filters(style: Style) -> Bench {
    let b = Bench::new(FakeServer::new(style)).await;
    let work = mailbox(&b, b.id, "Work").await;
    save(
        &b,
        "from:shop",
        &[RuleAction::Move { mailbox_id: work }, RuleAction::Star],
    )
    .await;
    save(
        &b,
        "in:anywhere",
        &[RuleAction::Forward {
            to: "bob@example.org".into(),
        }],
    )
    .await;
    b
}

/// The outbox keeps what it was given, and knows a message by its id.
async fn ids(b: &Bench) -> Vec<String> {
    let id = |raw: &Bytes| pr_mime::parse_message(raw).headers.message_id.unwrap();
    posted(b).await.iter().map(|(_, raw)| id(raw)).collect()
}

async fn check(b: &mut Bench, sent_before: Vec<String>, what: &str) {
    b.until("two are forwarded", || async {
        ids(b)
            .await
            .into_iter()
            .chain(sent_before.clone())
            .collect::<BTreeSet<_>>()
            .len()
            == 2
    })
    .await;
    rest(b).await;
    // Whatever else is going to happen has time for it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let all: Vec<String> = ids(b).await.into_iter().chain(sent_before).collect();
    let different: BTreeSet<&String> = all.iter().collect();
    // Only if the program ends between the outbox and the note, the outbox is asked again, which then
    // knows it.
    let repeated = usize::from(what.ends_with("the end at Posted"));
    assert!(
        different.len() == 2 && all.len() <= 2 + repeated,
        "{what}: {all:?}"
    );
    let seen = |mailbox: &str| {
        let all = b.server.messages(mailbox);
        all.into_iter()
            .map(|m| (m.subject, m.flags.contains(Flags::FLAGGED)))
            .collect::<Vec<_>>()
    };
    assert_eq!(seen("Work"), [("Offer".to_owned(), true)], "{what}");
    assert_eq!(seen("INBOX"), [("Hello".to_owned(), false)], "{what}");
}

#[test]
fn the_program_ends_at_any_point() {
    run(async {
        for style in BOTH {
            for point in POINTS {
                let what = format!("{style:?}, the end at {point:?}");
                let mut b = with_filters(style).await;
                b.session.arrivals.trouble.plan(point, How::End, 1);
                b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
                b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
                b.until(&what, || async { b.session.arrivals.trouble.is_dead() })
                    .await;
                let sent_before = ids(&b).await;
                b.restart().await;
                check(&mut b, sent_before, &what).await;
            }
        }
    });
}

#[test]
fn something_fails_at_any_point() {
    run(async {
        for style in BOTH {
            for point in POINTS {
                let what = format!("{style:?}, trouble at {point:?}");
                let mut b = with_filters(style).await;
                b.session
                    .arrivals
                    .trouble
                    .plan(point, How::Fail(ErrorKind::Storage), 2);
                b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
                b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
                check(&mut b, Vec::new(), &what).await;
                assert!(b.session.arrivals.trouble.count(point) >= 1, "{what}");
            }
        }
    });
}

#[test]
fn a_restart_does_not_repeat_what_is_done() {
    run(async {
        for style in BOTH {
            let mut b = with_filters(style).await;
            b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
            b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
            check(&mut b, Vec::new(), "before").await;
            // The user takes back what the filter did.
            let offer = b.server.messages("Work")[0].id;
            let offer = b.server.move_to(offer, "INBOX");
            b.server.flag(offer, Flags::empty(), Flags::FLAGGED);
            b.settled().await;
            b.restart().await;
            rest(&mut b).await;
            assert_eq!(b.server.messages("INBOX").len(), 2, "{style:?}");
            assert_eq!(b.server.messages("Work").len(), 0, "{style:?}");
            assert!(ids(&b).await.is_empty(), "{style:?}");
            assert_eq!(heard(&mut b.events).await, []);
        }
    });
}
