//! Invitations, and what the user answers.

use super::*;
use crate::reading::respond_invite;
use pr_types::ErrorKind;
use pr_types::api::{InviteResponse, RespondInviteReq};

fn invitation(subject: &str, head: &str, invited: &str, start: &str, method: &str) -> Bytes {
    let event = format!(
        "BEGIN:VCALENDAR\nPRODID:-//Example//EN\nVERSION:2.0\nMETHOD:{method}\nBEGIN:VEVENT\nUID:42@example.org\n\
         DTSTAMP:20261201T080000Z\nDTSTART:{start}\nDTEND:20270102T100000Z\nSUMMARY:Planning\nLOCATION:Room 1\n\
         ORGANIZER;CN=Ann:mailto:ann@example.org\nATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{invited}\n\
         END:VEVENT\nEND:VCALENDAR\n"
    );
    let calendar =
        format!("Content-Type: text/calendar; charset=utf-8; method={method}\n\n{event}");
    mail(
        &format!("Subject: {subject}\n{head}"),
        &multipart("alternative", &[text("You are invited."), calendar]),
    )
}

async fn respond(
    b: &Bench,
    subject: &str,
    response: InviteResponse,
    comment: Option<&str>,
) -> Result<()> {
    let message_id = message(b, subject).await.id;
    respond_invite(
        &b.session,
        RespondInviteReq {
            calendar_id: None,
            message_id,
            response,
            comment: comment.map(Into::into),
        },
    )
    .await
    .map(drop)
}

/// What the interface shows as the user's answer, in the conversation and next to the text.
async fn answer(b: &Bench, subject: &str) -> Option<InviteResponse> {
    let m = message(b, subject).await;
    let body = read(b, m.id, false).await.unwrap();
    let after = message(b, subject).await.invite.unwrap().my_response;
    assert_eq!(body.invite.unwrap().my_response, after);
    after
}

#[test]
fn an_answer_goes_to_the_organizer_and_is_remembered() {
    run(async {
        for style in BOTH {
            let first = invitation(
                "Planning",
                "",
                "me@example.com",
                "20270102T090000Z",
                "REQUEST",
            );
            let mut b = with(style, [first, mail("Subject: Other", &text("x"))]).await;
            shown(&b, "Planning").await;
            let invite = message(&b, "Planning").await.invite.unwrap();
            assert_eq!(
                (
                    invite.title.as_str(),
                    invite.my_response,
                    invite.part.is_some()
                ),
                ("Planning", None, true)
            );

            respond(
                &b,
                "Planning",
                InviteResponse::Accepted,
                Some("  See you there \n"),
            )
            .await
            .unwrap();
            let (letter, sent) = posted(&b).await.pop().unwrap();
            assert_eq!(letter.envelope.mail_from, "me@example.com");
            assert_eq!(
                (letter.envelope.rcpt_to.join(","), letter.keep),
                ("ann@example.org".into(), true)
            );
            let calendar = sent.body.calendar.unwrap();
            assert!(
                calendar.contains("METHOD:REPLY")
                    && calendar.contains("PARTSTAT=ACCEPTED")
                    && calendar.contains("UID:42@example.org"),
                "{calendar}"
            );
            assert!(sent.body.text.unwrap().contains("See you there"));
            let original = message(&b, "Planning").await;
            assert!(!sent.headers.in_reply_to.is_empty() && !sent.headers.references.is_empty());
            assert_eq!(answer(&b, "Planning").await, Some(InviteResponse::Accepted));

            // Second thoughts.
            respond(&b, "Planning", InviteResponse::Declined, None)
                .await
                .unwrap();
            assert!(
                posted(&b)
                    .await
                    .pop()
                    .unwrap()
                    .1
                    .body
                    .calendar
                    .unwrap()
                    .contains("PARTSTAT=DECLINED")
            );
            assert_eq!(answer(&b, "Planning").await, Some(InviteResponse::Declined));
            b.restart().await;
            assert_eq!(answer(&b, "Planning").await, Some(InviteResponse::Declined));
            assert_eq!(original.id, message(&b, "Planning").await.id);

            // Another time is another question.
            b.server.deliver(
                "INBOX",
                invitation("Moved", "", "me@example.com", "20270103T090000Z", "REQUEST"),
            );
            b.settled().await;
            assert_eq!(answer(&b, "Moved").await, None);
            assert_eq!(
                respond(&b, "Other", InviteResponse::Accepted, None)
                    .await
                    .unwrap_err()
                    .kind,
                ErrorKind::Invalid
            );
        }
    });
}

#[test]
fn the_one_who_was_invited_answers() {
    run(async {
        let mails = [
            invitation(
                "Alias",
                "To: sales@example.com",
                "sales@example.com",
                "20270102T090000Z",
                "REQUEST",
            ),
            // To a list, but delivered to this address.
            invitation(
                "List",
                "To: team@lists.example\nDelivered-To: sales@example.com",
                "team@lists.example",
                "20270102T090000Z",
                "REQUEST",
            ),
            invitation(
                "Cancelled",
                "",
                "me@example.com",
                "20270102T090000Z",
                "CANCEL",
            ),
        ];
        let b = with(Style::Folders, mails).await;
        alias(&b, "Sales", "sales@example.com").await;
        for subject in ["Alias", "List"] {
            respond(&b, subject, InviteResponse::Tentative, None)
                .await
                .unwrap();
            let (letter, sent) = posted(&b).await.pop().unwrap();
            assert_eq!(letter.envelope.mail_from, "sales@example.com", "{subject}");
            assert_eq!(sent.headers.from[0].email, "sales@example.com");
            assert!(sent.body.calendar.unwrap().contains("PARTSTAT=TENTATIVE"));
        }
        shown(&b, "Cancelled").await;
        assert_eq!(
            message(&b, "Cancelled").await.invite.unwrap().method,
            "CANCEL"
        );
        assert_eq!(
            respond(&b, "Cancelled", InviteResponse::Accepted, None)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
        assert!(posted(&b).await.is_empty());
    });
}

#[test]
fn an_answer_is_written_to_its_end() {
    run(async {
        let b = Arc::new(
            with(
                Style::Folders,
                [invitation(
                    "Planning",
                    "",
                    "me@example.com",
                    "20270102T090000Z",
                    "REQUEST",
                )],
            )
            .await,
        );
        shown(&b, "Planning").await;
        // Ten clicks, and the window is closed after each of them.
        for i in 0..10 {
            let held = b.clone();
            let response = if i % 2 == 0 {
                InviteResponse::Accepted
            } else {
                InviteResponse::Declined
            };
            let task =
                tokio::spawn(async move { respond(&held, "Planning", response, None).await });
            tokio::time::sleep(std::time::Duration::from_micros(300 * i)).await;
            task.abort();
            let _ = task.await;
        }
        // Whatever was posted last is what is remembered.
        let remembered = async || message(&b, "Planning").await.invite.unwrap().my_response;
        respond(&b, "Planning", InviteResponse::Tentative, None)
            .await
            .unwrap();
        b.until("both agree", || async {
            let last = b
                .session
                .outbox
                .posted
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            let mut raw = Vec::new();
            last.message
                .open()
                .await
                .unwrap()
                .read_to_end(&mut raw)
                .await
                .unwrap();
            let calendar = pr_mime::parse_message(&raw).body.calendar.unwrap();
            let said = [
                ("ACCEPTED", InviteResponse::Accepted),
                ("DECLINED", InviteResponse::Declined),
                ("TENTATIVE", InviteResponse::Tentative),
            ];
            remembered().await
                == said
                    .into_iter()
                    .find(|(word, _)| calendar.contains(&format!("PARTSTAT={word}")))
                    .map(|(_, r)| r)
        })
        .await;
    });
}
