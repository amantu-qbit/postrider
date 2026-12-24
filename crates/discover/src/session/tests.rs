//! Against scripts. Encryption is tested in `tests/` with real connections.

use super::*;
use pr_types::ErrorKind;
use secrecy::SecretString;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

/// A server that says `greeting` and then waits for each line before its answer. A line that ends in
/// `…` stands for everything that starts like this.
fn server(greeting: &str, script: &[(&str, &str)]) -> Conn {
    let (ours, theirs) = duplex(64 * 1024);
    let greeting = greeting.to_owned();
    let script: Vec<_> = script
        .iter()
        .map(|&(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
    tokio::spawn(async move {
        let mut io = BufReader::new(theirs);
        io.write_all(greeting.as_bytes()).await.unwrap();
        for (expected, answer) in script {
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            let line = line.trim_end();
            match expected.strip_suffix('…') {
                Some(start) => assert!(line.starts_with(start), "{line} instead of {expected}"),
                None => assert_eq!(line, expected),
            }
            io.write_all(answer.as_bytes()).await.unwrap();
        }
        // Stays open, as a server does.
        std::future::pending::<()>().await;
    });
    Conn::local(ours)
}

async fn greet(service: Service, greeting: &str, script: &[(&str, &str)]) -> Result<Session> {
    let visit = Session::greet(server(greeting, script), service, "localhost");
    tokio::time::timeout(std::time::Duration::from_secs(5), visit)
        .await
        .expect("waits for something that never comes")
}

fn password(text: &str) -> Credential {
    Credential::Password(SecretString::from(text))
}

#[tokio::test]
async fn imap_tells_how_to_sign_in() {
    let session = greet(
        Service::Imap,
        "* OK ready\r\n",
        &[(
            "b CAPABILITY",
            "* CAPABILITY IMAP4rev1 LOGINDISABLED AUTH=PLAIN AUTH=XOAUTH2 IDLE\r\nb OK done\r\n",
        )],
    );
    let offer = session.await.unwrap().offer;
    assert!(offer.password() && offer.token());
    // Without a question, if the greeting has the answer.
    let session = greet(
        Service::Imap,
        "* OK [CAPABILITY IMAP4rev1 AUTH=OAUTHBEARER LOGINDISABLED] hi\r\n",
        &[],
    );
    let offer = session.await.unwrap().offer;
    assert!(!offer.password() && offer.token());
    let session = greet(Service::Imap, "* OK [CAPABILITY IMAP4rev2] hi\r\n", &[]);
    assert!(
        session.await.unwrap().offer.password(),
        "LOGIN is allowed unless it is disabled"
    );
}

#[tokio::test]
async fn imap_servers_that_cannot_be_used_are_recognised() {
    for (greeting, kind) in [
        ("* PREAUTH welcome\r\n", ErrorKind::Protocol),
        ("* BYE too many\r\n", ErrorKind::Network),
        ("220 smtp.example.com ESMTP\r\n", ErrorKind::Protocol),
        ("+OK POP3\r\n", ErrorKind::Protocol),
        ("HTTP/1.1 400 Bad Request\r\n", ErrorKind::Protocol),
        ("* OK [CAPABILITY HTTP] hi\r\n", ErrorKind::Protocol),
        ("\r\n", ErrorKind::Protocol),
    ] {
        let e = greet(Service::Imap, greeting, &[]).await.unwrap_err();
        assert_eq!(e.kind, kind, "{greeting}");
        assert!(
            !e.message.contains("welcome") && !e.message.contains("too many"),
            "{}",
            e.message
        );
    }
}

#[tokio::test]
async fn pop3_with_and_without_capabilities() {
    let capa = "+OK\r\nTOP\r\nSASL PLAIN XOAUTH2\r\nUIDL\r\n.\r\n";
    let offer = greet(Service::Pop3, "+OK ready\r\n", &[("CAPA", capa)])
        .await
        .unwrap()
        .offer;
    assert!(offer.password() && offer.token() && !offer.command);
    let offer = greet(Service::Pop3, "+OK\r\n", &[("CAPA", "-ERR what?\r\n")])
        .await
        .unwrap()
        .offer;
    assert!(offer.password() && !offer.token());
    assert_eq!(
        greet(Service::Pop3, "-ERR busy\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Network
    );
    assert_eq!(
        greet(Service::Pop3, "* OK IMAP\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Protocol
    );
}

#[tokio::test]
async fn smtp_answers_may_have_several_lines() {
    let greeting = "220-mail.example.com\r\n220 ESMTP\r\n";
    let hello = "250-mail.example.com greets you\r\n250-SIZE 1000\r\n250-AUTH PLAIN XOAUTH2\r\n250 AUTH=LOGIN\r\n";
    let session = greet(Service::Smtp, greeting, &[("EHLO [127.0.0.1]", hello)])
        .await
        .unwrap();
    assert_eq!(session.offer.mechanisms, ["PLAIN", "XOAUTH2", "LOGIN"]);
}

#[tokio::test]
async fn a_server_that_relays_mail_is_not_one_for_sending() {
    // Its name in the first line is not a capability.
    let hello = "250-AUTH PLAIN\r\n250 SIZE\r\n";
    let e = greet(Service::Smtp, "220 mx\r\n", &[("EHLO [127.0.0.1]", hello)])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert_eq!(
        greet(Service::Smtp, "554 no\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Network
    );
    assert_eq!(
        greet(Service::Smtp, "* OK IMAP\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Protocol
    );
    // Letters that are longer than one byte must not lead to a cut in the middle.
    assert_eq!(
        greet(Service::Smtp, "2ää\r\n", &[]).await.unwrap_err().kind,
        ErrorKind::Protocol
    );
}

#[tokio::test]
async fn managesieve_lists_its_capabilities() {
    let greeting = "\"IMPLEMENTATION\" \"x\"\r\n\"SASL\" \"PLAIN OAUTHBEARER\"\r\n\"SIEVE\" \"fileinto\"\r\nOK \"ready\"\r\n";
    let offer = greet(Service::Sieve, greeting, &[]).await.unwrap().offer;
    assert!(offer.password() && offer.token());
    assert_eq!(
        greet(Service::Sieve, "BYE \"no\"\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Network
    );
    assert_eq!(
        greet(Service::Sieve, "* OK IMAP\r\n", &[])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Protocol
    );
}

#[tokio::test]
async fn servers_that_never_stop_talking_are_given_up() {
    let endless = |line: &str| line.repeat(MAX_LINES * 2);
    let capa = format!("+OK\r\n{}", endless("X\r\n"));
    let cases = [
        (
            Service::Imap,
            "* OK\r\n".to_owned(),
            vec![("b CAPABILITY", endless("* X\r\n"))],
        ),
        (Service::Pop3, "+OK\r\n".to_owned(), vec![("CAPA", capa)]),
        (Service::Smtp, endless("220-x\r\n"), vec![]),
        (Service::Sieve, endless("\"X\" \"y\"\r\n"), vec![]),
        (
            Service::Imap,
            format!("* OK {}", "x".repeat(LINE * 2)),
            vec![],
        ),
    ];
    for (service, greeting, script) in cases {
        let script: Vec<_> = script.iter().map(|(a, b)| (*a, b.as_str())).collect();
        assert_eq!(
            greet(service, &greeting, &script).await.unwrap_err().kind,
            ErrorKind::Protocol,
            "{service:?}"
        );
    }
}

/// `\0jo\0secret`
const PLAIN: &str = "AGpvAHNlY3JldA==";

#[tokio::test]
async fn signing_in_with_sasl_works_in_each_protocol() {
    let imap = greet(
        Service::Imap,
        "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] hi\r\n",
        &[
            ("c AUTHENTICATE PLAIN", "+ \r\n"),
            (PLAIN, "* CAPABILITY X\r\nc OK in\r\n"),
        ],
    );
    let pop3 = greet(
        Service::Pop3,
        "+OK\r\n",
        &[
            ("CAPA", "+OK\r\nSASL PLAIN\r\n.\r\n"),
            ("AUTH PLAIN", "+ \r\n"),
            (PLAIN, "+OK in\r\n"),
        ],
    );
    let smtp = greet(
        Service::Smtp,
        "220 x\r\n",
        &[
            ("EHLO [127.0.0.1]", "250-x\r\n250 AUTH PLAIN\r\n"),
            ("AUTH PLAIN", "334 \r\n"),
            (PLAIN, "235 in\r\n"),
        ],
    );
    for session in [imap.await, pop3.await, smtp.await] {
        session
            .unwrap()
            .sign_in("jo", &password("secret"), AuthMethod::Auto)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn signing_in_with_the_old_commands_works() {
    let mut imap = greet(
        Service::Imap,
        "* OK [CAPABILITY IMAP4rev1] hi\r\n",
        &[
            ("c LOGIN {2}", "+ go\r\n"),
            ("jo {7}", "+ go\r\n"),
            ("se\"cr\\t", "c OK in\r\n"),
        ],
    )
    .await
    .unwrap();
    imap.sign_in("jo", &password("se\"cr\\t"), AuthMethod::Auto)
        .await
        .unwrap();
    let mut pop3 = greet(
        Service::Pop3,
        "+OK\r\n",
        &[
            ("CAPA", "-ERR\r\n"),
            ("USER jo", "+OK\r\n"),
            ("PASS a b", "+OK\r\n"),
        ],
    )
    .await
    .unwrap();
    pop3.sign_in("jo", &password("a b"), AuthMethod::Auto)
        .await
        .unwrap();
}

#[tokio::test]
async fn nothing_can_be_smuggled_into_a_command() {
    let mut pop3 = greet(Service::Pop3, "+OK\r\n", &[("CAPA", "-ERR\r\n")])
        .await
        .unwrap();
    for bad in ["x\r\nDELE 1", "x\ny", "x\0"] {
        let e = pop3
            .sign_in("jo", &password(bad), AuthMethod::Auto)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid);
        assert!(
            pop3.sign_in(bad, &password("x"), AuthMethod::Auto)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn a_wrong_password_is_told_apart_from_a_busy_server() {
    let imap = async |answer: &str| {
        let greeting = "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] hi\r\n";
        let mut s = greet(Service::Imap, greeting, &[("c AUTHENTICATE PLAIN", answer)])
            .await
            .unwrap();
        s.sign_in("jo", &password("secret"), AuthMethod::Auto)
            .await
            .unwrap_err()
    };
    let pop3 = async |answer: &str| {
        let mut s = greet(
            Service::Pop3,
            "+OK\r\n",
            &[("CAPA", "-ERR\r\n"), ("USER jo", answer)],
        )
        .await
        .unwrap();
        s.sign_in("jo", &password("secret"), AuthMethod::Auto)
            .await
            .unwrap_err()
    };
    let smtp = async |answer: &str| {
        let script = [
            ("EHLO [127.0.0.1]", "250-x\r\n250 AUTH PLAIN\r\n"),
            ("AUTH PLAIN", answer),
        ];
        let mut s = greet(Service::Smtp, "220 x\r\n", &script).await.unwrap();
        s.sign_in("jo", &password("secret"), AuthMethod::Auto)
            .await
            .unwrap_err()
    };
    let wrong = [
        imap("c NO [AUTHENTICATIONFAILED] secret words\r\n").await,
        pop3("-ERR [AUTH] secret words\r\n").await,
        smtp("535 5.7.8 secret words\r\n").await,
    ];
    for e in wrong {
        assert_eq!(e.kind, ErrorKind::Auth);
        // What the server says is shown, but separately.
        assert!(e.detail.unwrap().contains("secret words") && !e.message.contains("secret words"));
    }
    let busy = [
        imap("c NO [UNAVAILABLE] later\r\n").await,
        pop3("-ERR [IN-USE] later\r\n").await,
        smtp("454 4.7.0 later\r\n").await,
    ];
    for e in busy {
        assert_eq!(e.kind, ErrorKind::Network, "{e:?}");
    }
}

#[tokio::test]
async fn a_server_that_accepts_only_tokens_never_gets_the_password() {
    // Anything sent would run into the assertion in the script.
    let mut s = greet(
        Service::Imap,
        "* OK [CAPABILITY IMAP4rev1 LOGINDISABLED AUTH=XOAUTH2] hi\r\n",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(
        s.sign_in("jo", &password("x"), AuthMethod::Auto)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Auth
    );
}

/// Whatever comes over the line, it ends, and only a server that says so has let us in.
#[tokio::test]
async fn damaged_conversations_end() {
    let conversations = [
        (
            Service::Imap,
            "* OK ready\r\n* CAPABILITY IMAP4rev1 AUTH=PLAIN IDLE\r\nb OK done\r\n+ \r\nc OK done\r\n",
            "C OK",
        ),
        (
            Service::Pop3,
            "+OK ready\r\n+OK list\r\nUSER\r\nSASL PLAIN\r\n.\r\n+ \r\n+OK done\r\n",
            "+OK",
        ),
        (
            Service::Smtp,
            "220 ready\r\n250-a.test\r\n250-SIZE 5\r\n250 AUTH PLAIN LOGIN\r\n334 \r\n235 done\r\n",
            "235",
        ),
        (
            Service::Sieve,
            "\"IMPLEMENTATION\" \"x\"\r\n\"SASL\" \"PLAIN\"\r\nOK\r\n",
            "never",
        ),
    ];
    for (service, sample, needed) in conversations {
        for text in crate::damage::damaged(&[sample]) {
            let (ours, mut theirs) = duplex(64 * 1024);
            theirs.write_all(&text).await.unwrap();
            theirs.shutdown().await.unwrap();
            let visit = async {
                let mut session = Session::greet(Conn::local(ours), service, "localhost").await?;
                session
                    .sign_in("jo", &password("secret"), AuthMethod::Auto)
                    .await
            };
            let limit = std::time::Duration::from_secs(5);
            let result = tokio::time::timeout(limit, visit)
                .await
                .expect("never ends");
            let text = String::from_utf8_lossy(&text).to_ascii_uppercase();
            assert!(result.is_err() || text.contains(needed), "{text}");
        }
    }
}
