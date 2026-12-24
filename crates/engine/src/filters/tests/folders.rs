//! What happens to folders and labels happens in the script as well.

use super::fake::FakeFilters;
use super::keeping::{begun, calm, list, save};
use super::model::{EVERYTHING, Mail};
use crate::mailboxes;
use crate::rules::tests::{mailbox, run};
use crate::testing::Bench;
use crate::testing::server::{Call, Fault, Style, mail};
use pr_sieve::Action;
use pr_types::api::{CreateMailboxReq, MailboxRef, RuleAction, UpdateMailboxReq};
use pr_types::{ErrorKind, MailboxId, MailboxKind, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Folders that the script puts mail into, sorted by their names.
fn targets(there: &FakeFilters) -> Vec<String> {
    let world = there.world();
    let rules = world.script.iter().flatten();
    let name = |a: &Action| match a {
        Action::File(name) => Some(name.clone()),
        _ => None,
    };
    let mut all: Vec<String> = rules
        .flat_map(|r| r.actions.iter().filter_map(name))
        .collect();
    all.sort();
    all
}

/// An account with a filter that puts mail into Work, with a star.
async fn filing() -> (Bench, FakeFilters, MailboxId) {
    let (b, there) = begun(Style::Folders, EVERYTHING).await;
    let mailbox_id = mailbox(&b, b.id, "Work").await;
    let deeds = [RuleAction::Move { mailbox_id }, RuleAction::Star];
    save(&b, "work", "from:bob", &deeds).await;
    calm(&b).await;
    assert_eq!(targets(&there), ["Work"]);
    (b, there, mailbox_id)
}

fn named(mailbox_id: MailboxId, name: &str) -> UpdateMailboxReq {
    UpdateMailboxReq {
        mailbox_id,
        name: Some(name.into()),
        color: None,
        hidden: None,
        synced: None,
        role: None,
        parent_id: None,
    }
}

async fn rename(b: &Bench, mailbox_id: MailboxId, name: &str) -> Result<()> {
    let req = named(mailbox_id, name);
    mailboxes::update(&b.session, req).await.map(drop)
}

async fn delete(b: &Bench, mailbox_id: MailboxId) -> Result<()> {
    mailboxes::delete(&b.session, MailboxRef { mailbox_id }).await
}

#[test]
fn a_script_follows_a_folder_that_gets_another_name() {
    run(async {
        let (mut b, there, work) = filing().await;
        rename(&b, work, "Projects").await.unwrap();
        b.until("the script has its new name", async || {
            targets(&there) == ["Projects"]
        })
        .await;
        calm(&b).await;
        assert!(list(&b).await[0].on_server);
        // Somebody uses another program for that.
        b.server.rename_mailbox("Projects", "Old");
        b.account().mailboxes_changed();
        b.until("the script has that name, too", async || {
            targets(&there) == ["Old"]
        })
        .await;

        // The server for filters is away, and the program ends before it is back.
        there.world().offline = Some(ErrorKind::Network);
        rename(&b, work, "Newer").await.unwrap();
        b.restart().await;
        there.world().offline = None;
        b.session.pass_time(3600);
        b.until("the script catches up", async || {
            targets(&there) == ["Newer"]
        })
        .await;
    });
}

/// The server would make a new folder with the old name.
#[test]
fn a_script_lets_go_of_a_folder_while_it_gets_another_name() {
    run(async {
        let (b, there, work) = filing().await;
        b.server.create("Work/Inside");
        b.account().mailboxes_changed();
        let known = async || b.session.store.stored_mailboxes(b.id).await.unwrap();
        b.until("the new folder is known", async || {
            let all = known().await;
            all.iter().any(|m| m.remote.remote_id == "Work/Inside")
        })
        .await;
        let mailbox_id = mailbox(&b, b.id, "Work/Inside").await;
        save(&b, "inside", "from:ann", &[RuleAction::Move { mailbox_id }]).await;
        calm(&b).await;
        assert_eq!(targets(&there), ["Work", "Work/Inside"]);

        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
        let s = b.session.clone();
        let renaming = tokio::spawn(async move {
            let req = named(work, "Projects");
            mailboxes::update(&s, req).await
        });
        b.until("the script does not name them any more", async || {
            targets(&there).is_empty()
        })
        .await;
        assert!(!renaming.is_finished());
        assert_eq!(there.names(), ["work", "inside"]);
        // What comes now stays where it is until the folder has its name. The rest of the filter goes on.
        let mail = Mail {
            from: (String::new(), "bob@x.test".into()),
            subject: "one".into(),
            ..Mail::default()
        };
        let fate = there.deliver(&b.server, &mail, b.session.now());
        assert!(fate.place.is_none() && !fate.flags.is_empty(), "{fate:?}");
        gate.notify_one();
        renaming.await.unwrap().unwrap();
        b.until("the script has the new names", async || {
            targets(&there) == ["Projects", "Projects/Inside"]
        })
        .await;
        b.until("the message is there", async || {
            b.server.subjects("Projects") == ["one"]
        })
        .await;
        assert!(!b.server.mailboxes().contains(&"Work".to_owned()));
        calm(&b).await;
        assert!(list(&b).await.iter().all(|r| r.on_server));
    });
}

#[test]
fn a_script_that_is_on_its_way_is_waited_for() {
    run(async {
        let (b, there, work) = filing().await;
        let (open, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        open.notify_one();
        // The script lets go of the folder, and the next one brings its new name.
        there.fault_write(Fault::Hold(open));
        there.fault_write(Fault::Hold(gate.clone()));
        let writes = there.world().writes;
        rename(&b, work, "Projects").await.unwrap();
        b.until("the next one is on its way", async || {
            there.world().writes == writes + 2
        })
        .await;
        let renamed = b.server.count(Call::Apply);
        let s = b.session.clone();
        let renaming = tokio::spawn(async move {
            let req = named(work, "Newer");
            mailboxes::update(&s, req).await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.server.count(Call::Apply), renamed);
        gate.notify_one();
        renaming.await.unwrap().unwrap();
        b.until("the script has the newest name", async || {
            targets(&there) == ["Newer"]
        })
        .await;
        assert!(there.world().writes >= writes + 4);
    });
}

#[test]
fn a_folder_that_no_filter_uses_is_no_reason_to_talk_to_the_server() {
    run(async {
        let (b, there, _) = filing().await;
        let new = CreateMailboxReq {
            account_id: b.id,
            name: "Other".into(),
            parent_id: None,
            color: None,
            kind: MailboxKind::Folder,
        };
        let other = mailboxes::create(&b.session, new).await.unwrap();
        calm(&b).await;
        let before = there.visits();
        rename(&b, other.id, "Another").await.unwrap();
        calm(&b).await;
        delete(&b, other.id).await.unwrap();
        calm(&b).await;
        assert_eq!(there.visits(), before);
    });
}

#[test]
fn nobody_waits_for_the_filters_without_a_connection() {
    run(async {
        let (b, there, work) = filing().await;
        b.server.offline(true);
        b.until("the connection is gone", async || !b.account().is_online())
            .await;
        let start = Instant::now();
        assert!(rename(&b, work, "Projects").await.is_err());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(targets(&there), ["Work"]);
    });
}

#[test]
fn a_script_lets_go_of_a_folder_before_it_is_deleted() {
    run(async {
        let (b, there, work) = filing().await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
        let s = b.session.clone();
        let deletion = tokio::spawn(async move {
            let req = MailboxRef { mailbox_id: work };
            mailboxes::delete(&s, req).await
        });
        b.until("the script does not name it any more", async || {
            targets(&there).is_empty()
        })
        .await;
        assert!(b.server.mailboxes().contains(&"Work".to_owned()));
        assert!(!deletion.is_finished());
        gate.notify_one();
        deletion.await.unwrap().unwrap();
        calm(&b).await;
        assert!(targets(&there).is_empty());
        // The rest of the filter goes on, and the list says what is missing.
        assert_eq!(there.names(), ["work"]);
        let rule = list(&b).await.remove(0);
        let note = rule.server_note.unwrap();
        assert!(
            rule.on_server && note.contains("no longer exists"),
            "{note}"
        );
    });
}

/// It would be thrown away together with everything that is in there.
#[test]
fn new_mail_does_not_go_into_a_folder_that_is_being_deleted() {
    run(async {
        let (mut b, there, work) = filing().await;
        b.server.deliver("Work", mail("ann@x.test", "old", "Hi"));
        let gate = Arc::new(Notify::new());
        there.fault_write(Fault::Hold(gate.clone()));
        let s = b.session.clone();
        let deletion = tokio::spawn(async move {
            let req = MailboxRef { mailbox_id: work };
            mailboxes::delete(&s, req).await
        });
        b.until("it is being deleted", async || {
            mailboxes::doomed(&b.session) == [work]
        })
        .await;
        // The server does not know this filter any more, or not yet: it has done nothing.
        b.server.deliver("INBOX", mail("bob@x.test", "new", "Hi"));
        b.until("the rest of the filter is done", async || {
            b.row("new").await.is_some_and(|r| r.starred)
        })
        .await;
        gate.notify_one();
        deletion.await.unwrap().unwrap();
        b.settled().await;
        assert!(!b.server.mailboxes().contains(&"Work".to_owned()));
        assert_eq!(b.server.subjects("INBOX"), ["new"]);
        assert_eq!(b.server.subjects("Trash"), ["old"]);
    });
}

#[test]
fn a_folder_that_stays_as_it_is_gets_its_mail_again() {
    run(async {
        let (b, there, work) = filing().await;
        for goes_away in [true, false] {
            b.server
                .fault(Call::Apply, Fault::Before(ErrorKind::Permission));
            let written = there.world().writes;
            let result = match goes_away {
                true => delete(&b, work).await,
                false => rename(&b, work, "Projects").await,
            };
            assert!(result.is_err());
            b.until("the filter works again", async || {
                targets(&there) == ["Work"]
            })
            .await;
            calm(&b).await;
            assert!(there.world().writes >= written + 2);
            assert!(list(&b).await[0].on_server);
        }
    });
}

#[test]
fn a_server_for_filters_that_does_not_answer_does_not_protect_a_folder() {
    run(async {
        let (b, there, work) = filing().await;
        for _ in 0..3 {
            there.fault_look(Fault::Hold(Arc::new(Notify::new())));
            there.fault_write(Fault::Hold(Arc::new(Notify::new())));
        }
        let start = Instant::now();
        delete(&b, work).await.unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            start.elapsed()
        );
        assert!(!b.server.mailboxes().contains(&"Work".to_owned()));
    });
}
