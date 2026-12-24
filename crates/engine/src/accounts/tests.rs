use super::testing::{Only, Rich, is_punctuated, reopen};
use super::*;
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use pr_store::{AccountSettings, KeyName, Origin, StoredKey};
use pr_types::api::{
    AccountRef, CryptoScheme, Identity, IdentityRef, Key, KeySource, KeyTrust, SetVacationReq,
};
use pr_types::{AccountId, Error, ErrorKind, IdentityId, MailboxRole, Quota, Timestamp, Vacation};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

fn server() -> FakeServer {
    let server = FakeServer::new(Style::Folders);
    server.deliver("INBOX", mail("Ann <ann@example.org>", "Lunch", "At noon?"));
    server
}

/// One account, whose server answers more than questions about mail.
async fn rich() -> (Bench, Arc<Rich>) {
    let mut b = Bench::new(server()).await;
    let rich = Rich::around(&b.server);
    reopen(&mut b, Only(rich.clone()), 200).await;
    b.session.begin().await.unwrap();
    b.until("it is connected", async || {
        b.account().is_online() && b.account().caps().quota
    })
    .await;
    b.settled().await;
    (b, rich)
}

/// How often this event comes, if somebody waits a moment for it.
async fn count(b: &mut Bench, is: impl Fn(&AppEvent) -> bool) -> usize {
    let mut n = 0;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(50), b.events.next()).await {
        n += usize::from(is(&e));
    }
    n
}
fn accounts_changed(e: &AppEvent) -> bool {
    matches!(e, AppEvent::AccountsChanged)
}

// ── Order ──

async fn order(s: &Session) -> Vec<AccountId> {
    s.store
        .accounts()
        .await
        .unwrap()
        .iter()
        .map(|a| a.id)
        .collect()
}

async fn with_accounts(n: usize) -> (Bench, Vec<AccountId>) {
    let mut b = Bench::new(server()).await;
    for i in 1..n {
        b.add_account(&format!("me{i}@example.com"), &server())
            .await;
    }
    // Each of them says what it can do when it is connected for the first time.
    b.until("all of them are at rest", async || {
        let all = b.session.accounts();
        all.iter()
            .all(|a| a.is_online() && a.status().state == pr_types::api::SyncPhase::Idle)
    })
    .await;
    b.settled().await;
    let all = order(&b.session).await;
    assert_eq!(all.len(), n);
    (b, all)
}

async fn arranged(s: &Arc<Session>, ids: &[AccountId]) -> Vec<AccountId> {
    reorder(
        s,
        ReorderAccountsReq {
            account_ids: ids.to_vec(),
        },
    )
    .await
    .unwrap();
    order(s).await
}

#[test]
fn accounts_are_in_the_order_that_was_asked_for() {
    run(async {
        let (mut b, all) = with_accounts(4).await;
        let s = b.session.clone();
        let [one, two, three, four] = all[..] else {
            panic!()
        };
        assert_eq!(
            arranged(&s, &[three, one, four, two]).await,
            [three, one, four, two]
        );
        assert_eq!(
            count(&mut b, accounts_changed).await,
            1,
            "said once, not for each account"
        );
        // As it is: nothing to do and nothing to say.
        assert_eq!(
            arranged(&s, &[three, one, four, two]).await,
            [three, one, four, two]
        );
        assert_eq!(count(&mut b, accounts_changed).await, 0);
        // What nobody knows is ignored, what is mentioned twice has the first place, and what is missing
        // follows as it was.
        let odd = [AccountId(4711), two, two, AccountId(-1), three, two];
        assert_eq!(arranged(&s, &odd).await, [two, three, one, four]);
        assert_eq!(arranged(&s, &[]).await, [two, three, one, four]);
        b.restart().await;
        assert_eq!(order(&b.session).await, [two, three, one, four]);
    });
}

#[test]
fn two_orders_at_the_same_time_do_not_get_mixed_up() {
    run(async {
        let (b, all) = with_accounts(4).await;
        let s = &b.session;
        let backwards: Vec<_> = all.iter().rev().copied().collect();
        for _ in 0..10 {
            let (one, two) = tokio::join!(arranged(s, &backwards), arranged(s, &all));
            assert!(
                [&one, &two].iter().all(|o| **o == all || **o == backwards),
                "{one:?} {two:?}"
            );
            assert_eq!(order(s).await, all, "the last one counts");
        }
    });
}

#[test]
fn an_account_can_go_away_while_the_others_are_put_in_order() {
    run(async {
        let (b, all) = with_accounts(4).await;
        let s = &b.session;
        let backwards: Vec<_> = all.iter().rev().copied().collect();
        let gone = all[2];
        let request = ReorderAccountsReq {
            account_ids: backwards.clone(),
        };
        let (done, removed) = tokio::join!(reorder(s, request), s.store.remove_account(gone));
        removed.unwrap();
        done.unwrap();
        let left: Vec<_> = backwards.into_iter().filter(|id| *id != gone).collect();
        assert_eq!(order(s).await, left);
    });
}

// ── Looking for mail now ──

#[test]
fn asking_for_mail_does_not_wait_for_it() {
    run(async {
        // They do not say when something comes, and nobody asks them for a long time.
        let silent = |server: FakeServer| {
            server.with(|o| (o.push, o.poll) = (false, Duration::from_secs(1 << 20)))
        };
        let (here, there) = (silent(server()), silent(FakeServer::new(Style::Folders)));
        there.deliver("INBOX", mail("ann@example.org", "Dinner", "At eight?"));
        let mut b = Bench::new(here).await;
        let (one, other) = (b.id, b.add_account("other@example.com", &there).await);
        b.until("both are here", async || b.inbox().await.len() == 2)
            .await;
        b.until("the other one is at rest", async || {
            b.session.account(other).unwrap().status().state == pr_types::api::SyncPhase::Idle
        })
        .await;
        b.settled().await;
        b.server
            .deliver("INBOX", mail("ann@example.org", "One", "Text"));
        there.deliver("INBOX", mail("ann@example.org", "Two", "Text"));
        // The answer comes at once, even if the server takes its time.
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Changed, Fault::Hold(go.clone()));
        let start = Instant::now();
        sync_now(
            &b.session,
            SyncNowReq {
                account_id: Some(one),
            },
        )
        .await
        .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        go.notify_one();
        let has = async |subject: &str| b.inbox().await.iter().any(|s| s == subject);
        b.until("the first one is here", async || has("One").await)
            .await;
        assert!(!has("Two").await, "nobody has asked for that account");
        sync_now(&b.session, SyncNowReq { account_id: None })
            .await
            .unwrap();
        b.until("the second one is here", async || has("Two").await)
            .await;
        let e = sync_now(
            &b.session,
            SyncNowReq {
                account_id: Some(AccountId(4711)),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound);
    });
}

#[test]
fn an_account_that_is_switched_off_stays_as_it_is() {
    run(async {
        let b = Bench::new(server()).await;
        let s = &b.session;
        let row = s
            .store
            .update_account(
                b.id,
                AccountSettings {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        s.stop_account(b.id).await;
        s.start_account(row).await.unwrap();
        b.server
            .deliver("INBOX", mail("ann@example.org", "Later", "Text"));
        let before = b.server.count(Call::Verify);
        sync_now(s, SyncNowReq { account_id: None }).await.unwrap();
        sync_now(
            s,
            SyncNowReq {
                account_id: Some(b.id),
            },
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.server.count(Call::Verify), before);
        // Its mail is not among that of all accounts, but in its own mailboxes.
        assert_eq!(b.inbox().await, [""; 0]);
        assert_eq!(b.subjects(b.role(MailboxRole::Inbox)).await, ["Lunch"]);
        let me = AccountRef { account_id: b.id };
        assert_eq!(quota(s, me.clone()).await.unwrap(), None);
        assert_eq!(vacation(s, me).await.unwrap_err().kind, ErrorKind::Network);
    });
}

// ── How full it is ──

async fn ask(b: &Bench) -> Result<Option<Quota>> {
    quota(&b.session, AccountRef { account_id: b.id }).await
}
fn full(used: u64) -> Option<Quota> {
    Some(Quota { used, limit: 100 })
}

#[test]
fn a_quota_is_good_for_five_minutes() {
    run(async {
        let (b, server) = rich().await;
        server.answers().quota = Ok(full(1));
        assert_eq!(ask(&b).await.unwrap(), full(1));
        server.answers().quota = Ok(full(2));
        b.session.pass_time(290);
        assert_eq!(ask(&b).await.unwrap(), full(1));
        assert_eq!(server.asked(), 1);
        b.session.pass_time(10);
        assert_eq!(ask(&b).await.unwrap(), full(2));
        assert_eq!(server.asked(), 2);
        // Somebody has set the clock back by a year. That must not make the answer last for a year.
        server.answers().quota = Ok(None);
        b.session.pass_time(-365 * 86400);
        assert_eq!(ask(&b).await.unwrap(), None);
        assert_eq!(ask(&b).await.unwrap(), None);
        assert_eq!(server.asked(), 3, "that there is none is an answer, too");
        let e = quota(
            &b.session,
            AccountRef {
                account_id: AccountId(4711),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound);
    });
}

#[test]
fn whoever_asks_at_the_same_time_shares_the_answer() {
    run(async {
        let (b, server) = rich().await;
        let go = Arc::new(Notify::new());
        server.answers().hold = Some(go.clone());
        // The first one loses interest, which is no reason for the others to go without.
        assert!(
            tokio::time::timeout(Duration::from_millis(30), ask(&b))
                .await
                .is_err()
        );
        let others: Vec<_> = (0..5)
            .map(|_| {
                let (s, me) = (b.session.clone(), AccountRef { account_id: b.id });
                tokio::spawn(async move { quota(&s, me).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(30)).await;
        server.answers().quota = Ok(full(3));
        go.notify_one();
        for o in others {
            assert_eq!(o.await.unwrap().unwrap(), full(3));
        }
        assert_eq!(server.asked(), 1);
    });
}

#[test]
fn without_a_connection_the_last_known_quota_has_to_do() {
    run(async {
        let (b, server) = rich().await;
        let offline = async |yes: bool| {
            b.server.offline(yes);
            b.until("the connection changes", async || {
                b.account().is_online() != yes
            })
            .await;
        };
        offline(true).await;
        assert_eq!(
            ask(&b).await.unwrap_err().kind,
            ErrorKind::Network,
            "nobody knows it yet"
        );
        offline(false).await;
        server.answers().quota = Ok(full(4));
        assert_eq!(ask(&b).await.unwrap(), full(4));
        let asked = server.asked();
        offline(true).await;
        b.session.pass_time(86400);
        assert_eq!(ask(&b).await.unwrap(), full(4));
        assert_eq!(server.asked(), asked, "there is nobody to ask");
    });
}

#[test]
fn errors_of_the_server_are_told_apart() {
    run(async {
        let (b, server) = rich().await;
        let later = || b.session.pass_time(301);
        server.answers().quota = Err(Error::permission("not for you"));
        assert_eq!(ask(&b).await.unwrap_err().kind, ErrorKind::Permission);
        // It was a mistake that it can say something about it.
        server.answers().quota = Err(Error::unsupported("no such command"));
        assert_eq!(ask(&b).await.unwrap(), None);
        later();
        server.answers().quota = Ok(full(5));
        assert_eq!(ask(&b).await.unwrap(), full(5));
        later();
        server.answers().quota = Err(Error::timeout("too slow"));
        assert_eq!(
            ask(&b).await.unwrap(),
            full(5),
            "an old number is better than none"
        );
        let asked = server.asked();
        server.answers().caps.quota = false;
        b.server.offline(true);
        b.until("it is offline", async || !b.account().is_online())
            .await;
        b.server.offline(false);
        b.until("it knows better", async || {
            b.account().is_online() && !b.account().caps().quota
        })
        .await;
        assert_eq!(ask(&b).await.unwrap(), None);
        assert_eq!(server.asked(), asked);
    });
}

#[test]
fn nobody_waits_forever_when_the_program_ends() {
    run(async {
        let (b, server) = rich().await;
        server.answers().hold = Some(Arc::new(Notify::new()));
        let (s, me) = (b.session.clone(), AccountRef { account_id: b.id });
        let asking = tokio::spawn(async move { quota(&s, me).await });
        b.until("the server is asked", async || server.asked() == 1)
            .await;
        b.session.end().await.unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(10), asking)
            .await
            .expect("there is an answer");
        assert_eq!(answer.unwrap().unwrap_err().kind, ErrorKind::Locked);
    });
}

// ── The automatic reply ──

fn away(s: &Session) -> Vacation {
    Vacation {
        enabled: true,
        from: Some(s.now()),
        until: Some(s.now() + 7 * 86400),
        subject: "On holiday".into(),
        message: "Back on Monday.\nAnn".into(),
        contacts_only: true,
    }
}
async fn reply(b: &Bench, vacation: Vacation) -> Result<()> {
    set_vacation(
        &b.session,
        SetVacationReq {
            account_id: b.id,
            vacation,
        },
    )
    .await
}
async fn replies(b: &Bench) -> Result<Vacation> {
    vacation(&b.session, AccountRef { account_id: b.id }).await
}

#[test]
fn an_automatic_reply_is_kept_by_the_server() {
    run(async {
        let (b, server) = rich().await;
        assert_eq!(replies(&b).await.unwrap(), Vacation::default());
        let v = away(&b.session);
        reply(&b, v.clone()).await.unwrap();
        assert_eq!(replies(&b).await.unwrap(), v);
        assert_eq!(server.answers().vacation.clone().unwrap(), v);
        // Neither limit is needed.
        reply(
            &b,
            Vacation {
                from: None,
                until: None,
                ..v.clone()
            },
        )
        .await
        .unwrap();
        // Switched off, it may be unfinished or over.
        let off = Vacation {
            enabled: false,
            until: v.from,
            message: String::new(),
            ..v
        };
        reply(&b, off.clone()).await.unwrap();
        assert_eq!(replies(&b).await.unwrap(), off);
    });
}

#[test]
fn an_automatic_reply_has_to_make_sense() {
    run(async {
        let (b, server) = rich().await;
        let (v, now) = (away(&b.session), b.session.now());
        let time = |from: Option<Timestamp>, until| Vacation {
            from,
            until,
            ..v.clone()
        };
        let wrong = [
            (
                "begin before it ends",
                time(Some(now + 100), Some(now + 100)),
            ),
            (
                "begin before it ends",
                time(Some(now + 200), Some(now + 100)),
            ),
            ("over already", time(None, Some(now - 1))),
            ("over already", time(Some(now - 200), Some(now - 100))),
            (
                "what the automatic reply should say",
                Vacation {
                    message: " \r\n\t\u{0}".into(),
                    ..v.clone()
                },
            ),
            (
                "text is too long",
                Vacation {
                    message: "x".repeat((64 << 10) + 1),
                    ..v.clone()
                },
            ),
            (
                "subject is too long",
                Vacation {
                    subject: "x".repeat(901),
                    ..v.clone()
                },
            ),
            (
                "subject is too long",
                Vacation {
                    subject: "x".repeat(901),
                    enabled: false,
                    ..v.clone()
                },
            ),
        ];
        for (says, v) in wrong {
            let e = reply(&b, v).await.unwrap_err();
            assert!(
                e.kind == ErrorKind::Invalid
                    && e.message.contains(says)
                    && is_punctuated(&e.message),
                "{says:?}: {e:?}"
            );
        }
        assert_eq!(server.asked(), 0);
        reply(
            &b,
            Vacation {
                message: "x".repeat(64 << 10),
                subject: "x".repeat(900),
                ..v
            },
        )
        .await
        .unwrap();
    });
}

#[test]
fn nothing_but_text_is_in_an_automatic_reply() {
    run(async {
        let (b, server) = rich().await;
        let dirty = |v: Vacation| Vacation {
            subject: " On\r\nBcc: all@example.org\u{0}\tholiday ".into(),
            message: "Back\u{0}\u{1b}[2J on\rMonday.\r\n\tAnn <b>".into(),
            ..v
        };
        let clean = |v: Vacation| Vacation {
            subject: "On Bcc: all@example.org holiday".into(),
            message: "Back[2J on\nMonday.\n\tAnn <b>".into(),
            ..v
        };
        let v = away(&b.session);
        reply(&b, dirty(v.clone())).await.unwrap();
        assert_eq!(server.answers().vacation.clone().unwrap(), clean(v.clone()));
        // Another program can have written what the server has.
        server.answers().vacation = Ok(dirty(v.clone()));
        assert_eq!(replies(&b).await.unwrap(), clean(v.clone()));
        server.answers().vacation = Ok(Vacation {
            message: "\u{e4}".repeat(1 << 20),
            ..v
        });
        assert_eq!(replies(&b).await.unwrap().message.len(), 64 << 10);
    });
}

#[test]
fn who_cannot_reply_says_so() {
    run(async {
        // An ordinary server for mail.
        let b = Bench::new(server()).await;
        for e in [
            replies(&b).await.unwrap_err(),
            reply(&b, away(&b.session)).await.unwrap_err(),
        ] {
            assert!(
                e.kind == ErrorKind::Unsupported && e.message.contains("does not offer"),
                "{e:?}"
            );
        }
        let (b, server) = rich().await;
        server.answers().set_vacation = Err(Error::permission("your plan does not include this"));
        assert_eq!(
            reply(&b, away(&b.session)).await.unwrap_err().message,
            "your plan does not include this"
        );
        assert_eq!(replies(&b).await.unwrap(), Vacation::default());
        b.server.offline(true);
        assert_eq!(replies(&b).await.unwrap_err().kind, ErrorKind::Network);
        b.until("the account knows it as well", async || {
            !b.account().is_online()
        })
        .await;
    });
}

// ── Identities ──

fn identity(b: &Bench) -> Identity {
    Identity {
        id: IdentityId(0),
        account_id: b.id,
        name: "Ann Example".into(),
        email: "ann@example.com".into(),
        reply_to: None,
        signature_html: String::new(),
        is_default: false,
        pgp_key: None,
        smime_cert: None,
        sign_by_default: false,
        encrypt_when_possible: false,
    }
}
async fn identities(b: &Bench) -> Vec<Identity> {
    b.session.store.account(b.id).await.unwrap().identities
}
/// The message of an error that the user has caused.
async fn refused(b: &Bench, i: Identity) -> String {
    let e = save_identity(&b.session, i).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e:?}");
    assert!(is_punctuated(&e.message), "{e:?}");
    e.message
}

#[test]
fn identities_can_be_added_changed_and_removed_but_one_stays() {
    run(async {
        let mut b = Bench::new(server()).await;
        let s = b.session.clone();
        let first = identities(&b).await.remove(0);
        assert!(first.is_default);
        let new = Identity {
            is_default: true,
            reply_to: Some(" team@example.com ".into()),
            ..identity(&b)
        };
        let saved = save_identity(&s, new.clone()).await.unwrap();
        assert_eq!(
            saved,
            Identity {
                id: saved.id,
                reply_to: Some("team@example.com".into()),
                ..new
            }
        );
        assert_eq!(count(&mut b, accounts_changed).await, 1);
        let defaults = async |b: &Bench| {
            let all = identities(b).await;
            all.into_iter()
                .filter(|i| i.is_default)
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(defaults(&b).await, [saved.id]);
        let changed = Identity {
            name: String::new(),
            reply_to: Some("  ".into()),
            ..saved.clone()
        };
        let changed = save_identity(&s, changed).await.unwrap();
        assert_eq!((changed.id, changed.reply_to), (saved.id, None));
        // The default one goes, so the other one has to be it.
        count(&mut b, accounts_changed).await;
        delete_identity(
            &s,
            IdentityRef {
                identity_id: saved.id,
            },
        )
        .await
        .unwrap();
        assert_eq!(count(&mut b, accounts_changed).await, 1);
        assert_eq!(defaults(&b).await, [first.id]);
        let e = delete_identity(
            &s,
            IdentityRef {
                identity_id: first.id,
            },
        )
        .await
        .unwrap_err();
        assert!(
            e.kind == ErrorKind::Invalid && e.message.contains("at least one"),
            "{e:?}"
        );
        assert_eq!(count(&mut b, accounts_changed).await, 0);
        // Undoing the removal, as the interface does it.
        assert_eq!(save_identity(&s, saved.clone()).await.unwrap(), saved);
        assert_eq!(defaults(&b).await, [saved.id]);
        let of_nobody = Identity {
            account_id: AccountId(4711),
            ..identity(&b)
        };
        assert_eq!(
            save_identity(&s, of_nobody).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
    });
}

#[test]
fn addresses_and_names_have_to_be_usable() {
    run(async {
        let b = Bench::new(server()).await;
        for good in [
            "ann@example.com",
            "Ann.O'Hara+news_x@Mail.Example.co.uk",
            "ann@example",
            "ann@[192.0.2.1]",
            "\"ann example\"@example.com",
            "jos\u{e9}@example.com",
            "ann@b\u{fc}cher.example",
        ] {
            let saved = save_identity(
                &b.session,
                Identity {
                    email: good.into(),
                    ..identity(&b)
                },
            )
            .await;
            assert_eq!(saved.unwrap().email, good);
        }
        let last = save_identity(
            &b.session,
            Identity {
                email: " ann@example.org. ".into(),
                ..identity(&b)
            },
        )
        .await;
        assert_eq!(last.unwrap().email, "ann@example.org");
        let long = format!("{}@example.com", "x".repeat(250));
        for bad in [
            "",
            " ",
            "ann",
            "@example.com",
            "ann@",
            "ann@.",
            "ann@example..com",
            "ann @example.com",
            "ann@exam ple.com",
            "Ann <ann@example.com>",
            "ann@example.com, bob@example.com",
            "ann@example.com\r\nBcc: all@example.org",
            "ann\u{0}@example.com",
            "ann@exam\u{0}ple.com",
            "ann@bob@example.com",
            &long,
        ] {
            let says = refused(
                &b,
                Identity {
                    email: bad.into(),
                    ..identity(&b)
                },
            )
            .await;
            assert!(says.contains("not an email address"), "{bad:?}: {says}");
            if !bad.trim().is_empty() {
                refused(
                    &b,
                    Identity {
                        reply_to: Some(bad.into()),
                        ..identity(&b)
                    },
                )
                .await;
            }
        }
        for bad in [
            "Ann\r\nBcc: all@example.org",
            "Ann\u{0}",
            "Ann\u{7f}",
            "An\u{2028}n",
            &"x".repeat(301),
        ] {
            assert!(
                refused(
                    &b,
                    Identity {
                        name: bad.into(),
                        ..identity(&b)
                    }
                )
                .await
                .contains("name")
            );
        }
        let name = "Dr. \u{5c71}\u{7530} \u{592a}\u{90ce}, \u{1f600} \"x\" <y>";
        let saved = save_identity(
            &b.session,
            Identity {
                name: format!(" {name} "),
                ..identity(&b)
            },
        )
        .await;
        assert_eq!(saved.unwrap().name, name);
    });
}

/// A picture that takes this many bytes as a part of HTML, more or less.
fn picture(bytes: usize) -> String {
    // The first bytes of every PNG file, and nothing but zeros after them.
    format!(
        "<img src=\"data:image/png;base64,iVBORw0KGgo{}\">",
        "A".repeat(bytes / 4 * 4 + 1)
    )
}

#[test]
fn signatures_are_cleaned_and_have_limits() {
    run(async {
        let b = Bench::new(server()).await;
        let save = async |html: String| {
            save_identity(
                &b.session,
                Identity {
                    signature_html: html,
                    ..identity(&b)
                },
            )
            .await
            .map(|i| i.signature_html)
        };
        let evil = "<p onclick=\"x()\">Ann<script>x()</script> <a href=\"javascript:x()\">here</a>\
                    <a href=\"https://example.com/\">there</a></p>";
        let html = save(evil.into()).await.unwrap();
        assert!(
            html.contains("Ann") && html.contains("https://example.com/"),
            "{html}"
        );
        assert!(!html.contains("x()"), "{html}");
        assert_eq!(
            save(html.clone()).await.unwrap(),
            html,
            "it does not wear off"
        );
        assert_eq!(save(" \n ".into()).await.unwrap(), "");
        // Text and pictures have limits of their own.
        let text = |n: usize| format!("<p>{}</p>", "x".repeat(n));
        let html = save(text(90 << 10) + &picture(1 << 20) + &picture(900 << 10))
            .await
            .unwrap();
        assert!(html.len() > 1900 << 10, "{}", html.len());
        let refused = async |html: String| {
            let e = save(html).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid);
            e.message
        };
        assert!(
            refused(text(101 << 10))
                .await
                .contains("signature is too long")
        );
        assert!(
            refused(picture(1 << 20) + &picture((1 << 20) + 1000))
                .await
                .contains("pictures")
        );
        assert!(refused("<b>".repeat(2 << 20)).await.contains("too large"));
        assert!(
            refused("<b>x</b>".repeat(100 << 10))
                .await
                .contains("too long"),
            "nothing but markup"
        );
    });
}

#[test]
fn an_identity_signs_only_with_keys_that_are_there() {
    run(async {
        let b = Bench::new(server()).await;
        let key = async |scheme, fingerprint: &str, private: bool| {
            let key = Key {
                scheme,
                fingerprint: fingerprint.into(),
                user_ids: vec!["Ann <ann@example.com>".into()],
                emails: vec!["ann@example.com".into()],
                private,
                created: 0,
                expires: None,
                revoked: false,
                algorithm: "Ed25519".into(),
                trust: KeyTrust::Verified,
                source: KeySource::Imported,
                issuer: None,
                issuer_trusted: None,
                in_use: true,
            };
            let secret = private.then(|| zeroize::Zeroizing::new(vec![1, 2, 3]));
            let stored = StoredKey {
                key,
                public: vec![4, 5, 6],
                key_ids: Vec::new(),
                names: vec![KeyName {
                    email: "ann@example.com".into(),
                    origin: Origin::User,
                    first_seen: 0,
                    verified: true,
                    turn: 0,
                }],
            };
            b.session.store.save_key(stored, secret).await.unwrap();
        };
        key(CryptoScheme::OpenPgp, "AAAA", true).await;
        key(CryptoScheme::OpenPgp, "BBBB", false).await;
        key(CryptoScheme::Smime, "CCCC", true).await;
        let with = |pgp: Option<&str>, smime: Option<&str>| Identity {
            pgp_key: pgp.map(Into::into),
            smime_cert: smime.map(Into::into),
            ..identity(&b)
        };
        let saved = save_identity(&b.session, with(Some("AAAA"), Some("CCCC")))
            .await
            .unwrap();
        assert_eq!(
            (saved.pgp_key.as_deref(), saved.smime_cert.as_deref()),
            (Some("AAAA"), Some("CCCC"))
        );
        // Somebody else's, of the other kind, or unknown.
        for (pgp, smime) in [
            (Some("BBBB"), None),
            (Some("CCCC"), None),
            (None, Some("AAAA")),
            (Some("DDDD"), None),
            (None, Some("DDDD")),
            (Some(""), None),
        ] {
            assert!(
                refused(&b, with(pgp, smime)).await.contains("key"),
                "{pgp:?} {smime:?}"
            );
        }
    });
}

#[test]
fn what_the_store_refuses_is_not_announced() {
    run(async {
        let mut b = Bench::new(server()).await;
        let s = b.session.clone();
        let (all, i) = (order(&s).await, identity(&b));
        s.store.close().await.unwrap();
        count(&mut b, |_| true).await;
        assert_eq!(
            save_identity(&s, i.clone()).await.unwrap_err().kind,
            ErrorKind::Storage
        );
        let one = IdentityRef {
            identity_id: IdentityId(1),
        };
        assert_eq!(
            delete_identity(&s, one).await.unwrap_err().kind,
            ErrorKind::Storage
        );
        let e = reorder(&s, ReorderAccountsReq { account_ids: all })
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Storage);
        assert_eq!(count(&mut b, accounts_changed).await, 0);
    });
}
