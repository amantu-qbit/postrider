use super::*;
use crate::accounts::testing::{Nobody, Only, Rich, reopen};
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use pr_store::AccountSettings;
use pr_types::api::{Action, SyncPhase};
use pr_types::{AccountConfig, AuthMethod, Error, ErrorKind, SignIn, TlsMode};

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

async fn bench() -> Bench {
    let server = FakeServer::new(Style::Folders);
    server.deliver(
        "INBOX",
        mail("Ann Friend <ann@friends.example>", "Lunch", "At noon?"),
    );
    server.deliver(
        "INBOX",
        mail("Bob Friend <bob@friends.example>", "Dinner", "At eight?"),
    );
    Bench::new(server).await
}

async fn look(b: &Bench) -> Diagnostics {
    diagnostics(&b.session, Duration::from_secs(90))
        .await
        .unwrap()
}

#[test]
fn the_numbers_are_those_of_the_program() {
    run(async {
        let mut b = bench().await;
        b.server.offline(true);
        b.until("it is offline", async || !b.account().is_online())
            .await;
        b.act(b.thread("Lunch").await, Action::Star).await;
        let d = look(&b).await;
        assert_eq!((d.version.as_str(), d.uptime_secs), ("0.0.0-test", 90));
        assert_eq!((d.messages, d.threads, d.queued_operations), (2, 2, 1));
        assert!(d.database_bytes > 0);
        // This program is larger than a megabyte and smaller than the memory of the computer.
        println!("{} KB of memory", d.memory_bytes >> 10);
        assert!(
            (1 << 20..1 << 40).contains(&d.memory_bytes),
            "{}",
            d.memory_bytes
        );
        b.server.offline(false);
        b.settled().await;
        assert_eq!(look(&b).await.queued_operations, 0);
    });
}

/// What Linux itself says about it.
#[cfg(target_os = "linux")]
#[test]
fn memory_is_what_the_process_occupies() {
    run(async {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let read = |name: &str| {
            let line = status.lines().find_map(|l| l.strip_prefix(name)).unwrap();
            line.trim().trim_end_matches(" kB").parse::<u64>().unwrap() << 10
        };
        // All that belongs to this process alone, and not more than what it uses together with others.
        let (own, all) = (read("RssAnon:"), read("VmRSS:"));
        let ours = memory().await;
        assert!(
            ours > own / 2 && ours < all * 3 / 2,
            "{ours}, where {own} of {all} are its own"
        );
    });
}

#[test]
fn accounts_say_how_they_are_connected() {
    run(async {
        let mut b = bench().await;
        let rich = Rich::around(&b.server);
        reopen(&mut b, Only(rich.clone()), 200).await;
        let before = look(&b).await.accounts.remove(0);
        assert_eq!(
            (before.connected, before.push, &before.tls),
            (false, false, &None),
            "nothing has begun"
        );
        b.session.begin().await.unwrap();
        b.until("it is connected", async || b.account().is_online())
            .await;
        b.settled().await;
        b.until("the server announces changes", async || {
            b.account().is_listening()
        })
        .await;
        let a = look(&b).await.accounts.remove(0);
        assert_eq!((a.account_id, a.protocol.as_str()), (b.id, "imap"));
        assert_eq!((a.connected, a.push, &a.last_error), (true, true, &None));
        assert_eq!(
            a.tls.as_deref(),
            Some("TLS 1.3, X25519MLKEM768, AES-256-GCM")
        );
        assert!(
            a.caps.quota && a.last_sync.is_some_and(|at| b.session.now() - at < 60),
            "{a:?}"
        );
        // The connection fails.
        b.server.offline(true);
        b.until("it is offline", async || !b.account().is_online())
            .await;
        let c = look(&b).await.accounts.remove(0);
        assert_eq!((c.connected, c.push, c.tls), (false, false, None));
        assert_eq!(
            (c.caps, c.last_sync),
            (a.caps, a.last_sync),
            "what is known stays known"
        );
        // The password is wrong.
        b.server.fault(Call::Verify, Fault::Before(ErrorKind::Auth));
        b.server.offline(false);
        b.until("it says so", async || {
            b.account().status().state == SyncPhase::Error
        })
        .await;
        let e = look(&b)
            .await
            .accounts
            .remove(0)
            .last_error
            .expect("there is an error");
        assert_eq!(e.kind, ErrorKind::Auth);
    });
}

#[test]
fn accounts_that_do_not_run_are_there_too() {
    run(async {
        let mut b = bench().await;
        let off = AccountSettings {
            enabled: Some(false),
            ..Default::default()
        };
        b.session.store.update_account(b.id, off).await.unwrap();
        b.restart().await;
        let a = look(&b).await.accounts.remove(0);
        assert_eq!(
            (a.connected, a.push, a.tls, a.last_error),
            (false, false, None, None)
        );
        // Its settings make no sense, so there is nothing that could run.
        reopen(&mut b, Nobody, 200).await;
        let a = look(&b).await.accounts.remove(0);
        assert_eq!(
            (a.account_id, a.connected, a.last_sync),
            (b.id, false, None)
        );
    });
}

/// It is meant to be sent to somebody who helps.
#[test]
fn nothing_says_who_the_user_is_or_which_servers_they_use() {
    run(async {
        let mut b = bench().await;
        let server = |host: &str| ServerConfig {
            host: host.into(),
            port: 993,
            tls: TlsMode::Implicit,
            username: "secret-login".into(),
            auth: AuthMethod::Auto,
        };
        let config = AccountConfig {
            incoming: Incoming::Jmap {
                session_url: "https://Jmap.Secret-Host.example/session".into(),
                username: "secret-login".into(),
            },
            outgoing: Outgoing::Smtp {
                server: server("Smtp.Secret-Host.example"),
            },
            sieve: Some(server("sieve.secret-host.example")),
            sign_in: SignIn::Password,
        };
        let new = AccountSettings {
            name: Some("My secret name".into()),
            config: Some(config),
            ..Default::default()
        };
        b.session.store.update_account(b.id, new).await.unwrap();
        let rich = Rich::around(&b.server);
        let features = [
            "CONDSTORE",
            "RFC 9051",
            "greeting: jmap.secret-host.example ready",
            "hello SMTP.SECRET-HOST.EXAMPLE",
            "SIEVE at sieve.secret-host.example",
            "ID of me@example.com",
            "you are at example.com",
            "https://vendor.example/ns/quota",
            &"x".repeat(1000),
        ];
        rich.answers().caps.features = features
            .iter()
            .map(|f| f.to_string())
            .chain((0..500).map(|n| format!("X{n}")))
            .collect();
        reopen(&mut b, Only(rich), 200).await;
        b.session.begin().await.unwrap();
        b.until("it is connected", async || b.account().is_online())
            .await;
        b.settled().await;
        let d = look(&b).await;
        let features = &d.accounts[0].caps.features;
        assert_eq!(
            (features[0].as_str(), features[1].as_str()),
            ("CONDSTORE", "RFC 9051")
        );
        assert_eq!(features.len(), MAX_FEATURES);
        assert_eq!(d.accounts[0].protocol, "jmap");
        let json = serde_json::to_string(&d).unwrap().to_lowercase();
        println!("{} bytes of JSON", json.len());
        for secret in [
            "secret", "example", "me@", "friend", "lunch", "vendor", "ann", "bob",
        ] {
            assert!(!json.contains(secret), "{secret:?} is in {json}");
        }
    });
}

#[test]
fn a_store_that_does_not_work_is_an_error() {
    run(async {
        let b = bench().await;
        b.session.store.close().await.unwrap();
        let e: Error = diagnostics(&b.session, Duration::ZERO).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Storage);
    });
}
