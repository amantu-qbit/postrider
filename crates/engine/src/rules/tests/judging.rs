//! What filters go by.

use super::super::{Boxes, Case, decide, filters};
use super::{run, save};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use pr_types::MessageId;
use pr_types::api::RuleAction;

const SEALED: &str = "From: Ann <ann@example.org>\r\nTo: me@example.com\r\nSubject: [...]\r\n\
    MIME-Version: 1.0\r\n\
    Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=b\r\n\r\n\
    --b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
    --b\r\nContent-Type: application/octet-stream\r\n\r\n\
    -----BEGIN PGP MESSAGE-----\r\n\r\nAAAA\r\n-----END PGP MESSAGE-----\r\n--b--\r\n";

/// Whoever gets a copy, and every server on the way, would know that it is about this.
#[test]
fn nothing_is_forwarded_because_of_words_inside_an_encryption() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        server.deliver("INBOX", SEALED);
        let mut b = Bench::new(server).await;
        b.settled().await;
        let store = &b.session.store;
        let all = store.messages_after(Some(b.id), None, MessageId(0), 10);
        let [id] = all.await.unwrap()[..] else {
            panic!("one message")
        };
        let to = |name: &str| RuleAction::Forward {
            to: format!("{name}@z.test"),
        };
        save(&b, "subject:secret", &[to("a"), RuleAction::Star]).await;
        save(&b, "plans", &[to("b"), to("d")]).await;
        save(&b, "from:ann -subject:holiday", &[to("c")]).await;
        let by_sender = save(&b, "from:ann", &[to("d")]).await;

        let judged = async || {
            let filters = filters(store, b.id).await.unwrap();
            let mailboxes = store.mailboxes().await.unwrap();
            let boxes = Boxes::new(&mailboxes, b.id, false);
            let mut cases = [Case::new(id, false, false)];
            decide(&b.session, &filters, &boxes, &mut cases)
                .await
                .unwrap();
            let [case] = cases;
            case
        };
        let case = judged().await;
        let addresses: Vec<&str> = case
            .wish
            .forward
            .iter()
            .map(|(_, to)| to.as_str())
            .collect();
        assert_eq!(addresses, ["c@z.test", "d@z.test"]);

        // Now somebody opens it, before the filters have come to it.
        store.set_inner_subject(id, "Secret plans").await.unwrap();
        let case = judged().await;
        assert_eq!(case.meant.len(), 4);
        assert!(case.wish.star);
        assert_eq!(case.wish.forward, [(by_sender.id, "d@z.test".to_owned())]);
    });
}
