//! A service that fails for one thing for ever and works for everything else.

use crate::client::*;
use pr_graph::mock::{Damage, Fault, GraphServer};
use pr_types::*;

const ALWAYS: usize = usize::MAX;

/// What the engine does when something fails for a moment: the same again. Returns how often.
async fn insist(client: &Client) -> usize {
    for round in 1..=12 {
        match client.settle().await {
            Ok(()) => return round,
            Err(e) => assert!(e.is_transient(), "{e:?}"),
        }
    }
    panic!("it never gets anywhere");
}

fn broken(folder: &str) -> Fault {
    Fault::status(
        "GET",
        &format!("{folder}/messages/delta"),
        500,
        "ErrorInternalServerError",
    )
    .times(ALWAYS)
}

/// One bad message is not the end of the folder, neither at first nor later.
#[tokio::test]
async fn messages_that_the_service_cannot_read() {
    let (server, client) = inbox_with(130).await;
    let m = &client.mailbox;
    let ids: Vec<String> = m.messages("inbox").into_iter().map(|m| m.id).collect();
    m.damage(&ids[3], Some(Damage::Headers));
    m.damage(&ids[80], Some(Damage::Everything));
    assert!(insist(&client).await > 1, "it is not given up at once");
    let all = client.ids("inbox");
    assert_eq!(all.len(), 129);
    assert!(!all.contains(&ids[80]));
    // As much as there is to see of the other one.
    let row = client.row(&ids[3]);
    assert_eq!(headers(&row.message).subject, "Message 126");
    assert!(row.message.parts.is_empty(), "unknown");
    assert!(!client.row(&ids[4]).message.parts.is_empty());

    // They do not get in the way of new mail, nor of a message that has been there before.
    let (bad, new) = (m.deliver(mail(1000)), m.deliver(mail(1001)));
    m.damage(&bad, Some(Damage::Everything));
    m.damage(&ids[50], Some(Damage::Everything));
    m.set_read(&ids[50], true);
    m.set_read(&ids[51], true);
    insist(&client).await;
    client.poll().await.unwrap();
    let all = client.ids("inbox");
    assert!(all.contains(&new) && !all.contains(&bad) && all.contains(&ids[50]));
    assert!(client.row(&ids[51]).flags.contains(Flags::SEEN));

    // When the service has recovered, the new one appears without being changed.
    m.damage(&bad, None);
    client.advance(3600);
    client.poll().await.unwrap();
    assert!(client.ids("inbox").contains(&bad));
    // And nothing is missing after the next pass.
    ids.iter().for_each(|id| m.damage(id, None));
    m.expire_links();
    insist(&client).await;
    client.assert_same();
    assert_lawful(&server);
}

/// The feed of one folder is out of order, and all others work.
#[tokio::test]
async fn a_feed_that_fails_again_and_again() {
    let (server, client) = inbox_with(120).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let inbox = m.folder("inbox");
    server.fail(broken(&inbox));
    let new = m.deliver(mail(1000));
    let old = client.ids("inbox")[110].clone();
    m.set_flagged(&old, true);
    insist(&client).await;
    assert!(
        client.ids("inbox").contains(&new),
        "new mail is found in another way"
    );
    assert!(client.is_without_feed());

    // What has happened meanwhile comes when the feed is back.
    server.calm();
    client.poll().await.unwrap();
    assert!(
        !client.row(&old).flags.contains(Flags::FLAGGED),
        "too old to be compared all the time"
    );
    client.advance(3600);
    client
        .received
        .store(0, std::sync::atomic::Ordering::Relaxed);
    client.poll().await.unwrap();
    client.poll().await.unwrap();
    client.assert_same();
    assert!(!client.is_without_feed());
    assert!(
        client.received.load(std::sync::atomic::Ordering::Relaxed) < 10,
        "the link has survived"
    );
    assert_lawful(&server);
}

#[tokio::test]
async fn a_feed_that_never_opens() {
    let (server, client) = inbox_with(400).await;
    let m = &client.mailbox;
    (0..30).for_each(|n| drop(m.store("archive", mail(500 + n), NOON - n as i64)));
    // One fails at the beginning, the other in the middle.
    server.fail(broken(&m.folder("archive")));
    let more = Fault::status("GET", "$skiptoken", 500, "ErrorInternalServerError");
    server.quirks(|q| q.delta_page = 50);
    server.fail(more.times(ALWAYS));
    for _ in 0..4 {
        insist(&client).await;
    }
    client.assert_same();
    let new = m.deliver(mail(1000));
    insist(&client).await;
    assert!(client.ids("inbox").contains(&new));
    assert_lawful(&server);
}

/// The engine asks for the inbox alone most of the time. That has to lead somewhere.
#[tokio::test]
async fn a_failing_feed_is_worth_a_look() {
    let (server, client) = inbox_with(5).await;
    client.settle().await.unwrap();
    let inbox = client.mailbox.folder("inbox");
    server.fail(broken(&inbox));
    let asked = client.states();
    let changed = client.graph.changed(&asked).await.unwrap();
    assert_eq!(
        changed,
        std::slice::from_ref(&inbox),
        "the others work and have no news"
    );
    let alone: Vec<_> = asked
        .iter()
        .filter(|(s, _)| s.id == inbox)
        .cloned()
        .collect();
    assert_eq!(client.graph.changed(&alone).await.unwrap(), [inbox]);
    // If nothing works, it is not about a folder.
    server.fail(Fault::status("POST", "/$batch", 500, "ErrorInternalServerError").times(ALWAYS));
    assert!(
        client
            .graph
            .changed(&asked)
            .await
            .unwrap_err()
            .is_transient()
    );
}

/// Whatever failed while nothing worked is not skipped when everything works again.
#[tokio::test]
async fn an_outage_costs_time_only() {
    let (server, client) = inbox_with(300).await;
    client.list().await.unwrap();
    client.sync(&client.scope("inbox")).await.unwrap();
    let m = &client.mailbox;
    let nothing = |server: &GraphServer| {
        for method in ["GET", "POST"] {
            server
                .fail(Fault::status(method, "/me", 500, "ErrorInternalServerError").times(ALWAYS));
        }
    };
    for n in 0..5 {
        let new = m.deliver(mail(1000 + n));
        m.set_read(&m.messages("inbox")[20 + n].id, true);
        // It fails before anything is known, or in the middle.
        nothing(&server);
        assert!(client.settle().await.unwrap_err().is_transient());
        server.calm();
        server.fail(Fault::status("GET", &new, 500, "ErrorInternalServerError").times(3 * n));
        let _ = client.settle().await;
        server.calm();
    }
    // Everything but the messages can be read, and that for long.
    let (new, changed) = (m.deliver(mail(2000)), m.messages("inbox")[150].id.clone());
    m.set_flagged(&changed, true);
    server
        .fail(Fault::status("GET", "/me/messages/", 500, "ErrorInternalServerError").times(ALWAYS));
    for _ in 0..5 {
        assert!(client.poll().await.unwrap_err().is_transient());
    }
    server.calm();
    client.poll().await.unwrap();
    assert!(client.ids("inbox").contains(&new));
    assert!(client.row(&changed).flags.contains(Flags::FLAGGED));
    insist(&client).await;
    client.poll().await.unwrap();
    client.assert_same();
    assert!(
        client
            .rows()
            .values()
            .all(|row| !row.message.parts.is_empty()),
        "every message is whole"
    );
    assert_lawful(&server);
}
