//! `threads.list` with what the user types into the search box.
//!
//! The texts of the letters are not here, because they are too old for that. Only the server finds the words
//! in them.

use super::*;
use crate::actions::apply;
use pr_types::api::{Action, ActionReq, Suggestion, Target};

fn view(query: &str) -> View {
    View::Search {
        query: query.into(),
        account_id: None,
    }
}
fn subjects(page: &ThreadPage) -> Vec<&str> {
    page.items.iter().map(|t| t.subject.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_here_is_found_at_once_and_the_rest_by_the_server() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 3)).await;
        send_away(&mut b, "Work").await;
        for i in 10..13 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i * 60);
        }
        let here = ["Letter probe", "Letter 2", "Letter 1", "Letter 0"];
        let answer = Arc::new(Notify::new());
        b.server.fault(Call::Search, Fault::Hold(answer.clone()));
        let first = page(&b, &view("subject:letter"), 0).await;
        assert_eq!(
            (subjects(&first), first.coverage),
            (here.to_vec(), Coverage::Loading),
            "{style:?}"
        );
        answer.notify_one();
        let all = finished(&mut b, &view("subject:letter")).await;
        let everywhere = [
            "Letter probe",
            "Letter 12",
            "Letter 11",
            "Letter 10",
            "Letter 2",
            "Letter 1",
            "Letter 0",
        ];
        assert_eq!(
            (subjects(&all), all.coverage),
            (everywhere.to_vec(), Coverage::Complete),
            "{style:?}"
        );
        assert_eq!((all.total, all.unread, all.query_error), (7, 7, None));

        // One word that only the subject has, and one that only the text has.
        b.server.fault(Call::Search, Fault::Hold(answer.clone()));
        assert_eq!(page(&b, &view("letter \"text of 1\""), 0).await.total, 0);
        answer.notify_one();
        let texts = finished(&mut b, &view("letter \"text of 1\"")).await;
        assert_eq!(
            subjects(&texts),
            ["Letter 12", "Letter 11", "Letter 10", "Letter 1"],
            "{style:?}"
        );
        assert_eq!(b.server.count(Call::Search), 2);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_server_has_found_has_to_meet_the_other_conditions_as_well() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 3)).await;
        assert_eq!(
            subjects(&finished(&mut b, &view("text")).await),
            ["Letter 2", "Letter 1", "Letter 0"],
            "{style:?}"
        );
        let on = async |b: &Bench, subject: &str, action| {
            let target = b.thread(subject).await;
            apply(&b.session, ActionReq { target, action })
                .await
                .unwrap();
        };
        on(&b, "Letter 1", Action::Star).await;
        on(&b, "Letter 2", Action::Trash).await;
        assert_eq!(
            subjects(&page(&b, &view("text"), 0).await),
            ["Letter 1", "Letter 0"],
            "{style:?}"
        );
        b.settled().await;
        for (query, expected) in [
            ("text is:starred", vec!["Letter 1"]),
            ("text -is:starred", vec!["Letter 0"]),
            ("text in:trash", vec!["Letter 2"]),
            ("text in:anywhere", vec!["Letter 2", "Letter 1", "Letter 0"]),
            ("text from:somebody", vec![]),
        ] {
            assert_eq!(
                subjects(&finished(&mut b, &view(query)).await),
                expected,
                "{style:?}: {query}"
            );
        }
        // Somebody else has deleted it, and it is not here any more.
        let id = b
            .server
            .messages("INBOX")
            .iter()
            .find(|m| m.subject == "Letter 0")
            .unwrap()
            .id;
        b.server.delete(id);
        b.until("it is gone", async || {
            subjects(&page(&b, &view("text"), 0).await) == ["Letter 1"]
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_search_is_called_complete_before_it_is() {
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 3)).await;
        for n in 1..=20 {
            // Each is a query of its own.
            let query = view(&["text"; 20][..n].join(" "));
            let mut seen = page(&b, &query, 0).await;
            while seen.coverage == Coverage::Loading {
                seen = page(&b, &query, 0).await;
            }
            assert_eq!(
                (seen.total, seen.coverage),
                (3, Coverage::Complete),
                "{style:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_scrolls_to_the_end_of_a_search_gets_the_rest() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        for i in 0..250 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i * 60);
        }
        let mut seen = Vec::new();
        loop {
            let page = page(&b, &view("text"), seen.len() as u32).await;
            seen.extend(page.items.iter().map(|t| t.subject.clone()));
            match page.coverage {
                Coverage::Loading => assert_eq!(changed(&mut b).await, None),
                Coverage::Complete if page.items.is_empty() => break,
                _ => assert!(
                    !page.items.is_empty(),
                    "{style:?}: nobody asks for the rest"
                ),
            }
        }
        let expected = (0..250).rev().map(|i| format!("Letter {i}"));
        let expected: Vec<_> = std::iter::once("Letter probe".to_owned())
            .chain(expected)
            .collect();
        assert_eq!(seen, expected, "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_asks_nobody_and_wants_whole_words() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let preview = async |b: &Bench, query: &str| {
        let req = ListReq {
            view: view(query),
            offset: 0,
            limit: 50,
            preview: true,
        };
        list(&b.session, req).await.unwrap()
    };
    let whole = preview(&b, "subject:letter").await;
    assert_eq!((whole.total, whole.coverage), (2, Coverage::Complete));
    assert_eq!(preview(&b, "subject:lett").await.total, 0);
    assert_eq!(
        page(&b, &view("subject:lett"), 0).await.total,
        2,
        "nobody has to type it to the end"
    );
    finished(&mut b, &view("subject:lett")).await;
    let (asked, wrong) = (
        b.server.count(Call::Search),
        preview(&b, "larger:much").await,
    );
    assert!(wrong.query_error.is_some());

    send_away(&mut b, "Work").await;
    assert_eq!(
        preview(&b, "subject:letter").await.coverage,
        Coverage::Partial,
        "the user may miss something"
    );
    assert_eq!(b.server.count(Call::Search), asked);
    let remembered = async || b.session.store.suggest("subject:l", 9).await.unwrap();
    b.until("it is remembered", async || !remembered().await.is_empty())
        .await;
    assert_eq!(
        remembered().await,
        [Suggestion::Recent {
            query: "subject:lett".into()
        }]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_in_one_account_concerns_only_this_one() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let other = FakeServer::new(Style::Labels).with(|o| o.drop_box = true);
    other.deliver("INBOX", letter(7));
    let id = b.add_account("other@example.com", &other).await;
    let everything = View::All {
        account_id: Some(id),
    };
    b.until("it is here", async || {
        let page = page(&b, &everything, 0).await;
        page.coverage == Coverage::Complete && page.items.iter().any(|row| !row.snippet.is_empty())
    })
    .await;

    // A drop box cannot search, and does not have to: everything is here.
    let own = View::Search {
        query: "text".into(),
        account_id: Some(id),
    };
    let page_of = page(&b, &own, 0).await;
    assert_eq!(
        (subjects(&page_of), page_of.coverage),
        (vec!["Letter 7"], Coverage::Complete)
    );
    assert_eq!(
        (b.server.count(Call::Search), other.count(Call::Search)),
        (0, 0)
    );

    let all = finished(&mut b, &view("text")).await;
    assert_eq!(
        (subjects(&all), all.coverage),
        (vec!["Letter 7", "Letter 1", "Letter 0"], Coverage::Complete)
    );
    assert_eq!(
        (b.server.count(Call::Search), other.count(Call::Search)),
        (1, 0)
    );
    // What the other server has found does not get in.
    assert_eq!(subjects(&page(&b, &own, 0).await), ["Letter 7"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_without_an_answer_says_that_something_may_be_missing() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 2)).await;
        send_away(&mut b, "Work").await;
        b.server.offline(true);
        b.account().sync_now();
        b.until("it is offline", async || !b.account().is_online())
            .await;
        let page_of = page(&b, &view("letter"), 0).await;
        assert_eq!(
            (page_of.total, page_of.coverage),
            (3, Coverage::Partial),
            "{style:?}"
        );
        b.server.offline(false);
        b.account().wake();
        // The user still looks at it.
        b.until("the server has answered", async || {
            page(&b, &view("letter"), 0).await.coverage == Coverage::Complete
        })
        .await;
        assert_eq!(b.server.count(Call::Search), 1, "{style:?}");
        let mut target = Target::Everything {
            view: view("letter"),
            up_to: page_of.up_to,
        };
        apply(
            &b.session,
            ActionReq {
                target: target.clone(),
                action: Action::Archive,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            page(&b, &view("letter"), 0).await.total,
            3,
            "it is found in the archive as well"
        );
        if let Target::Everything { view, .. } = &mut target {
            *view = View::Search {
                query: "in:inbox letter".into(),
                account_id: None,
            };
        }
        let left = apply(
            &b.session,
            ActionReq {
                target,
                action: Action::Archive,
            },
        )
        .await
        .unwrap();
        assert_eq!(left.count, 0, "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_is_switched_off_is_not_asked() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 2)).await;
        send_away(&mut b, "Work").await;
        let own = View::Search {
            query: "letter".into(),
            account_id: Some(b.id),
        };
        let off = pr_store::AccountSettings {
            enabled: Some(false),
            ..Default::default()
        };
        b.session
            .start_account(b.session.store.update_account(b.id, off).await.unwrap())
            .await
            .unwrap();
        let found = page(&b, &own, 0).await;
        assert_eq!(
            (found.total, found.coverage),
            (3, Coverage::Partial),
            "{style:?}"
        );
        assert_eq!(b.server.count(Call::Search), 0);
    }
}
