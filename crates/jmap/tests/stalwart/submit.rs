//! Sending, judged by what arrives in the mailboxes of the recipients.

use crate::support::raw::Raw;
use crate::support::{net_with, now, password, provider, user};
use bytes::Bytes;
use pr_jmap::JmapProvider;
use pr_testbed::imap::Imap;
use pr_testbed::lag::{Fault, Lag, Side};
use pr_testbed::{Server, Testbed, User, wait_until};
use pr_types::{Envelope, ErrorKind, Flags, MailProvider, MailSubmitter, Result, SubmitReceipt};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A message with a Message-ID of its own, which is returned with it.
fn message(from: &str, header: &str, text: &str) -> (String, Bytes) {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let id = format!("sent.{}.{n}.{}@test.example", std::process::id(), now());
    let date = "Wed, 23 Dec 2026 10:00:00 +0100";
    let raw = format!(
        "Message-ID: <{id}>\r\nDate: {date}\r\nFrom: \"Ada, (at work)\" <{from}>\r\n{header}\r\n{text}"
    );
    (id, raw.into())
}

fn envelope(from: &str, to: &[&str]) -> Envelope {
    let rcpt_to = to.iter().map(|t| (*t).to_owned()).collect();
    Envelope {
        mail_from: from.into(),
        rcpt_to,
        require_tls: false,
    }
}

/// The messages with this Message-ID in a folder, as they are.
fn arrived(imap: &mut Imap, folder: &str, id: &str) -> Vec<Vec<u8>> {
    let found = imap
        .messages(folder)
        .into_iter()
        .filter(|m| m.message_id.as_deref() == Some(id));
    let uids: Vec<u32> = found.map(|m| m.uid).collect();
    uids.into_iter().map(|uid| imap.raw(folder, uid)).collect()
}

/// Waits for the message and checks that nothing has been added but the traces of its way.
fn assert_arrives(tb: &Testbed, user: &User, id: &str, raw: &[u8]) {
    let mut imap = tb.imap(user);
    let all = wait_until(Duration::from_secs(20), "the message arrives", || {
        Some(arrived(&mut imap, "INBOX", id)).filter(|all| !all.is_empty())
    });
    assert_eq!(all.len(), 1);
    // SMTP cannot transmit a last line without its end.
    let whole = if raw.ends_with(b"\r\n") {
        &all[0]
    } else {
        all[0].strip_suffix(b"\r\n").unwrap_or(&all[0])
    };
    let traces = whole
        .strip_suffix(raw)
        .unwrap_or_else(|| panic!("changed: {}", String::from_utf8_lossy(&all[0])));
    let traces = String::from_utf8(traces.to_vec()).unwrap();
    let names: BTreeSet<_> = traces
        .lines()
        .filter(|l| !l.starts_with([' ', '\t']) && !l.is_empty())
        .map(|l| l.split(':').next().unwrap().to_lowercase())
        .collect();
    assert!(
        !names.contains("bcc") && !names.contains("message-id"),
        "{names:?}"
    );
}

/// The messages in a folder of the sender, by Message-ID.
fn count_of(tb: &Testbed, user: &User, folder: &str) -> usize {
    tb.imap(user).messages(folder).len()
}

#[tokio::test(flavor = "multi_thread")]
async fn to_everybody() {
    let Some(tb) = Testbed::get() else { return };
    let (ada, bob) = (user(&tb, "jsend"), user(&tb, "jrecv"));
    let (carol, dan) = (
        tb.user_on(Server::Full, "jcc"),
        tb.user_on(Server::Full, "jbcc"),
    );
    let raw = Raw::new(&tb, &ada).await;
    let p = provider(&tb, &ada);
    let caps = MailSubmitter::verify(&p).await.unwrap();
    assert!(caps.max_size.unwrap() > 1_000_000);

    // All that could be damaged on the way: dots, long lines, no line break at the end, UTF-8.
    let text = format!(
        ".\r\n..\r\n.x\r\nFrom here\r\nGrüße 🎉\r\n{}\r\nend",
        "long ".repeat(180)
    );
    let header = format!(
        "To: {}\r\nCc: {}\r\nSubject: Hello\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\nX-Folded: a\r\n\tb\r\n",
        bob.name, carol.name
    );
    let (id, mail) = message(&ada.name, &header, &text);
    let env = envelope(&ada.name, &[&bob.name, &carol.name, &dan.name, &bob.name]);
    let receipt = p.submit(&env, &mail).await.unwrap();
    assert!(
        receipt.rejected.is_empty() && receipt.saved_to_sent,
        "{receipt:?}"
    );
    for recipient in [&bob, &carol, &dan] {
        assert_arrives(&tb, recipient, &id, &mail);
    }
    let all = raw.everything().await;
    let boxes = raw.mailboxes().await;
    assert_eq!(all.len(), 1);
    let sent = &all[&receipt.server_id.unwrap()];
    assert_eq!(
        (sent.flags, sent.mailboxes.clone()),
        (Flags::SEEN, BTreeSet::from([boxes["Sent Items"].clone()]))
    );
    assert_eq!(
        arrived(&mut tb.imap(&ada), "Sent Items", &id),
        [mail.to_vec()]
    );

    // The same message once more, which the server can have already.
    let receipt = p
        .submit(&envelope(&ada.name, &[&carol.name]), &mail)
        .await
        .unwrap();
    assert!(receipt.saved_to_sent);
    // A large one.
    let (id, mail) = message(
        &ada.name,
        "Subject: large\r\n",
        &"0123456789abcdef\r\n".repeat(300_000),
    );
    p.submit(&envelope(&ada.name, &[&dan.name]), &mail)
        .await
        .unwrap();
    assert_arrives(&tb, &dan, &id, &mail);
}

#[tokio::test(flavor = "multi_thread")]
async fn recipients_that_do_not_exist() {
    let Some(tb) = Testbed::get() else { return };
    let (ada, bob) = (user(&tb, "jsend"), user(&tb, "jrecv"));
    let p = provider(&tb, &ada);
    let nobody = format!("unknown-{}", bob.name);
    let (id, mail) = message(&ada.name, "Subject: some\r\n", "Hi\r\n");
    let receipt = p
        .submit(&envelope(&ada.name, &[&nobody, &bob.name]), &mail)
        .await
        .unwrap();
    assert_eq!(receipt.rejected.len(), 1);
    let rejected = &receipt.rejected[0];
    assert_eq!(
        (rejected.email.as_str(), rejected.code),
        (nobody.as_str(), Some(550))
    );
    assert!(
        rejected.message.starts_with("5.1.1"),
        "{}",
        rejected.message
    );
    assert_arrives(&tb, &bob, &id, &mail);

    let (_, mail) = message(&ada.name, "Subject: none\r\n", "Hi\r\n");
    let other = nobody.replacen("unknown", "unknown-too", 1);
    let error = p
        .submit(&envelope(&ada.name, &[&nobody, &other]), &mail)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(!error.message.contains('@') && error.detail.unwrap().starts_with("550"));
    assert_eq!(
        (
            count_of(&tb, &ada, "Drafts"),
            count_of(&tb, &ada, "Sent Items")
        ),
        (0, 1)
    );

    let error = p
        .submit(&envelope(&ada.name, &[]), &mail)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind,
        ErrorKind::Invalid,
        "the header names nobody, but it could"
    );
    let error = p
        .submit(&envelope(&ada.name, &["not an address"]), &mail)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(
        (
            count_of(&tb, &ada, "Drafts"),
            count_of(&tb, &ada, "Sent Items")
        ),
        (0, 1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn senders_and_conditions() {
    let Some(tb) = Testbed::get() else { return };
    let (ada, bob) = (user(&tb, "jsend"), user(&tb, "jrecv"));
    let p = provider(&tb, &ada);
    let submit = async |from: &str, mail_from: &str| {
        let (_, mail) = message(from, "Subject: x\r\n", "Hi\r\n");
        p.submit(&envelope(mail_from, &[&bob.name]), &mail).await
    };
    submit(&ada.name.to_uppercase(), &ada.name).await.unwrap();
    for (from, mail_from) in [
        ("somebody@else.example", ada.name.as_str()),
        (&bob.name, &bob.name),
        (&ada.name, &bob.name),
    ] {
        let error = submit(from, mail_from).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Permission, "{from}");
        assert!(!error.message.contains('@'));
    }
    let nameless = Bytes::from_static(b"Subject: x\r\n\r\nHi");
    let error = p
        .submit(&envelope(&ada.name, &[&bob.name]), &nameless)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    // More than the server takes, which is known without asking.
    let (_, huge) = message(&ada.name, "", &"x".repeat(60_000_000));
    assert_eq!(
        p.submit(&envelope(&ada.name, &[&bob.name]), &huge)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Quota
    );
    assert_eq!(
        (
            count_of(&tb, &ada, "Drafts"),
            count_of(&tb, &ada, "Sent Items")
        ),
        (0, 1)
    );

    let (_, mail) = message(&ada.name, "", "Hi\r\n");
    let env = Envelope {
        require_tls: true,
        ..envelope(&ada.name, &[&bob.name])
    };
    let can = MailSubmitter::verify(&p).await.unwrap().require_tls;
    match p.submit(&env, &mail).await {
        Ok(_) => assert!(can),
        Err(e) => assert!(!can && e.kind == ErrorKind::Unsupported, "{e}"),
    }
}

/// The mailboxes are not what they were when they were listed.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_usual_mailboxes() {
    let Some(tb) = Testbed::get() else { return };
    let (ada, bob) = (user(&tb, "jsend"), user(&tb, "jrecv"));
    let raw = Raw::new(&tb, &ada).await;
    let p = provider(&tb, &ada);
    p.list_mailboxes().await.unwrap();
    let submit = async || {
        let (id, mail) = message(&ada.name, "Subject: x\r\n", "Hi\r\n");
        let receipt = p
            .submit(&envelope(&ada.name, &[&bob.name]), &mail)
            .await
            .unwrap();
        assert_arrives(&tb, &bob, &id, &mail);
        receipt
    };
    let remove = async |name: &str| {
        let boxes = raw.mailboxes().await;
        let done = raw
            .call(
                "Mailbox/set",
                json!({ "destroy": [boxes[name]], "onDestroyRemoveEmails": true }),
            )
            .await;
        assert_eq!(done["destroyed"][0], boxes[name].as_str(), "{done}");
    };
    remove("Drafts").await;
    assert!(submit().await.saved_to_sent);
    remove("Sent Items").await;
    let receipt = submit().await;
    assert!(
        !receipt.saved_to_sent && receipt.server_id.is_none(),
        "{receipt:?}"
    );
    assert!(raw.everything().await.is_empty(), "nothing is left behind");
    let done = raw
        .call(
            "Mailbox/set",
            json!({ "create": { "s": { "name": "Out", "role": "sent" } } }),
        )
        .await;
    let sent = done["created"]["s"]["id"].as_str().unwrap().to_owned();
    p.list_mailboxes().await.unwrap();
    let receipt = submit().await;
    let all = raw.everything().await;
    assert_eq!(
        all[&receipt.server_id.unwrap()].mailboxes,
        BTreeSet::from([sent])
    );
}

/// What `submit` said about one message.
struct Attempt {
    id: String,
    cut: String,
    outcome: Result<SubmitReceipt>,
}

/// Breaks the connection at every step on the way, and then looks at what was really sent.
#[tokio::test(flavor = "multi_thread")]
async fn the_connection_breaks_while_sending() {
    let Some(tb) = Testbed::get() else { return };
    let (ada, bob) = (user(&tb, "jcut"), tb.user_on(Server::Full, "jcutrecv"));
    let lag = Lag::to((tb.host(), tb.jmap().https_any_port));
    let url = format!("https://{}:{}/jmap/session", tb.host(), lag.port());
    let fresh = || {
        JmapProvider::new(
            net_with(&tb, Duration::from_secs(5)),
            url.clone(),
            ada.name.clone(),
            password(&ada),
        )
    };
    let send = async |p: &JmapProvider, cut: String| {
        let (id, mail) = message(&ada.name, "Subject: cut\r\n", &"Some text.\r\n".repeat(100));
        let outcome = p.submit(&envelope(&ada.name, &[&bob.name]), &mail).await;
        Attempt { id, cut, outcome }
    };
    let whole = [Side::Client, Side::Server].map(|side| (side, lag.bytes(side)));
    let mut all = vec![send(&fresh(), "nowhere".into()).await];
    assert!(all[0].outcome.is_ok(), "{:?}", all[0].outcome);
    for (side, before) in whole {
        // All of it goes over two connections, and faults count for each of them.
        let step = (lag.bytes(side) - before) / 50;
        for n in 0.. {
            let fault = Fault::after_bytes(side, n * step);
            lag.inject(if n % 3 == 0 { fault.reset() } else { fault });
            let fired = lag.fired();
            all.push(send(&fresh(), format!("{side:?} {}", n * step)).await);
            lag.clear_faults();
            if lag.fired() == fired {
                break;
            }
        }
    }
    // The same with a provider whose connections have been open for a while.
    let p = fresh();
    p.list_mailboxes().await.unwrap();
    all.push(send(&p, "nowhere".into()).await);
    for side in [Side::Client, Side::Server] {
        for at in (0..4000).step_by(400) {
            lag.inject(Fault::after_bytes(side, at));
            all.push(send(&p, format!("open, {side:?} {at}")).await);
            lag.clear_faults();
            // The provider can be used as if nothing had happened.
            all.push(send(&p, "nowhere".into()).await);
            assert!(all.last().unwrap().outcome.is_ok());
        }
    }
    // Everything that is on its way arrives before this one, or a little later.
    let last = all.last().unwrap().id.clone();
    let mut inbox = tb.imap(&bob);
    wait_until(Duration::from_secs(20), "the last message arrives", || {
        (!arrived(&mut inbox, "INBOX", &last).is_empty()).then_some(())
    });
    tokio::time::sleep(Duration::from_secs(1)).await;

    let ids = |imap: &mut Imap, folder: &str| -> Vec<String> {
        imap.messages(folder)
            .into_iter()
            .filter_map(|m| m.message_id)
            .collect()
    };
    let received = ids(&mut inbox, "INBOX");
    let (sent, drafts) = (
        ids(&mut tb.imap(&ada), "Sent Items"),
        ids(&mut tb.imap(&ada), "Drafts"),
    );
    let count = |ids: &[String], id: &str| ids.iter().filter(|i| *i == id).count();
    let mut seen = [0; 4];
    for Attempt { id, cut, outcome } in &all {
        let (received, sent, draft) = (count(&received, id), count(&sent, id), count(&drafts, id));
        match outcome {
            Ok(receipt) => {
                assert_eq!(
                    (received, sent, draft),
                    (1, usize::from(receipt.saved_to_sent), 0),
                    "{cut}: {receipt:?}"
                );
                seen[0] += 1;
            }
            Err(e) if e.kind == ErrorKind::Uncertain => {
                assert!(
                    received <= 1 && sent == received,
                    "{cut}: received {received}, sent {sent}"
                );
                seen[1 + received] += 1;
            }
            Err(e) => {
                assert!(e.is_transient(), "{cut}: {e}");
                assert_eq!((received, sent, draft), (0, 0, 0), "{cut}: {e}");
                seen[3] += 1;
            }
        }
    }
    println!(
        "{} times, connection broken {} times: sent {}, uncertain but not sent {}, uncertain and sent {}, not sent {}",
        all.len(),
        lag.fired(),
        seen[0],
        seen[1],
        seen[2],
        seen[3]
    );
    assert!(
        seen[0] > 0 && seen[2] > 0 && seen[3] > 0,
        "not every step was hit: {seen:?}"
    );
    // Uncertainty is confined to a single request.
    assert!(seen[1] + seen[2] < lag.fired() / 2, "{seen:?}");
}
