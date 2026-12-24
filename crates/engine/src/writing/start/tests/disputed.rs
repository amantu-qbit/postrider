//! A draft of another program is open here, and somebody else goes on with it as well.

use super::resumed::{go_on, left_in_drafts, written};
use super::*;
use crate::testing::server::Seen;
use crate::writing::testing::{quiet, raw_of, uploaded};
use crate::writing::{draft_discard, draft_save};
use pr_types::Flags;
use pr_types::api::{DraftRef, SaveDraftReq};

/// The other device deletes it, throws it away or sends it. It may still be here then, but not as a draft.
#[tokio::test]
async fn a_draft_that_goes_away_while_it_is_open() {
    for style in [Style::Folders, Style::Labels] {
        for to in [None, Some("Trash"), Some("Sent"), Some("Work")] {
            let what = format!("{style:?} {to:?}");
            let mut b = Bench::new(FakeServer::new(style)).await;
            let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
            let mut d = start(&b, go_on(id)).await.unwrap();
            let there = b.server.messages("Drafts")[0].id;
            match to {
                Some(to) => _ = b.server.move_to(there, to),
                None => b.server.delete(there),
            }
            b.settled().await;
            d.html = "<div>What nobody else has</div>".into();
            let req = |force| SaveDraftReq {
                draft: d.clone(),
                force,
            };
            let e = draft_save(&b.session, req(false)).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict, "{what}: {e:?}");
            // The user wants it all the same.
            draft_save(&b.session, req(true)).await.unwrap();
            let copy = uploaded(&mut b, d.id).await;
            let raw = raw_of(&b.server, &copy);
            assert!(raw.contains("What nobody else has"), "{what}: {raw}");
            assert_eq!(b.server.subjects("Drafts"), ["Offer"], "{what}");
            if let Some(to) = to {
                assert_eq!(b.server.subjects(to), ["Offer"], "{what}");
            }
        }
    }
}

/// It stays the same message here, as with all drafts that are written in Outlook.
async fn changed_in_place(b: &Bench, id: MessageId, change: impl FnOnce(String) -> String) -> Seen {
    let store = &b.session.store;
    let before = store.message(id).await.unwrap().r#ref;
    let old = b.server.messages("Drafts").remove(0);
    let new = change(raw_of(&b.server, &old));
    let n = b.server.deliver("Drafts", new);
    b.server.flag(n, Flags::DRAFT | Flags::SEEN, Flags::empty());
    b.server.delete(old.id);
    b.until("the same message has another text", || async {
        let m = store.message(id).await.unwrap();
        m.r#ref.is_some() && m.r#ref != before && m.body_ready
    })
    .await;
    b.server.messages("Drafts").remove(0)
}

fn with_a_day(raw: String) -> String {
    raw.replace("My <b>text</b>", "My <b>text</b>, and the day: Friday")
}

#[tokio::test]
async fn what_was_written_elsewhere_since_it_was_opened_is_not_replaced() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let mut d = start(&b, go_on(id)).await.unwrap();
        let theirs = changed_in_place(&b, id, with_a_day).await;
        d.html = "<div>My text, and the place: Rome</div>".into();
        let req = |force| SaveDraftReq {
            draft: d.clone(),
            force,
        };
        for _ in 0..2 {
            let e = draft_save(&b.session, req(false)).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict, "{style:?}: {e:?}");
        }
        // The user wants both.
        draft_save(&b.session, req(true)).await.unwrap();
        b.until("there are two", || async {
            b.server.messages("Drafts").len() == 2
        })
        .await;
        quiet(&b).await;
        let all = b.server.messages("Drafts");
        let all: Vec<_> = all.iter().map(|m| raw_of(&b.server, m)).collect();
        assert_eq!(all.len(), 2, "{style:?}");
        assert!(all.iter().any(|raw| raw.contains("Rome")), "{style:?}");
        assert!(all.contains(&raw_of(&b.server, &theirs)), "{style:?}");
        let shown = b.list(b.role(MailboxRole::Drafts)).await;
        let shown: Vec<_> = shown
            .iter()
            .map(|t| (t.draft_id, t.message_count))
            .collect();
        assert_eq!(
            shown,
            [(Some(d.id), 1)],
            "{style:?}: both in one conversation"
        );

        // What is there now can be continued as ever.
        let mut next = start(&b, go_on(id)).await.unwrap();
        assert!(next.html.contains("Friday"), "{style:?}: {}", next.html);
        next.html = next.html.replace("Friday", "Sunday");
        save(&b, &mut next).await;
        uploaded(&mut b, next.id).await;
        quiet(&b).await;
        let all = b.server.messages("Drafts");
        let all: Vec<_> = all.iter().map(|m| raw_of(&b.server, m)).collect();
        assert_eq!(all.len(), 2, "{style:?}");
        assert!(all.iter().any(|raw| raw.contains("Sunday")), "{style:?}");
        assert!(!all.iter().any(|raw| raw.contains("Friday")), "{style:?}");
    }
}

/// The interface stores it before it throws it away, so that it can come back.
#[tokio::test]
async fn throwing_it_away_does_not_take_what_was_written_elsewhere_with_it() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let mut draft = start(&b, go_on(id)).await.unwrap();
        let theirs = changed_in_place(&b, id, with_a_day).await;
        draft.html = "<div>No</div>".into();
        let (draft_id, force) = (draft.id, true);
        let done = draft_save(&b.session, SaveDraftReq { draft, force });
        done.await.unwrap();
        let done = draft_discard(&b.session, DraftRef { draft_id }).await;
        assert_eq!(done.unwrap().count, 1);
        quiet(&b).await;
        assert_eq!(b.server.messages("Drafts"), [theirs], "{style:?}");
        assert_eq!(b.list(b.role(MailboxRole::Drafts)).await.len(), 1);
    }
}

/// Somebody has a look at it there, or marks it.
#[tokio::test]
async fn what_does_not_concern_the_text_is_in_nobodys_way() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let (id, _) = left_in_drafts(&mut b, written("Offer", "1@phone", ""), "Offer").await;
        let mut d = start(&b, go_on(id)).await.unwrap();
        // A server that notes something in the message.
        let noted = |raw| format!("X-Categories: Blue\r\n{raw}");
        let there = changed_in_place(&b, id, noted).await;
        b.server.flag(there.id, Flags::FLAGGED, Flags::SEEN);
        b.settled().await;
        d.html = "<div>My text goes on</div>".into();
        save(&b, &mut d).await;
        let copy = uploaded(&mut b, d.id).await;
        assert!(raw_of(&b.server, &copy).contains("goes on"));
        quiet(&b).await;
        assert_eq!(b.server.messages("Drafts").len(), 1, "{style:?}");
    }
}
