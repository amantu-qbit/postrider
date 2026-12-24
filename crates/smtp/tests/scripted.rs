//! Against a server that misbehaves in every way that comes to mind. What counts is always the
//! same: does the outcome that is reported agree with what the server has accepted?

mod common;

use base64::Engine as _;
use bytes::Bytes;
use common::{ALL, Dice, Mail, Odd, Smtpd, Source, Tokens, plain, without};
use pr_net::{NetContext, NetOptions};
use pr_smtp::SmtpSubmitter;
use pr_types::{
    Credential, Envelope, ErrorKind, MailSubmitter, MessageSource, Result, ServerConfig,
    StaticCredential, SubmitReceipt, TlsMode,
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

const SMALL: &[u8] = b"Subject: x\r\n\r\n.\r\n..two\r\nend\r\n";

/// Three chunks: one complete, the rest, and what is held back for the end.
fn large() -> Vec<u8> {
    let mut message = b"Subject: large\r\n\r\n".to_vec();
    for n in 0..30_000 {
        message.extend_from_slice(format!(".{n} 0123456789 0123456789 0123456789\r\n").as_bytes());
    }
    message
}

fn net() -> NetContext {
    NetContext::new(NetOptions::default()).unwrap()
}

fn submitter(port: u16) -> SmtpSubmitter {
    let password = Credential::Password("good".into());
    let credentials = Arc::new(StaticCredential(password));
    SmtpSubmitter::new(net(), plain(port, "me"), credentials)
}

fn envelope(to: &[&str]) -> Envelope {
    Envelope {
        mail_from: "me@example.org".into(),
        rcpt_to: to.iter().map(|t| (*t).to_owned()).collect(),
        require_tls: false,
    }
}

async fn send(smtp: &SmtpSubmitter, message: &[u8]) -> Result<SubmitReceipt> {
    let message = Bytes::copy_from_slice(message);
    smtp.submit(&envelope(&["you@example.org"]), &message).await
}

fn kind<T>(outcome: &Result<T>) -> Option<ErrorKind> {
    outcome.as_ref().err().map(|e| e.kind)
}

#[tokio::test]
async fn the_message_arrives_as_it_is_whatever_the_server_can_do() {
    let mut sets = vec![
        ALL.to_vec(),
        vec!["AUTH PLAIN"],
        vec!["AUTH=PLAIN", "CHUNKING"],
    ];
    sets.extend(
        ALL.iter()
            .filter(|e| !e.starts_with("AUTH"))
            .map(|e| without(e)),
    );
    for extensions in sets {
        for message in [SMALL.to_vec(), large()] {
            let (server, port) = Smtpd::new(&extensions).listen().await;
            let receipt = send(&submitter(port), &message).await.unwrap();
            assert!(receipt.rejected.is_empty() && !receipt.saved_to_sent);
            assert!(receipt.server_id.unwrap().starts_with("ABC"));
            let accepted = server.accepted();
            assert_eq!(accepted.len(), 1);
            assert_eq!(accepted[0].to, ["<you@example.org>"]);
            assert!(accepted[0].data == message, "{extensions:?}");
            let size = format!("SIZE={}", message.len());
            let offered = extensions.iter().any(|e| e.starts_with("SIZE"));
            assert_eq!(accepted[0].from.contains(&size), offered);
            assert!(
                !accepted[0].from.contains("8BITMIME"),
                "only when it is needed"
            );
        }
    }
}

#[tokio::test]
async fn what_the_server_says_may_arrive_in_pieces() {
    for extensions in [ALL.to_vec(), without("CHUNKING")] {
        let mut server = Smtpd::new(&extensions);
        server.split = true;
        let (server, port) = server.listen().await;
        let to = envelope(&["a@example.org", "nobody@example.org", "b@example.org"]);
        let message = Bytes::from_static(SMALL);
        let receipt = submitter(port).submit(&to, &message).await.unwrap();
        assert_eq!(receipt.rejected.len(), 1);
        assert_eq!(
            server.accepted()[0].to,
            ["<a@example.org>", "<b@example.org>"]
        );
    }
}

/// Everything that can go wrong, at every point where it can.
#[tokio::test]
async fn the_outcome_is_the_truth_whatever_happens() {
    let long = format!("250 {}", "x".repeat(20_000));
    let answers = [
        Odd::Vanish,
        Odd::Last(String::new()),
        Odd::Last("4".into()),
        Odd::Last("250-half of\r\n".into()),
        Odd::Last("421 4.3.2 shutting down\r\n".into()),
        Odd::Last("550 5.7.1 no\r\n".into()),
        Odd::Say("451 4.3.0 later\r\n".into()),
        Odd::Say("554 5.7.1 never\r\n".into()),
        Odd::Say("500 what?\r\n".into()),
        Odd::Say("354 go on\r\n".into()),
        Odd::Say("220 again\r\n".into()),
        Odd::Say("250-yes\r\n550 no\r\n".into()),
        Odd::Say("HTTP/1.1 400 Bad Request\r\n\r\n".into()),
        Odd::Say("\r\n".into()),
        Odd::Say("\0\0\0\r\n".into()),
        Odd::Say(long),
    ];
    let large = large();
    let mut outcomes = std::collections::BTreeMap::new();
    for extensions in [ALL.to_vec(), without("CHUNKING"), without("PIPELINING")] {
        for when in [
            "greeting", "EHLO", "AUTH", "MAIL", "RCPT", "DATA", "BDAT", "end",
        ] {
            for odd in &answers {
                for message in [SMALL, &large] {
                    let is_chunked = extensions.contains(&"CHUNKING");
                    let is_large = message.len() > 100_000;
                    // The size matters only once the message is on its way. A small one has a
                    // single chunk, which is the end.
                    let relevant = match when {
                        "DATA" => !is_chunked,
                        "BDAT" => is_chunked && is_large,
                        "end" => true,
                        _ => !is_large,
                    };
                    if !relevant {
                        continue;
                    }
                    let server = Smtpd::new(&extensions).odd(when, odd.clone());
                    let (server, port) = server.listen().await;
                    let outcome = send(&submitter(port), message).await;
                    let accepted = server.accepted().len();
                    let context = format!("{when} {odd:?} {extensions:?}: {outcome:?}");
                    match kind(&outcome) {
                        None => assert_eq!(accepted, 1, "{context}"),
                        Some(ErrorKind::Uncertain) => assert_eq!(when, "end", "{context}"),
                        Some(_) => assert_eq!(accepted, 0, "{context}"),
                    }
                    if when == "end" && accepted == 1 {
                        let clear = matches!(odd, Odd::Say(s) if s.starts_with("220"));
                        let expected = (!clear).then_some(ErrorKind::Uncertain);
                        assert_eq!(kind(&outcome), expected, "{context}");
                    }
                    if accepted == 1 {
                        assert!(server.accepted()[0].data == message);
                    }
                    *outcomes
                        .entry(kind(&outcome).map(|k| format!("{k:?}")))
                        .or_insert(0) += 1;
                }
            }
        }
    }
    // The test is worth nothing if everything ends the same way.
    assert!(outcomes.len() >= 6, "{outcomes:?}");
}

#[tokio::test]
async fn several_messages_share_a_connection() {
    let (server, port) = Smtpd::new(&ALL).listen().await;
    let smtp = submitter(port);
    let caps = smtp.verify().await.unwrap();
    assert_eq!((caps.max_size, caps.require_tls), (Some(50_000_000), true));
    assert!(!server.commands().contains(&"MAIL".to_owned()));
    for _ in 0..3 {
        send(&smtp, SMALL).await.unwrap();
    }
    assert_eq!(server.accepted().len(), 3);
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
    let sign_ins = server.commands().iter().filter(|c| *c == "AUTH").count();
    assert_eq!(sign_ins, 1);
}

#[tokio::test]
async fn overlapping_submissions_do_not_disturb_each_other() {
    let (server, port) = Smtpd::new(&ALL).listen().await;
    let smtp = Arc::new(submitter(port));
    let tasks: Vec<_> = (0..20)
        .map(|n| {
            let smtp = smtp.clone();
            tokio::spawn(async move {
                let message = format!("Subject: {n}\r\n\r\n{n}\r\n");
                send(&smtp, message.as_bytes()).await
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let mut accepted: Vec<Vec<u8>> = server.accepted().into_iter().map(|m| m.data).collect();
    accepted.sort();
    accepted.dedup();
    assert_eq!(accepted.len(), 20);
}

#[tokio::test]
async fn a_kept_connection_that_has_died_is_replaced() {
    for odd in [
        Odd::Vanish,
        Odd::Last("421 4.4.2 timeout exceeded\r\n".into()),
        Odd::Last("421 4.7.0 too many messages in this session\r\n".into()),
        Odd::Say("garbage\r\n".into()),
    ] {
        for when in ["MAIL", "RCPT"] {
            let server = Smtpd::new(&ALL).odd_on(0, when, odd.clone());
            let (server, port) = server.listen().await;
            let smtp = submitter(port);
            smtp.verify().await.unwrap();
            send(&smtp, SMALL).await.unwrap();
            assert_eq!(server.accepted().len(), 1);
            assert_eq!(server.connections.load(Ordering::SeqCst), 2);
        }
    }
}

#[tokio::test]
async fn nothing_is_tried_again_once_the_message_may_have_been_accepted() {
    for extensions in [ALL.to_vec(), without("CHUNKING")] {
        let server = Smtpd::new(&extensions).odd("end", Odd::Vanish);
        let (server, port) = server.listen().await;
        let smtp = submitter(port);
        smtp.verify().await.unwrap();
        assert_eq!(kind(&send(&smtp, SMALL).await), Some(ErrorKind::Uncertain));
        assert_eq!(server.accepted().len(), 1);
        assert_eq!(server.connections.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn a_server_that_only_pretends_to_know_bdat_gets_data() {
    for (when, message) in [("BDAT", large()), ("end", SMALL.to_vec())] {
        for code in [500, 502, 503, 504] {
            let odd = Odd::Last(format!("{code} 5.5.1 command not recognized\r\n"));
            let server = Smtpd::new(&ALL).odd_on(0, when, odd);
            let (server, port) = server.listen().await;
            let smtp = submitter(port);
            send(&smtp, &message).await.unwrap();
            send(&smtp, SMALL).await.unwrap();
            let commands = server.commands();
            let count = |command: &str| commands.iter().filter(|c| *c == command).count();
            assert_eq!(count("DATA"), 2, "it is remembered");
            assert_eq!(server.accepted().last().unwrap().data, SMALL);
        }
    }
    // The same with a connection that breaks: not again at once, but differently next time.
    let server = Smtpd::new(&ALL).odd_on(0, "BDAT", Odd::Vanish);
    let (server, port) = server.listen().await;
    let smtp = submitter(port);
    assert_eq!(kind(&send(&smtp, &large()).await), Some(ErrorKind::Network));
    send(&smtp, SMALL).await.unwrap();
    assert!(server.commands().contains(&"DATA".to_owned()));
    assert_eq!(server.accepted().len(), 1);
}

#[tokio::test]
async fn an_expired_token_is_renewed_once() {
    let (server, port) = Smtpd::new(&ALL).listen().await;
    let attempt = async |tokens: &[&'static str]| {
        let tokens = Tokens::new(tokens);
        let smtp = SmtpSubmitter::new(net(), plain(port, "me"), tokens.clone());
        let before = server.connections.load(Ordering::SeqCst);
        let outcome = send(&smtp, SMALL).await;
        let connections = server.connections.load(Ordering::SeqCst) - before;
        (
            kind(&outcome),
            connections,
            tokens.at.load(Ordering::SeqCst),
        )
    };
    assert_eq!(attempt(&["good"]).await, (None, 1, 0));
    assert_eq!(attempt(&["old", "good"]).await, (None, 2, 1));
    let auth = Some(ErrorKind::Auth);
    assert_eq!(attempt(&["old", "older", "good"]).await, (auth, 2, 1));
    assert_eq!(attempt(&["old"]).await, (auth, 1, 1), "there is no other");
    assert_eq!(server.accepted().len(), 2);
}

#[tokio::test]
async fn a_wrong_password_is_tried_once() {
    let (server, port) = Smtpd::new(&ALL).listen().await;
    let wrong = StaticCredential(Credential::Password("bad".into()));
    let smtp = SmtpSubmitter::new(net(), plain(port, "me"), Arc::new(wrong));
    let e = smtp.verify().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert_eq!(e.detail.as_deref(), Some("535 5.7.8 go away"));
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn what_does_not_fit_into_the_command_line_follows_separately() {
    let long: &'static str = Box::leak("t".repeat(1500).into_boxed_str());
    for (token, inline) in [("short", true), (long, false)] {
        let (server, port) = Smtpd::new(&ALL).listen().await;
        let smtp = SmtpSubmitter::new(net(), plain(port, "me"), Tokens::new(&[token]));
        let _ = smtp.verify().await;
        let seen = server.seen.lock().unwrap().clone();
        let auth = seen.iter().find(|l| l.starts_with("AUTH")).unwrap();
        assert_eq!(auth != "AUTH XOAUTH2", inline);
        assert!(auth.len() <= 510);
    }
}

#[tokio::test]
async fn some_recipients_are_rejected() {
    for extensions in [ALL.to_vec(), without("CHUNKING"), without("PIPELINING")] {
        let (server, port) = Smtpd::new(&extensions).listen().await;
        let smtp = submitter(port);
        let to = ["a@example.org", "Nobody <x>"];
        let outcome = smtp
            .submit(&envelope(&to), &Bytes::from_static(SMALL))
            .await;
        assert_eq!(kind(&outcome), Some(ErrorKind::Invalid));
        assert_eq!(server.connections.load(Ordering::SeqCst), 0);

        let to = envelope(&[
            "a@example.org",
            "nobody@example.org",
            "a@Example.ORG",
            "b@example.org",
        ]);
        let receipt = smtp.submit(&to, &Bytes::from_static(SMALL)).await.unwrap();
        assert_eq!(receipt.rejected.len(), 1);
        let rejected = &receipt.rejected[0];
        assert_eq!(rejected.email, "nobody@example.org");
        assert_eq!(
            (rejected.code, rejected.message.as_str()),
            (Some(550), "no such user")
        );
        assert_eq!(
            server.accepted()[0].to,
            ["<a@example.org>", "<b@example.org>"]
        );

        let to = envelope(&["nobody@example.org", "nobody2@example.org"]);
        let outcome = smtp.submit(&to, &Bytes::from_static(SMALL)).await;
        assert_eq!(kind(&outcome), Some(ErrorKind::NotFound));
        assert_eq!(server.accepted().len(), 1);
        let data = server
            .commands()
            .iter()
            .filter(|c| *c == "DATA" || *c == "BDAT")
            .count();
        assert_eq!(data, 1, "no data without a recipient");
    }
}

#[tokio::test]
async fn one_who_may_get_it_later_decides_whether_to_try_again() {
    let mut server = Smtpd::new(&ALL);
    server.odd = vec![
        (
            "RCPT TO:<LATER",
            Odd::Say("450 4.2.0 Greylisted, try again in 90 seconds\r\n".into()),
            None,
        ),
        ("RCPT TO:<GONE", Odd::Say("550 5.1.1 gone\r\n".into()), None),
    ];
    let (server, port) = server.listen().await;
    let smtp = submitter(port);
    for to in [
        ["later@x.test", "gone@x.test"],
        ["gone@x.test", "later@x.test"],
    ] {
        let e = smtp
            .submit(&envelope(&to), &Bytes::from_static(SMALL))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::RateLimited);
        assert_eq!(e.retry_after, Some(Duration::from_secs(90)));
    }
    assert!(server.accepted().is_empty());
}

#[tokio::test]
async fn what_the_server_cannot_do_is_found_out_before_anything_is_sent() {
    let utf8 = "Subject: ü\r\n\r\nx\r\n".as_bytes();
    let eight_bit = "Subject: x\r\n\r\nü\r\n".as_bytes();
    let big = vec![b'x'; 2_000_000];
    let small_server = [&["SIZE 1000000"], without("SIZE 50000000").as_slice()].concat();
    let secret = Envelope {
        require_tls: true,
        ..envelope(&["you@example.org"])
    };
    let special = envelope(&["jürgen@example.org"]);
    for (message, envelope, extensions, expected) in [
        (
            big.as_slice(),
            envelope(&["a@x.test"]),
            small_server,
            ErrorKind::Quota,
        ),
        (SMALL, secret, without("REQUIRETLS"), ErrorKind::Unsupported),
        (SMALL, special, without("SMTPUTF8"), ErrorKind::Unsupported),
        (
            utf8,
            envelope(&["a@x.test"]),
            without("SMTPUTF8"),
            ErrorKind::Unsupported,
        ),
        (
            eight_bit,
            envelope(&["a@x.test"]),
            without("8BITMIME"),
            ErrorKind::Unsupported,
        ),
    ] {
        let (server, port) = Smtpd::new(&extensions).listen().await;
        let source = Bytes::copy_from_slice(message);
        let e = submitter(port)
            .submit(&envelope, &source)
            .await
            .unwrap_err();
        assert_eq!(e.kind, expected);
        assert!(!server.commands().contains(&"MAIL".to_owned()));

        // With everything offered, the server is told what to expect.
        let (server, port) = Smtpd::new(&ALL).listen().await;
        submitter(port).submit(&envelope, &source).await.unwrap();
        let from = server.accepted()[0].from.clone();
        assert_eq!(from.contains("REQUIRETLS"), envelope.require_tls);
        assert_eq!(
            from.contains("SMTPUTF8"),
            message == utf8
                || expected == ErrorKind::Unsupported && message == SMALL && !envelope.require_tls
        );
        assert_eq!(from.contains("BODY=8BITMIME"), !message.is_ascii());
    }
}

#[tokio::test]
async fn international_domains_need_nothing_special() {
    let (server, port) = Smtpd::new(&["AUTH PLAIN"]).listen().await;
    let to = envelope(&["a@bücher.example"]);
    submitter(port)
        .submit(&to, &Bytes::from_static(SMALL))
        .await
        .unwrap();
    assert_eq!(server.accepted()[0].to, ["<a@xn--bcher-kva.example>"]);
}

/// A source that lies on the second reading only, when half of the message is with the server.
struct Changing(Source, Source, std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl MessageSource for Changing {
    fn len(&self) -> u64 {
        self.0.len()
    }
    async fn open(&self) -> Result<Box<dyn tokio::io::AsyncRead + Send + Unpin>> {
        match self.2.swap(true, Ordering::SeqCst) {
            false => self.0.open().await,
            true => self.1.open().await,
        }
    }
}

#[tokio::test]
async fn a_message_that_is_not_what_it_was_reaches_nobody() {
    for message in [SMALL.to_vec(), large()] {
        let good = Source::new(&message);
        let mut short = good.clone();
        short.data.truncate(message.len() - 1);
        let mut long = good.clone();
        long.data.push(b'\n');
        let broken = Source {
            fails_at: Some(message.len() - 5),
            ..good.clone()
        };
        for (bad, expected) in [
            (short, ErrorKind::Invalid),
            (long, ErrorKind::Invalid),
            (broken, ErrorKind::Storage),
        ] {
            for extensions in [ALL.to_vec(), without("CHUNKING")] {
                let (server, port) = Smtpd::new(&extensions).listen().await;
                let smtp = submitter(port);
                let to = envelope(&["you@example.org"]);
                let e = smtp.submit(&to, &bad).await.unwrap_err();
                assert_eq!(e.kind, expected);
                assert_eq!(
                    server.connections.load(Ordering::SeqCst),
                    0,
                    "noticed at once"
                );

                let changing = Changing(good.clone(), bad.clone(), false.into());
                let e = smtp.submit(&to, &changing).await.unwrap_err();
                assert_eq!(e.kind, expected);
                // The connection is gone, so the server knows by now that nothing follows.
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert!(server.accepted().is_empty());
                smtp.submit(&to, &good).await.unwrap();
                assert_eq!(server.accepted().len(), 1);
            }
        }
    }
}

#[tokio::test]
async fn the_submitter_survives_being_interrupted_anywhere() {
    let mut dice = Dice(9);
    let message = large();
    for extensions in [ALL.to_vec(), without("CHUNKING")] {
        let (server, port) = Smtpd::new(&extensions).listen().await;
        let smtp = submitter(port);
        let mut finished = 0;
        for _ in 0..60 {
            let patience = Duration::from_micros(dice.below(30_000) as u64);
            if let Ok(outcome) = tokio::time::timeout(patience, send(&smtp, &message)).await {
                outcome.unwrap();
                finished += 1;
            }
        }
        send(&smtp, &message).await.unwrap();
        let accepted = server.accepted();
        assert!(accepted.len() > finished && accepted.len() <= 61);
        let whole = |m: &Mail| m.data == message;
        assert!(accepted.iter().all(whole), "nothing but complete messages");
    }
}

#[tokio::test]
async fn starttls_succeeds_or_fails() {
    let attempt = async |server: Smtpd| {
        let (server, port) = server.listen().await;
        let config = ServerConfig {
            tls: TlsMode::StartTls,
            ..plain(port, "me")
        };
        let password = StaticCredential(Credential::Password("good".into()));
        let smtp = SmtpSubmitter::new(net(), config, Arc::new(password));
        let e = smtp.verify().await.unwrap_err();
        let commands = server.commands();
        assert!(
            commands
                .iter()
                .all(|c| ["EHLO", "HELO", "STARTTLS", "QUIT"].contains(&c.as_str())),
            "nothing else in the clear: {commands:?}"
        );
        e.kind
    };
    let offers = ["STARTTLS", "AUTH PLAIN"];
    assert_eq!(
        attempt(Smtpd::new(&["AUTH PLAIN"])).await,
        ErrorKind::TlsRequired
    );
    assert_eq!(
        attempt(Smtpd::new(&[]).say("EHLO", "502 no\r\n")).await,
        ErrorKind::TlsRequired
    );
    for refusal in [
        "454 4.7.0 TLS not available\r\n",
        "500 what\r\n",
        "250 sure\r\n",
    ] {
        let server = Smtpd::new(&offers).say("STARTTLS", refusal);
        assert_eq!(attempt(server).await, ErrorKind::TlsRequired);
    }
    // Somebody on the way adds an answer that would be read as coming from the encrypted side.
    let injected = "220 go\r\n250-test\r\n250 AUTH PLAIN\r\n";
    let server = Smtpd::new(&offers).say("STARTTLS", injected);
    assert_eq!(attempt(server).await, ErrorKind::Protocol);
    // The server agrees, and then does not speak TLS.
    let server = Smtpd::new(&offers).say("STARTTLS", "220 go\r\n");
    assert!(attempt(server).await != ErrorKind::Internal);
}

#[tokio::test]
async fn old_servers_and_servers_without_sign_in() {
    let (server, port) = Smtpd::new(&[]).say("EHLO", "500 what?\r\n").listen().await;
    let nobody = StaticCredential(Credential::Password("".into()));
    let smtp = SmtpSubmitter::new(net(), plain(port, ""), Arc::new(nobody));
    send(&smtp, SMALL).await.unwrap();
    assert_eq!(server.accepted()[0].from, "<me@example.org>");
    assert!(server.commands().contains(&"HELO".to_owned()));
    // With a user name there has to be a way to sign in.
    let e = submitter(port).verify().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
}

#[tokio::test]
async fn we_do_not_say_who_or_where_we_are() {
    let (server, port) = Smtpd::new(&ALL).listen().await;
    submitter(port).verify().await.unwrap();
    assert_eq!(server.seen.lock().unwrap()[0], "EHLO [127.0.0.1]");
}

#[tokio::test]
async fn errors_and_logs_keep_what_the_server_said_apart() {
    let said = "550 5.7.1 <secret@example.org> has \"private words\"\r\n";
    let (_, port) = Smtpd::new(&ALL).say("MAIL", said).listen().await;
    let e = send(&submitter(port), SMALL).await.unwrap_err();
    for text in [e.message.clone(), format!("{e:?}"), format!("{e}")] {
        assert!(!text.contains("secret") && !text.contains("private"));
    }
    assert!(e.detail.unwrap().contains("private words"));
}

#[test]
fn the_password_is_what_plain_says_it_is() {
    // Guards the small server above against accepting everything.
    let plain = base64::engine::general_purpose::STANDARD.encode("\0me\0good");
    assert_eq!(plain, "AG1lAGdvb2Q=");
}
