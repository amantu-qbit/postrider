//! Another device works with the same drafts.

use super::*;

/// What another program makes of a draft: a new message, and the old one is deleted.
fn continued(server: &FakeServer, m: &crate::testing::server::Seen, text: &str) {
    let new = raw_of(server, m)
        .replace("At <b>one</b>?", text)
        .replace(m.message_id.as_deref().unwrap(), "other@phone.example");
    let id = server.deliver("Drafts", new);
    server.flag(id, Flags::DRAFT | Flags::SEEN, Flags::empty());
    server.delete(m.id);
}

#[tokio::test]
async fn one_that_was_sent_elsewhere_is_gone_here_too() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.delete(m.id);
        b.event("it is gone", |e| match e {
            AppEvent::DraftChanged {
                draft_id,
                gone: true,
            } if *draft_id == d.id => Some(()),
            _ => None,
        })
        .await;
        b.until("it is gone here", || async {
            drafts::stored(&b.session, d.id).await.unwrap().is_none()
        })
        .await;
        quiet(&b).await;
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
        assert!(
            b.list(b.role(pr_types::MailboxRole::Drafts))
                .await
                .is_empty()
        );
    }
}

#[tokio::test]
async fn one_that_was_continued_elsewhere_is_there_once() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        continued(&b.server, &m, "At three?");
        b.until("the old one is gone", || async {
            drafts::stored(&b.session, d.id).await.unwrap().is_none()
        })
        .await;
        quiet(&b).await;
        let all = drafts_of(&b.server);
        assert!(
            all.len() == 1 && all[0].contains("At three?"),
            "{style:?} {all:?}"
        );
        b.until("the list shows only the new one", || async {
            b.list(b.role(pr_types::MailboxRole::Drafts)).await.len() == 1
        })
        .await;
    }
}

#[tokio::test]
async fn nothing_newer_is_lost_to_another_device() {
    for style in STYLES {
        for offline in [false, true] {
            let mut b = bench(style).await;
            let mut d = empty(&b).await;
            save(&b, &mut d).await;
            let m = uploaded(&mut b, d.id).await;
            b.server.offline(offline);
            write(&b, &mut d, "At four, from here?").await;
            if offline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            continued(&b.server, &m, "At three?");
            b.server.heal();
            b.until("both are there", || async {
                drafts_of(&b.server).len() == 2
            })
            .await;
            quiet(&b).await;
            let all = drafts_of(&b.server).join("\n");
            assert!(
                all.contains("At four, from here?") && all.contains("At three?"),
                "{style:?} {offline} {all}"
            );
            assert_eq!(stored(&b, d.id).await.html, d.html);
            assert!(stored(&b, d.id).await.on_server);
        }
    }
}

#[tokio::test]
async fn a_server_that_forgets_everything_does_not_take_the_drafts_with_it() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut all = Vec::new();
        for _ in 0..4 {
            let mut d = empty(&b).await;
            save(&b, &mut d).await;
            uploaded(&mut b, d.id).await;
            all.push(d);
        }
        // In one go, as after a restored backup.
        b.server.drop_mailbox("Drafts");
        quiet(&b).await;
        for d in &all {
            assert_eq!(stored(&b, d.id).await.html, d.html, "{style:?}");
        }
    }
}

/// It is decided after a moment, and the program can end before that.
#[tokio::test]
async fn what_was_heard_before_the_end_counts_afterwards() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        let s = b.session.clone();
        // As long as this is held, nobody decides.
        let order = s.writing.order.lock().await;
        continued(&b.server, &m, "At three?");
        b.until("it is heard of", || async {
            s.store.note(None, "drafts_lost").await.unwrap().is_some()
        })
        .await;
        b.restart().await;
        drop(order);
        b.until("the old version is gone", || async {
            b.session.store.draft(d.id).await.is_err()
        })
        .await;
        quiet(&b).await;
        let all = drafts_of(&b.server);
        assert!(
            all.len() == 1 && all[0].contains("At three?"),
            "{style:?} {all:?}"
        );
        let note = b.session.store.note(None, "drafts_lost").await.unwrap();
        assert_eq!(note, None, "{style:?}");
    }
}

#[tokio::test]
async fn in_the_trash_of_another_device_it_can_still_be_found() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.move_to(m.id, "Trash");
        let trash = b.role(pr_types::MailboxRole::Trash);
        b.until("it is shown in the trash", || async {
            b.list(trash.clone()).await.len() == 1
        })
        .await;
        quiet(&b).await;
        assert_eq!(b.server.messages("Trash").len(), 1, "{style:?}");
        assert_eq!(drafts_of(&b.server), [""; 0]);
        assert_eq!(b.list(trash).await.len(), 1);
    }
}
