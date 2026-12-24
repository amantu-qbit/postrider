//! What the lists show, and in which order.

use super::*;
use crate::{AccountSettings, AsOf};
use pr_types::api::{Coverage, RowPerson, ThreadRow};
use pr_types::{PartRole, RemotePart};

impl Desk {
    async fn rows(&self, view: View) -> Vec<ThreadRow> {
        self.store.list(view, 0, 100).await.unwrap().items
    }

    async fn row(&self, place: &str) -> ThreadRow {
        let mut rows = self.rows(self.view(place).await).await;
        assert_eq!(rows.len(), 1);
        rows.remove(0)
    }
}

fn names(people: &[RowPerson]) -> String {
    let one = |p: &RowPerson| format!("{}{}", p.name, if p.unread { "*" } else { "" });
    people.iter().map(one).collect::<Vec<_>>().join(", ")
}

fn role(role: MailboxRole) -> View {
    View::Role {
        role,
        account_id: None,
        category: None,
    }
}

fn part(id: &str, name: &str) -> RemotePart {
    RemotePart {
        id: id.into(),
        mime: "application/pdf".into(),
        charset: None,
        encoding: Default::default(),
        size: 5000,
        name: Some(name.into()),
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    }
}

#[test]
fn a_line_tells_who_wrote_what_and_when() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.put_one(&letter(1).from("Ann Miller").subject("Plan"), &["Inbox"])
            .await;
        assert_eq!(names(&desk.row("Inbox").await.people), "Ann Miller");
        let own = letter(2).mine().reply_to(1).subject("Re: Plan");
        desk.put_one(&own, &["Sent"]).await;
        let mut last = desk.describe(
            &letter(3)
                .from("Bob Smith")
                .reply_to(2)
                .subject("Re: Plan")
                .unread(),
            &["Inbox"],
        );
        last.parts = vec![part("2", "a.pdf"), part("3", "b.pdf")];
        last.flags.set |= Flags::FLAGGED;
        desk.sync("Inbox", vec![Change::Upsert(Box::new(last))])
            .await;

        let row = desk.row("Inbox").await;
        assert_eq!(names(&row.people), "Ann, me, Bob*");
        assert_eq!(
            (row.message_count, row.unread_count, row.starred),
            (3, 1, true)
        );
        assert_eq!(
            (row.subject.as_str(), row.snippet.as_str()),
            ("Plan", "Text 3")
        );
        assert_eq!((row.attachments.len(), row.attachment_count), (2, 2));
        assert_eq!(
            (
                row.attachments[0].part.as_str(),
                row.attachments[0].name.as_str()
            ),
            ("2", "a.pdf")
        );
        assert_eq!(row.date, letter(3).received_at);
        assert!(row.label_ids.is_empty(), "the user is looking at it");
        // In Sent, those who were written to, and when.
        let row = desk.row("Sent").await;
        assert_eq!(names(&row.people), "Ann");
        assert_eq!(row.date, letter(2).received_at);
        assert_eq!(row.label_ids, [desk.id("Inbox").await]);
        desk.check().await;
    });
}

#[test]
fn whoever_has_only_begun_an_answer_has_not_written_yet() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.put_one(&letter(1).from("Ann Miller").subject("Plan"), &["Inbox"])
            .await;
        let answer = |n: u32| letter(n).mine().reply_to(1).subject("Re: Plan");
        desk.put_one(&answer(2), &["Drafts"]).await;
        assert_eq!(names(&desk.row("Inbox").await.people), "Ann Miller");
        assert_eq!(names(&desk.row("Drafts").await.people), "Ann");
        desk.put_one(&answer(3), &["Sent"]).await;
        assert_eq!(names(&desk.row("Inbox").await.people), "Ann, me");
        desk.check().await;
    });
}

#[test]
fn nobody_else_is_shown_as_the_user() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // A sender can write whatever they like into the From line.
        let forged = Letter {
            from: Address::new(Some("Me"), ME),
            ..letter(1)
        };
        desk.put_one(&forged, &["Inbox"]).await;
        assert_eq!(names(&desk.row("Inbox").await.people), "Me");
        let mut real = desk.describe(
            &Letter {
                n: 2,
                ..forged.clone()
            },
            &["Work"],
        );
        real.headers.message_id = Some("other@example.org".into());
        real.from_verified = true;
        desk.sync("Work", vec![Change::Upsert(Box::new(real))])
            .await;
        assert_eq!(names(&desk.row("Work").await.people), "me");
    });
}

#[test]
fn a_list_is_the_same_from_wherever_it_is_read() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // Many of the same minute, so that only the ids decide.
        let letters: Vec<Letter> = (1..=60)
            .map(|n| letter(n).at(NOW - DAY + i64::from(n / 7)))
            .collect();
        desk.put(&letters, &["Inbox"]).await;
        let other = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        assert_ne!(other, desk.account);
        for view in [
            desk.view("Inbox").await,
            role(MailboxRole::Inbox),
            View::All { account_id: None },
        ] {
            let whole: Vec<ThreadId> = desk.rows(view.clone()).await.iter().map(|r| r.id).collect();
            assert_eq!(whole.len(), 60);
            for size in [1, 7, 25, 59, 60, 61] {
                let mut read = Vec::new();
                for offset in (0..70).step_by(size as usize) {
                    let page = desk.store.list(view.clone(), offset, size).await.unwrap();
                    assert_eq!((page.total, page.unread), (60, 0));
                    read.extend(page.items.iter().map(|r| r.id));
                }
                assert_eq!(read, whole, "{size} at a time");
            }
        }
        for (offset, limit) in [(u32::MAX, u32::MAX), (0, 0), (60, 1), (u32::MAX, 0)] {
            let page = desk
                .store
                .list(desk.view("Inbox").await, offset, limit)
                .await
                .unwrap();
            assert!(page.items.is_empty() && page.total == 60);
        }
    });
}

#[test]
fn every_view_shows_what_its_name_says() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let accounts = Some(desk.account);
            for (n, places) in [
                (1, vec!["Inbox"]),
                (2, vec!["Sent"]),
                (3, vec!["Drafts"]),
                (4, vec!["Trash"]),
                (5, vec!["Junk"]),
                (6, vec![shape.archive()]),
                (7, vec!["Work"]),
            ] {
                let mut l = if n == 2 || n == 3 {
                    letter(n).mine()
                } else {
                    letter(n).unread()
                };
                l.flags |= Flags::FLAGGED | Flags::IMPORTANT;
                if n == 3 {
                    l.flags |= Flags::DRAFT;
                }
                desk.put_one(&l, &places).await;
            }
            let views: &[(View, &[u32])] = &[
                (role(MailboxRole::Inbox), &[1]),
                (role(MailboxRole::Sent), &[2]),
                (role(MailboxRole::Drafts), &[3]),
                (role(MailboxRole::Trash), &[4]),
                (role(MailboxRole::Junk), &[5]),
                // Everything that has not been thrown away.
                (role(MailboxRole::All), &[7, 6, 3, 2, 1]),
                (
                    View::All {
                        account_id: accounts,
                    },
                    &[7, 6, 3, 2, 1],
                ),
                (View::Starred { account_id: None }, &[7, 6, 3, 2, 1]),
                (role(MailboxRole::Flagged), &[7, 6, 3, 2, 1]),
                (role(MailboxRole::Important), &[7, 6, 3, 2, 1]),
                (
                    View::Role {
                        role: MailboxRole::Inbox,
                        account_id: accounts,
                        category: Some(Category::Primary),
                    },
                    &[1],
                ),
                (
                    View::Role {
                        role: MailboxRole::Inbox,
                        account_id: accounts,
                        category: Some(Category::Social),
                    },
                    &[],
                ),
                (desk.view("Work").await, &[7]),
                (desk.view("Trash").await, &[4]),
                (View::Snoozed { account_id: None }, &[]),
                (View::Scheduled { account_id: None }, &[]),
                (
                    View::Outbox {
                        account_id: accounts,
                    },
                    &[],
                ),
                // Of an account that does not exist.
                (
                    View::All {
                        account_id: Some(AccountId(99)),
                    },
                    &[],
                ),
                (
                    View::Role {
                        role: MailboxRole::Inbox,
                        account_id: Some(AccountId(99)),
                        category: None,
                    },
                    &[],
                ),
                (
                    View::Mailbox {
                        mailbox_id: MailboxId(999),
                    },
                    &[],
                ),
            ];
            for (view, expected) in views {
                assert_eq!(
                    desk.listed(view.clone()).await,
                    *expected,
                    "{shape:?}: {view:?}"
                );
                let page = desk.store.list(view.clone(), 0, 10).await.unwrap();
                assert_eq!(page.coverage, Coverage::Complete, "{view:?}");
            }
            // The archive is a mailbox where there is one, and otherwise there is nothing to show.
            let archive = desk.listed(role(MailboxRole::Archive)).await;
            assert_eq!(
                archive,
                if shape == Shape::Google {
                    vec![]
                } else {
                    vec![6]
                }
            );
            let page = desk
                .store
                .list(role(MailboxRole::All), 0, 10)
                .await
                .unwrap();
            assert_eq!(page.unread, 3);
        });
    }
}

#[test]
fn numbers_next_to_mailboxes_count_conversations() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put(
                &[
                    letter(1).unread(),
                    letter(2).reply_to(1).unread().at(NOW - 5),
                    letter(3)
                        .from("Shop")
                        .category(Category::Promotions)
                        .unread()
                        .at(NOW - 4),
                    letter(4)
                        .from("Club")
                        .category(Category::Promotions)
                        .at(NOW - 3),
                ],
                &["Inbox"],
            )
            .await;
        let count = async |place: &str| {
            let id = desk.id(place).await;
            let all = desk.store.mailboxes().await.unwrap();
            all.into_iter()
                .find(|m| m.id == id)
                .map(|m| (m.total, m.unread))
                .unwrap()
        };
        assert_eq!(count("Inbox").await, (3, 2));
        let tabs = desk.store.tabs().await.unwrap();
        let of = |c| tabs.iter().find(|t| t.category == c).unwrap();
        assert_eq!(
            (of(Category::Primary).total, of(Category::Primary).unread),
            (1, 1)
        );
        let promotions = of(Category::Promotions);
        assert_eq!(
            (promotions.total, promotions.unread, &promotions.senders),
            (2, 1, &vec!["Shop".to_owned()])
        );
        desk.click_in("Inbox", ids[0], "archive").await;
        assert_eq!(
            (count("Inbox").await, count("Archive").await),
            ((2, 1), (1, 1))
        );
        desk.click_in("", ids[0], "read").await;
        assert_eq!(count("Archive").await, (1, 0));
        desk.check().await;
    });
}

#[test]
fn a_label_is_shown_unless_it_says_nothing() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        desk.put_one(&letter(1), &["Inbox", "Work", "Home"]).await;
        let (inbox, work, home) = (
            desk.id("Inbox").await,
            desk.id("Work").await,
            desk.id("Home").await,
        );
        assert_eq!(desk.row("Inbox").await.label_ids, [work, home]);
        assert_eq!(desk.row("Work").await.label_ids, [inbox, home]);
        // In a tab of the inbox everything is in the inbox.
        let tab = View::Role {
            role: MailboxRole::Inbox,
            account_id: None,
            category: Some(Category::Primary),
        };
        assert_eq!(desk.rows(tab).await[0].label_ids, [work, home]);
        assert_eq!(
            desk.rows(View::All { account_id: None }).await[0].label_ids,
            [inbox, work, home]
        );
        let hidden = crate::MailboxSettings {
            hidden: Some(true),
            ..Default::default()
        };
        desk.store.set_mailbox_settings(work, hidden).await.unwrap();
        assert_eq!(desk.row("Inbox").await.label_ids, [home]);
    });
}

#[test]
fn in_the_trash_only_what_is_there_counts() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.put_one(&letter(1), &["Inbox"]).await;
        desk.put_one(&letter(2).reply_to(1).unread(), &["Inbox"])
            .await;
        let last = desk
            .put_one(&letter(3).reply_to(2).unread(), &["Trash"])
            .await;
        let (inbox, trash) = (desk.row("Inbox").await, desk.row("Trash").await);
        assert_eq!(
            (inbox.message_count, inbox.unread_count, inbox.date),
            (2, 1, letter(2).received_at)
        );
        assert_eq!(
            (trash.message_count, trash.unread_count, trash.date),
            (1, 1, letter(3).received_at)
        );
        assert_eq!(inbox.snippet, "Text 2", "the last one that is still wanted");
        // Reading the conversation shows all, with where they are.
        let detail = desk.store.thread(inbox.id).await.unwrap().detail;
        assert_eq!(detail.messages.len(), 3);
        assert_eq!(detail.messages[2].id, last);
        assert_eq!(detail.messages[2].mailbox_ids, [desk.id("Trash").await]);
    });
}

#[test]
fn a_row_shows_the_date_of_the_newest_message_in_its_list() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.put_one(&letter(2).mine().reply_to(1), &["Sent"]).await;
        let dates = async || (desk.row("Inbox").await.date, desk.row("Sent").await.date);
        let expected = (letter(1).received_at, letter(2).received_at);
        assert_eq!(dates().await, expected);
        // Back from a snooze the inbox sorts it by that moment, which is not when it was written.
        let snooze = Action::Snooze { until: NOW + DAY };
        desk.store
            .act(Target::Messages { ids: vec![id] }, snooze)
            .await
            .unwrap();
        desk.store.wake(NOW + DAY).await.unwrap();
        assert_eq!(desk.row("Inbox").await.returned_at, Some(NOW + DAY));
        assert_eq!(dates().await, expected);
        desk.check().await;
    });
}

#[test]
fn a_conversation_shows_each_message_once() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // The user is on a mailing list: the own copy, and the one that came back.
        let mut own = desk.describe(&letter(1).mine(), &["Sent"]);
        own.headers.bcc = vec![person("Boss")];
        own.parts = vec![part("2", "plan.pdf")];
        desk.sync("Sent", vec![Change::Upsert(Box::new(own))]).await;
        let mut back = desk.describe(&letter(1).mine().unread(), &["Inbox"]);
        back.size = 7777;
        desk.sync("Inbox", vec![Change::Upsert(Box::new(back))])
            .await;
        // Something else that claims the same Message-ID.
        let mut other = desk.describe(&letter(1).from("Eve"), &["Inbox"]);
        other.r#ref = desk.address(5, &["Inbox"]);
        desk.sync("Inbox", vec![Change::Upsert(Box::new(other))])
            .await;

        let all = desk
            .store
            .list(View::All { account_id: None }, 0, 9)
            .await
            .unwrap()
            .items;
        assert_eq!(
            all.len(),
            2,
            "what somebody else has sent is not put into the conversation it pretends to be from"
        );
        let mut open = Vec::new();
        for row in all {
            let found = desk.store.thread(row.id).await.unwrap();
            assert_eq!(
                (
                    row.message_count,
                    found.detail.messages.len(),
                    found.messages.len()
                ),
                (1, 1, 1)
            );
            assert_eq!(found.detail.messages[0].id, found.messages[0].id);
            open.extend(found.detail.messages);
        }
        let mine = open.iter().find(|m| m.from.email == ME).unwrap();
        assert!(mine.outgoing && mine.unread);
        assert_eq!(mine.bcc, [person("Boss")]);
        assert_eq!(
            mine.mailbox_ids,
            [desk.id("Inbox").await, desk.id("Sent").await]
        );
        assert_eq!(
            (mine.attachments.len(), mine.attachments[0].local),
            (1, false)
        );
        let forged = open.iter().find(|m| m.from.email != ME).unwrap();
        assert!(!forged.outgoing);
        desk.check().await;
    });
}

#[test]
fn what_is_missing_from_a_list_is_told() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let coverage = async |view: View| desk.store.view_coverage(view).await.unwrap();
        let inbox = desk.view("Inbox").await;
        assert!(coverage(inbox.clone()).await.is_complete());
        // A folder that has just appeared has not been read.
        let mut list = desk.list_of_server();
        list.push(mailbox("New", None, MailboxKind::Folder));
        list.push(mailbox("kw:todo", None, MailboxKind::Label));
        list.push(RemoteMailbox {
            selectable: false,
            ..mailbox("Parent", None, MailboxKind::Folder)
        });
        desk.store
            .reconcile_mailboxes(desk.account, list)
            .await
            .unwrap();
        let mut scopes = desk.scopes();
        scopes.push(SyncScope {
            id: "New".into(),
            mailboxes: vec!["New".into()],
            rank: 0,
            poll: None,
        });
        desk.store.set_scopes(desk.account, scopes).await.unwrap();
        assert!(coverage(inbox.clone()).await.is_complete());
        assert_eq!(
            coverage(desk.view("New").await).await.incomplete,
            [desk.account]
        );
        // Everything, keywords and stars can be there, too.
        for view in [
            View::All { account_id: None },
            desk.view("kw:todo").await,
            View::Starred { account_id: None },
        ] {
            assert_eq!(
                coverage(view.clone()).await.incomplete,
                [desk.account],
                "{view:?}"
            );
            assert_eq!(
                desk.store.list(view, 0, 1).await.unwrap().coverage,
                Coverage::Partial
            );
        }
        assert!(
            coverage(desk.view("Parent").await).await.is_complete(),
            "nothing can be in it"
        );
        desk.read_all(&SyncScope {
            id: "New".into(),
            mailboxes: vec!["New".into()],
            rank: 0,
            poll: None,
        })
        .await;
        assert!(coverage(View::All { account_id: None }).await.is_complete());

        // Not kept here, so the server has to be asked.
        let off = crate::MailboxSettings {
            synced: Some(false),
            ..Default::default()
        };
        desk.store
            .set_mailbox_settings(desk.id("New").await, off)
            .await
            .unwrap();
        assert_eq!(
            coverage(desk.view("New").await).await.elsewhere,
            [(desk.account, "New".to_owned())]
        );
        assert!(!coverage(View::All { account_id: None }).await.is_complete());
        assert!(coverage(inbox).await.is_complete());
        assert!(coverage(role(MailboxRole::Inbox)).await.is_complete());
    });
}

#[test]
fn messages_can_be_walked_through_by_id() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let kept = desk
            .put(&(1..=5).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await;
        let binned = desk.put_one(&letter(6), &["Trash"]).await;
        let work = desk.put_one(&letter(7), &["Work"]).await;
        let other = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        let (trash, inbox) = (desk.id("Trash").await, desk.id("Inbox").await);
        let all = async |account, mailbox, step| {
            let mut out = Vec::new();
            let mut after = MessageId(0);
            loop {
                let next = desk
                    .store
                    .messages_after(account, mailbox, after, step)
                    .await
                    .unwrap();
                let Some(last) = next.last() else { return out };
                after = *last;
                out.extend(next);
            }
        };
        let mut live = kept.clone();
        live.push(work);
        for step in [1, 2, 100] {
            assert_eq!(all(None, None, step).await, live);
            assert_eq!(all(Some(desk.account), None, step).await, live);
            assert_eq!(all(Some(other), None, step).await, []);
            assert_eq!(all(None, Some(inbox), step).await, kept);
            assert_eq!(all(None, Some(trash), step).await, [binned]);
        }
    });
}

#[test]
fn a_conversation_that_is_gone_is_an_error() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        assert_eq!(
            desk.store.thread(ThreadId(5)).await.unwrap_err().kind,
            pr_types::ErrorKind::NotFound
        );
        let empty = desk
            .store
            .list(
                View::Search {
                    query: "x".into(),
                    account_id: None,
                },
                0,
                5,
            )
            .await;
        assert!(empty.is_err(), "that is the business of `search`");
    });
}

#[test]
fn an_account_that_is_switched_off_is_in_no_view_of_all_accounts() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let mine = [1, 4, 5].map(|n| letter(n).unread());
        let ids = desk.put(&mine, &["Inbox"]).await;
        desk.click(ids[0], "star").await;
        let other = NewAccount {
            email: "other@example.org".into(),
            ..account(Shape::Folders)
        };
        desk.account = desk.store.add_account(other).await.unwrap().id;
        desk.list().await;
        let theirs = [letter(2).unread(), letter(3), letter(6)];
        let theirs = desk.put(&theirs, &["Inbox"]).await;
        desk.click(theirs[1], "star").await;
        let off = desk.account;

        // Subjects from the first to the last, and how many are not read.
        let seen = async |view: View| {
            let all = desk.store.list(view.clone(), 0, 100).await.unwrap();
            assert_eq!(all.total as usize, all.items.len());
            for (n, row) in (0..).zip(&all.items) {
                let one = desk.store.list(view.clone(), n, 1).await.unwrap();
                assert_eq!(one.items, std::slice::from_ref(row), "{n}. of {view:?}");
            }
            let number = |r: &ThreadRow| r.subject.replace("Subject ", "");
            let subjects: Vec<String> = all.items.iter().map(number).collect();
            (subjects.join(" "), all.unread)
        };
        let inbox = |account_id, category| View::Role {
            role: MailboxRole::Inbox,
            account_id,
            category,
        };
        let switch = async |enabled| {
            let settings = AccountSettings {
                enabled: Some(enabled),
                ..AccountSettings::default()
            };
            desk.store.update_account(off, settings).await.unwrap();
        };
        let (all, mine) = (("6 5 4 3 2 1", 4), ("5 4 1", 3));
        let views = [
            (inbox(None, None), all, mine),
            (inbox(None, Some(Category::Primary)), all, mine),
            (View::All { account_id: None }, all, mine),
            (View::Starred { account_id: None }, ("3 1", 1), ("1", 1)),
        ];
        for on in [true, false, true] {
            switch(on).await;
            for (view, all, mine) in &views {
                let want = if on { all } else { mine };
                assert_eq!(
                    seen(view.clone()).await,
                    (want.0.to_owned(), want.1),
                    "{view:?}"
                );
            }
            let missing = desk.store.view_coverage(inbox(None, None)).await.unwrap();
            assert_eq!(missing.incomplete, if on { vec![off] } else { Vec::new() });
            // It can still be looked at by itself.
            assert_eq!(seen(inbox(Some(off), None)).await, ("6 3 2".to_owned(), 1));
        }

        // What nobody sees is not meant by "all of these" either, and does not come back by itself.
        switch(false).await;
        let all = Target::Everything {
            view: inbox(None, None),
            up_to: MessageId(i64::MAX),
        };
        let done = desk.store.act(all, Action::MarkRead).await.unwrap();
        assert_eq!(done.count, 3);
        assert_eq!(desk.show(theirs[0]).await, "Inbox unread");
        let until = desk.store.now() + 60;
        let sleeps = Target::Threads {
            ids: vec![desk.thread_of(theirs[0]).await],
            view: None,
        };
        desk.store
            .act(sleeps, Action::Snooze { until })
            .await
            .unwrap();
        assert_eq!(desk.store.next_wakeup().await.unwrap(), None);
        assert!(desk.store.wake(until).await.unwrap().0.is_empty());
        switch(true).await;
        assert_eq!(desk.store.next_wakeup().await.unwrap(), Some(until));
        assert_eq!(desk.store.wake(until).await.unwrap().0.len(), 1);
        desk.check().await;
    });
}

#[test]
fn headers_of_mail_that_went_past_the_inbox_are_found() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            for (n, place) in (1..).zip(["Inbox", "Work", "Junk", "Trash"]) {
                desk.put_one(&letter(n), &[place]).await;
            }
            desk.put_one(&letter(5).mine().reply_to(1), &["Sent"]).await;
            desk.put_one(&letter(6).mine(), &["Drafts"]).await;
            let found = async |limit| {
                let all = desk.store.recent_headers(desk.account, limit).await;
                all.unwrap().into_iter().map(|h| h.subject)
            };
            assert!(found(10).await.eq(["Subject 2", "Subject 1"]), "{shape:?}");
            // The newest conversations are those of the user, who has to get over them.
            assert_eq!(found(1).await.len(), 1, "{shape:?}");
        });
    }
}

/// Two tasks have changed the same mailbox, and the one that was first is the last to say so.
#[test]
fn of_two_numbers_the_newer_one_counts_whichever_is_heard_first() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1).unread(), &["Inbox"]).await;
        let inbox = desk.id("Inbox").await;
        let read = desk.click(id, "read").await.changes;
        let unread = desk.click(id, "unread").await.changes;
        let numbers = |c: &Changes| {
            let boxes = c.counts.iter().filter(|c| c.mailbox_id == inbox);
            let tabs = c.tabs.iter().map(|t| t.unread);
            boxes.map(|c| c.unread).chain(tabs).collect::<Vec<_>>()
        };
        assert_eq!((numbers(&read), numbers(&unread)), (vec![0, 0], vec![1, 1]));

        for (one, other) in [(&read, &unread), (&unread, &read)] {
            let mut both = one.clone();
            both.merge(other.clone());
            assert_eq!(numbers(&both), [1, 1]);
        }
        let mut told = AsOf::default();
        assert_eq!(numbers(&unread.newer_than(&mut told)), [1, 1]);
        let late = read.newer_than(&mut told);
        assert!(numbers(&late).is_empty());
        // The interface asks what the conversation looks like now.
        assert!(!late.threads.is_empty());
    });
}
