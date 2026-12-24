//! Farewells to mailing lists.

use super::*;
use crate::reading::unsubscribe;
use pr_types::ErrorKind;
use pr_types::api::{MessageRef, UnsubscribeRes};

const ONE_CLICK: &str = "List-Unsubscribe-Post: List-Unsubscribe=One-Click";

async fn leave(b: &Bench, subject: &str) -> Result<UnsubscribeRes> {
    let message_id = message(b, subject).await.id;
    unsubscribe(&b.session, MessageRef { message_id }).await
}

#[test]
fn ways_out_of_a_list() {
    let both =
        "List-Unsubscribe: <mailto:leave@list.example?subject=out%207>, <https://list.example/u?1>";
    let signed = verdict("dkim=pass header.d=example.org; dmarc=pass header.from=example.org");
    let mails = [
        mail(
            &format!("Subject: One click\n{both}\n{ONE_CLICK}\n{signed}"),
            &text("x"),
        ),
        mail(
            &format!("Subject: Unsigned\n{both}\n{ONE_CLICK}"),
            &text("x"),
        ),
        mail(
            &format!("Subject: Page\nList-Unsubscribe: <https://list.example/u?2>\n{signed}"),
            &text("x"),
        ),
        mail(
            &format!(
                "Subject: Open\nList-Unsubscribe: <http://list.example/u?3>\n{ONE_CLICK}\n{signed}"
            ),
            &text("x"),
        ),
        mail(
            "Subject: Plain\nTo: sales@example.com\nList-Unsubscribe: <mailto:leave@list.example>",
            &text("x"),
        ),
    ];
    run(async move {
        for style in BOTH {
            let b = with(style, mails.clone()).await;
            alias(&b, "Sales", "sales@example.com").await;
            checks_senders(&b);
            web(&b, |_| async { Ok(Bytes::new()) });

            let way = message(&b, "One click").await.unsubscribe.unwrap();
            assert!(way.one_click);
            let done = leave(&b, "One click").await.unwrap();
            assert_eq!((done.done, done.open_url), (true, None));
            assert_eq!(asked(&b), ["POST https://list.example/u?1"]);
            assert!(posted(&b).await.is_empty());

            // Without a signature it is not known who will be told, so it is a mail that says nothing new.
            assert!(!message(&b, "Unsigned").await.unsubscribe.unwrap().one_click);
            assert!(leave(&b, "Unsigned").await.unwrap().done);
            let (letter, sent) = posted(&b).await.pop().unwrap();
            assert_eq!(
                (letter.envelope.mail_from.as_str(), letter.keep),
                ("me@example.com", false)
            );
            assert_eq!(letter.envelope.rcpt_to, ["leave@list.example"]);
            assert_eq!(
                (
                    sent.headers.subject.as_str(),
                    sent.body.text.as_deref().map(str::trim)
                ),
                ("out 7", Some("unsubscribe"))
            );

            // Whoever subscribed with another address has to leave with that one.
            assert!(leave(&b, "Plain").await.unwrap().done);
            let (letter, sent) = posted(&b).await.pop().unwrap();
            assert_eq!(
                (
                    letter.envelope.mail_from.as_str(),
                    sent.headers.subject.as_str()
                ),
                ("sales@example.com", "unsubscribe")
            );

            let page = leave(&b, "Page").await.unwrap();
            assert_eq!(
                (page.done, page.open_url.as_deref()),
                (false, Some("https://list.example/u?2"))
            );
            assert!(message(&b, "Open").await.unsubscribe.is_none());
            assert_eq!(
                leave(&b, "Open").await.unwrap_err().kind,
                ErrorKind::Invalid
            );
            assert!(asked(&b).is_empty() && posted(&b).await.is_empty());

            // The connection fails: the user can try again.
            web(&b, |_| async { Err(Error::network("gone")) });
            assert_eq!(
                leave(&b, "One click").await.unwrap_err().kind,
                ErrorKind::Network
            );
            // The list does not do what it has promised: there is still its page.
            web(&b, |_| async { Err(Error::invalid("405")) });
            let page = leave(&b, "One click").await.unwrap();
            assert_eq!(
                (page.done, page.open_url.as_deref()),
                (false, Some("https://list.example/u?1"))
            );
        }
    });
}
