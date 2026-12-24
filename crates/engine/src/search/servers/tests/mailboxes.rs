//! Mailboxes that are not kept here: whoever opens one sees what is in it now.

use super::*;
use crate::lists;
use crate::testing::INBOX;
use pr_types::api::{Action, Coverage, ListReq, Target, ThreadRow};

/// The mailbox, and what it shows as soon as its server has answered.
async fn opened(b: &mut Bench, view: &View) -> Vec<ThreadRow> {
    while lists::list(&b.session, first_page(view))
        .await
        .unwrap()
        .coverage
        == Coverage::Loading
    {
        assert_eq!(changed(b).await, None);
    }
    b.list(view.clone()).await
}
fn first_page(view: &View) -> ListReq {
    ListReq {
        view: view.clone(),
        offset: 0,
        limit: 50,
        preview: false,
    }
}
fn subjects(rows: &[ThreadRow]) -> Vec<&str> {
    rows.iter().map(|t| t.subject.as_str()).collect()
}
/// Long enough for the next look at the mailbox to ask again.
async fn a_while(b: &mut Bench) {
    lists::list(&b.session, first_page(&INBOX)).await.unwrap();
    tokio::time::sleep(b.session.pace(REOPENED_AFTER) + Duration::from_millis(50)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_others_have_done_in_it_shows_when_it_is_opened() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Work", 5)).await;
        let work = send_away(&mut b, "Work").await;
        assert_eq!(
            b.list(work.clone()).await.len(),
            5,
            "what was here stays for now"
        );
        let there: Vec<u32> = b.server.messages("Work").iter().map(|m| m.id).collect();
        b.server
            .flag(there[0], Flags::FLAGGED | Flags::SEEN, Flags::empty());
        b.server.delete(there[1]);
        b.server.move_to(there[2], "Archive");
        b.server.deliver("Work", letter("new"));

        let rows = opened(&mut b, &work).await;
        assert_eq!(
            subjects(&rows),
            ["Letter new", "Letter 4", "Letter 3", "Letter 0"],
            "{style:?}"
        );
        let marks: Vec<_> = rows.iter().map(|t| (t.starred, t.unread_count)).collect();
        assert_eq!(
            marks,
            [(false, 1), (false, 1), (false, 1), (true, 0)],
            "{style:?}"
        );
        b.until("it is where it was moved", async || {
            b.list(b.role(MailboxRole::Archive))
                .await
                .iter()
                .any(|t| t.subject == "Letter 2")
        })
        .await;
        assert!(b.row("Letter 1").await.is_none());

        // Everything is thrown away on the phone.
        for m in b.server.messages("Work") {
            b.server.delete(m.id);
        }
        a_while(&mut b).await;
        assert_eq!(subjects(&opened(&mut b, &work).await), [""; 0], "{style:?}");
        assert_eq!(b.server.subjects("Archive"), ["Letter 2"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_what_the_server_does_not_have_any_more_disappears() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Work", 130)).await;
        let work = send_away(&mut b, "Work").await;
        let there: Vec<u32> = b.server.messages("Work").iter().map(|m| m.id).collect();
        // The answer covers the newest hundred. The server says nothing about the first one of these.
        for i in [3, 60, 128] {
            b.server.delete(there[i]);
        }
        let shown = opened(&mut b, &work).await;
        let shown = subjects(&shown);
        assert_eq!(shown.len(), 128, "{style:?}");
        assert!(
            shown.contains(&"Letter 3")
                && !shown.contains(&"Letter 60")
                && !shown.contains(&"Letter 128")
        );

        // The connection breaks when it is asked about them one by one.
        b.server.delete(there[100]);
        a_while(&mut b).await;
        for _ in 0..2 {
            let open = Arc::new(Notify::new());
            open.notify_one();
            b.server.fault(Call::Fetch, Fault::Hold(open));
        }
        b.server
            .fault(Call::Fetch, Fault::Before(ErrorKind::Network));
        lists::list(&b.session, first_page(&work)).await.unwrap();
        b.until("the server has been asked", async || has_failed(&b))
            .await;
        assert!(
            b.row("Letter 100").await.is_some(),
            "an error is not an answer"
        );
        b.until("it is asked again", async || {
            b.row("Letter 100").await.is_none()
        })
        .await;
        assert_eq!(b.list(work).await.len(), 127, "{style:?}");
    }
}

/// The question about a mailbox.
fn has_failed(b: &Bench) -> bool {
    let inner = b.session.search.servers.lock();
    let answers = inner
        .questions
        .iter()
        .filter(|q| matches!(q.what, What::Mailbox(_)))
        .flat_map(|q| q.answers.values());
    answers.into_iter().any(|a| a.failed.is_some())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_can_come_back_from_there_once_it_was_opened() {
    // The server does not say where it has put a message.
    let server = with_letters(Style::Folders, "INBOX", 1).with(|o| o.silent_moves = true);
    let mut b = Bench::new(server).await;
    let work = send_away(&mut b, "Work").await;
    let View::Mailbox { mailbox_id } = work else {
        unreachable!()
    };
    let id = b.row("Letter 0").await.unwrap().id;
    let seen_in = |view: &View| Target::Threads {
        ids: vec![id],
        view: Some(view.clone()),
    };
    b.act(seen_in(&INBOX), Action::Move { mailbox_id }).await;
    b.until("it has left", async || {
        b.server.subjects("Work") == ["Letter 0"]
    })
    .await;
    assert_eq!(subjects(&opened(&mut b, &work).await), ["Letter 0"]);
    b.act(seen_in(&work), Action::MoveToInbox).await;
    b.until("it is back", async || {
        b.server.subjects("INBOX").contains(&"Letter 0".to_owned())
    })
    .await;
    b.until("nothing waits", async || {
        b.session.store.queued_operations(None).await.unwrap() == 0
    })
    .await;
    assert_eq!(
        b.row("Letter 0").await.unwrap().id,
        id,
        "it is the same one"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_that_counts_anew_is_read_anew() {
    let mut b = Bench::new(with_letters(Style::Folders, "Work", 3)).await;
    let work = send_away(&mut b, "Work").await;
    let ids = |rows: &[ThreadRow]| rows.iter().map(|t| t.id).collect::<Vec<_>>();
    let before = ids(&b.list(work.clone()).await);
    b.server.renumber("Work");
    assert_eq!(
        ids(&opened(&mut b, &work).await),
        before,
        "they are recognised"
    );

    // And then nothing of what we know exists any more.
    b.server.renumber("Work");
    for m in b.server.messages("Work") {
        b.server.delete(m.id);
    }
    a_while(&mut b).await;
    assert_eq!(subjects(&opened(&mut b, &work).await), [""; 0]);
}
