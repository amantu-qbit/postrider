//! Against real servers: Postfix and Stalwart. What arrived is read from the recipient's mailbox by
//! an independent client.

mod common;

use bytes::Bytes;
use common::Dice;
use pr_net::{NetContext, NetOptions};
use pr_smtp::SmtpSubmitter;
use pr_testbed::{
    Server, Testbed, User,
    lag::{Fault, Lag, Side},
    wait_until,
};
use pr_types::{
    AuthMethod, Credential, CredentialSource, Envelope, ErrorKind, MailSubmitter, Result,
    ServerConfig, StaticCredential, TlsMode,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinSet;

fn net(tb: &Testbed) -> NetContext {
    NetContext::new(NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..NetOptions::default()
    })
    .unwrap()
}

fn config(user: &User, port: u16, tls: TlsMode, auth: AuthMethod) -> ServerConfig {
    ServerConfig {
        host: "localhost".into(),
        port,
        tls,
        username: user.name.clone(),
        auth,
    }
}

fn submitter(tb: &Testbed, user: &User, port: u16, tls: TlsMode) -> SmtpSubmitter {
    let config = config(user, port, tls, AuthMethod::Auto);
    SmtpSubmitter::new(net(tb), config, password(user))
}

fn password(user: &User) -> Arc<dyn CredentialSource> {
    let password = Credential::Password(user.password.as_str().into());
    Arc::new(StaticCredential(password))
}

fn envelope(from: &User, to: &[&str]) -> Envelope {
    Envelope {
        mail_from: from.name.clone(),
        rcpt_to: to.iter().map(|t| (*t).to_owned()).collect(),
        require_tls: false,
    }
}

/// A message with a header that no server feels obliged to complete.
fn message(id: &str, body: &[u8]) -> Bytes {
    let header = format!(
        "Date: Wed, 23 Dec 2026 10:00:00 +0000\r\nFrom: a@example.org\r\nTo: b@example.org\r\n\
         Subject: {id}\r\nMessage-ID: <{id}@example.org>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n"
    );
    [header.as_bytes(), body].concat().into()
}

/// How often each message is in the inbox, by the name `message` gave it.
fn arrived(tb: &Testbed, user: &User) -> BTreeMap<String, usize> {
    let mut arrived = BTreeMap::new();
    for message in tb.imap(user).messages("INBOX") {
        let id = message.message_id.unwrap_or_default();
        let id = id.trim_end_matches("@example.org").to_owned();
        *arrived.entry(id).or_default() += 1;
    }
    arrived
}

fn wait_for(tb: &Testbed, user: &User, id: &str) {
    wait_until(Duration::from_secs(20), "a message to arrive", || {
        arrived(tb, user).contains_key(id).then_some(())
    });
}

/// The complete messages in the inbox, without what the servers put in front.
fn contents(tb: &Testbed, user: &User) -> BTreeMap<String, Vec<u8>> {
    let mut imap = tb.imap(user);
    let messages = imap.messages("INBOX");
    let mut contents = BTreeMap::new();
    for message in messages {
        let raw = imap.raw("INBOX", message.uid);
        let start = raw
            .windows(8)
            .position(|w| w == b"\r\nDate: ")
            .map_or(0, |at| at + 2);
        let id = message.message_id.unwrap_or_default();
        contents.insert(
            id.trim_end_matches("@example.org").to_owned(),
            raw[start..].to_vec(),
        );
    }
    contents
}

#[tokio::test(flavor = "multi_thread")]
async fn every_way_to_sign_in() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-auth");
    let (tls, starttls) = (tb.postfix().submissions, tb.postfix().submission);
    let mut sent = Vec::new();
    for (n, auth) in [
        AuthMethod::Auto,
        AuthMethod::Plain,
        AuthMethod::Login,
        AuthMethod::CramMd5,
        AuthMethod::ScramSha1,
        AuthMethod::ScramSha256,
        AuthMethod::OAuth2,
    ]
    .into_iter()
    .enumerate()
    {
        for (port, mode) in [(tls, TlsMode::Implicit), (starttls, TlsMode::StartTls)] {
            let credentials = match auth {
                AuthMethod::OAuth2 => {
                    let token = tb.access_token(&user, Duration::from_secs(60));
                    Arc::new(StaticCredential(Credential::Bearer(token.into())))
                }
                _ => password(&user),
            };
            let smtp = SmtpSubmitter::new(net(&tb), config(&user, port, mode, auth), credentials);
            let caps = smtp.verify().await.unwrap();
            assert_eq!(caps.max_size, Some(tb.postfix().size_limit));
            let id = format!("auth-{n}-{port}");
            let to = envelope(&user, &[&user.name]);
            let receipt = smtp.submit(&to, &message(&id, b"x\r\n")).await.unwrap();
            assert!(receipt.server_id.is_some() && !receipt.saved_to_sent);
            sent.push(id);
        }
    }
    for id in &sent {
        wait_for(&tb, &user, id);
    }
    assert!(arrived(&tb, &user).values().all(|n| *n == 1));

    let mut imap = tb.imap(&user);
    let uid = imap.uids("INBOX")[0];
    let raw = String::from_utf8(imap.raw("INBOX", uid)).unwrap();
    assert!(raw.contains("from [127.0.0.1] ("), "{raw}");
    assert!(raw.contains("ESMTPSA"), "encrypted and signed in");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_passwords_and_missing_mechanisms() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-wrong");
    let other = tb.user_on(Server::Stalwart, "smtp-wrong");
    for (user, port) in [
        (&user, tb.postfix().submissions),
        (&other, tb.submission(Server::Stalwart).submissions),
    ] {
        for auth in [AuthMethod::Auto, AuthMethod::Plain, AuthMethod::ScramSha256] {
            let wrong = Arc::new(StaticCredential(Credential::Password("wrong".into())));
            let config = config(user, port, TlsMode::Implicit, auth);
            let smtp = SmtpSubmitter::new(net(&tb), config, wrong);
            let e = smtp.verify().await.unwrap_err();
            let has_none = user.server == Server::Stalwart && auth == AuthMethod::ScramSha256;
            let expected = if has_none {
                ErrorKind::Unsupported
            } else {
                ErrorKind::Auth
            };
            assert_eq!(e.kind, expected);
            assert_eq!(e.detail.is_some(), !has_none);
        }
    }
}

/// Renews a token the way the engine does.
struct Renewing<'a>(&'a Testbed, User, Mutex<bool>);

#[async_trait::async_trait]
impl CredentialSource for Renewing<'_> {
    async fn credential(&self) -> Result<Credential> {
        let lifetime = if *self.2.lock().unwrap() { 60 } else { 0 };
        let token = self.0.access_token(&self.1, Duration::from_secs(lifetime));
        Ok(Credential::Bearer(token.into()))
    }
    async fn invalidate(&self) {
        *self.2.lock().unwrap() = true;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_token_is_renewed() {
    let Some(tb) = Testbed::get() else { return };
    let tb: &'static Testbed = Box::leak(Box::new(tb));
    let user = tb.user("smtp-oauth");
    let config = config(
        &user,
        tb.postfix().submission,
        TlsMode::StartTls,
        AuthMethod::Auto,
    );
    let credentials = Arc::new(Renewing(
        tb,
        tb.named_user(user.server, user.local()),
        false.into(),
    ));
    let smtp = SmtpSubmitter::new(net(tb), config, credentials);
    let to = envelope(&user, &[&user.name]);
    smtp.submit(&to, &message("renewed", b"x\r\n"))
        .await
        .unwrap();
    wait_for(tb, &user, "renewed");
}

/// Bodies made of everything that has a meaning in SMTP.
fn random_body(dice: &mut Dice) -> Vec<u8> {
    const PIECES: [&str; 14] = [
        ".",
        "..",
        "\r\n",
        "\n",
        "\r",
        "\r\n.\r\n",
        "\n.\n",
        "\r.\r",
        "QUIT\r\n",
        " ",
        "ü",
        "x",
        "BDAT 5 LAST\r\n",
        "=",
    ];
    let mut body = Vec::new();
    for _ in 0..dice.below(40) {
        body.extend_from_slice(PIECES[dice.below(PIECES.len())].as_bytes());
    }
    // Servers may cut longer lines (RFC 5321, 4.5.3.1.6).
    body.extend(std::iter::repeat_n(b'y', dice.below(900)));
    body
}

fn with_line_ends(message: &[u8]) -> Vec<u8> {
    let text = String::from_utf8(message.to_vec()).unwrap();
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let lines: String = text.split('\n').map(|l| format!("{l}\r\n")).collect();
    lines.into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn bodies_arrive_as_they_were_sent() {
    let Some(tb) = Testbed::get() else { return };
    // Stalwart passes its mail on to Postfix, so both deliver to a mailbox where we can look.
    let sender = tb.user_on(Server::Stalwart, "smtp-bodies");
    let user = tb.user("smtp-bodies");
    let mut dice = Dice(42);
    let mut sent = BTreeMap::new();
    for (name, from, port) in [
        ("postfix", &user, tb.postfix().submissions),
        (
            "stalwart",
            &sender,
            tb.submission(Server::Stalwart).submissions,
        ),
    ] {
        let smtp = submitter(&tb, from, port, TlsMode::Implicit);
        for n in 0..60 {
            let id = format!("{name}-{n}");
            let message = message(&id, &random_body(&mut dice));
            smtp.submit(&envelope(from, &[&user.name]), &message)
                .await
                .unwrap();
            sent.insert(id, with_line_ends(&message));
        }
    }
    for id in sent.keys() {
        wait_for(&tb, &user, id);
    }
    let contents = contents(&tb, &user);
    assert_eq!(contents.len(), sent.len());
    for (id, expected) in sent {
        let got = &contents[&id];
        assert!(
            *got == expected,
            "{id}:\n{}\n{}",
            got.escape_ascii(),
            expected.escape_ascii()
        );
    }
}

/// The same through DATA, by way of a proxy that hides BDAT.
#[tokio::test(flavor = "multi_thread")]
async fn bodies_arrive_as_they_were_sent_with_data() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-data");
    let port = hide(tb.postfix().plain, "CHUNKING").await;
    let smtp = submitter(&tb, &user, port, TlsMode::None);
    let mut dice = Dice(43);
    let mut sent = BTreeMap::new();
    for n in 0..60 {
        let id = format!("data-{n}");
        let message = message(&id, &random_body(&mut dice));
        smtp.submit(&envelope(&user, &[&user.name]), &message)
            .await
            .unwrap();
        sent.insert(id, with_line_ends(&message));
    }
    for id in sent.keys() {
        wait_for(&tb, &user, id);
    }
    let contents = contents(&tb, &user);
    for (id, expected) in sent {
        assert!(contents[&id] == expected, "{id}");
    }
}

/// Passes everything on, but renames an extension in what the server says.
async fn hide(target: u16, extension: &'static str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let server = tokio::net::TcpStream::connect(("127.0.0.1", target))
                    .await
                    .unwrap();
                let (mut client_in, mut client_out) = client.into_split();
                let (mut server_in, mut server_out) = server.into_split();
                let up = async {
                    let _ = copy(&mut client_in, &mut server_out).await;
                    let _ = server_out.shutdown().await;
                };
                let down = async {
                    let mut buffer = vec![0; 65536];
                    while let Ok(n @ 1..) = server_in.read(&mut buffer).await {
                        let text = String::from_utf8_lossy(&buffer[..n]);
                        let text = text.replace(extension, &"X".repeat(extension.len()));
                        if client_out.write_all(text.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    let _ = client_out.shutdown().await;
                };
                tokio::join!(up, down);
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn rejections_as_postfix_words_them() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-rejected");
    let smtp = submitter(&tb, &user, tb.postfix().submissions, TlsMode::Implicit);
    let to = [
        user.name.as_str(),
        "rejected@full.test",
        "deferred@full.test",
        "full@full.test",
    ];
    let receipt = smtp
        .submit(&envelope(&user, &to), &message("some", b"x\r\n"))
        .await
        .unwrap();
    let rejected: Vec<_> = receipt
        .rejected
        .iter()
        .map(|r| (r.email.as_str(), r.code))
        .collect();
    assert_eq!(
        rejected,
        [
            ("rejected@full.test", Some(550)),
            ("deferred@full.test", Some(450)),
            ("full@full.test", Some(552)),
        ]
    );
    assert!(receipt.rejected[0].message.contains("No such user here"));
    wait_for(&tb, &user, "some");

    for (to, expected) in [
        ("rejected@full.test", ErrorKind::NotFound),
        ("deferred@full.test", ErrorKind::RateLimited),
        ("full@full.test", ErrorKind::Quota),
        ("spam@full.test", ErrorKind::Permission),
        ("busy@full.test", ErrorKind::RateLimited),
    ] {
        let outcome = smtp
            .submit(&envelope(&user, &[to]), &message("none", b"x\r\n"))
            .await;
        let e = outcome.unwrap_err();
        assert_eq!(e.kind, expected, "{to}");
        assert!(!e.message.contains('@') && e.detail.is_some());
    }
    assert!(!arrived(&tb, &user).contains_key("none"));

    // Stalwart only takes mail from the user's own address.
    let other = tb.user_on(Server::Stalwart, "smtp-rejected");
    let port = tb.submission(Server::Stalwart).submissions;
    let smtp = submitter(&tb, &other, port, TlsMode::Implicit);
    let to = Envelope {
        mail_from: "somebody@else.example".into(),
        ..envelope(&other, &[&user.name])
    };
    let e = smtp
        .submit(&to, &message("forged", b"x\r\n"))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Permission);
    assert!(e.message.contains("sender address"));
}

#[tokio::test(flavor = "multi_thread")]
async fn sizes_and_requirements() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-size");
    let other = tb.user_on(Server::Stalwart, "smtp-size");
    let line = [vec![b'z'; 76], b"\r\n".to_vec()].concat();
    let to = envelope(&user, &[&user.name]);

    let smtp = submitter(&tb, &user, tb.postfix().submissions, TlsMode::Implicit);
    let e = smtp
        .submit(&to, &message("huge", &line.repeat(140_000)))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);
    let large = message("large", &line.repeat(80_000));
    smtp.submit(&to, &large).await.unwrap();
    let port = hide(tb.postfix().plain, "CHUNKING").await;
    let data = message("data", &line.repeat(80_000));
    submitter(&tb, &user, port, TlsMode::None)
        .submit(&to, &data)
        .await
        .unwrap();
    for id in ["large", "data"] {
        wait_for(&tb, &user, id);
    }
    let contents = contents(&tb, &user);
    assert!(contents["large"] == large && contents["data"] == data);

    let strict = Envelope {
        require_tls: true,
        ..to
    };
    let e = smtp
        .submit(&strict, &message("strict", b"x\r\n"))
        .await
        .unwrap_err();
    assert_eq!(
        e.kind,
        ErrorKind::Unsupported,
        "Postfix does not know REQUIRETLS"
    );
    let port = tb.submission(Server::Stalwart).submission;
    let smtp = submitter(&tb, &other, port, TlsMode::StartTls);
    assert!(smtp.verify().await.unwrap().require_tls);
    // To the server's own users, so that it does not have to pass the message on.
    let strict = Envelope {
        require_tls: true,
        ..envelope(&other, &[&other.name])
    };
    smtp.submit(&strict, &message("strict", b"x\r\n"))
        .await
        .unwrap();
    wait_for(&tb, &other, "strict");

    // Letters outside ASCII, in the address and in the header.
    let special = envelope(&user, &["jürgen@elsewhere.test", "a@bücher.example"]);
    let smtp = submitter(&tb, &user, tb.postfix().submissions, TlsMode::Implicit);
    smtp.submit(&special, &message("schön", b"x\r\n"))
        .await
        .unwrap();
}

/// What a submission through a connection that is about to break has to come to.
#[derive(Default)]
struct Truth(Mutex<BTreeMap<String, Option<ErrorKind>>>);

impl Truth {
    fn note<T>(&self, id: &str, outcome: &Result<T>) {
        let kind = outcome.as_ref().err().map(|e| e.kind);
        self.0.lock().unwrap().insert(id.to_owned(), kind);
    }

    /// Waits until everything has been delivered and compares. Returns how often each outcome
    /// occurred, and how many of the uncertain ones had arrived.
    fn check(&self, tb: &Testbed, user: &User) -> (BTreeMap<String, usize>, usize) {
        let outcomes = self.0.lock().unwrap();
        for (id, outcome) in outcomes.iter() {
            if outcome.is_none() {
                wait_for(tb, user, id);
            }
        }
        // Whatever else is on its way was accepted before this one.
        let last = tb.named_user(user.server, user.local());
        let port = tb.postfix().plain;
        let smtp = submitter(tb, &last, port, TlsMode::None);
        let sentinel = message("sentinel", b"x\r\n");
        let to = envelope(&last, &[&last.name]);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current()
                .block_on(smtp.submit(&to, &sentinel))
                .unwrap()
        });
        wait_for(tb, user, "sentinel");
        std::thread::sleep(Duration::from_millis(300));

        let arrived = arrived(tb, user);
        let mut counts = BTreeMap::new();
        let mut uncertain_arrived = 0;
        for (id, outcome) in outcomes.iter() {
            let n = arrived.get(id).copied().unwrap_or(0);
            match outcome {
                None => assert_eq!(n, 1, "{id} was reported as sent"),
                Some(ErrorKind::Uncertain) => {
                    assert!(n <= 1, "{id} arrived {n} times");
                    uncertain_arrived += n;
                }
                Some(kind) => assert_eq!(n, 0, "{id} was reported as not sent: {kind:?}"),
            }
            *counts.entry(format!("{outcome:?}")).or_default() += 1;
        }
        (counts, uncertain_arrived)
    }
}

/// Cuts the connection after each of these many bytes and compares the outcome with what arrived.
async fn cut_everywhere(tb: &Testbed, tag: &str, target: u16, body: &[u8], step: u64) {
    let user = tb.user(tag);
    let truth = Arc::new(Truth::default());
    // How long is the conversation?
    let lag = Lag::to((tb.host(), target));
    let to = envelope(&user, &[&user.name]);
    let smtp = submitter(tb, &user, lag.port(), TlsMode::None);
    smtp.submit(&to, &message("cut-c-0000000", body))
        .await
        .unwrap();
    let (up, down) = (lag.bytes(Side::Client), lag.bytes(Side::Server));

    let mut cases = Vec::new();
    // Every byte around the end of the message, and all of what the server says there.
    let fine = |at: u64, total: u64| total.saturating_sub(at) < 60;
    cases.extend(
        (0..=up)
            .filter(|n| n % step == 0 || fine(*n, up))
            .map(|n| (Side::Client, n)),
    );
    cases.extend(
        (0..=down)
            .filter(|n| n % step == 0 || fine(*n, down))
            .map(|n| (Side::Server, n)),
    );
    let total = cases.len();
    let mut running = JoinSet::new();
    let host = tb.host().to_owned();
    let net = net(tb);
    for (side, n) in cases {
        if running.len() >= 12 {
            running.join_next().await.unwrap().unwrap();
        }
        let id = format!(
            "cut-{}-{n:07}",
            if side == Side::Client { "u" } else { "d" }
        );
        let lag = Lag::to((host.as_str(), target));
        lag.inject(Fault::after_bytes(side, n));
        let config = config(&user, lag.port(), TlsMode::None, AuthMethod::Auto);
        let smtp = SmtpSubmitter::new(net.clone(), config, password(&user));
        let (to, truth, message) = (to.clone(), truth.clone(), message(&id, body));
        running.spawn(async move {
            let outcome = smtp.submit(&to, &message).await;
            truth.note(&id, &outcome);
            drop(lag);
        });
    }
    while let Some(done) = running.join_next().await {
        done.unwrap();
    }
    let (counts, uncertain_arrived) = truth.check(tb, &user);
    eprintln!("{tag}: {total} cuts: {counts:?}, {uncertain_arrived} of the uncertain ones arrived");
    // Otherwise the cuts were in the wrong places.
    assert!(counts["Some(Network)"] > 10 && counts["Some(Uncertain)"] > uncertain_arrived);
    assert!(uncertain_arrived > 0);
}

fn step(quick: u64) -> u64 {
    // `POSTRIDER_EVERY_BYTE=1` takes about a minute.
    if std::env::var_os("POSTRIDER_EVERY_BYTE").is_some() {
        1
    } else {
        quick
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_breaks_at_every_point_with_bdat() {
    let Some(tb) = Testbed::get() else { return };
    let target = tb.postfix().plain;
    cut_everywhere(
        &tb,
        "smtp-cut-bdat",
        target,
        b"one\r\n.\r\ntwo\r\n",
        step(11),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_breaks_at_every_point_with_data() {
    let Some(tb) = Testbed::get() else { return };
    let target = hide(tb.postfix().plain, "CHUNKING").await;
    cut_everywhere(
        &tb,
        "smtp-cut-data",
        target,
        b"one\r\n.\r\ntwo\r\n",
        step(11),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_breaks_within_a_large_message() {
    let Some(tb) = Testbed::get() else { return };
    let body = [vec![b'z'; 76], b"\r\n".to_vec()].concat().repeat(15_000);
    let step = 100_003;
    cut_everywhere(&tb, "smtp-cut-large", tb.postfix().plain, &body, step).await;
}

/// Sends like the engine does: again after every error except an uncertain one.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_arrives_twice_however_often_it_is_tried() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-again");
    let truth = Truth::default();
    let mut dice = Dice(77);
    let lag = Lag::to((tb.host(), tb.postfix().plain));
    let smtp = submitter(&tb, &user, lag.port(), TlsMode::None);
    let to = envelope(&user, &[&user.name]);
    let mut attempts = 0;
    for n in 0..60 {
        let id = format!("again-{n}");
        let message = message(&id, &random_body(&mut dice));
        loop {
            attempts += 1;
            // About every second attempt meets a fault, on a new connection or a kept one.
            let side = if dice.below(2) == 0 {
                Side::Client
            } else {
                Side::Server
            };
            let fault = Fault::after_bytes(side, dice.below(1500) as u64);
            lag.clear_faults();
            lag.inject(if dice.below(3) == 0 {
                fault.reset()
            } else {
                fault
            });
            let outcome = smtp.submit(&to, &message).await;
            truth.note(&id, &outcome);
            match outcome.map_err(|e| e.kind) {
                Ok(_) | Err(ErrorKind::Uncertain) => break,
                Err(ErrorKind::Network) => {}
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    let (counts, uncertain_arrived) = truth.check(&tb, &user);
    eprintln!("{attempts} attempts: {counts:?}, {uncertain_arrived} of the uncertain ones arrived");
    assert!(counts["None"] > 30 && attempts > 80);
}

#[tokio::test(flavor = "multi_thread")]
async fn round_trips() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("smtp-trips");
    let to = envelope(&user, &[&user.name, "a@elsewhere.test", "b@elsewhere.test"]);
    let data = hide(tb.postfix().plain, "CHUNKING").await;
    // Connecting, greeting, EHLO and three for SCRAM, then the envelope and the message. DATA takes
    // one more than BDAT.
    for (target, first, next) in [(tb.postfix().plain, 8, 2), (data, 9, 3)] {
        let lag = Lag::to((tb.host(), target));
        lag.set_rtt(Duration::from_millis(30));
        let smtp = submitter(&tb, &user, lag.port(), TlsMode::None);
        let mut trips = Vec::new();
        for id in ["a", "b", "c"] {
            let before = lag.round_trips();
            smtp.submit(&to, &message(id, b"x\r\n")).await.unwrap();
            trips.push(lag.round_trips() - before);
        }
        assert_eq!(trips, [first, next, next]);
        assert_eq!(lag.connections(), 1);
    }
}
