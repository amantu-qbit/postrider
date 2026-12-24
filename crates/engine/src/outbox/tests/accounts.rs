//! Accounts that are switched off or removed while there is mail for them.

use super::*;
use pr_types::api::AccountRef;
use tokio::sync::Notify;

/// `accounts.update` with `enabled`.
pub(super) async fn switch(b: &Bench, on: bool) {
    let new = pr_store::AccountSettings {
        enabled: Some(on),
        ..Default::default()
    };
    b.session.store.update_account(b.id, new).await.unwrap();
    let row = b.session.store.account(b.id).await.unwrap();
    b.session.start_account(row).await.unwrap();
    b.session.send(AppEvent::AccountsChanged);
}

#[test]
fn mail_of_an_account_that_is_switched_off_waits_and_the_user_knows() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        let soon = sent(&b, &[ANN], "Lunch").await;
        let mut planned = request(draft(&b, &[ANN], "Dinner").await);
        planned.send_at = Some(b.session.now() + 5 * HOUR);
        let planned = send(&b.session, planned).await.unwrap().outbox_id;
        switch(&b, false).await;
        assert!(ears.all().await.is_empty(), "nothing is missing yet");
        pass(&b, 20);
        let first = ears.next().await;
        assert!(
            first.1.contains("Lunch") && first.1.contains("switched off"),
            "{first:?}"
        );
        let i = item(&b, soon).await.unwrap();
        assert_eq!(i.state, OutboxState::Waiting);
        assert!(i.error.unwrap().message.contains("switched off"));
        assert_eq!(state(&b, planned).await, Some(OutboxState::Scheduled));

        // The time of the other one comes, long after everything else.
        pass(&b, 6 * HOUR);
        until(&b, planned, OutboxState::Waiting).await;
        b.restart().await;
        // The clock of the bench begins anew.
        pass(&b, 7 * HOUR);
        assert_eq!(state(&b, planned).await, Some(OutboxState::Waiting));
        assert_eq!(b.server.count(Call::Submit), 0);
        // Nobody can send it now, but it can be taken back.
        let e = send_now(&b.session, by(planned)).await.unwrap_err();
        assert!(e.message.contains("switched off"), "{e}");
        cancel(&b.session, by(planned)).await.unwrap();
        // The other goes out when the account is on again.
        switch(&b, true).await;
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
    });
}

#[test]
fn mail_that_waits_when_its_account_is_switched_off_is_not_forgotten() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        b.server.offline(true);
        let id = sent(&b, &[ANN], "Lunch").await;
        until(&b, id, OutboxState::Waiting).await;
        let mut ears = Ears::of(&mut b);
        switch(&b, false).await;
        let told = ears.next().await.1;
        assert!(
            told.contains("Lunch") && told.contains("switched off"),
            "{told}"
        );
        // What the interface hears last is what is so.
        let (mut last, mut patience) = (String::new(), Duration::from_secs(60));
        while let Ok(Some(e)) = tokio::time::timeout(patience, b.events.next()).await {
            if let AppEvent::Outbox { item } = e {
                last = item.error.map(|e| e.message).unwrap_or_default();
            }
            if last.contains("switched off") {
                patience = Duration::from_millis(200);
            }
        }
        assert!(last.contains("switched off"), "{last}");
        b.server.offline(false);
        assert_eq!(state(&b, id).await, Some(OutboxState::Waiting));
        switch(&b, true).await;
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
        assert!(ears.all().await.is_empty());
    });
}

#[test]
fn a_removed_account_takes_its_mail_along_and_nothing_else() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears(b.session.bus.subscribe());
        let server = FakeServer::new(Style::Labels);
        let other = joined(&b, "other@example.com", &server).await;
        // One is on its way, and another waits behind it.
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
        let first = sent(&b, &[ANN], "first").await;
        until(&b, first, OutboxState::Sending).await;
        sent(&b, &[ANN], "second").await;
        let its = AccountRef { account_id: b.id };
        crate::setup::remove(&b.session, its).await.unwrap();
        assert!(list(&b.session).await.unwrap().is_empty());
        gate.notify_one();

        let letter = draft_from(&b.session, other, &[BOB], "third").await;
        send(&b.session, request(letter)).await.unwrap();
        let done = || async { b.session.store.unfiled().await.unwrap().is_empty() };
        // The server had the first one already.
        b.until("the others are sent", || async {
            subjects(&b.server) == ["first"] && subjects(&server) == ["third"] && done().await
        })
        .await;
        assert!(ears.all().await.is_empty());
        assert!(list(&b.session).await.unwrap().is_empty());
    });
}
