use super::*;
use crate::testing::{Scripted, connector, connector_for, password};
use async_trait::async_trait;
use pr_types::{Credential, CredentialSource};
use std::sync::atomic::{AtomicU32, Ordering};

/// Opens one session, does something with it, and checks that the server heard what the script
/// says.
macro_rules! talk {
    ($scripts:expr, |$s:ident| $body:expr) => {{
        let server = Scripted::new(&$scripts);
        let c = connector(server.port, password("secret"));
        #[allow(unused_mut)]
        let mut $s = c.open().await.expect("signed in");
        let result = $body;
        drop($s);
        server.finish();
        result
    }};
}

async fn fails(script: &str) -> Error {
    let server = Scripted::new(&[script]);
    let c = connector(server.port, password("secret"));
    let e = c.open().await.expect_err("it cannot work");
    server.finish();
    e
}

const HELLO: &str = "S: * OK [CAPABILITY IMAP4rev1 LITERAL+ SASL-IR AUTH=PLAIN] ready
    C: %a AUTHENTICATE PLAIN AGpvZQBzZWNyZXQ=
    S: %a OK [CAPABILITY IMAP4rev1 LITERAL+ IDLE] in";

fn hello(rest: &str) -> String {
    format!("{HELLO}\n{rest}")
}

#[tokio::test]
async fn capabilities_are_asked_for_only_if_the_server_keeps_quiet() {
    let caps = talk!([HELLO], |s| s.caps.clone());
    assert!(caps.has("IDLE") && !caps.has("SASL-IR"));
    // A server from another age.
    let caps = talk!(
        ["S: * OK Courier-IMAP ready. Copyright 1998-2018 Double Precision, Inc.
          C: %a CAPABILITY
          S: * CAPABILITY IMAP4rev1 UIDPLUS CHILDREN NAMESPACE THREAD=ORDEREDSUBJECT SORT QUOTA IDLE AUTH=PLAIN ACL ACL2=UNION
          S: %a OK CAPABILITY completed
          C: %b AUTHENTICATE PLAIN
          S: +
          C: AGpvZQBzZWNyZXQ=
          S: %b OK LOGIN Ok.
          C: %c CAPABILITY
          S: * CAPABILITY IMAP4rev1 UIDPLUS CHILDREN
          S: %c OK CAPABILITY completed"],
        |s| s.caps.clone()
    );
    assert!(caps.has("CHILDREN") && !caps.has("IDLE"));
}

#[tokio::test]
async fn login_only_if_there_is_nothing_better() {
    talk!(
        ["S: * OK IMAPrev1
          C: %a CAPABILITY
          S: * CAPABILITY IMAP4 IMAP4rev1 IDLE
          S: %a OK CAPABILITY completed
          C: %b LOGIN \"joe\" \"secret\"
          S: * CAPABILITY IMAP4 IMAP4rev1 IDLE NAMESPACE
          S: %b OK LOGIN completed"],
        |s| assert!(s.caps.has("NAMESPACE"))
    );
    let e = fails("S: * OK [CAPABILITY IMAP4rev1 LOGINDISABLED] ready").await;
    assert_eq!(e.kind, ErrorKind::Unsupported);
}

#[tokio::test]
async fn a_password_no_quoted_string_can_hold() {
    let server = Scripted::new(&["S: * OK [CAPABILITY IMAP4rev1] ready
        C: %a LOGIN \"joe\" {8}
        S: + go on
        C: pass\u{e4}\u{f6}
        S: %a OK [CAPABILITY IMAP4rev1] in"]);
    let c = connector(server.port, password("pass\u{e4}\u{f6}"));
    c.open().await.expect("signed in");
    server.finish();
}

#[tokio::test]
async fn greetings_that_end_it() {
    let e = fails("S: * BYE [ALERT] Too many connections from this address").await;
    assert_eq!(
        (e.kind, is_connection_limit(&e)),
        (ErrorKind::RateLimited, true)
    );
    let e = fails("S: 220 mail.example.com ESMTP Postfix").await;
    assert_eq!(e.kind, ErrorKind::Protocol);
    assert!(e.message.contains("not an IMAP server"));
    let e = fails("S: * BYE [UNAVAILABLE] maintenance").await;
    assert_eq!(
        (e.kind, e.detail.as_deref()),
        (ErrorKind::RateLimited, Some("maintenance"))
    );
    assert_eq!(fails("").await.kind, ErrorKind::Network);
}

#[tokio::test]
async fn preauth_needs_no_login() {
    let caps = talk!(
        ["S: * PREAUTH ready
          C: %a CAPABILITY
          S: * CAPABILITY IMAP4rev1 MOVE
          S: %a OK"],
        |s| s.caps.clone()
    );
    assert!(caps.has("MOVE"));
}

#[tokio::test]
async fn refusals_say_why() {
    let start =
        "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready\nC: %a AUTHENTICATE PLAIN *\n";
    let e = fails(&format!(
        "{start}S: %a NO [AUTHENTICATIONFAILED] Authentication failed for joe"
    ))
    .await;
    assert_eq!(
        (e.kind, e.detail.as_deref()),
        (ErrorKind::Auth, Some("Authentication failed for joe"))
    );
    assert!(!format!("{e} {e:?}").contains("joe"));
    // The last word counts, not the end of the connection that follows.
    let e = fails(&format!(
        "{start}S: * BYE Too many simultaneous connections"
    ))
    .await;
    assert!(is_connection_limit(&e));
    let e = fails(&format!(
        "{start}S: %a NO [UNAVAILABLE] Temporary authentication failure."
    ))
    .await;
    assert_eq!(e.kind, ErrorKind::RateLimited);
}

/// What we have sent is no reason, even if it reads like one.
#[tokio::test]
async fn names_are_no_reason() {
    for (user, refusal, want) in [
        (
            "backend@example.org",
            "%a NO [AUTHENTICATIONFAILED] Authentication failed for backend@example.org",
            ErrorKind::Auth,
        ),
        (
            "unavailable",
            "%a NO unavailable: login failed",
            ErrorKind::Auth,
        ),
        (
            "me",
            "%a NO unavailable: login failed",
            ErrorKind::RateLimited,
        ),
        ("backend", "* BYE No access for backend", ErrorKind::Network),
    ] {
        let script = format!(
            "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
            C: %a AUTHENTICATE PLAIN *
            S: {refusal}"
        );
        let server = Scripted::new(&[&script]);
        let c = connector_for(user, server.port, password("secret"));
        let e = c.open().await.expect_err("it cannot work");
        server.finish();
        assert_eq!(e.kind, want, "{refusal}");
    }

    let script = hello(
        "C: %a STATUS \"Backend\" (MESSAGES)
        C: %b STATUS \"Temporary\" (MESSAGES)
        C: %c SELECT \"Work/&ANw-ber-Backend\"
        S: %a NO Mailbox doesn't exist: Backend
        S: %b NO Backend says: try Temporary later
        S: %c NO Über-Backend does not exist
        C: %d SELECT \"Unavailable\"
        S: %d OK open
        C: %e STATUS \"Backend\" (MESSAGES)
        S: * BYE Unavailable has been removed, and Backend, too",
    );
    talk!([script.as_str()], |s| {
        let commands = [
            Command::new("STATUS ")
                .string(b"Backend")
                .text(" (MESSAGES)"),
            Command::new("STATUS ")
                .string(b"Temporary")
                .text(" (MESSAGES)"),
            Command::open("Work/&ANw-ber-Backend", false, false, ""),
        ];
        let outcomes = s.run(&commands, SHORT, &mut |_, _| {}).await.unwrap();
        let kinds: Vec<_> = outcomes
            .into_iter()
            .map(|o| o.expect_err("refused").error.kind)
            .collect();
        // The second one names a folder that is not in its own command.
        assert_eq!(
            kinds,
            [
                ErrorKind::NotFound,
                ErrorKind::RateLimited,
                ErrorKind::NotFound
            ]
        );
        let open = Command::open("Unavailable", false, false, "");
        s.run(&[open], SHORT, &mut |_, _| {}).await.unwrap();
        let status = Command::new("STATUS ")
            .string(b"Backend")
            .text(" (MESSAGES)");
        let e = s.run(&[status], SHORT, &mut |_, _| {}).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
    });
}

struct Tokens(AtomicU32);

#[async_trait]
impl CredentialSource for Tokens {
    async fn credential(&self) -> Result<Credential> {
        Ok(Credential::Bearer(
            format!("token{}", self.0.load(Ordering::SeqCst)).into(),
        ))
    }
    async fn invalidate(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn token_script(n: u32, end: &str) -> String {
    use base64::Engine as _;
    let first = format!("user=joe\x01auth=Bearer token{n}\x01\x01");
    let first = base64::engine::general_purpose::STANDARD.encode(first);
    format!(
        "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=XOAUTH2] ready\nC: %a AUTHENTICATE XOAUTH2 {first}\n{end}"
    )
}

#[tokio::test]
async fn an_expired_token_is_renewed_once() {
    // {"status":"400","schemes":"bearer","scope":"https://mail.google.com/"}
    let refusal = "S: + eyJzdGF0dXMiOiI0MDAiLCJzY2hlbWVzIjoiYmVhcmVyIiwic2NvcGUiOiJodHRwczovL21haWwuZ29vZ2xlLmNvbS8ifQ==
        C:
        S: %a NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)";
    let ok = "S: %a OK [CAPABILITY IMAP4rev1] in";
    let server = Scripted::new(&[&token_script(0, refusal), &token_script(1, ok)]);
    let c = connector(server.port, Arc::new(Tokens(AtomicU32::new(0))));
    c.open().await.expect("with the second token");
    server.finish();

    let server = Scripted::new(&[&token_script(0, refusal), &token_script(1, refusal)]);
    let c = connector(server.port, Arc::new(Tokens(AtomicU32::new(0))));
    assert_eq!(
        c.open().await.expect_err("both refused").kind,
        ErrorKind::Auth
    );
    server.finish();
}

/// Where the login is not waited for, nobody would renew the token.
#[tokio::test]
async fn a_token_that_dovecot_refuses_is_renewed_too() {
    let script = |n: u32, end: &str| token_script(n, end).replace("] ready", "] Dovecot ready.");
    let ok = "S: %a OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=XOAUTH2] Logged in";
    // {"status":"401","schemes":"bearer","scope":"mail"}
    let refusal = "S: + eyJzdGF0dXMiOiI0MDEiLCJzY2hlbWVzIjoiYmVhcmVyIiwic2NvcGUiOiJtYWlsIn0=
        C:
        S: %a NO [AUTHENTICATIONFAILED] Authentication failed.";
    let last = script(1, &format!("{ok}\nC: %b NOOP\nS: %b OK"));
    let server = Scripted::new(&[&script(0, ok), &script(0, refusal), &last]);
    let c = connector(server.port, Arc::new(Tokens(AtomicU32::new(0))));
    drop(c.open().await.unwrap());
    let mut s = c.open().await.expect("with a new token");
    s.ask(Command::new("NOOP"), SHORT).await.unwrap().unwrap();
    server.finish();
}

#[tokio::test]
async fn a_password_is_never_tried_twice() {
    let script = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a NO [AUTHENTICATIONFAILED] no";
    // The server would report a missing second connection as a failure, so there is none.
    assert_eq!(fails(script).await.kind, ErrorKind::Auth);
}

#[tokio::test]
async fn the_second_connection_knows_the_server() {
    let first = "S: * OK ready
        C: %a CAPABILITY
        S: * CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN
        S: %a OK
        C: %b AUTHENTICATE PLAIN AGpvZQBzZWNyZXQ=
        S: %b OK in
        C: %c CAPABILITY
        S: * CAPABILITY IMAP4rev1 IDLE
        S: %c OK";
    let second = "S: * OK ready
        C: %a AUTHENTICATE PLAIN AGpvZQBzZWNyZXQ=
        S: %a OK in
        C: %b NOOP
        S: %b OK";
    // The server was replaced: what was remembered is wrong.
    let third = "S: * OK ready
        C: %a AUTHENTICATE PLAIN *
        S: %a BAD what?";
    let server = Scripted::new(&[first, second, third, first]);
    let c = connector(server.port, password("secret"));
    drop(c.open().await.unwrap());
    let mut s = c.open().await.unwrap();
    assert!(s.caps.has("IDLE"));
    s.ask(Command::new("NOOP"), SHORT).await.unwrap().unwrap();
    drop(s);
    c.open().await.unwrap();
    server.finish();
}

#[tokio::test]
async fn dovecot_gets_the_first_command_before_the_login_has_ended() {
    let greeting = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] Dovecot ready.";
    let first = format!(
        "{greeting}\nC: %a AUTHENTICATE PLAIN *\nS: %a OK [CAPABILITY IMAP4rev1 IDLE] Logged in"
    );
    let second = format!(
        "{greeting}
        C: %a AUTHENTICATE PLAIN *
        C: %b NOOP
        S: %a OK [CAPABILITY IMAP4rev1 MOVE] Logged in
        S: %b OK"
    );
    let third = format!(
        "{greeting}
        C: %a AUTHENTICATE PLAIN *
        C: %b NOOP
        S: %a NO [AUTHENTICATIONFAILED] Authentication failed.
        S: %b BAD Not signed in."
    );
    let server = Scripted::new(&[&first, &second, &third]);
    let c = connector(server.port, password("secret"));
    drop(c.open().await.unwrap());
    let mut s = c.open().await.unwrap();
    s.ask(Command::new("NOOP"), SHORT).await.unwrap().unwrap();
    assert!(s.caps.has("MOVE"));
    let mut s = c.open().await.unwrap();
    let e = s.ask(Command::new("NOOP"), SHORT).await.unwrap_err();
    assert_eq!((e.kind, s.is_clean()), (ErrorKind::Auth, false));
    server.finish();
}

#[tokio::test]
async fn servers_that_want_to_know_who_we_are_are_told() {
    let id = concat!(
        "C: %b ID (\"name\" \"Postrider\" \"version\" \"",
        env!("CARGO_PKG_VERSION"),
        "\")"
    );
    let script = format!(
        "S: * OK [CAPABILITY IMAP4rev1 ID SASL-IR AUTH=PLAIN] Coremail System IMap Server Ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 ID] Success
        {id}
        C: %c SELECT \"INBOX\"
        S: * ID (\"vendor\" \"Coremail\")
        S: %b OK ID completed
        S: * 5 EXISTS
        S: %c OK [READ-WRITE] SELECT completed"
    );
    talk!([script.as_str()], |s| {
        let open = Command::open("INBOX", false, false, "");
        s.ask(open, SHORT).await.unwrap().unwrap();
        assert_eq!(
            s.selected.as_ref().map(|s| (s.exists, s.ready)),
            Some((5, true))
        );
    });
}

#[tokio::test]
async fn literals_wait_for_the_server_unless_it_said_they_need_not() {
    let commands = [
        Command::new("NOOP"),
        Command::new("SEARCH TEXT ")
            .string("ä".as_bytes())
            .text(" FROM ")
            .string("ö".as_bytes()),
        Command::new("NOOP"),
    ];
    let plain = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1] in
        C: %a NOOP
        S: %a OK
        C: %b SEARCH TEXT {2}
        S: * 1 EXISTS
        S: + go on
        C: ä FROM {2}
        S: +
        C: ö
        C: %c NOOP
        S: * SEARCH 1
        S: %b OK
        S: %c OK";
    let mut found = Vec::new();
    talk!([plain], |s| {
        let got = s
            .run(&commands, SHORT, &mut |i, r| {
                found.push((i, format!("{r:?}")))
            })
            .await
            .unwrap();
        assert!(got.iter().all(Result::is_ok), "{got:?}");
    });
    assert_eq!(found.iter().map(|f| f.0).collect::<Vec<_>>(), [1, 1]);

    let refused = hello(
        "C: %a NOOP
        C: %b SEARCH TEXT {2+}
        C: ä FROM {2+}
        C: ö
        C: %c NOOP
        S: %a OK
        S: %b NO [BADCHARSET (US-ASCII)] no
        S: %c OK",
    );
    talk!([refused.as_str()], |s| {
        let got = s.run(&commands, SHORT, &mut |_, _| {}).await.unwrap();
        assert!(
            got[0].is_ok() && got[1].as_ref().is_err_and(|r| r.is("BADCHARSET")) && got[2].is_ok()
        );
        assert!(s.is_clean());
    });

    // Turned down half-way: the rest must not be sent.
    let early = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1] in
        C: %a NOOP
        S: %a OK
        C: %b SEARCH TEXT {2}
        S: %b BAD no literals
        C: %c NOOP
        S: %c OK";
    talk!([early], |s| {
        let got = s.run(&commands, SHORT, &mut |_, _| {}).await.unwrap();
        assert!(got[1].as_ref().is_err_and(|r| r.bad) && got[2].is_ok() && s.is_clean());
    });
}

#[tokio::test]
async fn a_mailbox_is_open_from_the_command_on_that_opens_it() {
    let script = hello(
        "C: %a SELECT \"one\"
        C: %b SEARCH ALL
        C: %c EXAMINE \"two\"
        C: %d SELECT \"three\"
        S: * 11 EXISTS
        S: * OK [UIDVALIDITY 1] ok
        S: %a OK [READ-WRITE] done
        S: * 12 EXISTS
        S: * SEARCH 1
        S: %b OK
        S: * OK [CLOSED] one
        S: * 21 EXISTS
        S: * OK [UIDVALIDITY 2] ok
        S: %c OK [READ-ONLY] done
        S: %d NO [NONEXISTENT] gone",
    );
    talk!([script.as_str()], |s| {
        let mut opened = Vec::new();
        for c in [
            Command::open("one", false, false, ""),
            Command::new("SEARCH ALL"),
            Command::open("two", true, false, ""),
            Command::open("three", false, false, ""),
        ] {
            s.send(&c).await.unwrap();
        }
        while !s.pending.is_empty() {
            s.next(SHORT).await.unwrap();
            opened.push(
                s.selected
                    .as_ref()
                    .map(|s| (s.id.clone(), s.exists, s.ready, s.read_only)),
            );
        }
        let at = |id: &str, n, ready, ro| Some((id.to_owned(), n, ready, ro));
        // After the end of a command the next mailbox is the one the server talks about.
        assert_eq!(opened[2], at("one", 11, true, false));
        assert_eq!(opened[3], at("one", 12, true, false));
        assert_eq!(opened[5], at("two", 0, false, true));
        assert_eq!(opened[8], at("two", 21, false, true));
        assert_eq!(*opened.last().unwrap(), None);
        assert!(s.is_clean());
    });
}

#[tokio::test]
async fn dropping_a_call_spoils_the_connection_only_if_it_was_busy() {
    let script = hello("C: %a NOOP\nwait 200\nS: %a OK\nC: %b NOOP\nS: * 5 FETCH (FLAGS\nwait 300");
    talk!([script.as_str()], |s| {
        let short = Duration::from_millis(50);
        assert!(
            tokio::time::timeout(short, s.ask(Command::new("NOOP"), SHORT))
                .await
                .is_err()
        );
        assert!(!s.is_clean(), "an answer is on its way");
        s.settle().await.unwrap();
        assert!(s.is_clean());
        assert!(
            tokio::time::timeout(short, s.ask(Command::new("NOOP"), SHORT))
                .await
                .is_err()
        );
        assert!(!s.is_clean());
    });
}

/// Extensions that are announced and then refused.
#[tokio::test]
async fn enable_may_fail() {
    let script = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 ENABLE CONDSTORE QRESYNC] in
        C: %b ENABLE CONDSTORE QRESYNC
        C: %c NOOP
        S: %b BAD Unknown command
        S: %c OK";
    let server = Scripted::new(&[script]);
    let c = connector(server.port, password("secret"));
    let mut s = c.open().await.unwrap();
    assert!(s.qresync());
    s.ask(Command::new("NOOP"), SHORT).await.unwrap().unwrap();
    assert!(!s.qresync() && s.caps.condstore());
    assert!(!c.memory.after_login().unwrap().has("QRESYNC"));
    server.finish();
}

#[tokio::test]
async fn the_connection_is_known_to_be_dead_within_seconds() {
    let script = hello("C: %a NOOP\nC: %b SEARCH ALL\nwait 9000");
    let server = Scripted::new(&[script.as_str()]);
    let c = connector(server.port, password("secret"));
    let mut s = c.open().await.unwrap();
    s.resume(true);
    let started = Instant::now();
    let e = s.ask(Command::new("SEARCH ALL"), LONG).await.unwrap_err();
    assert_eq!((e.kind, s.has_been_heard()), (ErrorKind::Timeout, false));
    assert!(started.elapsed() < Duration::from_secs(9));
    server.finish();
}

#[tokio::test]
async fn uploads() {
    let line = "x".repeat(98) + "\r\n";
    let large = bytes::Bytes::from(line.repeat(700));
    let small = bytes::Bytes::from("Subject: hi\r\n\r\nhello");
    let append = |name: &str| {
        Command::new("APPEND ")
            .string(name.as_bytes())
            .text(" (\\Seen) ")
    };
    let mut script = hello(
        "C: %a APPEND \"Sent\" (\\Seen) {20+}
        C: Subject: hi
        C:
        C: hello
        S: %a OK [APPENDUID 38505 3955] APPEND completed
        C: %b APPEND \"Sent\" (\\Seen) {70000}
        S: %b NO [OVERQUOTA] full
        C: %c APPEND \"Sent\" (\\Seen) {70000}
        S: +\n",
    );
    script.push_str(&format!("C: {}\n", "x".repeat(98)).repeat(700));
    script.push_str("C:\nS: %c OK [APPENDUID 1 0] odd\nC: %d NOOP\nS: %d OK");
    talk!([script.as_str()], |s| {
        let done = s.upload(&append("Sent"), &small).await.unwrap().unwrap();
        assert_eq!(appended(&done), Some((38505, 3955)));
        let e = s
            .upload(&append("Sent"), &large)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(e.error.kind, ErrorKind::Quota);
        let done = s.upload(&append("Sent"), &large).await.unwrap().unwrap();
        assert_eq!(appended(&done), None);
        s.ask(Command::new("NOOP"), SHORT).await.unwrap().unwrap();
    });
}

/// The session's own commands end without anybody else hearing of it. Whoever waits for them to
/// end must not go on waiting then.
#[tokio::test]
async fn waiting_ends_with_the_last_command() {
    let script = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 ENABLE QRESYNC] in
        C: %b ENABLE QRESYNC
        S: * ENABLED QRESYNC
        S: %b OK
        C: %c SEARCH TEXT {3}
        S: + go on
        C: ä
        S: * SEARCH 1
        S: %c OK
        C: %d NOOP
        S: %d OK
        C: %e SEARCH TEXT {3}
        S: + go on
        C: ü
        S: %e OK";
    talk!([script], |s| {
        s.settle().await.unwrap();
        // A command in several pieces waits for the others, too.
        s.ask(Command::new("SEARCH TEXT ").string("ä\r".as_bytes()), SHORT)
            .await
            .unwrap()
            .unwrap();
        s.resume(true);
        s.ask(Command::new("SEARCH TEXT ").string("ü\r".as_bytes()), SHORT)
            .await
            .unwrap()
            .unwrap();
    });
}

#[tokio::test]
async fn a_literal_right_after_the_login() {
    let script = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 ENABLE QRESYNC] in
        C: %b ENABLE QRESYNC
        S: %b OK
        C: %c SEARCH TEXT {3}
        S: + go on
        C: ä
        S: %c OK";
    talk!([script], |s| {
        s.ask(Command::new("SEARCH TEXT ").string("ä\r".as_bytes()), SHORT)
            .await
            .unwrap()
            .unwrap();
    });
}

/// The end of our own command may come last, and nobody is told what it was.
#[tokio::test]
async fn an_unusual_order() {
    let script = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 ENABLE QRESYNC] in
        C: %b ENABLE QRESYNC
        C: %c NOOP
        S: %c OK
        S: %b BAD no";
    talk!([script], |s| {
        s.send(&Command::new("NOOP")).await.unwrap();
        let mut seen = Vec::new();
        while s.is_busy() {
            seen.push(match s.event(SHORT).await.unwrap() {
                Event::Done(..) => "done",
                Event::Other => "other",
                _ => "more",
            });
        }
        assert_eq!(seen, ["done", "other"]);
    });
}
