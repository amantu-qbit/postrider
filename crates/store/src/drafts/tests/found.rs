//! What a search finds of a letter: what it says now, once, wherever it is on its way.

use super::copies::KINDS;
use crate::model::desk::Desk;
use crate::testing::block_on;
use pr_types::api::{ListReq, View};
use pr_types::{MailboxRole, SubmitReceipt};

/// Subjects of the conversations found.
async fn found(d: &Desk, query: &str) -> Vec<String> {
    let view = View::Search {
        query: query.into(),
        account_id: None,
    };
    let req = ListReq {
        view,
        offset: 0,
        limit: 10,
        preview: false,
    };
    let page = d.store.search(req, Vec::new()).await.unwrap();
    page.items.into_iter().map(|t| t.subject).collect()
}

#[test]
fn a_letter_is_found_by_what_it_says_now() {
    const NONE: [&str; 0] = [];
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let first = d.draft("Apricots").await;
            assert_eq!(found(&d, "about apricots").await, ["Apricots"]);
            d.upload(first.id).await;
            d.settle().await;
            assert_eq!(found(&d, "apricots in:drafts").await, ["Apricots"]);

            // For a while the server has the version before.
            let second = d.go_on(&first, "Cherries").await;
            for uploaded in [false, true, true] {
                assert_eq!(found(&d, "apricots").await, NONE, "{kind:?} {uploaded}");
                assert_eq!(found(&d, "cherries").await, ["Cherries"], "{kind:?}");
                if uploaded {
                    d.settle().await;
                } else {
                    d.upload(second.id).await;
                }
            }

            let done = d.store.discard_draft(second.id).await.unwrap().0;
            assert_eq!(found(&d, "cherries").await, NONE, "{kind:?}");
            d.settle().await;
            assert_eq!(found(&d, "cherries").await, NONE, "{kind:?}");
            d.store.undo(done.undo.unwrap()).await.unwrap();
            assert_eq!(found(&d, "cherries").await, ["Cherries"], "{kind:?}");

            d.send(second.id).await;
            let message = format!("{}@desk", d.written.len() - 1);
            assert_eq!(found(&d, "cherries").await, ["Cherries"], "{kind:?}");
            assert_eq!(found(&d, "cherries in:drafts").await, NONE, "{kind:?}");
            d.pass_time(10);
            let s = d.hand_out().await.unwrap();
            d.store.sent(&s, SubmitReceipt::default()).await.unwrap();
            assert_eq!(found(&d, "cherries").await, ["Cherries"], "{kind:?}");
            d.save_copy(&message, MailboxRole::Sent);
            d.settle().await;
            assert_eq!(found(&d, "cherries in:sent").await, ["Cherries"]);
            assert_eq!(found(&d, "apricots").await, NONE, "{kind:?}");
            d.check().await;
        });
    }
}
