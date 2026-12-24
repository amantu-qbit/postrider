//! What is found by which query.

use super::*;
use crate::testing::block_on;
use pr_types::api::{Action, Target};

/// Every line is a query and the subjects it finds, newest first.
async fn check(home: &Home, table: &[(&str, &str)]) {
    for (query, found) in table {
        assert_eq!(home.find(query).await, *found, "{query}");
    }
}

#[test]
fn words_are_found_wherever_they_are() {
    block_on(async {
        let home = Home::new().await;
        let mails = vec![
            letter("Dinner on Friday").text("Shall we meet at the café? Bring a bottle of Müller-Thurgau."),
            letter("Invoice 2026-17").from("Robert Smith", "bob@shop.example").file("Rechnung März.pdf"),
            letter("旅行の計画").text("来週は東京に行きます。").from("山田太郎", "taro@travel.example"),
            letter("Newsletter").html("<p>Big <b>dis</b>count &amp; more</p><script>secret()</script><td>two</td><td>cells</td>"),
        ];
        home.add(mails).await;
        check(
            &home,
            &[
                ("dinner", "Dinner on Friday"),
                ("DINNER friday", "Dinner on Friday"),
                ("dinner invoice", ""),
                ("cafe", "Dinner on Friday"),
                ("muller thurgau", "Dinner on Friday"),
                ("\"bottle of muller\"", "Dinner on Friday"),
                ("\"of bottle\"", ""),
                ("anna", "Newsletter, Dinner on Friday"),
                ("anna@friends.example", "Newsletter, Dinner on Friday"),
                ("smith", "Invoice 2026-17"),
                ("rechnung", "Invoice 2026-17"),
                ("2026-17", "Invoice 2026-17"),
                ("discount", "Newsletter"),
                ("secret", ""),
                ("\"two cells\"", "Newsletter"),
                ("twocells", ""),
                ("東京", "旅行の計画"),
                ("東京に行き", "旅行の計画"),
                ("京", "旅行の計画"),
                ("山田", "旅行の計画"),
                ("京都", ""),
                // Only the last word may go on, and only if it says enough.
                ("din", "Dinner on Friday"),
                ("din friday", ""),
                ("di", ""),
                ("\"dinner\" fri", "Dinner on Friday"),
                (
                    "",
                    "Newsletter, 旅行の計画, Invoice 2026-17, Dinner on Friday",
                ),
                ("dinner OR invoice", "Invoice 2026-17, Dinner on Friday"),
                ("anna -dinner", "Newsletter"),
                ("-anna", "旅行の計画, Invoice 2026-17"),
                ("-{dinner invoice 旅行}", "Newsletter"),
                ("-(anna dinner)", "Newsletter, 旅行の計画, Invoice 2026-17"),
                (
                    "(dinner friday) OR (invoice robert)",
                    "Invoice 2026-17, Dinner on Friday",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn what_other_scripts_write_together_with_a_word_does_not_hide_it() {
    block_on(async {
        let home = Home::new().await;
        let mails = vec![
            letter("a").text("موعد الاجتماع غدا"),
            letter("b").text("شكرا على الحضور للاجتماع"),
            letter("c").text("اجتماع جديد"),
            letter("d")
                .text("الفندق والمطار")
                .from("سعاد المنصوري", "suad@travel.example"),
            letter("e").text("הפגישה תתקיים מחר"),
            letter("f").text("אין פגישות השבוע"),
        ];
        home.add(mails).await;
        check(
            &home,
            &[
                ("اجتماع", "c, b, a"),
                ("subject:اجتماع", ""),
                // Whoever types the article means it.
                ("الاجتماع", "b, a"),
                ("مطار فندق", "d"),
                ("from:منصوري", "d"),
                ("شكرا -اجتماع", ""),
                ("شكرا -فندق", "b"),
                // The last word goes on while it is typed.
                ("اجتم", "c, b, a"),
                ("פגישה", "e"),
                ("פגיש", "f, e"),
                // Next to each other as they are written.
                ("\"موعد الاجتماع\"", "a"),
                ("\"موعد اجتماع\"", ""),
            ],
        )
        .await;
    });
}

#[test]
fn people_are_found_by_name_address_and_domain() {
    block_on(async {
        let home = Home::new().await;
        let person = |n: &str, e: &str| Address::new(Some(n), e);
        let mails = vec![
            letter("one").from("Anna Schmidt", "anna@example.com"),
            letter("two").from("Joanna", "joanna@example.com"),
            letter("three").from("Anna", "anna@example.com.evil.example"),
            letter("four")
                .from("Me", "me@example.org")
                .to("Smith, Ben", "Ben.Smith@example.com")
                .at(&["sent"]),
            letter("five").with(|m| m.headers.cc = vec![person("Carla", "carla@example.net")]),
            letter("six").with(|m| m.headers.bcc = vec![person("Dora", "dora@example.net")]),
            letter("seven").with(|m| m.headers.delivered_to = vec!["me+shop@example.org".into()]),
            letter("eight").with(|m| m.headers.list_id = Some("dev.rust-lang.example".into())),
            letter("nine").with(|m| {
                m.headers.from = Vec::new();
                m.headers.sender = Some(person("Emil", "emil@example.com"));
            }),
        ];
        home.add(mails).await;
        check(
            &home,
            &[
                ("from:anna@example.com ", "one"),
                ("from:anna@example.com is:unread", "one"),
                // While the address is being typed, the other could be meant as well.
                ("from:anna@example.com", "three, one"),
                ("from:anna@", "eight, seven, six, five, three, one"),
                ("from:anna is:unread", "eight, seven, six, five, three, one"),
                ("from:joanna", "two"),
                ("from:@example.com is:unread", "nine, two, one"),
                ("from:example.com is:unread", "nine, three, two, one"),
                ("from:\"Anna Schmidt <anna@example.com>\" is:unread", "one"),
                ("from:(anna schmidt) subject:one", "one"),
                ("from:{joanna emil}", "nine, two"),
                ("to:smith", "four"),
                ("to:ben.smith@example.com", "four"),
                ("to:BEN.SMITH@EXAMPLE.COM is:read", ""),
                ("to:carla", "five"),
                ("cc:carla", "five"),
                ("bcc:carla", ""),
                ("bcc:dora", "six"),
                ("to:dora", "six"),
                ("from:carla", ""),
                ("deliveredto:me+shop@example.org", "seven"),
                ("deliveredto:shop", "seven"),
                ("shop", ""),
                ("list:rust-lang", "eight"),
                ("list:dev.rust-lang.example", "eight"),
                ("rust", ""),
                ("from:me", "four"),
                ("to:me -from:anna", "nine, two"),
                ("from:nobody", ""),
            ],
        )
        .await;
    });
}

#[test]
fn everything_else_that_can_be_asked_for() {
    block_on(async {
        let home = Home::new().await;
        let day = |y, m, d| {
            let day = jiff::civil::date(y, m, d).to_zoned_datetime(jiff::tz::TimeZone::system());
            day.unwrap().timestamp().as_second()
        };
        let mails = vec![
            letter("old").received(day(2024, 2, 29)).size(500),
            letter("read")
                .flags(Flags::SEEN)
                .received(day(2026, 3, 1))
                .size(5_000_000),
            letter("star")
                .flags(Flags::FLAGGED)
                .received(day(2026, 3, 2) - 1),
            letter("important")
                .flags(Flags::IMPORTANT)
                .received(day(2026, 3, 2)),
            letter("file").file("Big plan.PDF").size(0),
            letter("promo").category(Category::Promotions),
            letter("id").with(|m| m.headers.message_id = Some("Abc.123@mail.example".into())),
        ];
        let ids = home.add(mails).await;
        check(
            &home,
            &[
                ("is:read", "read"),
                ("is:unread", "id, promo, file, important, star, old"),
                ("is:starred", "star"),
                ("-is:starred is:unread", "id, promo, file, important, old"),
                ("is:important", "important"),
                ("has:attachment", "file"),
                ("filename:pdf", "file"),
                ("filename:\"big plan.pdf\"", "file"),
                ("filename:big", "file"),
                ("filename:plans", ""),
                (
                    "-has:attachment is:unread -id",
                    "promo, important, star, old",
                ),
                ("larger:5M", "read"),
                ("larger:5000001", ""),
                ("smaller:501", "old"),
                ("smaller:500", ""),
                // Its size is not known.
                ("file -larger:1", "file"),
                ("file smaller:1G", ""),
                ("before:2024/3/1", "old"),
                ("after:2026/3/1 before:2026/3/2", "star, read"),
                ("after:2026/3/2 before:2026/3/3", "important"),
                ("newer_than:2d", "id, promo, file"),
                ("category:promotions", "promo"),
                (
                    "category:primary is:unread",
                    "id, file, important, star, old",
                ),
                ("rfc822msgid:<Abc.123@mail.example>", "id"),
                ("rfc822msgid:abc.123@mail.example", ""),
                ("id -rfc822msgid:Abc.123@mail.example", ""),
            ],
        )
        .await;

        let (snoozed, muted) = (home.thread(ids[0]).await, home.thread(ids[1]).await);
        let act = |t, action| {
            home.store.act(
                Target::Threads {
                    ids: vec![t],
                    view: None,
                },
                action,
            )
        };
        act(snoozed, Action::Snooze { until: NOW + DAY })
            .await
            .unwrap();
        act(muted, Action::Mute).await.unwrap();
        check(
            &home,
            &[
                ("is:snoozed", "old"),
                ("in:inbox", "id, promo, file, important, star"),
                ("-in:inbox", "read, old"),
                ("is:muted", "read"),
                ("-is:muted -is:unread", ""),
                ("in:archive", "read"),
            ],
        )
        .await;
    });
}

#[test]
fn trash_and_junk_are_only_searched_if_the_query_names_them() {
    block_on(async {
        let home = Home::new().await;
        let mails = vec![
            letter("report one"),
            letter("report two").at(&["trash"]),
            letter("report three").at(&["junk"]),
            letter("report four").at(&["trash", "work"]),
        ];
        let ids = home.add(mails).await;
        check(
            &home,
            &[
                ("report", "report one"),
                ("in:trash", "report four, report two"),
                ("report in:spam", "report three"),
                (
                    "report {in:trash in:inbox}",
                    "report four, report two, report one",
                ),
                (
                    "report {in:trash in:spam}",
                    "report four, report three, report two",
                ),
                (
                    "in:anywhere report",
                    "report four, report three, report two, report one",
                ),
                ("report -in:trash", "report one"),
                ("report -in:inbox", ""),
                ("label:work", ""),
                ("label:work in:trash", "report four"),
                ("in:all", "report one"),
            ],
        )
        .await;
        // Whoever asks about single messages wants to know.
        assert_eq!(home.matching("subject:report", &ids).await.matching, ids);
        assert_eq!(
            home.matching("in:trash", &ids).await.matching,
            [ids[1], ids[3]]
        );
        assert_eq!(home.matching("in:all", &ids).await.matching, [ids[0]]);
    });
}

#[test]
fn mailboxes_are_found_by_what_people_call_them() {
    block_on(async {
        let home = Home::new().await;
        let mails = vec![
            letter("a").at(&["work"]),
            letter("b").at(&["work/special offers"]),
            letter("c").at(&["to do", "inbox"]),
            letter("d").at(&["überweisung"]),
            letter("e").at(&["sent"]),
            letter("i").at(&["best „of“ 5\" \"disks\""]),
        ];
        home.add(mails).await;
        let folders = vec![
            letter("f").at(&["projects/alpha"]),
            letter("g").at(&["archive"]),
            letter("h").at(&["sent"]),
        ];
        home.add_to(home.firm, folders).await;
        check(
            &home,
            &[
                ("label:work", "a"),
                ("in:Work", "a"),
                ("label:work/special-offers", "b"),
                ("label:work-special-offers", "b"),
                ("label:\"Work/Special offers\"", "b"),
                ("label:\"special offers\"", "b"),
                ("label:to-do", "c"),
                ("label:\"to do\"", "c"),
                ("label:uberweisung", "d"),
                // Nobody can write its quotation marks into a query.
                ("label:\"Best of 5 disks\"", "i"),
                ("label:alpha", "f"),
                ("in:projects/alpha", "f"),
                ("in:sent", "h, e"),
                ("label:{work to-do}", "c, a"),
                ("-label:work -in:sent", "g, f, i, d, c, b"),
                ("in:archive", "g, i, d, b, a"),
                // Still being typed.
                ("label:spec", "b"),
                ("label:spec is:unread", ""),
            ],
        )
        .await;
        let page = home.page("label:spec is:unread", 0, 10).await;
        assert_eq!(
            page.query_error.as_deref(),
            Some("There is no label or folder “spec”")
        );
        assert_eq!(home.page("label:work", 0, 10).await.query_error, None);
        let one = View::Search {
            query: "in:sent".into(),
            account_id: Some(home.firm),
        };
        let req = ListReq {
            view: one,
            offset: 0,
            limit: 10,
            preview: false,
        };
        let page = home.store.search(req, Vec::new()).await.unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|t| t.subject.as_str())
                .collect::<Vec<_>>(),
            ["h"]
        );
    });
}

#[test]
fn what_is_here_only_by_chance_is_found_if_the_server_says_so() {
    block_on(async {
        let home = Home::new().await;
        let lamps = |places: [&str; 2]| {
            let numbered = ["Lamp one", "Lamp two"].into_iter().zip(places);
            numbered.map(|(s, at)| letter(s).at(&[at])).collect()
        };
        let mut ids = home.add_to(home.firm, lamps(["projects", "archive"])).await;
        ids.extend(home.add(lamps(["to do", "work"])).await);
        check(&home, &[("lamp", "Lamp two, Lamp one, Lamp two, Lamp one")]).await;

        // Somebody has looked into them, or they have not been deleted yet.
        for (account, mailbox) in [
            (home.firm, "projects"),
            (home.me, "to do"),
            (home.me, "all mail"),
        ] {
            let id = home.mailbox(account, mailbox).await;
            let settings = crate::MailboxSettings {
                synced: Some(false),
                ..Default::default()
            };
            home.store.set_mailbox_settings(id, settings).await.unwrap();
        }
        check(
            &home,
            &[("lamp", "Lamp two, Lamp two"), ("in:projects lamp", "")],
        )
        .await;
        let told = async |query: &str| {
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
            let page = home.store.search(req, vec![ids[0]]).await.unwrap();
            let subjects: Vec<_> = page.items.into_iter().map(|t| t.subject).collect();
            subjects.join(", ")
        };
        assert_eq!(told("lamp").await, "Lamp two, Lamp two, Lamp one");
        assert_eq!(told("in:projects lamp").await, "Lamp one");
    });
}
