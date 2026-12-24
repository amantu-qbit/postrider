//! Filters and automatic replies that work while the program is closed, as the pages for them use them.

use crate::desk::*;
use pr_testbed::{Server, Testbed, User, wait_until};
use pr_types::api::*;
use pr_types::*;
use std::time::Instant;
use tokio::task::block_in_place;

/// The search for settings finds this server at its usual port. Here it has another one.
fn with_filters(tb: &Testbed, user: &User, config: AccountConfig) -> AccountConfig {
    let port = tb.ports(user.server).sieve.unwrap();
    AccountConfig {
        sieve: Some(ServerConfig {
            tls: TlsMode::StartTls,
            ..server(tb.host(), port, &user.name)
        }),
        ..config
    }
}

async fn works(tb: &Testbed, user: &User, config: AccountConfig) {
    let mut d = Desk::new(tb).await;
    let config = with_filters(tb, user, config);
    let account_id = d.add(user, config).await.unwrap().id;
    d.until_idle(account_id).await;
    let folder = CreateMailboxReq {
        account_id,
        name: "Work".into(),
        parent_id: None,
        kind: MailboxKind::Folder,
        color: None,
    };
    let mailbox_id = d.engine.mailboxes_create(folder).await.unwrap().id;
    let filter = Rule {
        id: RuleId(0),
        name: "Reports".into(),
        enabled: true,
        account_id: None,
        query: "subject:report".into(),
        actions: vec![RuleAction::Move { mailbox_id }, RuleAction::Star],
        stop: false,
        position: 0,
        on_server: false,
        server_note: None,
    };
    let start = Instant::now();
    d.engine.rules_save(filter).await.unwrap();
    let filter = async || d.engine.rules_list(Empty {}).await.unwrap().remove(0);
    d.until("the server has the filter", async || {
        filter().await.on_server
    })
    .await;
    println!("on the server after {:?}", start.elapsed());
    assert_eq!(filter().await.server_note, None);

    // The page for the reply is only there if the account says so.
    d.until("the account can reply", async || {
        d.accounts().await[0].caps.vacation
    })
    .await;
    let vacation = Vacation {
        enabled: true,
        subject: "Away".into(),
        message: "Back on Monday.".into(),
        ..Vacation::default()
    };
    let req = SetVacationReq {
        account_id,
        vacation: vacation.clone(),
    };
    d.engine.accounts_set_vacation(req).await.unwrap();

    // Nobody is at the computer.
    d.engine.stop().await;
    block_in_place(|| {
        tb.deliver(user, &mail("Report 1"));
        wait_until(LIMIT, "mail in the folder", || {
            let flags = tb.imap(user).flags("Work");
            let is_starred = flags.values().any(|f| f.contains("\\Flagged"));
            is_starred.then_some(())
        });
    });

    d.restart().await;
    let is_here = async || {
        let all = d.state().await.mailboxes;
        all.iter().any(|m| m.id == mailbox_id && m.total == 1)
    };
    d.until("it is here, too", is_here).await;
    assert_eq!(d.inbox(account_id).await, 0);
    let req = AccountRef { account_id };
    assert_eq!(d.engine.accounts_vacation(req).await.unwrap(), vacation);

    // Another computer may use the account, or the same one again.
    d.remove(account_id).await;
    block_in_place(|| {
        tb.deliver(user, &mail("Report 2"));
        wait_until(LIMIT, "more mail in the folder", || {
            (tb.imap(user).flags("Work").len() == 2).then_some(())
        });
    });
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dovecot_filters_while_the_program_is_closed() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-filters");
    works(&tb, &user, imap(&tb, &user)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stalwart_filters_while_the_program_is_closed() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-filters");
    works(&tb, &user, jmap(&tb, &user)).await;
}
