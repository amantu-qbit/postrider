use crate::desk::*;
use pr_testbed::lag::Lag;
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::time::{Duration, Instant};

/// Everything a user has on the server, for a comparison.
fn everything(tb: &Testbed, user: &User) -> Vec<String> {
    let mut imap = tb.imap(user);
    let mut all = Vec::new();
    for folder in imap.folders() {
        let messages = imap.messages(&folder.name);
        all.push(format!("{}: {messages:?}", folder.name));
    }
    all.sort();
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_connection_is_checked_and_a_new_server_brings_its_own_mail() {
    let Some(tb) = testbed() else { return };
    let user = |tag| tb.user_on(Server::Stalwart, tag);
    let (old, new) = (user("engine-old"), user("engine-new"));
    tb.deliver(&old, &mail("Old home"));
    tb.deliver_all(&new, [&*mail("New home"), &mail("Second")]);
    let mut d = Desk::new(&tb).await;
    let account = d.add(&old, jmap(&tb, &old)).await.unwrap();
    assert!(account.caps.push);
    let id = account.id;
    d.until_inbox(id, 1).await;

    let wrong = d
        .update(UpdateAccountReq {
            password: Some("wrong".into()),
            ..change(id)
        })
        .await
        .unwrap_err();
    assert_eq!(
        (wrong.kind, wrong.server),
        (ErrorKind::Auth, Some(ServerPart::Incoming))
    );
    // The same password again: it is tried, and nothing is downloaded a second time.
    d.update(UpdateAccountReq {
        password: Some(old.password.as_str().into()),
        ..change(id)
    })
    .await
    .unwrap();
    d.until_idle(id).await;
    assert_eq!(d.inbox(id).await, 1);

    let config = pop3(&tb, &new);
    let e = d
        .update(UpdateAccountReq {
            config: Some(config.clone()),
            ..change(id)
        })
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Incoming))
    );
    let moved = UpdateAccountReq {
        config: Some(config),
        password: Some(new.password.as_str().into()),
        ..change(id)
    };
    let after = d.update(moved).await.unwrap();
    assert!(!after.caps.push, "the new server can do other things");
    d.until_inbox(id, 2).await;
    d.until_idle(id).await;
    // To another protocol, where the messages from the drop box are recognised.
    let moved = UpdateAccountReq {
        config: Some(jmap(&tb, &new)),
        password: Some(new.password.as_str().into()),
        ..change(id)
    };
    assert!(d.update(moved).await.unwrap().caps.push);
    d.until_idle(id).await;
    assert_eq!(d.inbox(id).await, 2);
    d.restart().await;
    d.until_idle(id).await;
    assert_eq!(d.inbox(id).await, 2);
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_can_be_switched_off_and_on() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-off");
    tb.deliver(&user, &mail("First"));
    let mut d = Desk::new(&tb).await;
    let id = d.add(&user, jmap(&tb, &user)).await.unwrap().id;
    d.until_inbox(id, 1).await;
    d.update(UpdateAccountReq {
        enabled: Some(false),
        ..change(id)
    })
    .await
    .unwrap();
    tokio::task::block_in_place(|| tb.deliver(&user, &mail("Second")));
    d.restart().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(d.inbox(id).await, 1);
    d.update(UpdateAccountReq {
        enabled: Some(true),
        ..change(id)
    })
    .await
    .unwrap();
    d.until_inbox(id, 2).await;
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_down_does_not_disturb_the_other_accounts() {
    let Some(tb) = testbed() else { return };
    let (good, bad) = (
        tb.user_on(Server::Stalwart, "engine-up"),
        tb.user("engine-down"),
    );
    let line = Lag::to((tb.host(), tb.full().pop3s));
    let mut config = pop3(&tb, &bad);
    config.incoming = Incoming::Pop3 {
        server: server(tb.host(), line.port(), &bad.name),
        keep_days: None,
    };
    let mut d = Desk::new(&tb).await;
    let bad_id = d.add(&bad, config).await.unwrap().id;
    let good_id = d.add(&good, jmap(&tb, &good)).await.unwrap().id;
    d.until_idle(bad_id).await;

    // It answers nothing at all, which is worse than refusing connections.
    line.stall();
    let start = Instant::now();
    d.restart().await;
    d.until_idle(good_id).await;
    tokio::task::block_in_place(|| tb.deliver(&good, &mail("News")));
    d.until_inbox(good_id, 1).await;
    println!("the good account was there after {:?}", start.elapsed());
    line.set_online(false);
    line.resume();
    d.engine.wake();
    assert!(d.trouble(bad_id).await.kind.is_transient());
    line.set_online(true);
    tokio::task::block_in_place(|| tb.deliver(&bad, &mail("Late news")));
    d.engine.wake();
    d.until_inbox(bad_id, 1).await;
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_an_account_changes_nothing_on_the_server_and_leaves_nothing_here() {
    let Some(tb) = testbed() else { return };
    let (gone, stays) = (
        tb.user_on(Server::Stalwart, "engine-gone"),
        tb.user("engine-stays"),
    );
    let letters: Vec<_> = (0..20).map(|n| mail(&format!("Number {n}"))).collect();
    tb.deliver_all(&gone, letters.iter().map(Vec::as_slice));
    let before = everything(&tb, &gone);
    let mut d = Desk::new(&tb).await;
    let (one, two) = (
        d.add(&gone, jmap(&tb, &gone)).await.unwrap().id,
        d.add(&stays, pop3(&tb, &stays)).await.unwrap().id,
    );
    d.until_inbox(one, 20).await;
    d.until_idle(two).await;
    d.remove(one).await;
    for _ in 0..2 {
        let state = d.state().await;
        assert_eq!(
            state.accounts.iter().map(|a| a.id).collect::<Vec<_>>(),
            [two]
        );
        assert!(state.mailboxes.iter().all(|m| m.account_id == two));
        assert!(state.sync.iter().all(|s| s.account_id == two));
        d.restart().await;
    }
    assert_eq!(everything(&tb, &gone), before);
    // It can come back.
    let again = d.add(&gone, jmap(&tb, &gone)).await.unwrap().id;
    d.until_inbox(again, 20).await;
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn all_kinds_of_accounts_together_survive_a_restart() {
    let Some(tb) = testbed() else { return };
    let mut d = Desk::new(&tb).await;
    let (a, b, c) = (
        tb.user("engine-many"),
        tb.user_on(Server::Stalwart, "engine-many"),
        tb.user_on(Server::Minimal, "engine-many"),
    );
    let mut ids = Vec::new();
    for (user, config) in [
        (&a, pop3(&tb, &a)),
        (&b, jmap(&tb, &b)),
        (&c, pop3(&tb, &c)),
    ] {
        tb.deliver(user, &mail("Hello"));
        ids.push(d.add(user, config).await.unwrap().id);
    }
    let mut colors: Vec<_> = d.accounts().await.into_iter().map(|a| a.color).collect();
    colors.dedup();
    assert_eq!(colors.len(), 3);
    for _ in 0..3 {
        d.restart().await;
        for id in &ids {
            d.until_idle(*id).await;
            assert_eq!(d.inbox(*id).await, 1);
        }
    }
    d.engine.stop().await;
}
