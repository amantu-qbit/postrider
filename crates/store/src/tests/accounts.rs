//! Accounts, identities and secrets.

use super::*;
use crate::{AcceptedCertificate, AccountSettings, Content};
use pr_types::api::{CryptoScheme, Identity};
use pr_types::{CertificateProblem, ErrorKind, IdentityId, ServerConfig, TlsMode};
use secrecy::{ExposeSecret, SecretString};

#[test]
fn accounts_keep_the_order_and_settings_the_user_wants() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let mut ids = vec![desk.account];
        for n in 2..=3 {
            let new = NewAccount {
                email: format!(" a{n}@example.org\r\n"),
                name: String::new(),
                ..account(Shape::Sets)
            };
            let a = desk.store.add_account(new).await.unwrap();
            assert_eq!(
                (a.email.as_str(), a.name.as_str()),
                (&*format!("a{n}@example.org"), &*format!("a{n}@example.org"))
            );
            ids.push(a.id);
        }
        let all = async || desk.store.accounts().await.unwrap();
        let colors: BTreeSet<String> = all().await.into_iter().map(|a| a.color).collect();
        assert_eq!(colors.len(), 3, "they can be told apart");
        let first = AccountSettings {
            position: Some(0),
            name: Some("Work".into()),
            ..Default::default()
        };
        let changed = desk.store.update_account(ids[2], first).await.unwrap();
        assert_eq!((changed.name.as_str(), changed.position), ("Work", 0));
        assert_eq!(
            all().await.iter().map(|a| a.id).collect::<Vec<_>>(),
            [ids[2], ids[0], ids[1]]
        );
        let last = AccountSettings {
            position: Some(99),
            enabled: Some(false),
            ..Default::default()
        };
        desk.store.update_account(ids[2], last).await.unwrap();
        assert_eq!(
            all()
                .await
                .iter()
                .map(|a| (a.id, a.enabled))
                .collect::<Vec<_>>(),
            [(ids[0], true), (ids[1], true), (ids[2], false)]
        );
        let gone = desk
            .store
            .update_account(AccountId(99), AccountSettings::default())
            .await
            .unwrap_err();
        assert_eq!(gone.kind, ErrorKind::NotFound);
    });
}

#[test]
fn accounts_are_put_in_order_in_one_step() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let mut ids = vec![desk.account];
        for n in 2..=4 {
            let new = NewAccount {
                email: format!("a{n}@example.org"),
                ..account(Shape::Folders)
            };
            ids.push(desk.store.add_account(new).await.unwrap().id);
        }
        let [a, b, c, d] = ids[..] else { panic!() };
        let order = async |wanted: &[AccountId]| {
            let changed = desk.store.reorder_accounts(wanted.to_vec()).await.unwrap();
            let all = desk.store.accounts().await.unwrap();
            assert!(all.iter().map(|a| a.position).eq(0..all.len() as u32));
            (changed, all.iter().map(|a| a.id).collect::<Vec<_>>())
        };
        assert_eq!(order(&[c, a, d, b]).await, (true, vec![c, a, d, b]));
        assert_eq!(order(&[c, a, d, b]).await, (false, vec![c, a, d, b]));
        // Somebody else has added one, removed one, and mentions one twice.
        let odd = [AccountId(99), d, c, d];
        assert_eq!(order(&odd).await, (true, vec![d, c, a, b]));
        assert_eq!(order(&[]).await, (false, vec![d, c, a, b]));
        desk.store.remove_account(c).await.unwrap();
        assert_eq!(order(&[a, c, b]).await, (true, vec![a, b, d]));
    });
}

#[test]
fn an_account_always_has_a_default_identity() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let identities = async || desk.store.account(desk.account).await.unwrap().identities;
        let first = identities().await.remove(0);
        assert!(first.is_default && first.email == ME && first.name == "Me");
        let new = Identity {
            id: IdentityId(0),
            email: "other@example.org".into(),
            is_default: true,
            ..first.clone()
        };
        let second = desk.store.save_identity(new).await.unwrap();
        // The default one comes first.
        assert_eq!(
            identities()
                .await
                .iter()
                .map(|i| (i.id, i.is_default))
                .collect::<Vec<_>>(),
            [(second.id, true), (first.id, false)]
        );
        // Mail to and from both is the user's own.
        let own = Letter {
            from: Address::new(None, "OTHER@example.org"),
            ..letter(1)
        };
        let id = desk.put_one(&own, &["Sent"]).await;
        assert!(
            desk.store
                .thread(desk.thread_of(id).await)
                .await
                .unwrap()
                .detail
                .messages[0]
                .outgoing
        );
        desk.store.delete_identity(second.id).await.unwrap();
        assert!(identities().await[0].is_default);
        assert_eq!(
            desk.store.delete_identity(first.id).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        let stray = Identity {
            account_id: AccountId(99),
            id: IdentityId(0),
            ..first.clone()
        };
        assert_eq!(
            desk.store.save_identity(stray).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(identities().await.len(), 1);
    });
}

#[test]
fn a_secret_opens_only_in_its_own_place() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let secret = |s: &str| SecretString::from(s);
        desk.store
            .set_secret(Some(desk.account), "password", &secret("hunter2"))
            .await
            .unwrap();
        desk.store
            .set_secret(Some(desk.account), "token", &secret("other"))
            .await
            .unwrap();
        desk.store
            .set_secret(None, "password", &secret("nobody's"))
            .await
            .unwrap();
        let read = async |desk: &Desk, account, name: &str| {
            let s = desk.store.secret(account, name).await?;
            Ok::<_, pr_types::Error>(s.map(|s| s.expose_secret().to_owned()))
        };
        assert_eq!(
            read(&desk, Some(desk.account), "password")
                .await
                .unwrap()
                .as_deref(),
            Some("hunter2")
        );
        assert_eq!(
            read(&desk, None, "password").await.unwrap().as_deref(),
            Some("nobody's")
        );
        assert_eq!(read(&desk, None, "token").await.unwrap(), None);
        // Somebody who can write to the database cannot have a password sent to another server.
        let sql = "UPDATE secret SET sealed = (SELECT sealed FROM secret WHERE account_id = 0) WHERE name = 'token'";
        desk.store
            .write(Lane::Normal, Commit::Grouped, move |w| {
                Ok(w.conn.execute(sql, [])?)
            })
            .await
            .unwrap();
        assert_eq!(
            read(&desk, Some(desk.account), "token")
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Crypto
        );
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        assert_eq!(
            read(&desk, Some(desk.account), "password")
                .await
                .unwrap()
                .as_deref(),
            Some("hunter2")
        );
        desk.store
            .delete_secret(Some(desk.account), "password")
            .await
            .unwrap();
        assert_eq!(
            read(&desk, Some(desk.account), "password").await.unwrap(),
            None
        );
        let e = desk
            .store
            .set_secret(Some(AccountId(99)), "password", &secret("x"))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound);
    });
}

#[test]
fn removing_an_account_leaves_nothing_of_it_behind() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // Everything an account can leave traces in.
        let fill = async |desk: &Desk, base: u32| {
            let letters: Vec<Letter> = (base..base + 6)
                .map(|n| letter(n).reply_to(n / 2))
                .collect();
            let ids = desk.put(&letters, &["Inbox"]).await;
            for id in &ids {
                let body = crate::BodyText {
                    text: Some("Text".into()),
                    ..Default::default()
                };
                desk.store
                    .set_content(
                        *id,
                        Content {
                            body,
                            ..Content::default()
                        },
                    )
                    .await
                    .unwrap();
                desk.store
                    .set_part(*id, "2", desk.file("part").await)
                    .await
                    .unwrap();
            }
            desk.click(ids[0], "trash").await;
            desk.click_in("Inbox", ids[1], "snooze").await;
            desk.click_in("Inbox", ids[2], "mute").await;
            desk.sync("Inbox", vec![desk.left("Inbox", &[base + 1, base + 2])])
                .await;
            desk.store
                .set_secret(Some(desk.account), "password", &SecretString::from("x"))
                .await
                .unwrap();
            desk.store
                .set_note(Some(desk.account), "hint", Some("x"))
                .await
                .unwrap();
        };
        fill(&desk, 1).await;
        let counts = |c: &Connection| -> Res<Vec<(String, i64)>> {
            let tables: Vec<String> = c
                // Without the tables in which an index for searching keeps its segments.
                .prepare("SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table' ORDER BY 1")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut out = Vec::new();
            for t in tables {
                out.push((
                    t.clone(),
                    c.query_row(&format!("SELECT count(*) FROM \"{t}\""), [], |r| r.get(0))?,
                ));
            }
            Ok(out)
        };
        let before = desk.query(counts).await;
        let files = std::fs::read_dir(desk.dir.path().join("store/files"))
            .unwrap()
            .count();

        let other = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        let first = desk.account;
        let desk = Desk {
            account: other,
            ..desk
        };
        desk.list().await;
        for scope in desk.scopes() {
            desk.read_all(&scope).await;
        }
        fill(&desk, 101).await;
        assert_ne!(desk.query(counts).await, before);
        desk.store.remove_account(other).await.unwrap();
        let after = desk.query(counts).await;
        // What the user did is forgotten after some days, without a word about whose mail it was.
        // Addresses are shared by all accounts.
        let shared = ["action", "contact", "contact_word"];
        for ((table, before), (_, after)) in before
            .iter()
            .zip(&after)
            .filter(|((t, _), _)| !shared.contains(&t.as_str()))
        {
            assert_eq!(after, before, "{table}");
        }
        assert_eq!(
            std::fs::read_dir(desk.dir.path().join("store/files"))
                .unwrap()
                .count(),
            files
        );
        assert_eq!(
            desk.store
                .accounts()
                .await
                .unwrap()
                .iter()
                .map(|a| a.id)
                .collect::<Vec<_>>(),
            [first]
        );
        desk.check().await;
        desk.store.remove_account(other).await.unwrap();
    });
}

#[test]
fn an_exception_for_a_certificate_ends_with_the_last_account_that_needs_it() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let on = |host: &str| {
            let server = |port| ServerConfig {
                host: host.into(),
                port,
                tls: TlsMode::Implicit,
                username: ME.into(),
                auth: Default::default(),
            };
            let mut new = account(Shape::Folders);
            new.config.incoming = Incoming::Imap {
                server: server(993),
            };
            new.config.outgoing = Outgoing::Smtp {
                server: server(465),
            };
            new
        };
        let mut ids = Vec::new();
        for host in ["mail.example.org", "Mail.Example.org", "other.example.org"] {
            ids.push(desk.store.add_account(on(host)).await.unwrap().id);
        }
        for (host, port) in [
            ("mail.example.org", 993),
            ("mail.example.org", 465),
            ("other.example.org", 993),
        ] {
            let problem = CertificateProblem {
                host: host.into(),
                port,
                sha256: "ab".repeat(32),
                subject: String::new(),
                issuer: String::new(),
                not_after: 0,
                reason: String::new(),
                can_trust: true,
            };
            desk.store
                .accept_certificate(AcceptedCertificate {
                    host: host.into(),
                    port,
                    problem,
                })
                .await
                .unwrap();
        }
        let left = async || {
            let all = desk.store.accepted_certificates().await.unwrap();
            let mut all: Vec<String> = all
                .into_iter()
                .map(|c| format!("{}:{}", c.host, c.port))
                .collect();
            all.sort();
            all
        };
        desk.store.remove_account(ids[0]).await.unwrap();
        assert_eq!(left().await.len(), 3, "another account still needs it");
        desk.store.remove_account(ids[1]).await.unwrap();
        assert_eq!(left().await, ["other.example.org:993"]);
    });
}

#[test]
fn what_comes_for_a_removed_account_is_not_counted() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let stays = desk.put(&[letter(1).unread()], &["Inbox"]).await;
        let first = desk.account;
        desk.account = desk
            .store
            .add_account(NewAccount {
                email: "other@example.org".into(),
                ..account(Shape::Folders)
            })
            .await
            .unwrap()
            .id;
        desk.list().await;
        let new = [letter(2).unread(), letter(3).unread()];
        let goes = desk.put(&new, &["Inbox"]).await;
        let all_unread = async || {
            let view = View::Role {
                role: MailboxRole::Inbox,
                account_id: None,
                category: None,
            };
            let page = desk.store.list(view, 0, 10).await.unwrap();
            (page.total, page.unread)
        };
        assert_eq!(all_unread().await, (3, 3));

        // A text arrives after the account was removed and before its mail is gone.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let busy = desk.store.write(Lane::Urgent, Commit::Alone, move |_| {
            _ = wait.recv();
            Ok(())
        });
        let removal = desk.store.remove_account(desk.account);
        let text = desk.store.set_content(goes[0], Content::default());
        let (busy, removal, text, ()) = tokio::join!(busy, removal, text, async {
            go.send(()).unwrap();
        });
        busy.unwrap();
        removal.unwrap();
        text.unwrap();
        assert_eq!(all_unread().await, (1, 1));
        desk.account = first;
        assert_eq!(desk.show(stays[0]).await, "Inbox unread");
        desk.check().await;
    });
}

#[test]
fn a_removed_account_is_out_of_sight_while_its_mail_is_still_being_deleted() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let first = desk.account;
        desk.put(&[letter(1).flags(Flags::FLAGGED)], &["Inbox"])
            .await;
        let other = NewAccount {
            email: "other@example.org".into(),
            ..account(Shape::Folders)
        };
        desk.account = desk.store.add_account(other).await.unwrap().id;
        desk.list().await;
        desk.put(
            &[
                letter(2).flags(Flags::FLAGGED),
                letter(3).flags(Flags::FLAGGED),
            ],
            &["Inbox"],
        )
        .await;
        // So far the first step of a removal goes. Deleting takes seconds if there is much mail.
        for sql in [
            "UPDATE account SET removed = 1, enabled = 0 WHERE email = 'other@example.org'",
            "DELETE FROM list_count WHERE account_id IN (SELECT id FROM account WHERE removed = 1)",
        ] {
            desk.damage(sql).await;
        }
        for view in [
            View::Role {
                role: MailboxRole::Inbox,
                account_id: None,
                category: None,
            },
            View::Starred { account_id: None },
            View::All { account_id: None },
        ] {
            let page = desk.store.list(view.clone(), 0, 10).await.unwrap();
            let whose: Vec<_> = page.items.iter().map(|t| t.account_id).collect();
            assert_eq!((page.total, whose), (1, vec![first]), "{view:?}");
        }
    });
}

#[test]
fn a_key_is_entered_without_touching_the_rest_of_an_identity() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let identities = async || desk.store.account(desk.account).await.unwrap().identities;
        let old = identities().await.remove(0);
        // The user changes the name while a key is being made.
        let named = Identity {
            name: "Ann Miller".into(),
            ..old.clone()
        };
        desk.store.save_identity(named.clone()).await.unwrap();
        let set = async |scheme, before: Option<&str>, key: Option<&str>| {
            let (before, key) = (before.map(str::to_owned), key.map(str::to_owned));
            let done = desk.store.set_identity_key(old.id, scheme, before, key);
            done.await.unwrap()
        };
        use CryptoScheme::{OpenPgp, Smime};
        assert!(set(OpenPgp, None, Some("AAAA")).await);
        assert!(set(Smime, None, Some("BBBB")).await);
        // Somebody else was faster.
        assert!(!set(OpenPgp, None, Some("CCCC")).await);
        let with = |pgp: Option<&str>| Identity {
            pgp_key: pgp.map(str::to_owned),
            smime_cert: Some("BBBB".into()),
            ..named.clone()
        };
        assert_eq!(identities().await, [with(Some("AAAA"))]);
        assert!(set(OpenPgp, Some("AAAA"), None).await);
        assert_eq!(identities().await, [with(None)]);

        // One that was deleted does not come back.
        let second = Identity {
            id: IdentityId(0),
            is_default: false,
            ..old.clone()
        };
        let second = desk.store.save_identity(second).await.unwrap();
        desk.store.delete_identity(second.id).await.unwrap();
        let entered = desk
            .store
            .set_identity_key(second.id, OpenPgp, None, Some("AAAA".into()));
        assert!(!entered.await.unwrap());
        assert_eq!(identities().await, [with(None)]);
    });
}
