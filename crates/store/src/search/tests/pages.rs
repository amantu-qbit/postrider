//! Lists of what was found, and doing something with all of it.

use super::*;
use crate::testing::block_on;
use pr_types::api::{Action, Coverage, Target};

fn subjects(page: &ThreadPage) -> Vec<&str> {
    page.items.iter().map(|t| t.subject.as_str()).collect()
}

fn found(query: &str) -> View {
    View::Search {
        query: query.into(),
        account_id: None,
    }
}

#[test]
fn pages_fit_together_and_count_conversations_once() {
    block_on(async {
        let home = Home::new().await;
        let mut mails = Vec::new();
        for n in 0..30_u32 {
            // Two of them make a conversation, and some have been read.
            let first = format!("a{n}@example.net");
            let read = if n % 3 == 0 {
                Flags::SEEN
            } else {
                Flags::empty()
            };
            let l = letter(&format!("topic {n}")).text("common").flags(read);
            mails.push(l.with(|m| m.headers.message_id = Some(first.clone())));
            let answer = letter(&format!("Re: topic {n}")).text("common").flags(read);
            mails.push(answer.with(|m| m.headers.in_reply_to = vec![first]));
        }
        home.add(mails).await;
        let all = home.page("common", 0, 500).await;
        assert_eq!((all.total, all.unread, all.items.len()), (30, 20, 30));
        assert!(
            all.items.windows(2).all(|w| w[0].date > w[1].date),
            "newest first"
        );
        assert!(all.items.iter().all(|t| t.message_count == 2));
        let mut together = Vec::new();
        for offset in (0..35).step_by(7) {
            let page = home.page("common", offset, 7).await;
            assert_eq!((page.total, page.unread, page.up_to), (30, 20, all.up_to));
            together.extend(page.items);
        }
        assert_eq!(together, all.items);
        for (offset, limit, n) in [
            (0, 0, 0),
            (30, 7, 0),
            (29, 7, 1),
            (u32::MAX, u32::MAX, 0),
            (0, u32::MAX, 30),
        ] {
            let page = home.page("common", offset, limit).await;
            assert_eq!((page.total, page.items.len()), (30, n), "{offset} {limit}");
        }
        // One of the two is enough, and the conversation is as new as the one that was found.
        let one = home.page("subject:\"topic 7\" -subject:re", 0, 10).await;
        assert_eq!((one.total, one.items[0].message_count), (1, 2));
        assert_eq!(one.items[0].date, all.items[22].date - 60);
        // All conditions have to be true of the same message.
        assert_eq!(
            home.page("subject:\"topic 7\" subject:re", 0, 10)
                .await
                .total,
            1
        );
        assert_eq!(
            home.page("topic 7 before:2027/1/14 after:2027/1/15", 0, 10)
                .await
                .total,
            0
        );
    });
}

#[test]
fn copies_of_a_message_are_one_result() {
    block_on(async {
        let home = Home::new().await;
        let copy = |at: &str| {
            letter("twice")
                .at(&[at])
                .with(|m| m.headers.message_id = Some("same@example.net".into()))
        };
        home.add_to(
            home.firm,
            vec![copy("inbox"), copy("projects"), letter("once")],
        )
        .await;
        assert_eq!(home.find("in:anywhere").await, "once, twice");
        assert_eq!(home.find("label:projects").await, "twice");
        assert_eq!(home.page("twice", 0, 10).await.total, 1);
        // A copy is a message of its own.
        assert_eq!(home.find("label:projects in:inbox").await, "");
    });
}

#[test]
fn what_a_server_has_found_is_shown_unless_something_speaks_against_it() {
    block_on(async {
        let home = Home::new().await;
        let ids = home
            .add(vec![
                letter("here").text("the word"),
                letter("elsewhere").preview("Something"),
                letter("read").flags(Flags::SEEN),
                letter("deleted").at(&["trash"]),
            ])
            .await;
        let ask = async |query: &str, also: Vec<MessageId>, account| {
            let view = View::Search {
                query: query.into(),
                account_id: account,
            };
            let req = ListReq {
                view,
                offset: 0,
                limit: 10,
                preview: false,
            };
            let page = home.store.search(req, also).await.unwrap();
            assert_eq!(page.total as usize, page.items.len());
            subjects(&page).join(", ")
        };
        assert_eq!(ask("word", Vec::new(), None).await, "here");
        assert_eq!(
            ask("word", ids.clone(), None).await,
            "read, elsewhere, here"
        );
        assert_eq!(
            ask("word is:unread", ids.clone(), None).await,
            "elsewhere, here"
        );
        assert_eq!(ask("word in:trash", ids.clone(), None).await, "deleted");
        assert_eq!(
            ask("word -something", ids.clone(), None).await,
            "read, here"
        );
        assert_eq!(ask("word", ids.clone(), Some(home.firm)).await, "");
        // More than once, in any order, or something that does not exist.
        let odd = vec![
            ids[1],
            MessageId(i64::MAX),
            ids[0],
            ids[1],
            MessageId(-5),
            MessageId(0),
        ];
        assert_eq!(ask("word", odd, None).await, "elsewhere, here");
    });
}

#[test]
fn a_filter_shows_what_it_will_find_and_not_what_begins_like_that() {
    block_on(async {
        let home = Home::new().await;
        home.add(vec![letter("invoice"), letter("invoices")]).await;
        let ask = async |query: &str, preview| {
            let req = ListReq {
                view: found(query),
                offset: 0,
                limit: 10,
                preview,
            };
            home.store.search(req, Vec::new()).await.unwrap()
        };
        assert_eq!(
            subjects(&ask("invoice", false).await),
            ["invoices", "invoice"]
        );
        assert_eq!(subjects(&ask("invoice", true).await), ["invoice"]);
        assert_eq!(ask("from:", false).await.query_error, None);
        assert!(ask("from:", true).await.query_error.is_some());
        let wrong = home.store.search(
            ListReq {
                view: View::Starred { account_id: None },
                offset: 0,
                limit: 10,
                preview: false,
            },
            Vec::new(),
        );
        assert_eq!(wrong.await.unwrap_err().kind, pr_types::ErrorKind::Invalid);
    });
}

#[test]
fn everything_that_was_found_can_be_moved_at_once() {
    block_on(async {
        let home = Home::new().await;
        // More than one portion.
        let mails = (0..10).map(|n| letter(&format!("old {n}")).text("newsletter"));
        home.add(mails.chain([letter("other")]).collect()).await;
        let page = home.page("newsletter in:inbox", 0, 2).await;
        assert_eq!((page.total, page.items.len()), (10, 2));
        home.add(vec![letter("too late").text("newsletter")]).await;
        let target = Target::Everything {
            view: found("newsletter in:inbox"),
            up_to: page.up_to,
        };
        let done = home.store.act(target, Action::Trash).await.unwrap();
        assert_eq!(done.count, 10);
        assert_eq!(home.find("newsletter").await, "too late");
        assert_eq!(home.find("in:inbox").await, "too late, other");
        assert_eq!(home.page("newsletter in:trash", 0, 0).await.total, 10);
        home.store.undo(done.undo.unwrap()).await.unwrap();
        assert_eq!(home.page("newsletter in:inbox", 0, 0).await.total, 11);
        assert_eq!(home.store.verify().await.unwrap(), [""; 0]);
    });
}

#[test]
fn a_search_in_a_mailbox_is_about_what_is_there() {
    block_on(async {
        let home = Home::new().await;
        // A conversation of which a part was thrown away, and a draft in it.
        let first = || Some("first@example.net".to_owned());
        let answer =
            |l: Letter| l.with(|m| m.headers.in_reply_to = vec!["first@example.net".into()]);
        let ids = home
            .add(vec![
                letter("plan")
                    .at(&["work"])
                    .with(|m| m.headers.message_id = first()),
                answer(letter("Re: plan").at(&["trash"])),
                answer(letter("Re: plan").at(&["drafts"]).flags(Flags::DRAFT)),
            ])
            .await;
        let thread = home.thread(ids[0]).await;
        assert_eq!(thread, home.thread(ids[2]).await);
        let act = async |query: &str, action| {
            let target = Target::Threads {
                ids: vec![thread],
                view: Some(found(query)),
            };
            home.store.act(target, action).await.unwrap()
        };
        let places = async || {
            let mut out = Vec::new();
            for query in ["in:inbox", "in:trash", "in:drafts"] {
                let m = home.matching(query, &ids).await;
                let n = |id| ids.iter().position(|i| i == id).unwrap().to_string();
                out.push(m.matching.iter().map(n).collect::<Vec<_>>().join(" "));
            }
            out.join(", ")
        };
        assert_eq!(places().await, ", 1, 2");
        let done = act("plan in:trash", Action::MoveToInbox).await;
        assert_eq!(places().await, "1, , 2");
        home.store.undo(done.undo.unwrap()).await.unwrap();
        let done = act("in:drafts", Action::Trash).await;
        assert_eq!(places().await, ", 1 2, ");
        home.store.undo(done.undo.unwrap()).await.unwrap();
        // Without it, the conversation is meant, as far as it was not thrown away.
        act("plan", Action::MoveToInbox).await;
        assert_eq!(places().await, "0, 1, 2");
    });
}

#[test]
fn a_page_says_whether_it_can_be_complete() {
    block_on(async {
        let home = Home::new().await;
        assert_eq!(
            home.page("word", 0, 10).await.coverage,
            Coverage::Partial,
            "nothing was synced yet"
        );
        home.complete().await;
        assert_eq!(home.page("word", 0, 10).await.coverage, Coverage::Complete);
    });
}
