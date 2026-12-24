//! Automatic replies through the server for filters.

use super::fake::FakeFilters;
use super::keeping::{begun, calm, idle};
use super::model::EVERYTHING;
use crate::accounts::{delete_identity, save_identity, set_vacation, vacation};
use crate::rules::tests::run;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use pr_types::api::{AccountRef, AppEvent, Identity, IdentityRef, SetVacationReq};
use pr_types::{ErrorKind, IdentityId, Result, Vacation};
use std::time::Duration;

fn holiday(b: &Bench) -> Vacation {
    Vacation {
        enabled: true,
        from: Some(b.session.now()),
        until: Some(b.session.now() + 7 * 86400),
        subject: "Away".into(),
        message: "Back on Monday.".into(),
        contacts_only: false,
    }
}

async fn get(b: &Bench) -> Result<Vacation> {
    vacation(&b.session, AccountRef { account_id: b.id }).await
}

async fn set(b: &Bench, vacation: Vacation) -> Result<()> {
    let req = SetVacationReq {
        account_id: b.id,
        vacation,
    };
    set_vacation(&b.session, req).await
}

async fn identity(b: &Bench, email: &str) -> Identity {
    let mine = b.session.store.account(b.id).await.unwrap().identities[0].clone();
    let new = Identity {
        id: IdentityId(0),
        email: email.into(),
        is_default: false,
        ..mine
    };
    save_identity(&b.session, new).await.unwrap()
}

#[test]
fn a_reply_is_sent_for_all_addresses_of_the_user() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        identity(&b, "Me@Example.com").await;
        let info = identity(&b, "info@example.com").await;
        assert_eq!(get(&b).await.unwrap(), Vacation::default());
        let v = holiday(&b);
        set(&b, v.clone()).await.unwrap();
        assert_eq!(get(&b).await.unwrap(), v);
        let addresses = |there: &FakeFilters| there.world().addresses.clone();
        assert_eq!(addresses(&there), ["me@example.com", "info@example.com"]);

        // They change while the reply is on.
        identity(&b, "sales@example.com").await;
        b.until("there is one more", async || addresses(&there).len() == 3)
            .await;
        let gone = IdentityRef {
            identity_id: info.id,
        };
        delete_identity(&b.session, gone).await.unwrap();
        b.until("there is one less", async || addresses(&there).len() == 2)
            .await;
        assert_eq!(addresses(&there), ["me@example.com", "sales@example.com"]);
        assert_eq!(get(&b).await.unwrap(), v);
    });
}

#[test]
fn a_reply_hears_of_new_addresses_when_the_server_is_back() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        set(&b, holiday(&b)).await.unwrap();
        let addresses = |there: &FakeFilters| there.world().addresses.clone();
        assert_eq!(addresses(&there), ["me@example.com"]);

        there.world().offline = Some(ErrorKind::Network);
        identity(&b, "info@example.com").await;
        b.until("somebody has tried", async || {
            let note = b.session.filters.note(b.id);
            note.is_some_and(|n| n.failure.is_some())
        })
        .await;
        there.world().offline = None;
        b.session.pass_time(61);
        b.until("there is one more", async || addresses(&there).len() == 2)
            .await;

        // The program ends before the server is back.
        there.world().offline = Some(ErrorKind::Network);
        identity(&b, "sales@example.com").await;
        b.restart().await;
        there.world().offline = None;
        b.session.pass_time(61);
        b.until("there is another one", async || {
            addresses(&there).len() == 3
        })
        .await;

        // Where there is no reply, nobody makes one.
        let off = Vacation {
            enabled: false,
            ..holiday(&b)
        };
        set(&b, off).await.unwrap();
        identity(&b, "more@example.com").await;
        calm(&b).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!get(&b).await.unwrap().enabled);
        assert_eq!(addresses(&there).len(), 3);
    });
}

#[test]
fn the_page_learns_that_there_are_replies() {
    run(async {
        for (extensions, has_replies) in [(EVERYTHING, true), ("fileinto", false)] {
            let (mut b, _) = idle(Style::Folders, extensions).await;
            let caps = async |b: &Bench| {
                let account = b.session.store.account(b.id).await.unwrap();
                account.caps.vacation
            };
            assert!(!caps(&b).await);
            b.session.begin().await.unwrap();
            if has_replies {
                b.until("it is known", async || caps(&b).await).await;
                let is_change = |e: &AppEvent| matches!(e, AppEvent::AccountsChanged).then_some(());
                b.event("the account can do more", is_change).await;
            }
            b.settled().await;
            calm(&b).await;
            assert_eq!(caps(&b).await, has_replies);
            // Whoever connects to the server for mail again does not forget it.
            b.restart().await;
            b.settled().await;
            assert_eq!(caps(&b).await, has_replies);
        }
    });
}

#[test]
fn whoever_cannot_reply_says_so() {
    run(async {
        // There is no server for filters.
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let v = holiday(&b);
        for e in [
            get(&b).await.unwrap_err(),
            set(&b, v.clone()).await.unwrap_err(),
        ] {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(
                e.message.contains("website of your provider"),
                "{}",
                e.message
            );
        }
        // Or it can do other things.
        let (b, _) = begun(Style::Folders, "fileinto").await;
        for e in [get(&b).await.unwrap_err(), set(&b, v).await.unwrap_err()] {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(!e.message.is_empty());
        }
        // Nothing of that is the trouble of the account.
        assert_eq!(b.account().status().error, None);
    });
}

#[test]
fn a_server_that_is_away_is_an_error_and_nothing_else() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        there.world().offline = Some(ErrorKind::Network);
        assert_eq!(
            set(&b, holiday(&b)).await.unwrap_err().kind,
            ErrorKind::Network
        );
        assert_eq!(get(&b).await.unwrap_err().kind, ErrorKind::Network);
        there.world().offline = None;
        assert!(!get(&b).await.unwrap().enabled);
        assert!(b.account().is_online());
        assert_eq!(b.account().status().error, None);
    });
}
