//! Messages that the server has trouble with, and servers that have trouble in the middle of an
//! answer. The first must not keep others away, and the second must not make messages disappear.

mod support;

use pr_ews::mock::{EwsServer, Fault, Mailbox, Trouble};
use pr_types::*;
use support::client::Client;
use support::*;

const START: Timestamp = 1_790_000_000;

/// A server with `n` messages in the inbox: "m 000" and so on, the last one being the newest.
async fn start(n: usize) -> (EwsServer, Mailbox) {
    let server = EwsServer::start().await;
    let anna = server.user("anna@example.org");
    for n in 0..n {
        anna.store("inbox", simple(&format!("m {n:03}")), START + n as i64);
    }
    (server, anna)
}

fn refuse(code: &str, from: usize) -> Trouble {
    Trouble::RefuseItems {
        code: code.into(),
        from,
    }
}

#[tokio::test]
async fn one_broken_message_keeps_no_others_away() {
    for (many, code) in [
        (false, "ErrorContentConversionFailed"),
        (true, "ErrorInternalServerError"),
        (false, "ErrorInternalServerTransientError"),
        (true, "ErrorCorruptData"),
    ] {
        let (server, anna) = start(if many { 230 } else { 0 }).await;
        let broken = anna.store("inbox", simple("broken"), START + 100);
        anna.damage(&broken, code);
        let user = mock::user(&server, "anna");
        let client = Client::new(&user).await;
        let inbox = client.folder(MailboxRole::Inbox);
        assert!(client.store.row("broken").is_none());
        assert_eq!(
            client.store.rows().len(),
            if many { 230 } else { 0 },
            "{code}"
        );

        // The folder goes on, and the message can still be deleted.
        anna.deliver(simple("later"));
        client
            .until(&inbox, "the next one is there", |s| {
                s.row("later").is_some()
            })
            .await;
        client
            .apply(RemoteOp::Delete {
                refs: vec![RemoteRef::Id(broken.clone())],
            })
            .await;
        assert!(anna.message(&broken).is_none());
        mock::check_only(&server);
    }
}

/// The user withdraws drafts, and another device was faster with most of them.
#[tokio::test]
async fn only_what_is_still_a_draft_is_deleted_as_one() {
    let (server, anna) = start(0).await;
    let ids: Vec<String> = (0..5)
        .map(|n| anna.store_draft(simple(&format!("draft {n}"))))
        .collect();
    let received = anna.store("drafts", simple("no draft"), START);
    let client = Client::new(&mock::user(&server, "anna")).await;
    let drafts = client.folder(MailboxRole::Drafts);
    client
        .until(&drafts, "all are there", |s| s.rows().len() == 6)
        .await;
    let known = |id: &String| {
        let revision = anna.message(id).unwrap().version;
        (RemoteRef::Id(id.clone()), Some(revision))
    };
    let mut wanted: Vec<_> = ids.iter().map(known).collect();
    wanted.push((RemoteRef::Id(received.clone()), None));
    anna.rewrite(&ids[1], simple("changed"));
    let sent = anna.move_to(&ids[2], "sentitems");
    anna.delete(&ids[3]);
    // Somebody has only looked at it, but the server gives it another version for that.
    anna.set_read(&ids[4], false);
    let op = RemoteOp::DeleteDrafts {
        mailbox: drafts,
        drafts: wanted.clone(),
    };
    let outcome = client.provider.apply(op, false).await.unwrap();
    assert_eq!(outcome.missing, [2, 3].map(|n: usize| wanted[n].0.clone()));
    let failed: Vec<_> = outcome.failed.iter().map(|(r, e)| (r, e.kind)).collect();
    let expected = [1, 4, 5].map(|n: usize| (&wanted[n].0, ErrorKind::Conflict));
    assert_eq!(failed, expected);
    let there = [&ids[0], &ids[1], &sent, &ids[4], &received].map(|id| anna.message(id).is_some());
    assert_eq!(there, [false, true, true, true, true]);
    mock::check_only(&server);
}

/// Nobody has told the store about a message that the server could not describe. All that comes
/// later is that somebody has read it.
#[tokio::test]
async fn a_message_that_recovers_is_found() {
    let (server, anna) = start(3).await;
    let broken = anna.store("inbox", simple("broken"), START + 100);
    anna.damage(&broken, "ErrorCorruptData");
    let client = Client::new(&mock::user(&server, "anna")).await;
    let inbox = client.folder(MailboxRole::Inbox);
    anna.set_read(&broken, true);
    client.until(&inbox, "it is quiet", |_| true).await;
    assert!(client.store.row("broken").is_none());

    anna.repair(&broken);
    anna.set_read(&broken, false);
    client.until(&inbox, "it is quiet", |_| true).await;
    let row = client.row("broken");
    assert_eq!((row.id, row.flags), (broken.clone(), Flags::empty()));

    // From now on it is a message like any other.
    server.requests();
    anna.set_read(&broken, true);
    client.until(&inbox, "it is quiet", |_| true).await;
    assert_eq!(client.row("broken").flags, Flags::SEEN);
    assert!(!server.requests().contains(&"GetItem".to_owned()));
    mock::check_only(&server);
}

/// The mailbox moves to another server while its messages are being described.
#[tokio::test]
async fn a_server_that_stops_in_the_middle_loses_nothing() {
    for code in [
        "ErrorMailboxStoreUnavailable",
        "ErrorInternalServerError",
        "ErrorConnectionFailed",
    ] {
        let (server, anna) = start(60).await;
        let user = mock::user(&server, "anna");
        let store = store::Store::default();
        let provider = user.provider();
        let mailboxes = provider.list_mailboxes().await.unwrap();
        store.learn(&mailboxes);
        let scopes = provider.scopes(&mailboxes);
        let inbox = scope(&scopes, &anna.folder("inbox")).clone();

        server.fail(Fault::new("GetItem", refuse(code, 20)));
        server.fail(Fault::new("GetItem", refuse(code, 0)).times(5));
        server.fail(Fault::code("GetFolder", code).times(5));
        let error = store.sync(&provider, &inbox).await.unwrap_err();
        assert!(error.is_transient(), "{error:?}");
        // It is there again, but not all of the trouble was used up.
        let begun = std::time::Instant::now();
        while let Err(e) = store.sync(&provider, &inbox).await {
            assert!(e.is_transient() && begun.elapsed() < LONG, "{e:?}");
        }
        while store.backfill(&provider, &inbox).await.is_err() {}
        assert_eq!(store.rows().len(), 60, "{code}");

        // The same for a single new message.
        anna.deliver(simple("new"));
        server.fail(Fault::new("GetItem", refuse(code, 0)).times(2));
        server.fail(Fault::code("GetFolder", code));
        assert!(
            store
                .sync(&provider, &inbox)
                .await
                .unwrap_err()
                .is_transient()
        );
        store.sync(&provider, &inbox).await.unwrap();
        assert!(store.row("new").is_some());
        mock::check_only(&server);
    }
}

/// When it is busy, the server describes some of the messages and tells the client to come back for
/// the others.
#[tokio::test]
async fn a_busy_server_describes_some_at_a_time() {
    let (server, _) = start(200).await;
    let user = mock::user(&server, "anna");
    server.fail(Fault::new("GetItem", refuse("ErrorServerBusy", 7)).times(20));
    let client = Client::new(&user).await;
    assert_eq!(client.store.rows().len(), 200);
    let asked = server.requests().iter().filter(|r| *r == "GetItem").count();
    assert!((15..40).contains(&asked), "{asked} requests");
    mock::check_only(&server);
}

/// The contents of many messages, of which some cannot be given out.
#[tokio::test]
async fn contents_that_cannot_be_given_out() {
    let (server, anna) = start(40).await;
    let user = mock::user(&server, "anna");
    let client = Client::new(&user).await;
    let ask = |raw: bool| -> Vec<ContentRequest> {
        let mut rows = client.store.rows();
        rows.sort_by_key(|row| row.received_at);
        let request = |(token, row): (usize, store::Row)| ContentRequest {
            token: token as u64,
            r#ref: RemoteRef::Id(row.id),
            parts: row.parts,
            want_raw: raw,
            max_part_bytes: 1 << 20,
        };
        rows.into_iter().enumerate().map(request).collect()
    };
    let requests = [ask(false), ask(true)];
    let ids: Vec<String> = anna
        .messages("inbox")
        .iter()
        .rev()
        .map(|m| m.id.clone())
        .collect();
    anna.damage(&ids[7], "ErrorContentConversionFailed");
    anna.damage(&ids[8], "ErrorInternalServerError");
    anna.delete(&ids[9]);
    for requests in requests {
        let sink = Sink::default();
        client
            .provider
            .fetch_content(requests, Priority::Interactive, &sink)
            .await
            .unwrap();
        let got = sink.0.lock().unwrap();
        assert_eq!(got.len(), 40);
        for (token, content) in got.iter() {
            assert_eq!(
                content.is_ok(),
                !(7..10).contains(token),
                "{token}: {content:?}"
            );
        }
        let kind = |token| got[&token].as_ref().unwrap_err().kind;
        assert_eq!(kind(9), ErrorKind::NotFound);
    }
    mock::check_only(&server);
}
