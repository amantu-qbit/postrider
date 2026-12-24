//! Signing in, and what servers can bear.

mod common;

use common::{SERVERS, client, mail, net, places, rule, server};
use pr_sieve::{Action, Condition, Rule, SieveClient, Text};
use pr_testbed::{
    Server, Testbed,
    lag::{Lag, Side},
};
use pr_types::{
    AuthMethod, Credential, CredentialSource, ErrorKind, Result, StaticCredential, TlsMode,
    Vacation,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[tokio::test(flavor = "multi_thread")]
async fn every_way_to_sign_in() {
    let Some(tb) = Testbed::get() else { return };
    for kind in SERVERS {
        let user = tb.user_on(kind, "auth");
        let ports = tb.ports(kind);
        let mut worked = Vec::new();
        for (port, tls) in [
            (ports.sieve, TlsMode::StartTls),
            (ports.sieve_plain, TlsMode::None),
        ] {
            for auth in [
                AuthMethod::Auto,
                AuthMethod::Plain,
                AuthMethod::Login,
                AuthMethod::CramMd5,
                AuthMethod::ScramSha1,
                AuthMethod::ScramSha256,
                AuthMethod::OAuth2,
            ] {
                let mut config = server(port.unwrap(), tls, &user.name);
                config.auth = auth;
                let credential = match auth {
                    AuthMethod::OAuth2 if kind == Server::Full => {
                        Credential::Bearer(tb.access_token(&user, Duration::from_secs(600)).into())
                    }
                    AuthMethod::OAuth2 => continue,
                    _ => Credential::Password(user.password.clone().into()),
                };
                let client = SieveClient::new(
                    net(&tb),
                    config.clone(),
                    Arc::new(StaticCredential(credential)),
                );
                match client.verify().await {
                    Ok(caps) => {
                        assert!(
                            caps.has("fileinto")
                                && caps.can_check
                                && !caps.implementation.is_empty()
                        );
                        worked.push((tls, auth));
                    }
                    // A server need not offer all of them.
                    Err(e) => assert_eq!(e.kind, ErrorKind::Unsupported, "{auth:?}: {e:?}"),
                }
                let wrong = Credential::Password("wrong".into());
                if tls == TlsMode::StartTls && auth == AuthMethod::Auto {
                    let client =
                        SieveClient::new(net(&tb), config, Arc::new(StaticCredential(wrong)));
                    let error = client.verify().await.unwrap_err();
                    assert_eq!(error.kind, ErrorKind::Auth, "{error:?}");
                }
            }
        }
        println!("{kind:?}: {worked:?}");
        assert!(worked.contains(&(TlsMode::StartTls, AuthMethod::Auto)));
        assert!(worked.contains(&(TlsMode::None, AuthMethod::Plain)));
    }
}

/// A token that has expired is renewed without a word.
#[tokio::test(flavor = "multi_thread")]
async fn expired_token() {
    struct Tokens {
        old: String,
        new: String,
        renewed: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl CredentialSource for Tokens {
        async fn credential(&self) -> Result<Credential> {
            let is_new = self.renewed.load(Ordering::Relaxed) > 0;
            let token = if is_new { &self.new } else { &self.old };
            Ok(Credential::Bearer(token.clone().into()))
        }
        async fn invalidate(&self) {
            self.renewed.fetch_add(1, Ordering::Relaxed);
        }
    }
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_on(Server::Full, "token");
    let old = tb.access_token(&user, Duration::from_secs(1));
    tokio::time::sleep(Duration::from_secs(3)).await;
    let tokens = Arc::new(Tokens {
        old,
        new: tb.access_token(&user, Duration::from_secs(600)),
        renewed: AtomicUsize::new(0),
    });
    let config = server(tb.full().sieve.unwrap(), TlsMode::StartTls, &user.name);
    let client = SieveClient::new(net(&tb), config, tokens.clone());
    client.verify().await.unwrap();
    assert_eq!(tokens.renewed.load(Ordering::Relaxed), 1);
}

/// More filters than we put on a server, and long texts for them to look at.
#[tokio::test(flavor = "multi_thread")]
async fn large() {
    let Some(tb) = Testbed::get() else { return };
    for kind in SERVERS {
        let user = tb.user_on(kind, "large");
        let client = client(&tb, &user);
        tb.imap(&user).create("Orders");
        let rules: Vec<Rule> = (0..400)
            .map(|n| {
                let condition = Condition::Any(vec![
                    Condition::from(&format!("person{n}@example.org")),
                    Condition::subject(&format!("your order {n} has been shipped")),
                ]);
                let label = Action::Flag(format!("r{n}"));
                let actions = [Action::mark_read(), label, Action::File("Orders".into())];
                rule(&n.to_string(), condition, &actions)
            })
            .collect();
        let start = Instant::now();
        let installed = client.set_rules(&rules, None).await.unwrap();
        let stored = start.elapsed();
        let count = installed.outcomes.iter().filter(|o| o.on_server).count();
        assert!((200..300).contains(&count), "{count}");
        for (n, outcome) in installed.outcomes.iter().enumerate() {
            let note = "All filters together are too much for the server";
            let note = (n >= count).then_some(note);
            assert_eq!(
                (outcome.on_server, outcome.note.as_deref()),
                (n < count, note)
            );
        }
        let size = client.get("postrider").await.unwrap().len();
        let start = Instant::now();
        let last = count - 1;
        let subject = format!("Your order {last} has been shipped");
        tb.deliver(
            &user,
            mail("a", "person7@example.org", &user.name, &subject).as_bytes(),
        );
        let there = places(&tb, &user, 1);
        println!(
            "{kind:?}: {count} rules, {size} bytes, stored after {stored:?}, delivered after {:?}",
            start.elapsed()
        );
        // The server has come to the end of the script.
        let flags = ["r7", &format!("r{last}"), "\\Seen"].map(String::from);
        assert_eq!(there["a"], [("Orders".to_owned(), flags.into())]);

        // Some that look into the text.
        let rules: Vec<Rule> = (0..5)
            .map(|n| {
                let text = Text::Words(format!("the needle number {n}"));
                rule(
                    &n.to_string(),
                    Condition::Body(text),
                    &[Action::Flag(format!("b{n}"))],
                )
            })
            .collect();
        let version = installed.version.as_deref();
        client.set_rules(&rules, version).await.unwrap();
        let line = "The quick brown fox jumps over the lazy dog and eats the needle numbers.\r\n";
        let mut raw = mail("b", "a@example.org", &user.name, "long");
        raw.push_str(&line.repeat(1024 * 1024 / line.len()));
        raw.push_str("the needle\r\nnumber 4\r\n");
        let start = Instant::now();
        tb.deliver(&user, raw.as_bytes());
        let there = places(&tb, &user, 2);
        println!(
            "{kind:?}: 1 MB of text, delivered after {:?}",
            start.elapsed()
        );
        assert_eq!(there["b"], [("INBOX".to_owned(), ["b4".to_owned()].into())]);
        tb.remove(&user);
    }
}

/// What a change costs on a slow line.
#[tokio::test(flavor = "multi_thread")]
async fn round_trips() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_on(Server::Full, "lag");
    let lag = Lag::to((tb.host(), tb.full().sieve.unwrap()));
    lag.set_rtt(Duration::from_millis(40));
    let password = Credential::Password(user.password.clone().into());
    let config = server(lag.port(), TlsMode::StartTls, &user.name);
    let client = SieveClient::new(net(&tb), config, Arc::new(StaticCredential(password)));
    let rules = [rule("1", Condition::subject("x"), &[Action::star()])];
    let away = Vacation {
        enabled: true,
        message: "Away".into(),
        ..Vacation::default()
    };
    for what in [
        "verify",
        "filters",
        "set_rules",
        "filters again",
        "set_vacation",
    ] {
        let before = (lag.round_trips(), lag.bytes(Side::Server));
        let start = Instant::now();
        match what {
            "verify" => drop(client.verify().await.unwrap()),
            "set_rules" => drop(client.set_rules(&rules, None).await.unwrap()),
            "set_vacation" => drop(client.set_vacation(&away, &[]).await.unwrap()),
            _ => drop(client.filters().await.unwrap()),
        }
        let trips = lag.round_trips() - before.0;
        println!(
            "{what}: {:?}, {trips} round trips, {} bytes from the server",
            start.elapsed(),
            lag.bytes(Side::Server) - before.1
        );
        assert!(trips <= 14, "{trips}");
    }
}
