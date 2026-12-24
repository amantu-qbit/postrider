//! What is offered while the user types.

use super::*;
use crate::AccountSettings;
use crate::testing::block_on;
use pr_types::ContactId;
use pr_types::api::{Contact, Suggestion};

impl Home {
    /// In few words, best first.
    async fn suggest(&self, text: &str, limit: u32) -> String {
        let one = |s: Suggestion| match s {
            Suggestion::Recent { query } => format!("recent {query}"),
            Suggestion::Contact { address } => format!("person {}", address.email),
            Suggestion::Label { name, .. } => format!("label {name}"),
            Suggestion::Thread { subject, from, .. } => format!("mail {subject} ({from})"),
            Suggestion::Operator { text, .. } => format!("operator {text}"),
        };
        let all = self.store.suggest(text, limit).await.unwrap();
        all.into_iter().map(one).collect::<Vec<_>>().join(", ")
    }

    async fn remember(&self, queries: &[&str]) {
        for q in queries {
            self.store.remember_search(q).await.unwrap();
        }
    }
}

#[test]
fn queries_are_remembered_once_and_the_latest_come_first() {
    block_on(async {
        let home = Home::new().await;
        assert_eq!(home.suggest("", 10).await, "");
        home.remember(&[
            "from:anna",
            "Rust  Postrider",
            "",
            "  ",
            "invoice is:unread",
            "rust postrider",
        ])
        .await;
        assert_eq!(
            home.suggest("", 10).await,
            "recent rust postrider, recent invoice is:unread, recent from:anna"
        );
        assert_eq!(
            home.suggest("", 2).await,
            "recent rust postrider, recent invoice is:unread"
        );
        assert_eq!(home.suggest("", 0).await, "");
        assert_eq!(home.suggest("inv", 10).await, "recent invoice is:unread");
        // Any word can be meant, and what was typed as a whole comes first.
        assert_eq!(home.suggest("POST", 10).await, "recent rust postrider");
        assert_eq!(home.suggest("ider", 10).await, "");
        assert_eq!(home.suggest("is:un", 10).await, "recent invoice is:unread");
        assert_eq!(
            home.suggest("invoice is:unread", 10).await,
            "",
            "nothing is left to complete"
        );

        home.remember(&["x".repeat(10_000).as_str()]).await;
        assert_eq!(home.suggest("xxx", 10).await, "", "pasted");
        let many: Vec<String> = (0..150).map(|n| format!("query {n:03}!")).collect();
        for q in &many {
            home.remember(&[q]).await;
        }
        let all = home.store.suggest("", 1000).await.unwrap();
        assert_eq!(
            (all.len(), &all[0]),
            (
                MOST_SHOWN,
                &Suggestion::Recent {
                    query: "query 149!".into()
                }
            )
        );
        assert_eq!(home.suggest("query 050!", 10).await, "");
        assert_eq!(
            home.suggest("query 05", 10).await.matches("recent").count(),
            10
        );
        assert_eq!(
            home.suggest("query 04", 10).await,
            "",
            "only the newest hundred are kept"
        );
    });
}

const MOST_SHOWN: usize = 50;

#[test]
fn queries_can_be_forgotten_and_what_says_nothing_is_not_remembered() {
    block_on(async {
        let home = Home::new().await;
        home.remember(&["from:anna", "Räksmörgås", "invoice"]).await;
        home.remember(&[
            "(",
            "\"",
            "OR",
            "-",
            "is:",
            "is:nonsense",
            "color:red",
            "after:soon",
        ])
        .await;
        assert_eq!(
            home.suggest("", 10).await,
            "recent invoice, recent Räksmörgås, recent from:anna"
        );
        let forget = async |q| home.store.forget_search(q).await.unwrap();
        forget(Some("raksmorgas")).await;
        forget(Some("no such query")).await;
        assert_eq!(
            home.suggest("", 10).await,
            "recent invoice, recent from:anna"
        );
        forget(None).await;
        assert_eq!(home.suggest("", 10).await, "");
        home.remember(&["invoice"]).await;
        assert_eq!(home.suggest("inv", 10).await, "recent invoice");
    });
}

#[test]
fn what_was_not_typed_to_its_end_is_not_remembered() {
    block_on(async {
        let home = Home::new().await;
        home.remember(&["rust", "rust pos", "rust postrider"]).await;
        assert_eq!(home.suggest("rust", 10).await, "recent rust postrider");
        // Somebody who comes back later means it.
        home.store.advance_clock(121);
        home.remember(&["rust postrider news"]).await;
        assert_eq!(
            home.suggest("rust", 10).await,
            "recent rust postrider news, recent rust postrider"
        );
        // The shorter one after the longer one was meant as well.
        home.remember(&["rust post"]).await;
        assert_eq!(
            home.suggest("rust", 10).await,
            "recent rust post, recent rust postrider news, recent rust postrider"
        );
    });
}

#[test]
fn people_labels_and_conversations_are_offered_by_their_words() {
    block_on(async {
        let home = Home::new().await;
        home.add(vec![
            letter("Working hours").from("Anna Schmidt", "anna@example.com"),
            letter("work permit").from("Work Office", "office@work.example"),
            letter("nothing").text("work is only mentioned"),
            letter("deleted work").at(&["trash"]),
        ])
        .await;
        for (name, email) in [
            ("Anna Schmidt", "anna@example.com"),
            ("Work Office", "office@work.example"),
        ] {
            let contact = Contact {
                id: ContactId(0),
                name: name.into(),
                email: email.into(),
                frequency: 0,
                last_contact: None,
                saved: true,
                allow_images: false,
                blocked: false,
                category: None,
            };
            home.store.save_contact(contact).await.unwrap();
        }
        assert_eq!(
            home.suggest("work", 10).await,
            "person office@work.example, label Work, label Work/Special offers, \
             mail work permit (Work Office), mail Working hours (Anna Schmidt)"
        );
        // Everything gets a share if there is little space.
        home.remember(&["work in progress"]).await;
        assert_eq!(
            home.suggest("work", 3).await,
            "recent work in progress, person office@work.example, label Work"
        );
        assert_eq!(
            home.suggest("special", 10).await,
            "label Work/Special offers"
        );
        assert_eq!(home.suggest("uber", 10).await, "label Überweisung");
        assert_eq!(home.suggest("to do", 10).await, "label To do");
        // Half a quotation is a text as well.
        assert_eq!(
            home.suggest("\"anna sch", 10).await,
            "person anna@example.com, person anna@friends.example"
        );
        assert_eq!(
            home.suggest("working hou", 10).await,
            "mail Working hours (Anna Schmidt)"
        );
        // Two letters are the beginning of too much, except for people and labels.
        assert_eq!(
            home.suggest("wo", 10).await,
            "recent work in progress, person office@work.example, label Work, label Work/Special offers"
        );
        for question in [
            "from:anna",
            "-work",
            "in:work",
            "work is:unread",
            "work OR anna",
            "label:wo",
            "?",
            "from:",
            "-",
        ] {
            assert_eq!(home.suggest(question, 10).await, "", "{question}");
        }
        // Roles are offered as operators, not by name.
        assert_eq!(home.suggest("inbox", 10).await, "label Inbox/later");
        for strange in [
            "\0",
            "\"",
            "((((",
            "%_'\"*",
            "a\u{301}\u{301}",
            "\u{202e}work",
            &"work ".repeat(5000),
        ] {
            home.store.suggest(strange, 10).await.unwrap();
        }
    });
}

#[test]
fn whoever_has_written_is_offered_after_those_the_user_knows() {
    block_on(async {
        let home = Home::new().await;
        home.add(vec![
            letter("one").from("Dana Whitlock", "dana@whitlock.example"),
            letter("two").from("", "whistle@news.example"),
            letter("three").from("山田太郎", "taro@travel.example"),
            letter("four").from("Dana W.", "DANA@whitlock.example"),
            letter("five")
                .from("White Goods", "offers@white.example")
                .at(&["junk"]),
            letter("six")
                .from("Me Myself", "me@example.org")
                .with(|m| m.headers.to = vec![Address::new(Some("Zoe"), "zoe@travel.example")])
                .at(&["sent"]),
        ])
        .await;
        let ask = async |text: &str, limit| {
            let all = home.store.suggest_senders(text, limit).await.unwrap();
            let one = |a: Address| format!("{} {}", a.name.unwrap_or_default(), a.email);
            all.into_iter().map(one).collect::<Vec<_>>().join(", ")
        };
        assert_eq!(
            ask("whi", 10).await,
            "Dana W. DANA@whitlock.example,  whistle@news.example"
        );
        assert_eq!(ask("whi", 1).await, "Dana W. DANA@whitlock.example");
        // The latest with both words, wherever they are.
        assert_eq!(ask("dana whit", 10).await, "Dana W. DANA@whitlock.example");
        assert_eq!(ask("dana@whit", 10).await, "Dana W. DANA@whitlock.example");
        assert_eq!(ask("太郎", 10).await, "山田太郎 taro@travel.example");
        // The user, spam, and what is no name.
        for nobody in ["myself", "goods", "go", "\""] {
            assert_eq!(ask(nobody, 10).await, "", "{nobody}");
        }
        // Too little to look for anybody else, but these have written lately.
        assert_eq!(
            ask("wh", 10).await,
            "Dana W. DANA@whitlock.example,  whistle@news.example"
        );
        // Before anything is typed, whoever the user writes to comes first.
        assert_eq!(
            ask("", 10).await,
            "Zoe zoe@travel.example, Dana W. DANA@whitlock.example, 山田太郎 taro@travel.example,  whistle@news.example"
        );
        assert_eq!(
            ask("", 2).await,
            "Zoe zoe@travel.example, Dana W. DANA@whitlock.example"
        );
        home.store
            .wrote_to(
                vec![Address::new(Some("Whitney"), "whitney@example.com")],
                1,
            )
            .await
            .unwrap();
        let known =
            "Whitney whitney@example.com, Dana W. DANA@whitlock.example,  whistle@news.example";
        assert_eq!(ask("whi", 10).await, known);
        assert_eq!(ask("w", 10).await, known);
        assert_eq!(
            home.suggest("whit", 10).await,
            "person whitney@example.com, person DANA@whitlock.example"
        );
    });
}

#[test]
fn a_label_that_several_accounts_have_is_offered_once() {
    block_on(async {
        let home = Home::new().await;
        let all = home.store.stored_mailboxes(home.firm).await.unwrap();
        let mut all: Vec<_> = all.into_iter().map(|m| m.remote).collect();
        all.push(mailbox("WORK", None, MailboxKind::Folder));
        home.store
            .reconcile_mailboxes(home.firm, all)
            .await
            .unwrap();
        assert_eq!(
            home.suggest("work", 10).await,
            "label Work, label Work/Special offers"
        );
    });
}

#[test]
fn an_account_that_is_switched_off_is_not_searched_with_the_others() {
    block_on(async {
        let home = Home::new().await;
        home.add(vec![letter("budget one")]).await;
        let theirs = vec![letter("budget two").at(&["projects"])];
        home.add_to(home.firm, theirs).await;
        let switch = async |enabled| {
            let settings = AccountSettings {
                enabled: Some(enabled),
                ..AccountSettings::default()
            };
            home.store
                .update_account(home.firm, settings)
                .await
                .unwrap();
        };
        assert_eq!(home.find("budget").await, "budget two, budget one");
        assert_eq!(
            home.suggest("proj", 10).await,
            "label Projects, label Projects/Alpha"
        );
        switch(false).await;
        assert_eq!(home.find("budget").await, "budget one");
        assert_eq!(
            home.suggest("budget", 10).await,
            "mail budget one (Anna Schmidt)"
        );
        assert_eq!(home.suggest("proj", 10).await, "");
        let who = home.store.suggest_senders("", 10).await.unwrap();
        assert_eq!(who.len(), 1, "{who:?}");
        let view = View::Search {
            query: "budget".into(),
            account_id: Some(home.firm),
        };
        let req = ListReq {
            view,
            offset: 0,
            limit: 10,
            preview: false,
        };
        let page = home.store.search(req, Vec::new()).await.unwrap();
        assert_eq!(page.total, 1, "unless it is the one to be searched");
        switch(true).await;
        assert_eq!(home.find("budget").await, "budget two, budget one");
    });
}
