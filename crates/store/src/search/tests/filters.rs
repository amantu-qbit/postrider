//! Judging messages for filters.

use super::*;
use crate::db::Lane;
use crate::search::find::judge;
use crate::testing::{block_on, cpu_time};
use pr_types::{Error, ErrorKind};
use std::time::Duration;

#[test]
fn many_filters_are_asked_at_once() {
    block_on(async {
        let home = Home::new().await;
        let mut ids = Vec::new();
        for n in 0..200 {
            let list = letter(&format!("Digest number {n}"))
                .from("News", &format!("news{n}@list{}.example", n % 40))
                .text("Here are the topics of today: weather, sports and politics.")
                .with(|m| m.headers.list_id = Some("news.example".into()));
            let bill = letter(&format!("Invoice {n}"))
                .file("invoice.pdf")
                .text("Please pay soon.");
            let friend = letter("Dinner").preview("Shall we meet");
            ids.extend(home.add(vec![list, bill, friend]).await);
        }
        let ids = ids.split_off(ids.len() - 200);
        let filters: Vec<Query> = (0..50)
            .map(|n| match n % 5 {
                0 => format!("from:news{n}@list{}.example", n % 40),
                1 => format!("list:news.example subject:\"number {}\"", 150 + n),
                2 => format!("from:list{n}.example OR from:list{}.example", n + 1),
                3 => format!("to:me has:attachment -subject:{n}"),
                _ => format!("politics subject:digest larger:{n}"),
            })
            .map(|text| Query::parse_at(&text, false, NOW).0)
            .collect();
        let queries = filters.clone();
        let some = ids.clone();
        let (all, took) = home
            .store
            .read(Lane::Normal, move |c| {
                let start = cpu_time();
                let all = judge(c, &queries, &some, true)?;
                Ok((all, cpu_time().saturating_sub(start)))
            })
            .await
            .unwrap();
        println!("50 filters over 200 messages: {took:?}");
        assert!(took < Duration::from_millis(300), "{took:?}");

        // The same as one after the other.
        let all: Vec<Matches> = all.into_iter().map(Result::unwrap).collect();
        let at_once = home.store.matching_each(filters.clone(), ids.clone());
        let at_once: Vec<_> = at_once
            .await
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(at_once, all);
        for (filter, answer) in filters.iter().zip(&all) {
            assert_eq!(
                home.store.matching(filter, ids.clone()).await.unwrap(),
                *answer,
                "{}",
                filter.text()
            );
        }
        assert_eq!(all[1].matching.len(), 1, "one digest");
        assert_eq!(all[3].matching.len(), 67, "all invoices");
        assert_eq!(
            (all[4].matching.len(), all[4].text_needed.len()),
            (66, 0),
            "all digests"
        );
        let nothing = home.store.matching_each(filters, Vec::new()).await.unwrap();
        let nothing: Vec<Matches> = nothing.into_iter().map(Result::unwrap).collect();
        assert_eq!(nothing, vec![Matches::default(); 50]);
        let unasked = home.store.matching_each(Vec::new(), ids).await.unwrap();
        assert!(unasked.is_empty());
    });
}

#[test]
fn a_filter_that_names_what_is_gone_does_not_mean_everything() {
    block_on(async {
        let home = Home::new().await;
        // Both accounts have a mailbox Sent, but only one has Work, and the other one Projects.
        let mine = vec![
            letter("a").at(&["inbox", "work"]),
            letter("b").at(&["inbox"]),
        ];
        let others = vec![letter("c").at(&["inbox"]), letter("d").at(&["sent"])];
        let mut ids = home.add(mine).await;
        ids.extend(home.add_to(home.firm, others).await);
        let ask = async |query: &str| {
            let (query, error) = Query::parse_at(query, false, NOW);
            assert!(error.is_none());
            let m = home.store.matching(&query, ids.clone()).await?;
            assert_eq!(m.text_needed, []);
            let n = |id| ids.iter().position(|i| i == id).unwrap().to_string();
            Ok::<_, Error>(m.matching.iter().map(n).collect::<Vec<_>>().join(" "))
        };
        for (query, means) in [
            ("label:work", "0"),
            ("-label:work", "1"),
            ("-label:projects", "2 3"),
            ("-label:sent", "0 1 2"),
            ("-label:work OR subject:c", "1 2"),
            ("-(label:work OR subject:b)", ""),
            ("-(label:work subject:a)", "1 2 3"),
            ("-(-label:work)", "0"),
        ] {
            assert_eq!(ask(query).await.unwrap(), means, "{query}");
        }
        for query in ["-label:gone", "label:gone", "-(subject:a label:gone)"] {
            let e = ask(query).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid);
            assert!(e.message.contains("“gone”"), "{e:?}");
            let (query, _) = Query::parse_at(query, false, NOW);
            let found = home.store.matching_search(&query, ids.clone()).await;
            assert!(found.is_ok(), "somebody is watching a search");
            let checked = home.store.matching(&query, Vec::new()).await;
            assert_eq!(checked.unwrap_err().kind, ErrorKind::Invalid);
        }

        // Who writes a filter sees what it will do.
        let page = async |preview| {
            let view = View::Search {
                query: "-label:gone".into(),
                account_id: None,
            };
            let req = ListReq {
                view,
                offset: 0,
                limit: 10,
                preview,
            };
            let page = home.store.search(req, Vec::new()).await.unwrap();
            assert!(page.query_error.is_some());
            page.total
        };
        assert_eq!((page(true).await, page(false).await), (0, 4));
    });
}

#[test]
fn only_messages_whose_text_makes_a_difference_need_it() {
    block_on(async {
        let home = Home::new().await;
        let ids = home
            .add(vec![
                letter("weather").preview("sunny"),
                letter("report").text("It is raining"),
                letter("nothing").file("a.txt"),
                letter("sealed"),
            ])
            .await;
        home.store.set_unavailable(ids[3]).await.unwrap();
        let ask = async |query: &str| {
            let m = home.matching(query, &ids).await;
            let names = |found: &[MessageId]| {
                let n = |id| ids.iter().position(|i| i == id).unwrap().to_string();
                found.iter().map(n).collect::<Vec<_>>().join(" ")
            };
            (names(&m.matching), names(&m.text_needed))
        };
        for (query, matching, text_needed) in [
            ("raining", "1", "0 2"),
            ("-raining", "3", "0 2"),
            // The headers say enough.
            ("sunny", "0", "2"),
            ("weather", "0", "2"),
            ("subject:weather", "0", ""),
            ("raining subject:weather", "", "0"),
            ("raining subject:report", "1", ""),
            ("raining OR subject:weather", "0 1", "2"),
            ("raining OR from:anna", "0 1 2 3", ""),
            ("-from:anna raining", "", ""),
            ("-(raining subject:report)", "0 2 3", ""),
            // Which files there are is known from the structure, or from the text.
            ("has:attachment", "2", "0"),
            ("-has:attachment", "1 3", "0"),
            ("filename:txt", "2", "0"),
            ("filename:pdf", "", "0"),
            ("in:inbox", "0 1 2 3", ""),
            ("", "0 1 2 3", ""),
        ] {
            assert_eq!(
                ask(query).await,
                (matching.into(), text_needed.into()),
                "{query}"
            );
        }
        // Someone else's ids, or none at all.
        assert_eq!(
            home.matching(
                "",
                &[MessageId(0), MessageId(-1), MessageId(i64::MAX), ids[0]]
            )
            .await
            .matching,
            [ids[0]]
        );
    });
}
