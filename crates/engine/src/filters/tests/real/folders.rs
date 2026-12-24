//! Folders get other names or go away while mail for them arrives.

use super::{Real, SERVERS, client, deliver, jmap, spots, testbed};
use crate::mailboxes;
use crate::rules::tests::run;
use pr_sieve::Action;
use pr_testbed::imap::{decode_name, encode_name};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::{CreateMailboxReq, MailboxRef, UpdateMailboxReq};
use pr_types::{MailboxId, MailboxKind};
use std::time::Duration;

fn renamed(mailbox_id: MailboxId, name: &str) -> UpdateMailboxReq {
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

fn folders(tb: &Testbed, user: &User) -> Vec<String> {
    let all = tb.imap(user).folders().into_iter();
    all.map(|f| decode_name(&f.name)).collect()
}

/// Deliver messages, one after the other, while something else happens.
async fn meanwhile<T>(
    tb: &Testbed,
    user: &User,
    subjects: &[&str],
    work: impl Future<Output = T>,
) -> T {
    let (tb, user) = (tb.clone(), user.clone());
    let subjects: Vec<String> = subjects.iter().map(|s| (*s).to_owned()).collect();
    let mail = tokio::task::spawn_blocking(move || {
        for subject in subjects {
            deliver(&tb, &user, &subject);
            std::thread::sleep(Duration::from_millis(30));
        }
    });
    let (done, delivered) = tokio::join!(work, mail);
    delivered.unwrap();
    done
}

/// Folders inside of others are named by all of them, and IMAP and JMAP do that in their own ways.
#[test]
fn mail_goes_into_nested_folders_and_follows_when_the_outer_one_gets_another_name() {
    let Some(tb) = testbed() else { return };
    run(async {
        let ways = [
            (Server::Full, false),
            (Server::Stalwart, false),
            (Server::Stalwart, true),
        ];
        for (server, is_jmap) in ways {
            let me = tb.user_on(server, "filters-nested");
            let config = if is_jmap {
                jmap(&tb, &me)
            } else {
                super::config(&tb, &me)
            };
            let mut computer = Real::with(&tb, &me, config).await;
            let create = async |name: &str, parent_id| {
                let req = CreateMailboxReq {
                    account_id: computer.id,
                    parent_id,
                    name: name.into(),
                    kind: MailboxKind::Folder,
                    color: None,
                };
                mailboxes::create(&computer.session, req).await.unwrap().id
            };
            let outer = create("Kunden & Größen", None).await;
            let inner = create("Müller \"日本\" 🐅", Some(outer)).await;
            let into = pr_types::api::RuleAction::Move { mailbox_id: inner };
            computer.save("work", "from:bob", &[into]).await;
            computer.agreed().await;
            assert!(computer.rules().await[0].on_server, "{server:?} {is_jmap}");
            let is_in = |subject: &str, outer: &str| {
                let there = super::arrived(&tb, &me, &[subject]);
                let (folder, _) = &there[subject][0];
                let is_there = folder.starts_with(outer) && folder.ends_with("Müller \"日本\" 🐅");
                assert!(is_there, "{server:?} {is_jmap}: {folder}");
            };
            // The server does it alone.
            computer.stop().await;
            deliver(&tb, &me, "before");
            is_in("before", "Kunden & Größen");
            computer.start().await;
            mailboxes::update(&computer.session, renamed(outer, "Çá va?"))
                .await
                .unwrap();
            computer.look().await;
            computer.stop().await;
            deliver(&tb, &me, "after");
            is_in("after", "Çá va?");
            tb.remove(&me);
        }
    });
}

#[test]
fn mail_follows_a_folder_that_gets_another_name() {
    let Some(tb) = testbed() else { return };
    run(async {
        let mut ways: Vec<_> = SERVERS
            .into_iter()
            .map(|server| {
                let user = tb.user_on(server, "filters-rename");
                let config = super::config(&tb, &user);
                (user, config)
            })
            .collect();
        let user = tb.user_on(Server::Stalwart, "filters-rename");
        let config = jmap(&tb, &user);
        ways.push((user, config));
        for (me, config) in ways {
            tb.imap(&me).create("Work");
            let mut computer = Real::with(&tb, &me, config).await;
            let id = computer.mailbox("Work").await;
            let into = pr_types::api::RuleAction::Move { mailbox_id: id };
            computer.save("work", "from:bob", &[into]).await;
            computer.agreed().await;
            deliver(&tb, &me, "before");

            let subjects = ["a", "b", "c", "d", "e", "f", "g", "h"];
            let rename = async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let req = renamed(id, "Gärten & Co");
                mailboxes::update(&computer.session, req).await.unwrap()
            };
            meanwhile(&tb, &me, &subjects, rename).await;
            // What came at the wrong moment is put right here.
            let is_there = async || {
                let there = spots(&tb, &me);
                there.len() == 9 && there.values().all(|s| s[0].0 == "Gärten & Co")
            };
            computer.until("all mail has followed", is_there).await;
            computer.agreed().await;
            assert!(!folders(&tb, &me).contains(&"Work".to_owned()));
            let there = client(&tb, &me).filters().await.unwrap();
            let name = Action::File(encode_name("Gärten & Co"));
            assert_eq!(there.rules[0].actions, [name]);

            // The server knows it, and does it alone.
            computer.stop().await;
            deliver(&tb, &me, "after");
            let there = super::arrived(&tb, &me, &["after"]);
            assert_eq!(there["after"][0].0, "Gärten & Co");
            tb.remove(&me);
        }
    });
}

#[test]
fn nothing_goes_into_a_folder_that_is_deleted() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-delete");
            tb.imap(&me).create("Work");
            let mut computer = Real::new(&tb, &me).await;
            let id = computer.mailbox("Work").await;
            let into = pr_types::api::RuleAction::Move { mailbox_id: id };
            computer.save("work", "from:bob", &[into]).await;
            computer.agreed().await;
            assert!(computer.rules().await[0].on_server);

            let subjects = ["a", "b", "c", "d", "e", "f", "g", "h"];
            let delete = async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let req = MailboxRef { mailbox_id: id };
                mailboxes::delete(&computer.session, req).await.unwrap();
            };
            meanwhile(&tb, &me, &subjects, delete).await;
            computer.sync().await;
            computer.agreed().await;
            // Dovecot makes the directories of a folder again if another connection has it open while they
            // are deleted. Then it is still there, but nothing is in it.
            let is_gone = !folders(&tb, &me).contains(&"Work".to_owned());
            assert!(is_gone || server != Server::Stalwart);
            // Whatever was in it is in the trash now. Everything else has stayed where the user finds it.
            let there = spots(&tb, &me);
            assert_eq!(there.len(), 8, "{there:?}");
            let known = ["INBOX", "Trash", "Deleted Items"];
            let is_known = |s: &Vec<super::Spot>| s.len() == 1 && known.contains(&s[0].0.as_str());
            assert!(there.values().all(is_known), "{there:?}");

            let rule = computer.rules().await.remove(0);
            assert!(!rule.on_server, "{rule:?}");
            let script = client(&tb, &me).filters().await.unwrap();
            assert!(!format!("{:?}", script.rules).contains("File(\"Work\")"));
            computer.stop().await;
            deliver(&tb, &me, "after");
            assert_eq!(super::arrived(&tb, &me, &["after"])["after"][0].0, "INBOX");
            tb.remove(&me);
        }
    });
}
