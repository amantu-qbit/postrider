//! Sending between three users of one server.

use super::client::Client;
use super::relay::{Fault, Relay};
use super::*;
use bytes::Bytes;
use pr_types::*;

async fn raw(client: &Client, subject: &str) -> String {
    let mut out = Vec::new();
    client
        .provider
        .fetch_raw(&client.r(subject), Priority::Interactive, &mut out)
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

/// The names of those who are written in a message, one way or another. That it was delivered to
/// him is nothing new to its reader.
fn mentioned(raw: &str, reader: &User, users: [&User; 3]) -> Vec<usize> {
    let raw = raw.replace(&format!("Delivered-To: {}\r\n", reader.address), "");
    (0..3)
        .filter(|&n| raw.contains(&users[n].address))
        .collect()
}

pub async fn exactly_the_envelope_gets_a_copy(users: [&User; 3]) {
    let [anna, bert, carl] = users;
    let clients = [
        Client::new(anna).await,
        Client::new(bert).await,
        Client::new(carl).await,
    ];
    let inbox = [0, 1, 2].map(|n| clients[n].folder(MailboxRole::Inbox));
    let sent = clients[0].folder(MailboxRole::Sent);
    let provider = anna.provider();
    MailSubmitter::verify(&provider).await.unwrap();
    let send = async |subject: &str, to: &[&User], cc: &[&User], env: &[&User]| {
        let message = Bytes::from(letter(subject, anna, to, cc));
        provider
            .submit(&envelope(anna, env), &message)
            .await
            .unwrap()
    };

    // Carl is a hidden recipient. Neither of them learns of it, he himself included.
    if anna.quirks.shows_hidden_recipients {
        let message = Bytes::from(letter("hidden", anna, &[bert], &[]));
        for provider in [&provider, &anna.provider()] {
            let refused = provider
                .submit(&envelope(anna, &[bert, carl]), &message)
                .await;
            assert_eq!(refused.unwrap_err().kind, ErrorKind::Unsupported);
        }
        send("hidden", &[bert], &[carl], &[bert, carl]).await;
    } else {
        let receipt = send("hidden", &[bert], &[], &[bert, carl]).await;
        assert!(receipt.saved_to_sent && receipt.rejected.is_empty());
    }
    clients[1].until_there(&inbox[1], &["hidden"]).await;
    clients[2].until_there(&inbox[2], &["hidden"]).await;
    for (client, reader) in clients.iter().zip(users).skip(1) {
        let raw = raw(client, "hidden").await;
        assert!(!raw.to_ascii_lowercase().contains("\nbcc:"), "{raw}");
        assert!(raw.contains("Hello hidden"));
        if !anna.quirks.shows_hidden_recipients {
            assert_eq!(mentioned(&raw, reader, users), [0, 1], "{raw}");
        }
    }
    clients[0].until_there(&sent, &["hidden"]).await;
    let row = clients[0].row("hidden");
    assert_eq!(
        row.flags & (Flags::DRAFT | Flags::SEEN),
        Flags::SEEN,
        "what is sent is read and no draft"
    );

    // To one of two: a second attempt, or a copy that is encrypted for him alone.
    let receipt = send("part", &[bert], &[carl], &[carl]).await;
    assert!(!receipt.saved_to_sent);
    clients[2].until_there(&inbox[2], &["hidden", "part"]).await;
    let copy = raw(&clients[2], "part").await;
    assert_eq!(mentioned(&copy, carl, users)[..1], [0]);
    assert!(!mentioned(&copy, carl, users).contains(&1), "{copy}");

    // A name that looks like an address of somebody else.
    let to = format!("\"{}, x\" <{}>", carl.address, bert.address);
    let message =
        letter("name", anna, &[bert], &[]).replace(&format!("You <{}>", bert.address), &to);
    provider
        .submit(&envelope(anna, &[bert]), &Bytes::from(message))
        .await
        .unwrap();
    clients[1].until_there(&inbox[1], &["hidden", "name"]).await;

    // All of them, as written. What comes after shows that nothing else is on the way.
    let receipt = send("last", &[bert], &[carl], &[bert, carl]).await;
    assert!(receipt.saved_to_sent);
    clients[1]
        .until_there(&inbox[1], &["hidden", "last", "name"])
        .await;
    clients[2]
        .until_there(&inbox[2], &["hidden", "last", "part"])
        .await;
    let copy = raw(&clients[1], "last").await;
    assert_eq!(mentioned(&copy, bert, users), [0, 1, 2]);
    clients[0]
        .until_there(&sent, &["hidden", "last", "name"])
        .await;
    clients[0].until_there(&inbox[0], &[]).await;
}

pub async fn what_cannot_be_sent_is_refused(users: [&User; 3]) {
    let [anna, bert, carl] = users;
    let client = Client::new(bert).await;
    let inbox = client.folder(MailboxRole::Inbox);
    let provider = anna.provider();
    let good = letter("bad", anna, &[bert], &[]);
    let to = |users: &[&User]| envelope(anna, users);
    let refused = async |message: String, env: Envelope| {
        let error = provider.submit(&env, &Bytes::from(message)).await;
        error.unwrap_err().kind
    };
    let hidden = good.replacen("\r\n", &format!("\r\nBcc: {}\r\n", carl.address), 1);
    assert_eq!(refused(hidden, to(&[bert])).await, ErrorKind::Invalid);
    assert_eq!(refused(good.clone(), to(&[])).await, ErrorKind::Invalid);
    assert_eq!(
        refused(String::new(), to(&[bert])).await,
        ErrorKind::Invalid
    );
    let strict = Envelope {
        require_tls: true,
        ..to(&[bert])
    };
    assert_eq!(refused(good.clone(), strict).await, ErrorKind::Unsupported);
    let mut trick = to(&[bert]);
    trick.rcpt_to[0] += &format!(", {}", carl.address);
    assert_eq!(refused(good, trick).await, ErrorKind::Invalid);

    let message = Bytes::from(letter("good", anna, &[bert], &[]));
    provider.submit(&to(&[bert]), &message).await.unwrap();
    client.until_there(&inbox, &["good"]).await;
}

/// Wherever the connection breaks: if the client says that nothing was sent, nothing was, and
/// nothing is ever sent twice.
pub async fn nothing_is_sent_twice(users: [&User; 3]) {
    let [anna, bert, _] = users;
    let client = Client::new(bert).await;
    let inbox = client.folder(MailboxRole::Inbox);
    let relay = Relay::new(anna).await;
    let provider = anna.provider_at(&relay.url);
    let env = envelope(anna, &[bert]);
    let send = async |subject: &str| {
        let message = letter(subject, anna, &[bert], &[]) + &"Filler text.\r\n".repeat(3000);
        provider.submit(&env, &Bytes::from(message)).await
    };
    send("first").await.unwrap();
    relay.traffic();
    send("second").await.unwrap();
    let (up, down) = relay.traffic();
    assert!(up > 56_000 && down > 200, "{up} {down}");

    let mut expected = vec!["first".to_owned(), "second".to_owned()];
    let mut perhaps = Vec::new();
    let mut outcomes = Vec::new();
    // Most of these are within the last piece. How long a request is differs by a few bytes, so not
    // all of the last ones have to happen.
    let faults = [0, 1, up / 2, up - 300, up - 100, up - 60, up - 30, up - 1]
        .map(Fault::CutRequest)
        .into_iter()
        .chain([1, up / 2].map(Fault::LoseAnswer))
        .chain([1, down / 2, down - 30].map(Fault::CutAnswer));
    for (n, fault) in faults.enumerate() {
        // So that there is a connection to break, and one that is known to work.
        MailProvider::verify(&provider).await.unwrap();
        relay.traffic();
        relay.arm(fault);
        let subject = format!("mess{n:02}");
        let outcome = send(&subject).await.map(|_| ()).map_err(|e| e.kind);
        let happened = relay.disarm();
        // On a slow machine that takes long enough for the client to look first whether the
        // connection still lives. Then it is the answer to this question that gets lost.
        let looked = relay.traffic().0 > up + 100;
        match outcome {
            Ok(()) => expected.push(subject),
            Err(ErrorKind::Uncertain) => perhaps.push(subject),
            Err(kind) => assert!(
                matches!(kind, ErrorKind::Network | ErrorKind::Protocol),
                "{fault:?}: {kind:?}"
            ),
        }
        // How much of a request has arrived is something that a client cannot know. The success may
        // be told before the last bytes of the answer.
        assert!(happened || outcome.is_ok(), "{fault:?}: {outcome:?}");
        if matches!(fault, Fault::LoseAnswer(_) | Fault::CutAnswer(1)) && !looked {
            assert_eq!(outcome, Err(ErrorKind::Uncertain), "{fault:?}");
        }
        outcomes.push((fault, outcome));
    }

    // It does know that a request has not arrived if it could not even get rid of all of it. So it
    // may try once more.
    MailProvider::verify(&provider).await.unwrap();
    relay.arm(Fault::CutRequest(1_000_000));
    let large = letter("large", anna, &[bert], &[]) + &"Filler text.\r\n".repeat(1_500_000);
    provider.submit(&env, &Bytes::from(large)).await.unwrap();
    assert!(relay.disarm());
    expected.push("large".into());

    // The last one shows that all others have arrived, or never will.
    send("zero").await.unwrap();
    expected.push("zero".into());
    client
        .until(&inbox, "all of them are there", |store| {
            let there = store.subjects(&inbox);
            expected.iter().all(|subject| there.contains(subject))
        })
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    client.until(&inbox, "all is quiet", |_| true).await;
    let there = client.store.subjects(&inbox);
    for subject in &there {
        let times = there.iter().filter(|other| *other == subject).count();
        assert_eq!(times, 1, "{subject} was sent {times} times");
        assert!(
            expected.contains(subject) || perhaps.contains(subject),
            "{subject} was sent, but the client said that it was not: {outcomes:?}"
        );
    }
}
