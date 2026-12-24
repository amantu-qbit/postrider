use super::*;

#[tokio::test]
async fn nothing_of_a_removed_account_stays_and_the_others_go_on() {
    let mut d = Desk::new().await;
    let anna = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap();
    let ben = add(&d.session, request("ben@example.org", "right"))
        .await
        .unwrap();
    d.until_inbox(&["Hello", "Hello"]).await;
    let settings = Settings {
        default_account: Some(anna.id),
        undo_send_secs: 20,
        ..Settings::default()
    };
    d.session
        .store
        .set_settings(settings.clone())
        .await
        .unwrap();
    d.session.set_settings(settings.clone());
    d.said().await;

    remove(
        &d.session,
        AccountRef {
            account_id: anna.id,
        },
    )
    .await
    .unwrap();
    d.until_inbox(&["Hello"]).await;
    let left = d.accounts().await;
    assert_eq!(left.iter().map(|a| a.id).collect::<Vec<_>>(), [ben.id]);
    assert!(d.session.account(anna.id).is_err());
    let said = d.said().await;
    for expected in [
        AppEvent::AccountsChanged,
        AppEvent::MailboxesChanged,
        AppEvent::SettingsChanged,
    ] {
        assert!(said.contains(&expected), "{expected:?} in {said:?}");
    }
    let expected = Settings {
        default_account: None,
        ..settings
    };
    assert_eq!(*d.session.settings(), expected);
    assert_eq!(d.session.store.settings().await.unwrap(), expected);
    assert_eq!(
        remove(
            &d.session,
            AccountRef {
                account_id: anna.id
            }
        )
        .await
        .unwrap_err()
        .kind,
        ErrorKind::NotFound
    );

    // Another account of the same name begins at the beginning.
    let again = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap();
    assert_ne!(again.id, anna.id);
    d.until_inbox(&["Hello", "Hello"]).await;
    d.restart().await;
    d.until_idle(ben.id).await;
}

#[tokio::test]
async fn removing_twice_at_once_works_once() {
    let d = Desk::new().await;
    let id = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap()
        .id;
    let (a, b) = tokio::join!(
        remove(&d.session, AccountRef { account_id: id }),
        remove(&d.session, AccountRef { account_id: id })
    );
    let error = match (a, b) {
        (Ok(()), Err(e)) | (Err(e), Ok(())) => e,
        (a, b) => panic!("{a:?} {b:?}"),
    };
    assert_eq!(error.kind, ErrorKind::NotFound);
    d.assert_untouched().await;
}

#[tokio::test]
async fn an_account_does_not_come_back_because_it_was_being_changed() {
    let d = Desk::new().await;
    let id = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap()
        .id;
    d.internet
        .change("imap.example.org", |m| m.delay = Duration::from_millis(30));
    d.internet.forget_seen();
    let changing = update(
        &d.session,
        UpdateAccountReq {
            password: Some("right".into()),
            ..change(id)
        },
    );
    let (changed, removed) = tokio::join!(changing, async {
        d.until("it is being tried", async || {
            !d.internet.seen("smtp.example.org:465").is_empty()
        })
        .await;
        remove(&d.session, AccountRef { account_id: id }).await
    });
    removed.unwrap();
    assert_eq!(changed.unwrap_err().kind, ErrorKind::NotFound);
    d.assert_untouched().await;
}
