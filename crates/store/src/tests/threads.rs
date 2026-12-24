//! Which messages form a conversation.

use super::*;
use pr_types::api::Settings;

impl Desk {
    /// The conversations as groups of letters, by the numbers in the order of `ids`.
    async fn groups(&self, ids: &[MessageId]) -> Vec<Vec<usize>> {
        let mut groups: Vec<(ThreadId, Vec<usize>)> = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let t = self.thread_of(*id).await;
            match groups.iter_mut().find(|(g, _)| *g == t) {
                Some((_, l)) => l.push(i + 1),
                None => groups.push((t, vec![i + 1])),
            }
        }
        groups.into_iter().map(|(_, l)| l).collect()
    }

    async fn put_each(&self, letters: &[Letter]) -> Vec<MessageId> {
        let mut ids = Vec::new();
        for l in letters {
            ids.push(self.put_one(l, &["Inbox"]).await);
        }
        ids
    }

    async fn catch_up(&self) {
        while self.store.catch_up().await.unwrap().is_some() {}
    }
}

/// Every order of a few things.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for o in orders(n - 1) {
        for at in 0..n {
            let mut o = o.clone();
            o.insert(at, n - 1);
            out.push(o);
        }
    }
    out
}

/// The same letters in every order. The groups have to be the same each time.
fn grouped(letters: &[Letter], expected: &[&[usize]]) {
    for order in orders(letters.len()) {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            let sorted: Vec<Letter> = order.iter().map(|i| letters[*i].clone()).collect();
            desk.put_each(&sorted).await;
            let refs = letters
                .iter()
                .map(|l| desk.address(l.n, &["Inbox"]))
                .collect();
            let ids = desk.store.resolve(desk.account, refs).await.unwrap();
            let ids: Vec<MessageId> = ids.into_iter().map(Option::unwrap).collect();
            assert_eq!(desk.groups(&ids).await, expected, "in the order {order:?}");
            desk.check().await;
        });
    }
}

#[test]
fn references_connect_messages_in_any_order() {
    let l = |n: u32, refs: &[u32]| Letter {
        references: refs.iter().map(|r| message_id(*r)).collect(),
        subject: if n == 1 {
            "Lunch".into()
        } else {
            "Re: Lunch".into()
        },
        ..letter(n)
    };
    grouped(
        &[l(1, &[]), l(2, &[1]), l(3, &[1, 2]), l(4, &[2])],
        &[&[1, 2, 3, 4]],
    );
    // The one that all refer to never arrives.
    grouped(&[l(2, &[1]), l(3, &[1]), l(4, &[1])], &[&[1, 2, 3]]);
    // Nothing in common.
    let other = |n| Letter {
        subject: format!("Something else {n}"),
        ..letter(n)
    };
    grouped(&[other(1), other(2), other(3)], &[&[1], &[2], &[3]]);
}

#[test]
fn answers_without_references_are_found_by_subject_and_people() {
    let day = |n: u32, d: i64| letter(n).at(NOW - 100 * DAY + d * DAY);
    let question = day(1, 0).subject("Lunch on Friday");
    let answer = |n, d| day(n, d).subject("AW: Lunch on Friday");
    grouped(&[question.clone(), answer(2, 1)], &[&[1, 2]]);
    grouped(&[question.clone(), answer(2, 29)], &[&[1, 2]]);
    grouped(&[question.clone(), answer(2, 31)], &[&[1], &[2]]);
    // From somebody who has nothing to do with it.
    grouped(&[question.clone(), answer(2, 1).from("Eve")], &[&[1], &[2]]);
    // The same subject alone means nothing, such as "Invoice" every month.
    grouped(
        &[question.clone(), day(2, 1).subject("Lunch on Friday")],
        &[&[1], &[2]],
    );
    // An answer is no older than the question.
    grouped(&[question.clone(), answer(2, -3)], &[&[1], &[2]]);
    // Without a subject there is nothing to compare.
    grouped(
        &[day(1, 0).subject(""), day(2, 1).subject("Re:")],
        &[&[1], &[2]],
    );
}

#[test]
fn nobody_can_glue_foreign_conversations_together() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put_each(&[
                letter(1).subject("Contract"),
                letter(2).subject("Holiday"),
                // Refers to both, and pretends to belong to one of them.
                Letter {
                    references: vec![message_id(1), message_id(2)],
                    ..letter(3).from("Eve").subject("Re: Holiday")
                },
            ])
            .await;
        assert_eq!(desk.groups(&ids).await, [vec![1], vec![2, 3]]);
    });
}

#[test]
fn a_late_link_merges_conversations_and_old_ids_keep_working() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let l = |n: u32| letter(n).subject("Re: Budget");
        // Only the third knows the first two.
        let mut ids = desk
            .put_each(&[letter(1).subject("Budget"), l(2).from("Bob").reply_to(9)])
            .await;
        let old: Vec<ThreadId> = vec![desk.thread_of(ids[0]).await, desk.thread_of(ids[1]).await];
        assert_ne!(old[0], old[1]);
        let target = |id: MessageId| Target::Messages { ids: vec![id] };
        desk.store
            .act(target(ids[1]), Action::Snooze { until: NOW + DAY })
            .await
            .unwrap();
        let link = Letter {
            references: vec![message_id(1), message_id(9)],
            ..l(3).from("Bob")
        };
        ids.push(desk.put_one(&link, &["Inbox"]).await);
        assert_eq!(desk.groups(&ids).await, [vec![1, 2, 3]]);
        for id in old {
            let t = desk.store.thread(id).await.unwrap().detail;
            assert_eq!(t.messages.len(), 3);
            // What was decided about one of them holds for all.
            assert_eq!(t.snoozed_until, Some(NOW + DAY));
            let acted = desk
                .store
                .act(
                    Target::Threads {
                        ids: vec![id],
                        view: None,
                    },
                    Action::Star,
                )
                .await
                .unwrap();
            desk.store.undo(acted.undo.unwrap()).await.unwrap();
        }
        desk.check().await;
    });
}

#[test]
fn the_word_of_a_server_that_groups_counts() {
    block_on(async {
        let mut desk = Desk::new(Shape::Sets).await;
        let mut new = account(Shape::Sets);
        new.caps.server_threads = true;
        desk.account = desk.store.add_account(new).await.unwrap().id;
        desk.list().await;
        desk.read_all(&desk.scopes()[0]).await;
        let ids = desk
            .put_each(&[
                letter(1).thread_key("a"),
                letter(2).thread_key("a"),
                // Our own rules would connect this one.
                letter(3).reply_to(1).thread_key("b"),
            ])
            .await;
        assert_eq!(desk.groups(&ids).await, [vec![1, 2], vec![3]]);
        // It can change its mind.
        desk.put_each(&[letter(3).reply_to(1).thread_key("a")])
            .await;
        assert_eq!(desk.groups(&ids).await, [vec![1, 2, 3]]);
        desk.put_each(&[letter(2).thread_key("c")]).await;
        assert_eq!(desk.groups(&ids).await, [vec![1, 3], vec![2]]);
        desk.check().await;
    });
}

#[test]
fn without_conversations_only_copies_stay_together() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let letters: Vec<Letter> = (1..=8)
            .map(|n| {
                if n % 2 == 0 {
                    letter(n).subject("Re: x").reply_to(n - 1)
                } else {
                    letter(n).subject("x")
                }
            })
            .collect();
        let mut ids = desk.put_each(&letters).await;
        ids.push(desk.put_one(&letters[0], &["Work"]).await);
        let together: Vec<Vec<usize>> = vec![vec![1, 2, 9], vec![3, 4], vec![5, 6], vec![7, 8]];
        assert_eq!(desk.groups(&ids).await, together);
        desk.click_in("Inbox", ids[1], "mute").await;

        let set = async |store: &Store, conversations| {
            let settings = Settings {
                conversations,
                ..store.settings().await.unwrap()
            };
            store.set_settings(settings).await.unwrap();
        };
        set(&desk.store, false).await;
        // New mail follows at once.
        ids.push(desk.put_one(&letter(20).reply_to(1), &["Inbox"]).await);
        assert_eq!(desk.groups(&ids).await.last().unwrap(), &[10]);
        // The rest is regrouped in steps, which survive a restart.
        desk.store.catch_up().await.unwrap().unwrap();
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        desk.catch_up().await;
        let alone: Vec<Vec<usize>> = vec![
            vec![1, 9],
            vec![2],
            vec![3],
            vec![4],
            vec![5],
            vec![6],
            vec![7],
            vec![8],
            vec![10],
        ];
        assert_eq!(desk.groups(&ids).await, alone);
        assert!(
            desk.store
                .thread(desk.thread_of(ids[0]).await)
                .await
                .unwrap()
                .detail
                .muted,
            "decisions stay"
        );
        desk.check().await;

        set(&desk.store, true).await;
        desk.catch_up().await;
        assert_eq!(desk.groups(&ids).await[1..], together[1..]);
        assert_eq!(desk.thread_of(ids[0]).await, desk.thread_of(ids[9]).await);
        desk.check().await;
    });
}

#[test]
fn a_conversation_does_not_grow_without_end() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // A machine that writes the same subject and refers to the same message again and again.
        let letters: Vec<Letter> = (2..=1011)
            .map(|n| letter(n).subject("Re: Backup done").reply_to(1))
            .collect();
        desk.put(&letters, &["Inbox"]).await;
        assert_eq!(desk.number("SELECT max(total) FROM thread").await, 1000);
        assert_eq!(desk.number("SELECT count(*) FROM thread").await, 2);
        desk.check().await;
    });
}
