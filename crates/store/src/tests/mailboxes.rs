//! What becomes of mailboxes, and of what is in them, when somebody changes them.

use super::*;
use crate::EmptyLimits;
use MailboxKind::{Folder, Label};
use pr_types::api::Mailbox;
use pr_types::{Error, ErrorKind};

fn plain(name: &str) -> RemoteMailbox {
    mailbox(name, None, Folder)
}
fn nested(parent: &str, name: &str) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: format!("{parent}/{name}"),
        path: parent.split('/').chain([name]).map(str::to_owned).collect(),
        parent: Some(parent.into()),
        ..plain(name)
    }
}

impl Desk {
    /// The server has these mailboxes besides the usual ones.
    async fn list_with(&self, more: Vec<RemoteMailbox>) -> crate::Reconciled {
        let mut list = self.list_of_server();
        list.extend(more);
        self.store
            .reconcile_mailboxes(self.account, list)
            .await
            .unwrap()
    }

    async fn all(&self) -> Vec<Mailbox> {
        let all = self.store.mailboxes().await.unwrap();
        all.into_iter()
            .filter(|m| m.account_id == self.account)
            .collect()
    }

    /// Names of the user's mailboxes with their parents, without the usual ones.
    async fn names(&self) -> Vec<String> {
        let all = self.all().await;
        let mut out = Vec::new();
        for m in all
            .iter()
            .filter(|m| self.shape.mailboxes().iter().all(|(n, ..)| *n != m.name))
        {
            let parent = m.parent_id.and_then(|p| all.iter().find(|o| o.id == p));
            out.push(
                parent
                    .map(|p| format!("{} in ", m.name) + &p.name)
                    .unwrap_or_else(|| m.name.clone()),
            );
        }
        out
    }

    async fn settings(&self, id: MailboxId, s: MailboxSettings) -> pr_types::Result<Mailbox> {
        Ok(self.store.set_mailbox_settings(id, s).await?.0)
    }
}

#[test]
fn a_mailbox_that_was_renamed_elsewhere_stays_the_same() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let stable = |m: RemoteMailbox, id: &str| RemoteMailbox {
            stable_id: Some(id.into()),
            ..m
        };
        desk.list_with(vec![
            stable(plain("A"), "1"),
            stable(plain("B"), "2"),
            nested("A", "Sub"),
        ])
        .await;
        let (a, b, sub) = (
            desk.id("A").await,
            desk.id("B").await,
            desk.id("A/Sub").await,
        );
        desk.settings(
            a,
            MailboxSettings {
                color: Some("red".into()),
                hidden: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // Two have exchanged their names, which no order of single renames could follow.
        let found = desk
            .list_with(vec![
                stable(plain("B"), "1"),
                stable(plain("A"), "2"),
                nested("A", "Sub"),
            ])
            .await;
        assert!(found.added.is_empty() && found.missing.is_empty());
        assert_eq!(
            (
                desk.id("B").await,
                desk.id("A").await,
                desk.id("A/Sub").await
            ),
            (a, b, sub)
        );
        let renamed = desk.store.mailbox(a).await.unwrap();
        assert_eq!(
            (
                renamed.name.as_str(),
                renamed.color.as_deref(),
                renamed.hidden
            ),
            ("B", Some("red"), true)
        );
        assert_eq!(desk.store.mailbox(sub).await.unwrap().parent_id, Some(b));

        // Without such an id a new name is a new mailbox. The old one is only missing: that a server
        // does not list a mailbox does not mean that its mail is gone.
        let found = desk
            .list_with(vec![stable(plain("B"), "1"), stable(plain("C"), "2")])
            .await;
        assert_eq!((found.added.len(), found.missing), (0, vec![sub]));
        assert_eq!(desk.names().await, ["B", "C", "Sub in C"]);
        // An id that is used twice identifies nothing.
        let found = desk
            .list_with(vec![stable(plain("X"), "1"), stable(plain("Y"), "1")])
            .await;
        assert_eq!((found.added.len(), found.missing.len()), (2, 3));
    });
}

#[test]
fn a_list_that_cannot_be_complete_is_refused() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        for list in [
            Vec::new(),
            vec![plain("Work")],
            vec![mailbox("", Some(MailboxRole::Inbox), Folder)],
        ] {
            let e = desk
                .store
                .reconcile_mailboxes(desk.account, list)
                .await
                .err()
                .unwrap();
            assert_eq!(e.kind, ErrorKind::Protocol);
        }
        assert_eq!(desk.show(id).await, "Inbox");
        // Hostile ones are bounded.
        let long = "x".repeat(5000);
        let mut path = plain("Deep");
        path.path = vec![long.clone(); 5000];
        let many = (0..20_000).map(|n| plain(&format!("Many {n}")));
        let bad = vec![
            path,
            plain(&long),
            plain("Work"),
            RemoteMailbox {
                parent: Some("Loop".into()),
                ..plain("Loop")
            },
        ];
        desk.list_with(bad.into_iter().chain(many).collect()).await;
        let all = desk.all().await;
        assert_eq!(all.len(), 10_000);
        let deep = desk.store.stored_mailboxes(desk.account).await.unwrap();
        let deep = deep.iter().find(|m| m.remote.remote_id == "Deep").unwrap();
        assert!(deep.remote.path.len() <= 50 && deep.remote.path.iter().all(|p| p.len() <= 500));
    });
}

#[test]
fn keywords_are_labels_unless_programs_use_them() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let kw = |k: &str| mailbox(&format!("kw:{k}"), None, Label);
        desk.list_with(
            [
                "todo",
                "$Label1",
                "$label6",
                "$Junk",
                "$Forwarded",
                "NotJunk",
                "$MDNSent",
            ]
            .map(kw)
            .into(),
        )
        .await;
        assert_eq!(desk.names().await, ["kw:todo", "kw:$Label1"]);
        // One that nobody uses at the moment is not in the list. It is still a label.
        let found = desk.list_with(Vec::new()).await;
        assert!(found.missing.is_empty());

        // They can be set on messages in folders.
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.click(id, "+kw:todo").await;
        assert_eq!(desk.show(id).await, "Inbox+kw:todo");
        desk.click(id, "archive").await;
        assert_eq!(desk.show(id).await, "Archive+kw:todo");
        assert_eq!(desk.listed(desk.view("kw:todo").await).await, [1]);
        assert_eq!(desk.send().await, ["+kw:todo 1", "Inbox > Archive 1"]);
        desk.click(id, "-kw:todo").await;
        assert_eq!(desk.show(id).await, "Archive");
        desk.click(id, "trash").await;
        assert_eq!(desk.show(id).await, "Trash");
        desk.check().await;
    });
}

/// A server changes a keyword on one message after the other, and a sync can see some of them before
/// anybody here knows what they are.
#[test]
fn a_label_stays_the_same_one_if_a_sync_sees_its_new_name_first() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let kw = |k: &str| mailbox(&format!("kw:{k}"), None, Label);
        desk.list_with(vec![kw("old"), kw("other")]).await;
        let label = desk.id("kw:old").await;
        let letters = [letter(1), letter(2), letter(3)];
        let ids = desk.put(&letters, &["Inbox", "kw:old"]).await;
        let has_new = |n: usize| desk.upsert(&letters[n], &["Inbox", "kw:new"]);
        let seen = Change::Mailbox(Box::new(kw("new")));
        desk.sync("Inbox", vec![seen, has_new(0), has_new(1)]).await;
        assert_eq!(desk.names().await, ["kw:old", "kw:other", "kw:new"]);
        // The user takes one out of what looks like another label at this moment.
        desk.click(ids[1], "-kw:new").await;

        let outcome = OpOutcome {
            mailbox: Some(kw("new")),
            renamed: vec![("kw:old".into(), "kw:new".into())],
            ..OpOutcome::default()
        };
        desk.store.rename_mailbox(label, outcome).await.unwrap();
        assert_eq!(desk.names().await, ["kw:new", "kw:other"]);
        assert_eq!(desk.id("kw:new").await, label);
        let mut shown = Vec::new();
        for id in &ids {
            shown.push(desk.show(*id).await);
        }
        assert_eq!(shown, ["Inbox+kw:new", "Inbox", "Inbox+kw:new"]);
        assert_eq!(desk.listed(desk.view("kw:new").await).await, [3, 1]);
        assert_eq!(desk.send().await, ["-kw:new 2"]);
        // The sync comes to the last one.
        desk.sync("Inbox", vec![has_new(2)]).await;
        assert_eq!(desk.listed(desk.view("kw:new").await).await, [3, 1]);
        desk.check().await;
    });
}

#[test]
fn what_nobody_has_subscribed_to_waits_until_it_is_wanted() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let public = |m: RemoteMailbox| RemoteMailbox {
            subscribed: false,
            ..m
        };
        desk.list_with(vec![
            public(plain("Public")),
            RemoteMailbox {
                selectable: false,
                ..plain("Group")
            },
        ])
        .await;
        let all = desk.all().await;
        let of = |name: &str| {
            all.iter()
                .find(|m| m.name == name)
                .map(|m| (m.hidden, m.synced))
                .unwrap()
        };
        assert_eq!(
            (of("Public"), of("Group"), of("Work")),
            ((true, false), (false, false), (false, true))
        );
        // The choice stays, whatever the server says about subscriptions later.
        let id = desk.id("Public").await;
        desk.settings(
            id,
            MailboxSettings {
                hidden: Some(false),
                synced: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // A mere level of the hierarchy has become a mailbox, about which nobody has decided anything.
        desk.list_with(vec![public(plain("Public")), plain("Group")])
            .await;
        let m = desk.store.mailbox(id).await.unwrap();
        assert!(!m.hidden && m.synced);
        let group = desk.id("Group").await;
        assert!(desk.store.mailbox(group).await.unwrap().synced);
        desk.settings(
            group,
            MailboxSettings {
                synced: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        desk.list_with(vec![public(plain("Public")), plain("Group")])
            .await;
        assert!(!desk.store.mailbox(group).await.unwrap().synced);
    });
}

/// Where a letter can be that is in no other mailbox. On Google everything is in All Mail, too.
fn only_place(shape: Shape) -> &'static str {
    if shape == Shape::Google {
        "All"
    } else {
        "Work"
    }
}

#[test]
fn one_that_somebody_subscribes_to_later_is_wanted_after_all() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let not_yet = |name| RemoteMailbox {
            subscribed: false,
            ..plain(name)
        };
        // Between CREATE and SUBSCRIBE of another device.
        desk.list_with(vec![not_yet("New"), not_yet("Public")])
            .await;
        let of = async |name: &str| {
            let m = desk
                .all()
                .await
                .into_iter()
                .find(|m| m.name == name)
                .unwrap();
            (m.hidden, m.synced)
        };
        assert_eq!(
            (of("New").await, of("Public").await),
            ((true, false), (true, false))
        );
        desk.list_with(vec![plain("New"), not_yet("Public")]).await;
        assert_eq!(
            (of("New").await, of("Public").await),
            ((false, true), (true, false))
        );
        // What the user has decided since does not change, whatever other devices subscribe to.
        let hide = MailboxSettings {
            hidden: Some(true),
            ..Default::default()
        };
        desk.settings(desk.id("New").await, hide).await.unwrap();
        for list in [vec![not_yet("New")], vec![plain("New")]] {
            desk.list_with(list).await;
            assert_eq!(of("New").await, (true, true));
        }
    });
}

/// Another device makes a folder and moves a conversation into it, before it subscribes to the folder.
#[test]
fn what_is_in_a_folder_before_it_is_wanted_is_in_the_list_of_everything_after_that() {
    // Where each folder is asked by itself, nothing of it comes before. Google has its own list of everything.
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let new = |subscribed| RemoteMailbox {
            subscribed,
            ..mailbox("New", None, Label)
        };
        desk.list_with(vec![new(false)]).await;
        desk.sync("Work", vec![desk.upsert(&letter(1), &["New"])])
            .await;
        let all = View::All { account_id: None };
        assert_eq!(desk.listed(all.clone()).await, [0; 0]);
        desk.list_with(vec![new(true)]).await;
        assert_eq!(desk.listed(all).await, [1]);
        desk.check().await;
    });
}

#[test]
fn what_was_looked_at_before_somebody_subscribed_is_shown_everywhere() {
    for shape in [Shape::Folders, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let public = |subscribed| RemoteMailbox {
                subscribed,
                ..mailbox(
                    "Public",
                    None,
                    if shape == Shape::Folders {
                        Folder
                    } else {
                        Label
                    },
                )
            };
            let all = View::All { account_id: None };
            desk.list_with(vec![public(false)]).await;
            let mut seen = desk.describe(&letter(1), &["Public"]);
            if let RemoteRef::Uid { mailbox, .. } = &mut seen.r#ref {
                *mailbox = "Public".into();
            }
            let ids = desk.find(vec![seen]).await;
            assert_eq!(desk.listed(all.clone()).await, [0; 0], "{shape:?}");
            desk.list_with(vec![public(true)]).await;
            let id = desk.id("Public").await;
            assert_eq!(desk.store.mailbox(id).await.unwrap().total, 1);
            assert_eq!(desk.listed(all).await, [1], "{shape:?}");
            for _ in 0..3 {
                desk.store.advance_clock(DAY);
                desk.tidy().await;
            }
            assert_eq!(desk.show_all(&ids).await, ["Public"]);
            desk.check().await;
        });
    }
}

#[test]
fn a_mailbox_that_is_not_kept_any_more_leaves_nothing_behind() {
    for shape in SHAPES {
        block_on(async {
            let mut desk = Desk::new(shape).await;
            let place = only_place(shape);
            let id = desk.id(place).await;
            let all = View::All { account_id: None };
            let letters = [
                letter(1).flags(Flags::FLAGGED),
                letter(2).flags(Flags::FLAGGED),
                letter(3),
                letter(4),
            ];
            let only = desk.put(&letters, &[place]).await;
            let other = desk
                .put_one(&letter(5).flags(Flags::FLAGGED), &["Inbox"])
                .await;
            // Somebody has a reason to want these: a change that is on its way, and a decision.
            desk.click_in(place, only[1], "read").await;
            desk.click_in(place, only[2], "mute").await;

            let changes = desk.keep(place, false).await;
            assert!(changes.mailbox_list);
            assert!(changes.counts.iter().all(|c| c.mailbox_id != id));
            let m = desk.store.mailbox(id).await.unwrap();
            assert_eq!((m.synced, m.total, m.unread), (false, 0, 0), "{shape:?}");
            let starred = View::Starred { account_id: None };
            assert_eq!(desk.listed(all.clone()).await, [5], "{shape:?}");
            assert_eq!(desk.listed(starred).await, [5], "{shape:?}");
            // Whoever opens it sees what is there, and can work with it.
            let mut seen = desk.listed(desk.view(place).await).await;
            seen.retain(|n| *n != 5);
            assert_eq!(seen, [4, 3, 2, 1]);
            let acted = desk.click_in(place, only[1], "unread").await;
            assert!(acted.changes.counts.iter().all(|c| c.mailbox_id != id));
            desk.click_in(place, only[1], "read").await;
            // Nobody reads their texts without the network.
            let wanted = desk.store.missing_bodies(desk.account, 0, 10).await;
            let wanted: Vec<_> = wanted.unwrap().iter().map(|m| m.id).collect();
            assert_eq!(wanted, [other], "{shape:?}");
            desk.check().await;

            // It goes soon, also if the program is closed before.
            desk.store.close().await.unwrap();
            desk.store = open(&desk.dir).await;
            desk.tidy().await;
            let looks = desk.show_all(&only).await;
            let looks: Vec<&str> = looks.iter().map(String::as_str).collect();
            let kept = [format!("{place} flagged"), place.to_owned()];
            assert_eq!(looks, ["gone", &kept[0], &kept[1], "gone"], "{shape:?}");
            desk.check().await;

            // The rest when the server has heard of it, and the user has changed their mind.
            desk.send().await;
            desk.click_in(place, only[2], "unmute").await;
            for _ in 0..3 {
                desk.store.advance_clock(DAY);
                desk.tidy().await;
            }
            assert_eq!(desk.show_all(&only).await, ["gone"; 4], "{shape:?}");
            assert_eq!(desk.listed(all).await, [5]);
            assert_eq!(desk.number("SELECT count(*) FROM thread").await, 1);
            assert!(desk.show(other).await.contains("Inbox"));
            desk.check().await;
        });
    }
}

#[test]
fn what_is_looked_at_in_a_mailbox_that_is_not_kept_stays_for_a_day() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let place = only_place(shape);
            desk.keep(place, false).await;
            desk.tidy().await;
            let look = async |some: &[u32]| {
                let found = some.iter().map(|n| desk.describe(&letter(*n), &[place]));
                desk.find(found.collect()).await
            };
            let ids = look(&[1, 2]).await;
            let there = async || {
                let looks = desk.show_all(&ids).await;
                looks.iter().map(|l| l != "gone").collect::<Vec<_>>()
            };
            desk.tidy().await;
            assert_eq!(there().await, [true; 2]);
            assert_eq!(desk.listed(View::All { account_id: None }).await, [0; 0]);
            // The second is looked at once more.
            for (day, expected) in [(1, [true; 2]), (2, [false, true]), (3, [false; 2])] {
                desk.store.advance_clock(DAY);
                desk.tidy().await;
                assert_eq!(there().await, expected, "{shape:?}, day {day}");
                if day == 1 {
                    look(&[2]).await;
                }
            }
            desk.check().await;
        });
    }
}

#[test]
fn what_a_server_does_not_list_any_more_is_asked_for_and_lost() {
    for shape in [Shape::Folders, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let letters: Vec<_> = (1..=6).map(letter).collect();
            let ids = desk.put(&letters, &["Work"]).await;
            desk.put(&[letter(8), letter(9)], &["Inbox"]).await;
            desk.keep("Work", false).await;
            // The oldest came there last.
            let late = desk.describe(&letter(7).at(NOW - 300 * DAY), &["Work"]);
            let late = desk.find(vec![late]).await[0];
            let work = desk.id("Work").await;
            let missing = async |listed: &[u32], whole, limit| {
                let listed = listed.iter().map(|n| desk.address(*n, &["Work"])).collect();
                let left = desk.store.unlisted(work, listed, whole, limit).await;
                let number = |r| (1..=9).find(|n| desk.address(*n, &["Work"]) == r).unwrap();
                left.unwrap().into_iter().map(number).collect::<Vec<u32>>()
            };
            assert_eq!(missing(&[], true, 10).await, [6, 5, 4, 3, 2, 1, 7]);
            assert_eq!(missing(&[6, 5, 4], true, 2).await, [3, 2]);
            assert!(missing(&[6, 5, 4, 3, 2, 1, 7], true, 10).await.is_empty());
            // If there are more, only what is newer than those can be missed.
            assert!(missing(&[], false, 10).await.is_empty());
            assert_eq!(
                missing(&[6, 5, 4, 3, 2, 1], false, 10).await,
                match shape {
                    // In a folder, numbers say so as well.
                    Shape::Folders => vec![7],
                    _ => vec![],
                }
            );
            assert_eq!(missing(&[7, 6, 4, 2], false, 10).await, [5, 3, 1]);

            // Asked for by their addresses, the server does not have these.
            let refs = |some: &[u32]| {
                some.iter()
                    .map(|n| desk.address(*n, &["Work"]))
                    .collect::<Vec<_>>()
            };
            let changes = desk
                .store
                .not_there(desk.account, refs(&[5, 7]))
                .await
                .unwrap();
            assert_eq!(changes.threads[&desk.account].len(), 2);
            assert_eq!(desk.show(ids[4]).await, "nowhere");
            assert_eq!(desk.show(late).await, "nowhere");
            assert_eq!(missing(&[], true, 10).await, [6, 4, 3, 2, 1]);
            desk.check().await;

            // That this one is not there any more can have been us.
            desk.click_in("Work", ids[5], "to Home").await;
            let op = desk.next_op().await;
            let changes = desk
                .store
                .not_there(desk.account, refs(&[6]))
                .await
                .unwrap();
            assert!(changes.threads.is_empty());
            let lost = Error::new(ErrorKind::Network, "The connection was lost");
            desk.store.fail(op, &lost).await.unwrap();
            desk.store.advance_clock(3600);
            let op = desk.next_op().await;
            assert!(op.retry());
            let outcome = desk.success(&op);
            desk.store.complete(op, outcome).await.unwrap();
            assert_eq!(desk.show(ids[5]).await, "Home");
            assert_eq!(desk.show_all(&ids[..4]).await, ["Work"; 4]);
            desk.check().await;
        });
    }
}

#[test]
fn a_mailbox_that_is_kept_again_loses_nothing() {
    for shape in [Shape::Folders, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let letters = [letter(1), letter(2).unread()];
            let ids = desk.put(&letters, &["Work"]).await;
            let work = desk.id("Work").await;
            desk.keep("Work", false).await;
            desk.keep("Work", true).await;
            desk.tidy().await;
            assert_eq!(desk.show_all(&ids).await, ["Work", "Work unread"]);
            let m = desk.store.mailbox(work).await.unwrap();
            assert_eq!((m.synced, m.total, m.unread), (true, 2, 1));
            assert_eq!(desk.listed(View::All { account_id: None }).await, [2, 1]);
            // Something may have been missed in the meantime.
            let coverage = desk.store.view_coverage(desk.view("Work").await).await;
            assert_eq!(coverage.unwrap().incomplete, [desk.account]);
            desk.check().await;
        });
    }
}

#[test]
fn a_rename_that_a_sync_reports_is_recognised() {
    for shape in [Shape::Google, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let named = |name: &str, id: &str| RemoteMailbox {
                stable_id: Some(id.into()),
                ..mailbox(name, None, Label)
            };
            let said = |m: RemoteMailbox| Change::Mailbox(Box::new(m));
            desk.list_with(vec![named("A", "a"), named("B", "b"), named("C", "c")])
                .await;
            desk.sync("Inbox", vec![desk.upsert(&letter(1), &["A"])])
                .await;
            let (a, b, c) = (desk.id("A").await, desk.id("B").await, desk.id("C").await);
            // Somebody has renamed it, and put another letter there.
            let news = vec![said(named("Jobs", "a")), desk.upsert(&letter(2), &["Jobs"])];
            let applied = desk.sync("Inbox", news).await;
            assert!(applied.unknown_mailboxes, "the scopes have another name");
            assert_eq!(desk.names().await, ["Jobs", "B", "C"], "{shape:?}");
            assert_eq!(desk.id("Jobs").await, a);
            assert_eq!(desk.listed(desk.view("Jobs").await).await, [2, 1]);
            // Two have exchanged their names, and only one is told at a time.
            for m in [named("B", "a"), named("Jobs", "b")] {
                desk.sync("Inbox", vec![said(m)]).await;
            }
            assert_eq!((desk.id("B").await, desk.id("Jobs").await), (a, b));
            assert_eq!(desk.listed(desk.view("B").await).await, [2, 1]);
            // Deleted, and another one has its name: that is what counts if the ids say nothing.
            desk.sync("Inbox", vec![said(named("C", "d"))]).await;
            assert_eq!(desk.id("C").await, c);
            assert_eq!(desk.names().await, ["B", "Jobs", "C"], "{shape:?}");
            // An id that several have identifies none of them.
            desk.sync("Inbox", vec![said(named("D", "x"))]).await;
            desk.list_with(vec![named("D", "x"), named("E", "x")]).await;
            let d = desk.id("D").await;
            desk.sync("Inbox", vec![said(named("F", "x"))]).await;
            assert_eq!(desk.id("D").await, d);
            assert_eq!(desk.all().await.len(), desk.shape.mailboxes().len() + 6);
            desk.check().await;
        });
    }
}

#[test]
fn a_role_belongs_to_one_mailbox_and_the_user_has_the_last_word() {
    use MailboxRole as R;
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let second = mailbox("Deleted Items", Some(R::Trash), Folder);
        desk.list_with(vec![second.clone()]).await;
        assert_eq!(
            desk.role(R::Trash).await.as_deref(),
            Some("Trash"),
            "the one that had it keeps it"
        );
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let other = desk.id("Deleted Items").await;
        desk.click(id, "to Deleted Items").await;
        assert_eq!(desk.listed(desk.view("Work").await).await, [0; 0]);
        assert_eq!(
            desk.listed(View::All { account_id: None }).await,
            [1],
            "it is a folder like any other"
        );

        let choose = |role| MailboxSettings {
            role: Some(role),
            ..Default::default()
        };
        desk.settings(other, choose(R::Trash)).await.unwrap();
        assert_eq!(desk.role(R::Trash).await.as_deref(), Some("Deleted Items"));
        let trash = View::Role {
            role: R::Trash,
            account_id: None,
            category: None,
        };
        assert_eq!(desk.listed(trash).await, [1]);
        assert_eq!(desk.listed(View::All { account_id: None }).await, [0; 0]);
        desk.check().await;
        // The next list changes nothing about that.
        desk.list_with(vec![second]).await;
        assert_eq!(desk.role(R::Trash).await.as_deref(), Some("Deleted Items"));
        // Changing one's mind is possible, too.
        desk.settings(desk.id("Trash").await, choose(R::Trash))
            .await
            .unwrap();
        assert_eq!(desk.role(R::Trash).await.as_deref(), Some("Trash"));
        desk.settings(other, choose(R::Archive)).await.unwrap();
        assert_eq!(
            desk.role(R::Archive).await.as_deref(),
            Some("Deleted Items")
        );
        desk.check().await;

        for (place, role) in [
            ("Work", R::Inbox),
            ("Work", R::All),
            ("Work", R::Flagged),
            ("Inbox", R::Trash),
        ] {
            let e = desk
                .settings(desk.id(place).await, choose(role))
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid, "{place} as {role:?}");
        }
        assert_eq!(desk.role(R::Inbox).await.as_deref(), Some("Inbox"));
    });
}

#[test]
fn if_the_server_says_nothing_names_tell_what_mailboxes_are_for() {
    use MailboxRole as R;
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let bare = Desk {
            account: desk
                .store
                .add_account(account(Shape::Folders))
                .await
                .unwrap()
                .id,
            ..desk
        };
        let below = |name: &str| RemoteMailbox {
            remote_id: format!("INBOX.{name}"),
            path: vec![name.to_owned()],
            parent: None,
            ..plain(name)
        };
        let list = async |more: Vec<RemoteMailbox>| {
            let mut all = vec![mailbox("Inbox", Some(R::Inbox), Folder)];
            all.extend(more);
            let done = bare.store.reconcile_mailboxes(bare.account, all).await;
            done.unwrap();
            let mut out = Vec::new();
            for role in [R::Sent, R::Trash, R::Drafts, R::Junk, R::Archive] {
                out.push(bare.role(role).await.unwrap_or_default());
            }
            out.join(",")
        };

        // Others have mailboxes with such names, too, and some of them hold nothing.
        let deep = nested("Projects/Old", "Trash");
        let hollow = RemoteMailbox {
            selectable: false,
            ..plain("Archive")
        };
        let german = ["Gesendete Objekte", "Papierkorb", "Entwürfe", "Spam"].map(below);
        let mut all = vec![plain("Projects"), nested("Projects", "Old"), deep, hollow];
        all.extend(german);
        assert_eq!(
            list(all.clone()).await,
            "Gesendete Objekte,Papierkorb,Entwürfe,Spam,"
        );
        // Another program has made its own. That is no reason to move.
        all.extend([plain("Sent"), nested("Inbox", "Trash"), plain("Archiv")]);
        assert_eq!(
            list(all.clone()).await,
            "Gesendete Objekte,Papierkorb,Entwürfe,Spam,Archiv"
        );
        // What the server says counts more, and what the user says counts most.
        all.push(mailbox("Bin", Some(R::Trash), Folder));
        assert_eq!(
            list(all.clone()).await,
            "Gesendete Objekte,Bin,Entwürfe,Spam,Archiv"
        );
        let choose = |role| MailboxSettings {
            role: Some(role),
            ..Default::default()
        };
        let mine = bare.id("Projects").await;
        bare.settings(mine, choose(R::Drafts)).await.unwrap();
        // This one has another purpose now, whatever it is called.
        let sent = bare.id("Sent").await;
        bare.settings(sent, choose(R::Junk)).await.unwrap();
        assert_eq!(
            list(all.clone()).await,
            "Gesendete Objekte,Bin,Projects,Sent,Archiv"
        );
        // Without it, the next best is taken.
        all.retain(|m| m.remote_id != "INBOX.Gesendete Objekte");
        all.push(nested("Inbox", "Sent Items"));
        let gone = bare.id("INBOX.Gesendete Objekte").await;
        list(all.clone()).await;
        bare.store.remove_mailbox(gone).await.unwrap();
        assert_eq!(list(all).await, "Sent Items,Bin,Projects,Sent,Archiv");
    });
}

#[test]
fn the_trash_is_shown_even_if_nobody_has_subscribed_to_it() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let bare = Desk {
            account: desk
                .store
                .add_account(account(Shape::Folders))
                .await
                .unwrap()
                .id,
            ..desk
        };
        let quiet = |name: &str| RemoteMailbox {
            subscribed: false,
            ..plain(name)
        };
        let all = vec![
            mailbox("Inbox", Some(MailboxRole::Inbox), Folder),
            mailbox("Sent", Some(MailboxRole::Sent), Folder),
            quiet("Trash"),
            quiet("News"),
            quiet("Sent Items"),
        ];
        bare.store
            .reconcile_mailboxes(bare.account, all)
            .await
            .unwrap();
        let shown = |m: &Mailbox| !m.hidden && m.synced;
        let all = bare.all().await;
        let names: Vec<&str> = all.iter().filter(|m| shown(m)).map(|m| &*m.name).collect();
        assert_eq!(names, ["Inbox", "Sent", "Trash"]);
    });
}

#[test]
fn mail_leaves_with_its_mailbox_but_not_before_it_is_really_gone() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=5).map(letter).collect::<Vec<_>>(), &["Work"])
                .await;
            let label = shape != Shape::Folders;
            let both = if label {
                Some(desk.put_one(&letter(6), &["Inbox", "Work"]).await)
            } else {
                None
            };
            // Two are on their way out, one on its way in.
            desk.click(ids[0], "to Home").await;
            desk.click(ids[1], "star").await;
            let last = desk.put_one(&letter(7), &["Inbox"]).await;
            desk.click(last, "to Work").await;
            let work = desk.id("Work").await;

            let list: Vec<_> = desk
                .list_of_server()
                .into_iter()
                .filter(|m| m.remote_id != "Work")
                .collect();
            let found = desk
                .store
                .reconcile_mailboxes(desk.account, list)
                .await
                .unwrap();
            assert_eq!(found.missing, [work]);
            assert!(
                desk.show(ids[2]).await.ends_with("Work"),
                "the engine decides whether it is gone"
            );

            let answer = desk.store.remove_mailbox(work).await.unwrap();
            assert!(answer.changes.mailbox_list);
            // Whoever wanted to put something there hears that it was not possible.
            let refused: Vec<_> = answer
                .refused
                .iter()
                .map(|r| (r.action.clone(), r.thread_ids.len(), r.error.kind))
                .collect();
            assert_eq!(
                refused,
                [(
                    Some(Action::Move { mailbox_id: work }),
                    1,
                    ErrorKind::NotFound
                )]
            );
            assert_eq!(
                desk.store.mailbox(work).await.unwrap_err().kind,
                ErrorKind::NotFound
            );
            let home = if shape == Shape::Google {
                "All+Home"
            } else {
                "Home"
            };
            if shape == Shape::Google {
                assert_eq!(
                    desk.show_all(&ids).await,
                    [home, "All flagged", "All", "All", "All"]
                );
            } else {
                // Those that were only there are lost, but not yet forgotten.
                assert_eq!(
                    desk.show_all(&ids[1..]).await,
                    ["nowhere flagged", "nowhere", "nowhere", "nowhere"]
                );
            }
            if let Some(both) = both {
                assert_eq!(
                    desk.show(both).await,
                    if shape == Shape::Google {
                        "All+Inbox"
                    } else {
                        "Inbox"
                    }
                );
            }
            // What could not be done any more is given up: it stays where it was.
            assert_eq!(
                desk.show(last).await,
                if shape == Shape::Google {
                    "All+Inbox"
                } else {
                    "Inbox"
                }
            );
            desk.check().await;

            // Somebody has moved the content before deleting the folder.
            if shape == Shape::Folders {
                desk.sync(
                    "Home",
                    vec![
                        desk.upsert(&letter(2), &["Home"]),
                        desk.upsert(&letter(1), &["Home"]),
                    ],
                )
                .await;
                assert_eq!(desk.show_all(&ids[..2]).await, ["Home", "Home flagged"]);
                assert_eq!(desk.send().await, ["+FLAGGED 2"]);
            }
            desk.check().await;
        });
    }
}

#[test]
fn a_folder_that_only_holds_others_any_more_has_lost_its_mail() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let sub = nested("Work", "Sub");
        desk.list_with(vec![sub.clone()]).await;
        let ids = desk
            .put(&(1..=2).map(letter).collect::<Vec<_>>(), &["Work"])
            .await;
        let (work, below) = (desk.id("Work").await, desk.id("Work/Sub").await);

        // Somebody deletes the folder. The server keeps the name, because of the one in it.
        let hollow = |list: Vec<RemoteMailbox>| -> Vec<RemoteMailbox> {
            let work = |m: RemoteMailbox| {
                if m.remote_id == "Work" {
                    RemoteMailbox {
                        selectable: false,
                        ..m
                    }
                } else {
                    m
                }
            };
            list.into_iter().map(work).chain([sub.clone()]).collect()
        };
        desk.click(desk.put_one(&letter(3), &["Inbox"]).await, "to Work")
            .await;
        let list = hollow(desk.list_of_server());
        let found = desk
            .store
            .reconcile_mailboxes(desk.account, list.clone())
            .await
            .unwrap();
        assert!(found.missing.is_empty() && found.changes.mailbox_list);
        assert_eq!(found.refused.len(), 1, "something was to go there");
        assert_eq!(
            desk.store.mailbox(work).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        let name = desk.id("Work").await;
        assert!(!desk.store.mailbox(name).await.unwrap().selectable);
        assert_eq!(
            desk.store.mailbox(below).await.unwrap().parent_id,
            Some(name)
        );
        assert_eq!(desk.show_all(&ids).await, ["nowhere", "nowhere"]);
        desk.check().await;

        // Nothing changes as long as that is so, and a new folder of this name begins empty.
        let found = desk
            .store
            .reconcile_mailboxes(desk.account, list)
            .await
            .unwrap();
        assert!(found.added.is_empty() && found.missing.is_empty());
        desk.list_with(vec![sub.clone()]).await;
        assert_eq!(desk.id("Work").await, name);
        assert!(desk.store.mailbox(name).await.unwrap().selectable);

        // If somebody has put the mail elsewhere before, it is recognised there.
        desk.sync("Home", vec![desk.upsert(&letter(1), &["Home"])])
            .await;
        assert_eq!(desk.show_all(&ids).await, ["Home", "nowhere"]);
        desk.check().await;
    });
}

#[test]
fn removing_a_mailbox_is_continued_after_a_crash() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put(&(1..=8).map(letter).collect::<Vec<_>>(), &["Work"])
            .await;
        let work = desk.id("Work").await;
        // The first transaction has been committed, and nothing else.
        let mut remove = Box::pin(desk.store.remove_mailbox(work));
        let first = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let _ = std::future::poll_fn(|cx| std::task::Poll::Ready(remove.as_mut().poll(cx)))
                    .await;
                if desk.store.mailbox(work).await.is_err() {
                    break;
                }
            }
        });
        first.await.unwrap();
        drop(remove);
        assert!(
            desk.all().await.iter().all(|m| m.id != work),
            "it does not show any more"
        );
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        let mut changes = crate::Changes::default();
        while let Some(more) = desk.store.catch_up().await.unwrap() {
            changes.merge(more);
        }
        assert_eq!(desk.show_all(&ids).await, vec!["nowhere"; 8]);
        assert_eq!(
            desk.number("SELECT count(*) FROM mailbox WHERE gone = 1")
                .await,
            0
        );
        desk.check().await;
    });
}

#[test]
fn deleting_a_mailbox_keeps_what_is_nowhere_else_in_the_trash() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=4).map(letter).collect::<Vec<_>>(), &["Work"])
                .await;
            let both = if shape == Shape::Folders {
                ids[0]
            } else {
                desk.put_one(&letter(5), &["Work", "Home"]).await
            };
            let work = desk.id("Work").await;
            let (left, changes) = desk.store.vacate_mailbox(work).await.unwrap();
            match shape {
                // Whoever deletes a label on Google loses nothing.
                Shape::Google => {
                    assert!(left == 0 && changes.is_empty());
                    assert_eq!(desk.show(both).await, "All+Home+Work");
                }
                _ => {
                    assert_eq!(left, if shape == Shape::Sets { 5 } else { 4 });
                    assert_eq!(desk.show_all(&ids).await, vec!["Trash"; 4]);
                    assert_eq!(
                        desk.show(both).await,
                        if shape == Shape::Sets {
                            "Home"
                        } else {
                            "Trash"
                        }
                    );
                }
            }
            let sent = desk.send().await;
            assert_eq!(
                sent,
                match shape {
                    Shape::Folders => vec!["Work > Trash 1 2 3", "Work > Trash 4"],
                    Shape::Google => vec![],
                    Shape::Sets => vec!["+Trash -Work 1 2 3", "+Trash -Work 4", "-Work 5"],
                }
            );
            assert_eq!(desk.store.vacate_mailbox(work).await.unwrap().0, 0);
            desk.store.remove_mailbox(work).await.unwrap();
            let look = desk.show(both).await;
            assert_eq!(
                look,
                ["Trash", "All+Home", "Home"][SHAPES.iter().position(|s| *s == shape).unwrap()]
            );
            desk.check().await;
            for place in ["Inbox", "Trash"] {
                let e = desk
                    .store
                    .vacate_mailbox(desk.id(place).await)
                    .await
                    .unwrap_err();
                assert_eq!(e.kind, ErrorKind::Invalid);
            }
            let unknown = desk.store.vacate_mailbox(work).await.unwrap_err();
            assert_eq!(unknown.kind, ErrorKind::NotFound);
        });
    }
}

#[test]
fn a_mailbox_that_we_plan_can_turn_out_to_exist() {
    for (answer, expected) in [
        // The server has it under another name.
        ("Archives", "Archives"),
        // It is one that we know, whose purpose nobody had told us.
        ("Work", "Work"),
    ] {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            let bare = Desk {
                account: desk
                    .store
                    .add_account(account(Shape::Folders))
                    .await
                    .unwrap()
                    .id,
                ..desk
            };
            let inbox = mailbox("Inbox", Some(MailboxRole::Inbox), Folder);
            bare.store
                .reconcile_mailboxes(bare.account, vec![inbox, plain("Work")])
                .await
                .unwrap();
            bare.store
                .set_scopes(
                    bare.account,
                    vec![bare.scope_of("Inbox"), bare.scope_of("Work")],
                )
                .await
                .unwrap();
            let ids = bare.put(&[letter(1), letter(2)], &["Inbox"]).await;
            let undo = bare.click(ids[0], "archive").await.undo.unwrap();
            bare.click(ids[1], "archive").await;
            assert_eq!(bare.show_all(&ids).await, ["Archive", "Archive"]);
            let op = bare.next_op().await;
            assert_eq!(tell(&op), "create Archive");
            let made = OpOutcome {
                mailbox: Some(plain(answer)),
                ..OpOutcome::default()
            };
            bare.store.complete(op, made).await.unwrap();
            assert_eq!(bare.show_all(&ids).await, [expected, expected]);
            assert_eq!(
                bare.role(MailboxRole::Archive).await.as_deref(),
                Some(expected)
            );
            // Undo leads out of where it really went.
            bare.store.undo(undo).await.unwrap();
            assert_eq!(bare.show_all(&ids).await, ["Inbox", expected]);
            assert_eq!(bare.send().await, [format!("Inbox > {expected} 2")]);
            bare.check().await;
        });
    }
    block_on(async {
        // Another device was faster: the list has it before we have asked for it.
        let desk = Desk::new(Shape::Folders).await;
        let bare = Desk {
            account: desk
                .store
                .add_account(account(Shape::Folders))
                .await
                .unwrap()
                .id,
            ..desk
        };
        let list = |more: Vec<RemoteMailbox>| {
            let mut all = vec![mailbox("Inbox", Some(MailboxRole::Inbox), Folder)];
            all.extend(more);
            bare.store.reconcile_mailboxes(bare.account, all)
        };
        list(Vec::new()).await.unwrap();
        bare.store
            .set_scopes(bare.account, vec![bare.scope_of("Inbox")])
            .await
            .unwrap();
        let id = bare.put_one(&letter(1), &["Inbox"]).await;
        bare.click(id, "trash").await;
        list(vec![mailbox(
            "INBOX.Trash",
            Some(MailboxRole::Trash),
            Folder,
        )])
        .await
        .unwrap();
        assert_eq!(bare.send().await, ["Inbox > INBOX.Trash 1"]);
        bare.check().await;
    });
}

#[test]
fn an_account_that_cannot_create_mailboxes_says_so() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let mut new = account(Shape::Folders);
        new.caps.create_mailboxes = false;
        let bare = Desk {
            account: desk.store.add_account(new).await.unwrap().id,
            ..desk
        };
        let inbox = mailbox("Inbox", Some(MailboxRole::Inbox), Folder);
        bare.store
            .reconcile_mailboxes(bare.account, vec![inbox])
            .await
            .unwrap();
        bare.store
            .set_scopes(bare.account, vec![bare.scope_of("Inbox")])
            .await
            .unwrap();
        let id = bare.put_one(&letter(1), &["Inbox"]).await;
        let e = bare.try_in("Inbox", id, "archive").await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert_eq!(bare.show(id).await, "Inbox");
    });
}

#[test]
fn a_rename_takes_everything_below_along() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        desk.list_with(vec![
            plain("A"),
            nested("A", "B"),
            nested("A/B", "C"),
            plain("Z"),
        ])
        .await;
        desk.store
            .set_scopes(
                desk.account,
                vec![SyncScope {
                    id: "A".into(),
                    mailboxes: vec!["A".into()],
                    rank: 0,
                    poll: None,
                }],
            )
            .await
            .unwrap();
        let (a, c) = (desk.id("A").await, desk.id("A/B/C").await);
        let outcome = OpOutcome {
            mailbox: Some(nested("Z", "New")),
            renamed: vec![
                ("A/B".into(), "Z/New/B".into()),
                ("A/B/C".into(), "Z/New/B/C".into()),
            ],
            ..OpOutcome::default()
        };
        desk.store.rename_mailbox(a, outcome).await.unwrap();
        assert_eq!((desk.id("Z/New").await, desk.id("Z/New/B/C").await), (a, c));
        assert_eq!(desk.names().await, ["New in Z", "B in New", "C in B", "Z"]);
        let stored = desk.store.stored_mailboxes(desk.account).await.unwrap();
        let path = &stored.iter().find(|m| m.id == c).unwrap().remote.path;
        assert_eq!(path.join("/"), "Z/New/B/C");
        // The next list agrees, so nothing is new and nothing missing.
        let list = vec![
            plain("Z"),
            nested("Z", "New"),
            nested("Z/New", "B"),
            nested("Z/New/B", "C"),
        ];
        let found = desk.list_with(list).await;
        assert!(found.added.is_empty() && found.missing.is_empty());

        // A name that is taken cannot be right.
        let wrong = OpOutcome {
            mailbox: Some(plain("Work")),
            ..OpOutcome::default()
        };
        assert_eq!(
            desk.store.rename_mailbox(a, wrong).await.unwrap_err().kind,
            ErrorKind::Protocol
        );
        assert_eq!(desk.id("Z/New").await, a);
        let gone = desk
            .store
            .rename_mailbox(MailboxId(999), OpOutcome::default())
            .await
            .unwrap_err();
        assert_eq!(gone.kind, ErrorKind::NotFound);
    });
}

#[test]
fn emptying_spares_what_has_arrived_since() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let old = desk
                .put(&(1..=5).map(letter).collect::<Vec<_>>(), &["Trash"])
                .await;
            let trash = desk.id("Trash").await;
            let limits: EmptyLimits = desk.store.empty_limits(trash).await.unwrap();
            assert_eq!(limits.received_until, letter(5).received_at);
            assert_eq!(limits.last_uid, (shape != Shape::Sets).then_some((1, 5)));
            let new = desk.put_one(&letter(6), &["Trash"]).await;
            let under_way = desk.put_one(&letter(7), &["Inbox"]).await;
            desk.click(under_way, "trash").await;
            let filed = if shape == Shape::Sets {
                Some(desk.put_one(&letter(3), &["Trash", "Work"]).await)
            } else {
                None
            };

            desk.store.mailbox_emptied(trash, limits).await.unwrap();
            for id in &old {
                if Some(*id) == filed {
                    assert_eq!(
                        desk.show(*id).await,
                        "Work",
                        "what is filed elsewhere only leaves the trash"
                    );
                } else {
                    assert_eq!(desk.show(*id).await, "gone", "{shape:?}");
                }
            }
            assert_eq!(desk.show_all(&[new, under_way]).await, ["Trash", "Trash"]);
            desk.check().await;
        });
    }
}

#[test]
fn another_server_gets_a_new_start_and_the_user_loses_nothing() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=3).map(letter).collect::<Vec<_>>(), &["Inbox"])
                .await;
            let filed = desk.put_one(&letter(4), &["Work"]).await;
            desk.click(ids[0], "star").await;
            desk.click_in("Inbox", ids[1], "snooze").await;
            let looks = desk.show_all(&ids).await;
            let inbox = desk.id("Inbox").await;
            desk.settings(
                inbox,
                MailboxSettings {
                    color: Some("red".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            desk.store.reset_account(desk.account).await.unwrap();
            assert_eq!(
                desk.show_all(&ids).await,
                looks,
                "nothing disappears before the new server has been read"
            );
            assert!(desk.next().await.operation.is_none());
            assert!(desk.store.scopes(desk.account).await.unwrap().is_empty());

            // There the inbox has another name, and "Work" does not exist.
            let mut list: Vec<_> = desk
                .list_of_server()
                .into_iter()
                .filter(|m| m.remote_id != "Work")
                .collect();
            list[0].remote_id = "INBOX".into();
            let found = desk
                .store
                .reconcile_mailboxes(desk.account, list)
                .await
                .unwrap();
            assert!(found.missing.is_empty());
            assert_eq!(desk.id("INBOX").await, inbox);
            assert_eq!(
                desk.store.mailbox(inbox).await.unwrap().color.as_deref(),
                Some("red")
            );
            desk.check().await;
            let mut scopes = desk.scopes();
            for s in &mut scopes {
                s.mailboxes.retain(|m| m != "Work");
                s.mailboxes
                    .iter_mut()
                    .filter(|m| *m == "Inbox")
                    .for_each(|m| *m = "INBOX".into());
            }
            let scope = scopes
                .iter()
                .find(|s| s.mailboxes.iter().any(|m| m == "INBOX"))
                .unwrap()
                .clone();
            desk.store.set_scopes(desk.account, scopes).await.unwrap();

            // The same messages under other addresses.
            let moved = |n: u32| {
                let mut m = desk.describe(&letter(n), &["Inbox"]);
                m.mailboxes
                    .iter_mut()
                    .filter(|m| *m == "Inbox")
                    .for_each(|m| *m = "INBOX".into());
                m.r#ref = match m.r#ref {
                    RemoteRef::Uid { mailbox, .. } => {
                        let mailbox = if mailbox == "Inbox" {
                            "INBOX".into()
                        } else {
                            mailbox
                        };
                        RemoteRef::Uid {
                            mailbox,
                            uidvalidity: 77,
                            uid: 50 + n,
                        }
                    }
                    RemoteRef::Id(id) => RemoteRef::Id(format!("other-{id}")),
                };
                Change::Upsert(Box::new(m))
            };
            let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
            let batch = Batch {
                changes: vec![moved(1), moved(2)],
                ..Batch::default()
            };
            let applied = desk.store.apply_batch(&pass, batch).await.unwrap();
            assert!(applied.new.is_empty());
            desk.store.end_sync(&pass, false).await.unwrap();
            assert_eq!(
                desk.show_all(&ids).await[2],
                looks[2],
                "older mail is still being read"
            );
            let pass = desk
                .store
                .begin_backfill(desk.account, &scope)
                .await
                .unwrap();
            desk.store.end_backfill(&pass, true).await.unwrap();
            assert_eq!(
                desk.show_all(&ids).await,
                [looks[0].as_str(), &looks[1], "nowhere"],
                "{shape:?}"
            );
            assert_eq!(desk.show(filed).await, "nowhere");
            assert_eq!(desk.store.next_wakeup().await.unwrap(), Some(NOW + DAY));
            assert_eq!(desk.number("SELECT count(*) FROM message").await, 4);
            let op = desk.next_op().await;
            assert_eq!(op.message_ids(), [ids[0]]);
            desk.check().await;
        });
    }
}

#[test]
fn what_is_missing_everywhere_ends_with_an_error_not_a_panic() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let (none, nobody) = (MailboxId(999), AccountId(999));
        let kind = |e: Error| e.kind;
        assert_eq!(
            kind(desk.store.mailbox(none).await.unwrap_err()),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(desk.store.empty_limits(none).await.unwrap_err()),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(
                desk.settings(none, MailboxSettings::default())
                    .await
                    .unwrap_err()
            ),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(desk.store.reset_account(nobody).await.unwrap_err()),
            ErrorKind::NotFound
        );
        let list = desk.list_of_server();
        assert_eq!(
            kind(
                desk.store
                    .reconcile_mailboxes(nobody, list)
                    .await
                    .err()
                    .unwrap()
            ),
            ErrorKind::NotFound
        );
        assert!(
            desk.store
                .remove_mailbox(none)
                .await
                .unwrap()
                .changes
                .is_empty()
        );
        assert!(
            desk.store
                .stored_mailboxes(nobody)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            kind(
                desk.store
                    .add_mailbox(desk.account, plain("kw:$Junk"), None)
                    .await
                    .unwrap_err()
            ),
            ErrorKind::Invalid
        );
    });
}
