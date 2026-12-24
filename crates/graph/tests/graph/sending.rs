//! Who gets a message, and how often.

use crate::client::*;
use crate::operations::{files_in, with_files};
use bytes::Bytes;
use pr_graph::mock::{Fault, GraphServer, Trouble};
use pr_types::*;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

const ME: &str = "me@here.example";
const ANN: &str = "ann@here.example";
const BOB: &str = "bob@here.example";

/// A server with me, Ann and Bob.
async fn three() -> (GraphServer, Client) {
    let (server, client) = inbox_with(0).await;
    server.user(ANN);
    server.user(BOB);
    (server, client)
}

fn letter(recipients: &str) -> Bytes {
    format!(
        "From: Me <{ME}>\r\n{recipients}Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nDate: Wed, 23 Dec 2026 10:00:00 +0000\r\n\
         Message-ID: <{:x}@here.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\nHallo,\r\n.\r\nFrom here on: \u{fc}\r\n",
        rand::random::<u64>()
    )
    .into()
}

async fn send(client: &Client, message: &Bytes, to: &[&str]) -> Result<SubmitReceipt> {
    let rcpt_to = to.iter().map(|a| (*a).to_owned()).collect();
    client
        .graph
        .submit(
            &Envelope {
                mail_from: ME.into(),
                rcpt_to,
                require_tls: false,
            },
            message,
        )
        .await
}

/// Everybody who got a copy of the last message.
fn receivers(server: &GraphServer) -> BTreeSet<String> {
    server
        .sent()
        .last()
        .map(|s| s.to.iter().cloned().collect())
        .unwrap_or_default()
}

fn set(all: &[&str]) -> BTreeSet<String> {
    all.iter().map(|a| (*a).to_owned()).collect()
}

fn header_of(raw: &[u8]) -> String {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn body_of(raw: &[u8]) -> &[u8] {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    &raw[end + 4..]
}

#[tokio::test]
async fn a_simple_message_goes_out_in_one_request_as_it_is() {
    let (server, client) = three().await;
    let caps = MailSubmitter::verify(&client.graph).await.unwrap();
    assert!(caps.max_size.is_some_and(|n| n >= 35_000_000) && !caps.require_tls);
    server.requests();
    let message = letter(&format!("To: Ann <{ANN}>\r\nCc: \"B, Bob\" <{BOB}>\r\n"));
    let receipt = send(&client, &message, &[BOB, ANN]).await.unwrap();
    assert!(receipt.saved_to_sent && receipt.rejected.is_empty());
    assert_eq!(server.requests(), ["POST /me/sendMail"]);
    for user in [ANN, BOB] {
        assert_eq!(server.user(user).messages("inbox")[0].raw, message);
    }
    let copy = &client.mailbox.messages("sentitems")[0];
    assert!(copy.raw == message && copy.read && !copy.draft);
    assert_lawful(&server);
}

#[tokio::test]
async fn hidden_recipients_are_hidden() {
    // Whether the service takes a Bcc line from MIME or not.
    for mime_without_bcc in [false, true] {
        let (server, client) = three().await;
        server.quirks(|q| q.mime_without_bcc = mime_without_bcc);
        let message = letter(&format!("To: {ANN}\r\n"));
        let receipt = send(&client, &message, &[ANN, BOB, "x@else.example"])
            .await
            .unwrap();
        assert_eq!(receivers(&server), set(&[ANN, BOB, "x@else.example"]));
        for user in [ANN, BOB] {
            let got = &server.user(user).messages("inbox")[0].raw;
            assert_eq!(*got, message, "nobody can see that there are others");
        }
        // The user can see whom it went to.
        let copy = &client.mailbox.messages("sentitems")[0];
        assert_eq!(copy.bcc, [BOB, "x@else.example"]);
        assert_eq!(receipt.server_id.as_deref(), Some(copy.id.as_str()));
        assert!(client.mailbox.messages("drafts").is_empty());
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn a_copy_for_one_goes_to_one() {
    for mime_without_bcc in [false, true] {
        let (server, client) = three().await;
        server.quirks(|q| q.mime_without_bcc = mime_without_bcc);
        // Encrypted for Bob, who is not named, or tried again for Bob alone.
        for header in [
            format!("To: {ANN}\r\nCc: x@else.example\r\n"),
            format!("To: {ANN}, {BOB}\r\n"),
        ] {
            let message = letter(&header);
            send(&client, &message, &[BOB]).await.unwrap();
            assert_eq!(receivers(&server), set(&[BOB]));
            let got = &server.user(BOB).messages("inbox")[0].raw;
            assert_eq!(body_of(got), body_of(&message));
            let header = header_of(got).to_lowercase();
            assert!(
                !header.contains(BOB) && !header.contains(ANN) && !header.contains("bcc"),
                "{header}"
            );
        }
        assert!(server.user(ANN).messages("inbox").is_empty());
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn names_that_look_like_addresses() {
    for names_as_addresses in [false, true] {
        let (server, client) = three().await;
        server.quirks(|q| q.names_as_addresses = names_as_addresses);
        for to in [
            format!("\"{BOB}\" <{ANN}>"),
            format!("=?utf-8?q?{}?= <{ANN}>", BOB.replace('@', "=40")),
            format!("=?utf-8?q?x=2C_bob=40here=2Eexample=2C?= <{ANN}>"),
        ] {
            send(&client, &letter(&format!("To: {to}\r\n")), &[ANN])
                .await
                .unwrap();
            assert_eq!(receivers(&server), set(&[ANN]), "{to}");
        }
        assert!(server.user(BOB).messages("inbox").is_empty());
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn somebody_with_two_addresses() {
    let (server, client) = three().await;
    server.quirks(|q| q.main_addresses = true);
    server.user(ANN).add_alias("info@here.example");
    let message = letter("To: info@here.example\r\n");
    send(&client, &message, &["info@here.example", BOB])
        .await
        .unwrap();
    assert_eq!(server.user(ANN).messages("inbox").len(), 1);
    assert_eq!(server.user(BOB).messages("inbox").len(), 1);
    assert_lawful(&server);
}

#[tokio::test]
async fn what_is_not_sent() {
    let (server, client) = three().await;
    let to = format!("To: {ANN}\r\n");
    let kind = |r: Result<SubmitReceipt>| r.map(|_| ()).unwrap_err().kind;
    for bad in [
        // It names hidden recipients on its own.
        format!("{to}Bcc: {BOB}\r\n"),
        format!("{to}bcc : {BOB}\r\n"),
        format!("{to}Resent-To: {BOB}\r\n"),
        // Line breaks that only some see.
        format!("{to}X: a\nBcc: {BOB}\r\n"),
        format!("{to}X: a\rBcc: {BOB}\r\n"),
        // No field at all.
        format!("{to}Bcc\r\n"),
    ] {
        assert_eq!(
            kind(send(&client, &letter(&bad), &[ANN]).await),
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
    let message = letter(&to);
    assert_eq!(kind(send(&client, &message, &[]).await), ErrorKind::Invalid);
    for address in [
        "ann",
        "a b@here.example",
        "x@here.example, bob@here.example",
        "<bob@here.example>",
        "a@b\r\nBcc: c@d",
    ] {
        assert_eq!(
            kind(send(&client, &message, &[ANN, address]).await),
            ErrorKind::Invalid,
            "{address:?}"
        );
    }
    let tls = Envelope {
        mail_from: ME.into(),
        rcpt_to: vec![ANN.into()],
        require_tls: true,
    };
    assert_eq!(
        kind(client.graph.submit(&tls, &message).await),
        ErrorKind::Unsupported
    );

    // On behalf of somebody else, at once and with a draft in between.
    let other: Bytes = String::from_utf8(message.to_vec())
        .unwrap()
        .replace(ME, BOB)
        .into();
    assert_eq!(
        kind(send(&client, &other, &[ANN]).await),
        ErrorKind::Permission
    );
    assert_eq!(
        kind(send(&client, &other, &[ANN, "x@else.example"]).await),
        ErrorKind::Permission
    );
    assert!(server.sent().is_empty());
    assert!(client.mailbox.messages("drafts").is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn waiting_when_asked_to() {
    let (server, client) = three().await;
    let message = letter(&format!("To: {ANN}\r\n"));
    server.fail(Fault::throttled("POST", "/me/sendMail", 1));
    server.fail(Fault::throttled("POST", "/send", 1).after(1));
    send(&client, &message, &[ANN]).await.unwrap();
    send(&client, &message, &[ANN, BOB]).await.unwrap();
    assert_eq!(server.sent().len(), 2);
    // Longer than somebody would wait: this is not lost, but for later.
    server.fail(Fault::throttled("POST", "/me/sendMail", 300));
    let e = send(&client, &message, &[ANN]).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::RateLimited);
    assert!(
        e.retry_after.is_some_and(|t| t > Duration::from_secs(290)),
        "{e:?}"
    );
    assert_eq!(server.sent().len(), 2);
    assert_lawful(&server);
}

#[tokio::test]
async fn an_answer_that_is_lost_after_sending() {
    let (server, client) = three().await;
    let message = letter(&format!("To: {ANN}\r\n"));
    let timeout = |path| {
        Fault::new(
            "POST",
            path,
            Trouble::RefuseAfter {
                status: 504,
                code: "x".into(),
                retry_after: None,
            },
        )
    };
    // An earlier message with the same name does not count as this one.
    send(&client, &message, &[ANN, BOB]).await.unwrap();
    for fault in [
        Fault::new("POST", "/me/sendMail", Trouble::BreakAfter),
        timeout("/me/sendMail"),
    ] {
        let before = server.sent().len();
        server.fail(fault);
        let message = letter(&format!("To: {ANN}\r\n"));
        let receipt = send(&client, &message, &[ANN]).await.unwrap();
        assert_eq!(server.sent().len(), before + 1, "once and not twice");
        assert_eq!(
            receipt.server_id.as_ref(),
            Some(&client.mailbox.messages("sentitems")[0].id)
        );
    }
    for fault in [
        Fault::new("POST", "/send", Trouble::BreakAfter),
        timeout("/send"),
    ] {
        let before = server.sent().len();
        server.fail(fault);
        send(&client, &message, &[ANN, BOB]).await.unwrap();
        assert_eq!(server.sent().len(), before + 1, "once and not twice");
    }
    assert!(client.mailbox.messages("drafts").is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn a_message_whose_fate_nobody_knows() {
    let lost = async |to: &[&str], path: &str| {
        let (server, client) = three().await;
        let message = letter(&format!("To: {ANN}\r\n"));
        server.fail(Fault::new("POST", path, Trouble::BreakBefore));
        let e = send(&client, &message, to).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Uncertain);
        assert!(server.sent().is_empty(), "it is for the user to decide");
        // What was not sent stays where the user can find it.
        assert_eq!(client.mailbox.messages("drafts").len(), to.len() - 1);
        assert_lawful(&server);
    };
    tokio::join!(lost(&[ANN], "/me/sendMail"), lost(&[ANN, BOB], "/send"));
}

#[tokio::test]
async fn without_a_connection_it_is_certain_that_nothing_was_sent() {
    let (server, client) = three().await;
    let message = letter(&format!("To: {ANN}\r\n"));
    // The draft is there, but it was not to be sent yet.
    server.fail(Fault::new("POST", "/me/messages", Trouble::BreakAfter));
    let e = send(&client, &message, &[ANN, BOB]).await.unwrap_err();
    assert!(e.is_transient(), "{e:?}");
    drop(server);
    let e = send(&client, &message, &[ANN]).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
}

/// Nobody tells a computer that has slept what has become of its connections.
#[tokio::test]
async fn a_connection_is_tried_before_a_message_goes_into_it() {
    const QUESTION: &str = "GET /me/mailFolders/inbox?$select=id";
    let (server, client) = three().await;
    let message = letter(&format!("To: {ANN}\r\n"));
    let broken = |trouble| Fault::new("GET", "/me/mailFolders/inbox?", trouble);
    // Nothing has come in over it yet.
    send(&client, &message, &[ANN]).await.unwrap();
    assert_eq!(server.requests(), [QUESTION, "POST /me/sendMail"]);
    // Large messages have a connection of their own.
    let header = format!("From: {ME}\r\nTo: {ANN}\r\nSubject: Files\r\n");
    let large = with_files(&header, &[300_000]);
    send(&client, &large, &[ANN]).await.unwrap();
    assert_eq!(server.requests(), [QUESTION, "POST /me/sendMail"]);

    // Two of them are dead, and the third is new.
    let client = Client::new(&server, &client.mailbox);
    server.fail(broken(Trouble::BreakBefore).times(2));
    send(&client, &message, &[ANN]).await.unwrap();
    assert_eq!(
        server.requests(),
        [QUESTION, QUESTION, QUESTION, "POST /me/sendMail"]
    );
    assert_eq!(server.sent().len(), 3);

    // If there is none, it is certain that nothing was sent, whether it breaks or stays silent.
    let patience = Duration::from_secs(4);
    let client = Client::impatient(&server, &client.mailbox, patience);
    for (trouble, kind) in [
        (Trouble::BreakBefore, ErrorKind::Network),
        (Trouble::Hold(Arc::default()), ErrorKind::Timeout),
    ] {
        server.fail(broken(trouble).times(3));
        let e = send(&client, &message, &[ANN]).await.unwrap_err();
        assert_eq!(e.kind, kind);
        let requests = server.requests();
        assert!(requests.iter().all(|r| r == QUESTION), "{requests:?}");
        server.calm();
    }
    assert_eq!(server.sent().len(), 3);
    send(&client, &message, &[ANN]).await.unwrap();
    assert_eq!(server.sent().len(), 4);
    assert_lawful(&server);
}

#[tokio::test]
async fn large_messages() {
    let (server, client) = three().await;
    let header =
        format!("From: {ME}\r\nTo: {ANN}\r\nSubject: Files\r\nMessage-ID: <f@here.example>\r\n");
    let message = with_files(&header, &[10, 4_000_000, 2_000_000]);
    server.fail(Fault::new("PUT", "/upload", Trouble::BreakBefore));
    let receipt = send(&client, &message, &[ANN, BOB]).await.unwrap();
    for user in [ANN, BOB] {
        let got = &server.user(user).messages("inbox")[0].raw;
        let sorted = |raw: &[u8]| files_in(raw).into_iter().collect::<BTreeSet<_>>();
        assert!(sorted(got) == sorted(&message));
        let parsed = pr_mime::parse_message(got);
        assert!(parsed.body.html.unwrap().contains("Look at this"));
        assert_eq!(parsed.headers.message_id.as_deref(), Some("f@here.example"));
        assert!(!header_of(got).contains("Bcc"));
    }
    assert_eq!(
        receipt.server_id.as_ref(),
        Some(&client.mailbox.messages("sentitems")[0].id)
    );
    assert!(client.mailbox.messages("drafts").is_empty());

    // Taking it apart would break the signature.
    let signed = String::from_utf8(message.to_vec())
        .unwrap()
        .replace("multipart/mixed", "multipart/signed");
    let e = send(&client, &signed.into(), &[ANN]).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert_eq!(server.sent().len(), 1);
    assert_lawful(&server);
}

#[tokio::test]
async fn a_message_that_was_given_up_half_way_leaves_nothing() {
    let (server, client) = three().await;
    let header = format!("From: {ME}\r\nTo: {ANN}\r\nSubject: Files\r\n");
    let message = with_files(&header, &[4_000_000]);
    server.fail(Fault::new("PUT", "/upload", Trouble::Hold(Arc::default())));
    tokio::select! {
        _ = send(&client, &message, &[ANN]) => panic!("it cannot be done"),
        () = seen(&server, "PUT (upload)") => {}
    }
    assert_eq!(client.mailbox.messages("drafts").len(), 1);
    client.graph.close().await;
    assert!(client.mailbox.messages("drafts").is_empty());
    assert!(server.sent().is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn somebody_opens_the_draft_during_the_upload() {
    let (server, client) = three().await;
    let header = |to: &str| format!("From: {ME}\r\nTo: {to}\r\nSubject: Files\r\n");
    let message = with_files(&header(ANN), &[4_000_000]);
    let go = Arc::new(tokio::sync::Notify::new());
    server.fail(Fault::new("PUT", "/upload", Trouble::Hold(go.clone())));
    let elsewhere = async {
        seen(&server, "PUT (upload)").await;
        // Just as many as before.
        client.mailbox.rewrite(
            &client.mailbox.messages("drafts")[0].id,
            header(BOB) + "\r\nHello\r\n",
        );
        go.notify_one();
    };
    let (result, ()) = tokio::join!(send(&client, &message, &[ANN]), elsewhere);
    assert_eq!(result.unwrap_err().kind, ErrorKind::Conflict);
    assert!(server.sent().is_empty());
}

/// Whatever the header says and however the service reads it: exactly the envelope, or nobody.
#[tokio::test]
async fn nobody_else_ever_gets_a_message() {
    let (server, client) = three().await;
    server.user(ANN).add_alias("info@here.example");
    let people = [
        ANN,
        BOB,
        "info@here.example",
        "x@else.example",
        "Y@Else.example",
        "o'neil+tag@else.example",
    ];
    let mut rng = StdRng::seed_from_u64(7);
    for round in 0..150 {
        server.quirks(|q| {
            q.mime_without_bcc = rng.random();
            q.names_as_addresses = rng.random();
            q.main_addresses = rng.random();
        });
        let mut header = String::new();
        for field in ["To", "Cc", "To"] {
            let mut list = Vec::new();
            for _ in 0..rng.random_range(0..3) {
                let (a, b) = (
                    people[rng.random_range(0..people.len())],
                    people[rng.random_range(0..people.len())],
                );
                list.push(match rng.random_range(0..9) {
                    0 => format!("\"{b}\" <{a}>"),
                    1 => format!("\"Last, First\" <{a}>"),
                    2 => format!(
                        "=?utf-8?q?{}?= <{a}>",
                        b.replace('@', "=40").replace('+', "=2B")
                    ),
                    3 => format!("Name ({b}) <{a}>"),
                    4 => format!("group: {a}, {b};"),
                    5 => format!("<{a}>"),
                    6 => format!("{b} {a}"),
                    _ => a.to_owned(),
                });
            }
            if !list.is_empty() && (field != "To" || header.is_empty() || rng.random_ratio(1, 8)) {
                header += &format!("{field}: {}\r\n", list.join(",\r\n "));
            }
        }
        let envelope: BTreeSet<&str> = people
            .into_iter()
            .filter(|_| rng.random_ratio(2, 5))
            .collect();
        let to: Vec<&str> = envelope.iter().copied().collect();
        let before = server.sent().len();
        let message = letter(&header);
        let result = send(&client, &message, &to).await;
        let sent = server.sent();
        let context = format!("round {round}: {header:?} to {to:?}: {result:?}");
        if result.is_err() {
            assert!(to.is_empty(), "{context}");
            assert_eq!(sent.len(), before, "{context}");
            continue;
        }
        assert_eq!(sent.len(), before + 1, "{context}");
        // Under one of the addresses of the same person.
        let person = |a: &str| {
            if a.eq_ignore_ascii_case("info@here.example") {
                ANN.to_owned()
            } else {
                a.to_lowercase()
            }
        };
        let last = sent.last().unwrap();
        let (got, wanted): (BTreeSet<_>, BTreeSet<_>) = (
            last.to.iter().map(|a| person(a)).collect(),
            to.iter().map(|a| person(a)).collect(),
        );
        assert_eq!(got, wanted, "{context}");
        // Nobody learns of somebody whom the header did not name.
        let shown = header_of(&last.raw).to_lowercase();
        for a in to
            .iter()
            .map(|a| a.to_lowercase())
            .filter(|a| !header.to_lowercase().contains(a.as_str()))
        {
            assert!(!shown.contains(&a), "{a} can be seen, {context}");
        }
        assert_eq!(body_of(&last.raw), body_of(&message), "{context}");
    }
    assert!(client.mailbox.messages("drafts").is_empty());
    assert_lawful(&server);
}
