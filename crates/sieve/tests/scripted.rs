//! Against a server that misbehaves.

mod common;

use common::{
    fake::{Fake, Manners, Scripts},
    rule,
};
use pr_sieve::{Action, Condition, Rule};
use pr_types::{Credential, CredentialSource, ErrorKind, Result, TlsMode, Vacation};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

const THEIRS: &str = "require \"fileinto\";\r\n# rule:[Lists]\r\nif header :contains \"subject\" \"x\" { fileinto \"X\"; }\r\n";

fn rules() -> Vec<Rule> {
    let from = |who: &str| Condition::from(who);
    vec![
        rule("1", from("one@example.org"), &[Action::File("One".into())]),
        rule("2", from("two@example.org"), &[Action::File("Two".into())]),
        rule(
            "3",
            from("three@example.org"),
            &[Action::File("Three".into())],
        ),
    ]
}

fn away() -> Vacation {
    Vacation {
        enabled: true,
        message: "Away".into(),
        ..Vacation::default()
    }
}

/// Everything that the client can do, once.
async fn everything(fake: &Fake) -> Result<()> {
    let client = fake.client();
    client.verify().await?;
    let version = client.filters().await?.version;
    let installed = client.set_rules(&rules(), version.as_deref()).await?;
    client
        .set_vacation(&away(), &["me@example.org".into()])
        .await?;
    let reply = client.vacation().await?;
    // Nobody can see through a server that lies.
    if fake.manners.lock().unwrap().answers.is_empty() {
        assert!(reply.vacation.enabled && installed.outcomes.iter().all(|o| o.on_server));
    }
    client.check("keep;").await?;
    client.remove().await
}

/// What must be true of the server at any moment: the script of somebody else is as it was, and it
/// is applied, by itself or through ours.
fn assert_intact(there: &Scripts) {
    assert_eq!(there.scripts["theirs"], THEIRS);
    match there.active.as_deref() {
        Some("theirs") => {}
        Some("postrider") => {
            let ours = &there.scripts["postrider"];
            assert!(
                ours.ends_with("include :personal :optional \"theirs\";\r\n"),
                "{ours}"
            );
        }
        other => panic!("{other:?} is active"),
    }
}

#[tokio::test]
async fn answers_in_pieces() {
    for piece in [1, 2, 7] {
        let fake = Fake::start(Manners {
            piece,
            ..Manners::default()
        })
        .await;
        fake.put("theirs", THEIRS, true);
        everything(&fake).await.unwrap();
        let there = fake.scripts();
        assert_eq!(
            (there.scripts.len(), there.active.as_deref()),
            (1, Some("theirs"))
        );
        assert_intact(&there);
    }
}

/// The connection breaks after every byte that the server says, and after every byte it hears.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_anywhere() {
    let fake = Fake::start(Manners::default()).await;
    fake.put("theirs", THEIRS, true);
    everything(&fake).await.unwrap();
    let (said, heard) = *fake.bytes.lock().unwrap();
    let step = common::number("POSTRIDER_STEP", 97) as usize;
    let (mut failed, mut done) = (0, 0);
    for (n, is_said) in (0..said)
        .map(|n| (n, true))
        .chain((0..heard).map(|n| (n, false)))
        .step_by(step)
    {
        fake.change(|m| {
            m.silent_after = is_said.then_some(n);
            m.deaf_after = (!is_said).then_some(n);
        });
        match timeout(Duration::from_secs(10), everything(&fake))
            .await
            .expect("no waiting")
        {
            // The goodbye is not worth an error.
            Ok(()) => done += 1,
            Err(e) => {
                assert!(matches!(e.kind, ErrorKind::Network), "{n} {is_said}: {e:?}");
                failed += 1;
            }
        }
        assert_intact(&fake.scripts());
        // Whatever was left behind, it is easy to go on.
        fake.change(|m| (m.silent_after, m.deaf_after) = (None, None));
        everything(&fake).await.unwrap();
        assert_eq!(fake.scripts().scripts.len(), 1);
    }
    println!("{failed} failed, {done} done");
    assert!(failed > 100 && done <= 1);
}

/// Answers that make no sense, at every step.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_answers() {
    let endless = |text: &str| text.repeat(300_000 / text.len()).into_bytes();
    let wrong: Vec<(&str, Vec<u8>)> = vec![
        ("refused", b"NO\r\n".to_vec()),
        (
            "refused with words",
            b"NO (NONSENSE \"x\" {3+}\r\nabc) {5}\r\nw\r\nx\0\r\n".to_vec(),
        ),
        ("goodbye", b"BYE \"I am tired\"\r\n".to_vec()),
        (
            "something else",
            b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(),
        ),
        ("another protocol", b"* OK IMAP4rev1\r\n".to_vec()),
        ("no text", vec![0xff, 0xfe, 0, b'\r', b'\n']),
        (
            "bytes that are no text",
            b"\"\xff\xfe\0\" \"\x80\"\r\n{}".to_vec(),
        ),
        ("a huge string", b"{99999999999999999999}\r\n".to_vec()),
        ("a large string", b"{4294967295}\r\n".to_vec()),
        ("an open quote", b"\"abc\r\nOK\r\n ".to_vec()),
        ("half a string", b"{10}\r\nabc".to_vec()),
        ("an endless line", endless("a")),
        ("an endless quote", [b"\"".to_vec(), endless("a")].concat()),
        ("endless words", endless("a ")),
        ("endless lines", endless("\"a\"\r\n")),
        ("endless empty lines", endless("\r\n")),
        (
            "endless brackets",
            [b"NO (".to_vec(), endless("(")].concat(),
        ),
        (
            "more than was asked for",
            b"\"a\" \"b\" ACTIVE\r\n\"a\" ACTIVE\r\n{}".to_vec(),
        ),
        ("nothing but success", b"OK\r\n".to_vec()),
    ];
    let commands = [
        "GREETING",
        "AUTHENTICATE",
        "CAPABILITY",
        "LISTSCRIPTS",
        "GETSCRIPT",
        "PUTSCRIPT",
        "SETACTIVE",
        "DELETESCRIPT",
        "CHECKSCRIPT",
        "LOGOUT",
    ];
    for command in commands {
        for (what, answer) in &wrong {
            let fake = Fake::start(Manners::default()).await;
            fake.put("theirs", THEIRS, true);
            fake.change(|m| m.answers = vec![(command.into(), answer.clone())]);
            let limit = Duration::from_secs(10);
            let outcome = timeout(limit, everything(&fake)).await;
            let outcome = outcome.unwrap_or_else(|_| panic!("{command}: {what} takes for ever"));
            let is_fine = outcome.is_ok();
            // What the server says is in its place, not in what we say.
            if let Err(e) = outcome {
                assert!(
                    !e.message.contains("tired") && !e.message.contains("HTTP"),
                    "{e:?}"
                );
            }
            // It says more than it has to, or less.
            let is_harmless = command == "LOGOUT"
                || [
                    "nothing but success",
                    "bytes that are no text",
                    "more than was asked for",
                ]
                .contains(what);
            assert!(!is_fine || is_harmless, "{command}: {what}");
        }
    }
}

/// Nobody can talk to us before the encryption begins.
#[tokio::test]
async fn encryption_first() {
    struct Counting(AtomicUsize);
    #[async_trait::async_trait]
    impl CredentialSource for Counting {
        async fn credential(&self) -> Result<Credential> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Credential::Password("secret".into()))
        }
        async fn invalidate(&self) {}
    }
    for (starttls, answer, kind) in [
        (false, None, ErrorKind::TlsRequired),
        (true, Some("NO \"not today\"\r\n"), ErrorKind::TlsRequired),
        (
            true,
            Some("OK\r\n\"SASL\" \"PLAIN\"\r\nOK\r\n"),
            ErrorKind::Protocol,
        ),
    ] {
        let fake = Fake::start(Manners {
            starttls,
            ..Manners::default()
        })
        .await;
        if let Some(answer) = answer {
            fake.change(|m| m.answers = vec![("STARTTLS".into(), answer.into())]);
        }
        let client = fake.client_with(TlsMode::StartTls, Arc::new(Counting(AtomicUsize::new(0))));
        let error = client.verify().await.unwrap_err();
        assert_eq!(error.kind, kind, "{error:?}");
        assert!(
            fake.heard
                .lock()
                .unwrap()
                .iter()
                .all(|c| c != "AUTHENTICATE")
        );
    }
}

#[tokio::test]
async fn a_token_is_renewed_once() {
    struct Tokens(AtomicUsize);
    #[async_trait::async_trait]
    impl CredentialSource for Tokens {
        async fn credential(&self) -> Result<Credential> {
            let n = self.0.load(Ordering::Relaxed);
            // Too long for quotes.
            Ok(Credential::Bearer(
                format!("{}{n}", "t".repeat(3000)).into(),
            ))
        }
        async fn invalidate(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    for (right, works) in [(0, true), (1, true), (2, false)] {
        let token = Some(format!("{}{right}", "t".repeat(3000)));
        let fake = Fake::start(Manners {
            token,
            ..Manners::default()
        })
        .await;
        let client = fake.client_with(TlsMode::None, Arc::new(Tokens(AtomicUsize::new(0))));
        match client.verify().await {
            Ok(_) => assert!(works),
            Err(e) => assert!(!works && e.kind == ErrorKind::Auth, "{e:?}"),
        }
    }
}

/// The server does not take a filter although it should. The others work all the same.
#[tokio::test]
async fn refused_filters() {
    // The condition of a filter, or its folder.
    for dislikes in ["two@", "\"Two\""] {
        let fake = Fake::start(Manners {
            dislikes: Some(dislikes.into()),
            ..Manners::default()
        })
        .await;
        let client = fake.client();
        let installed = client.set_rules(&rules(), None).await.unwrap();
        let on_server: Vec<bool> = installed.outcomes.iter().map(|o| o.on_server).collect();
        assert_eq!(on_server, [true, false, true]);
        assert_eq!(
            installed.outcomes[1].note.as_deref(),
            Some("The server does not accept this filter")
        );
        let script = &fake.scripts().scripts["postrider"];
        let mut lines = script.lines().filter(|l| !l.starts_with('#'));
        assert!(script.contains("three@") && !lines.any(|l| l.to_lowercase().contains("two")));
        // It is known later on, and not tried again and again.
        let found = client.filters().await.unwrap();
        assert_eq!((found.rules, found.outcomes), (rules(), installed.outcomes));
        assert!(!found.outdated);
    }

    // It does not like what it must know, or everything.
    for (dislikes, theirs, problem) in [("include :", true, true), ("require", false, false)] {
        let fake = Fake::start(Manners {
            dislikes: Some(dislikes.into()),
            ..Manners::default()
        })
        .await;
        if theirs {
            fake.put("theirs", THEIRS, true);
        }
        let before = fake.scripts();
        let outcome = fake.client().set_rules(&rules(), None).await;
        assert_eq!(fake.scripts(), before);
        match outcome {
            Ok(installed) => assert!(problem && installed.problem.is_some()),
            Err(e) => assert!(!problem && e.kind == ErrorKind::Invalid && e.detail.is_some()),
        }
    }
}

/// A server without `include` cannot apply two scripts.
#[tokio::test]
async fn no_room_for_two() {
    let extensions = "fileinto copy imap4flags variables regex mailbox vacation".to_owned();
    let fake = Fake::start(Manners {
        extensions,
        ..Manners::default()
    })
    .await;
    fake.put("theirs", THEIRS, true);
    let before = fake.scripts();
    let client = fake.client();
    let found = client.filters().await.unwrap();
    assert!(
        found
            .problem
            .as_ref()
            .is_some_and(|p| p.contains("Roundcube"))
    );
    let installed = client.set_rules(&rules(), None).await.unwrap();
    assert_eq!(installed.problem, found.problem);
    assert!(
        installed
            .outcomes
            .iter()
            .all(|o| !o.on_server && o.note == found.problem)
    );
    let error = client.set_vacation(&away(), &[]).await.unwrap_err();
    assert_eq!(
        (error.kind, Some(error.message.to_string())),
        (ErrorKind::Conflict, found.problem)
    );
    // Switching off what is off is no problem.
    client
        .set_vacation(&Vacation::default(), &[])
        .await
        .unwrap();
    client.remove().await.unwrap();
    assert_eq!(fake.scripts(), before);
}

#[tokio::test]
async fn known_reasons() {
    for (answer, kind) in [
        ("NO (QUOTA/MAXSIZE) \"too large\"\r\n", ErrorKind::Quota),
        ("NO (QUOTA) \"full\"\r\n", ErrorKind::Quota),
        ("NO (TRYLATER) \"busy\"\r\n", ErrorKind::Network),
        ("NO \"something is wrong\"\r\n", ErrorKind::Invalid),
        ("BYE (TRYLATER) \"busy\"\r\n", ErrorKind::Network),
    ] {
        let fake = Fake::start(Manners::default()).await;
        fake.change(|m| m.answers = vec![("PUTSCRIPT".into(), answer.into())]);
        let error = fake.client().set_rules(&rules(), None).await.unwrap_err();
        assert_eq!(error.kind, kind, "{answer}: {error:?}");
        assert!(answer.contains(error.detail.as_deref().unwrap()));
        assert_eq!(fake.scripts(), Scripts::default());
    }
}

/// Whoever does not want to wait any longer leaves nothing half done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_at_any_point() {
    let fake = Fake::start(Manners {
        piece: 200,
        ..Manners::default()
    })
    .await;
    fake.put("theirs", THEIRS, true);
    let (client, rules) = (fake.client(), rules());
    let mut finished = 0;
    for millis in (0..40).map(|n| n * 5) {
        let version = client.filters().await.unwrap().version;
        let change = client.set_rules(&rules, version.as_deref());
        finished += u32::from(timeout(Duration::from_millis(millis), change).await.is_ok());
        assert_intact(&fake.scripts());
        client.remove().await.unwrap();
        assert_eq!(fake.scripts().active.as_deref(), Some("theirs"));
    }
    println!("{finished} of 40 finished");
}
