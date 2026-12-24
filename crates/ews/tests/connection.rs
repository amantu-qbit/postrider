//! Signing in, connections, and everything between a request and its answer.

mod support;

use bytes::Bytes;
use pr_ews::EwsProvider;
use pr_ews::mock::{DOMAIN, EwsServer, Fault, Mailbox, Offer, PASSWORD, Quirks, Trouble};
use pr_net::{NetContext, NetOptions};
use pr_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::client::Client;
use support::relay::Relay;
use support::*;

/// A password that can be changed, or tokens one after the other.
struct Source {
    current: Mutex<Credential>,
    next: Mutex<Vec<Credential>>,
    invalidated: AtomicUsize,
}

impl Source {
    fn new(credential: Credential) -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(credential),
            next: Mutex::default(),
            invalidated: AtomicUsize::new(0),
        })
    }
    fn password(password: &str) -> Arc<Self> {
        Self::new(Credential::Password(password.into()))
    }
}

#[async_trait::async_trait]
impl CredentialSource for Source {
    async fn credential(&self) -> Result<Credential> {
        Ok(self.current.lock().unwrap().clone())
    }
    async fn invalidate(&self) {
        self.invalidated.fetch_add(1, Ordering::SeqCst);
        if let Some(next) = self.next.lock().unwrap().pop() {
            *self.current.lock().unwrap() = next;
        }
    }
}

fn provider_as(server: &EwsServer, name: &str, source: Arc<Source>) -> EwsProvider {
    let net = NetContext::new(NetOptions::default()).unwrap();
    EwsProvider::new(net, server.url(), name.to_owned(), source)
}

async fn verify(provider: &EwsProvider) -> Result<Vec<String>> {
    MailProvider::verify(provider)
        .await
        .map(|caps| caps.features)
}

async fn kind(provider: &EwsProvider) -> ErrorKind {
    verify(provider).await.unwrap_err().kind
}

async fn start(offers: &[Offer]) -> (EwsServer, Mailbox) {
    let server = EwsServer::start().await;
    server.quirks(|q| q.offers = offers.to_vec());
    let anna = server.user("anna@example.org");
    (server, anna)
}

#[tokio::test]
async fn a_name_can_be_written_in_three_ways() {
    for offers in [
        &[Offer::Negotiate, Offer::Ntlm][..],
        &[Offer::Basic],
        &[Offer::Basic, Offer::Ntlm],
    ] {
        let (server, anna) = start(offers).await;
        anna.set_password("pä$$wörd €");
        for name in [
            "anna@example.org",
            "ANNA@Example.org",
            " anna ",
            "Anna",
            &anna.login(),
            "corp\\ANNA",
        ] {
            let provider = provider_as(&server, name, Source::password("pä$$wörd €"));
            let features = verify(&provider)
                .await
                .unwrap_or_else(|e| panic!("{offers:?} {name}: {e:?}"));
            let scheme = if offers.contains(&Offer::Ntlm) {
                "NTLM"
            } else {
                "Basic"
            };
            assert_eq!(features, ["Exchange 2019 (15.2.1544.4)", scheme]);
        }
        let stranger = provider_as(&server, "OTHER\\anna", Source::password("pä$$wörd €"));
        assert_eq!(kind(&stranger).await, ErrorKind::Auth);
        mock::check_only(&server);
    }
}

#[tokio::test]
async fn one_sign_in_is_enough_for_a_connection() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    for n in 0..20 {
        anna.deliver(simple(&format!("m {n}")));
        verify(&provider).await.unwrap();
    }
    assert_eq!((server.connections(), server.sign_ins()), (1, 1));

    // Where every request has to sign in, it does so on the same connection.
    server.quirks(|q| q.forgets_sign_in = true);
    for _ in 0..4 {
        verify(&provider).await.unwrap();
    }
    assert_eq!((server.connections(), server.sign_ins()), (0, 3));
    mock::check_only(&server);
}

#[tokio::test]
async fn a_wrong_password_is_sent_once() {
    for offers in [&[Offer::Ntlm][..], &[Offer::Basic]] {
        let (server, anna) = start(offers).await;
        let source = Source::password("wrong");
        let provider = Arc::new(provider_as(&server, "anna", source.clone()));
        let all = (0..12).map(|_| {
            let provider = provider.clone();
            tokio::spawn(async move { kind(&provider).await })
        });
        for outcome in futures_util::future::join_all(all).await {
            assert_eq!(outcome.unwrap(), ErrorKind::Auth);
        }
        // Whatever is asked for, and also after a break.
        assert_eq!(
            provider.list_mailboxes().await.unwrap_err().kind,
            ErrorKind::Auth
        );
        provider.trim().await;
        assert_eq!(kind(&provider).await, ErrorKind::Auth);
        assert_eq!(anna.wrong_passwords(), 1, "{offers:?}");
        assert!(source.invalidated.load(Ordering::SeqCst) >= 1);

        *source.current.lock().unwrap() = Credential::Password(PASSWORD.into());
        verify(&provider).await.unwrap();
        assert_eq!(anna.wrong_passwords(), 0);

        // The password is changed on the server. The old one is found out once, on whatever
        // connection comes first.
        anna.set_password("another");
        provider.trim().await;
        for _ in 0..5 {
            assert_eq!(kind(&provider).await, ErrorKind::Auth);
        }
        assert_eq!(anna.wrong_passwords(), 1);
        mock::check_only(&server);
    }
}

#[tokio::test]
async fn servers_that_want_something_else() {
    let (server, _) = start(&[Offer::Negotiate]).await;
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    let error = verify(&provider).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert!(error.message.contains("Kerberos"), "{error}");
    server.quirks(|q| q.offers = vec![Offer::Bearer]);
    assert_eq!(kind(&provider).await, ErrorKind::Auth);
    server.quirks(|q| q.offers = Vec::new());
    assert_eq!(kind(&provider).await, ErrorKind::Unsupported);
    // It is not held against the password.
    server.quirks(|q| q.offers = vec![Offer::Ntlm]);
    verify(&provider).await.unwrap();
    mock::check_only(&server);
}

#[tokio::test]
async fn tokens_expire() {
    let (server, anna) = start(&[Offer::Ntlm, Offer::Bearer]).await;
    let token = |text: String| Credential::Bearer(text.into());
    let source = Source::new(token(anna.token()));
    let provider = provider_as(&server, "anna@example.org", source.clone());
    verify(&provider).await.unwrap();
    source.next.lock().unwrap().push(token(anna.renew_token()));
    verify(&provider).await.unwrap();
    assert_eq!(source.invalidated.load(Ordering::SeqCst), 1);
    // Another one does not help either.
    anna.renew_token();
    assert_eq!(kind(&provider).await, ErrorKind::Auth);
    mock::check_only(&server);
}

#[tokio::test]
async fn servers_close_connections_when_they_like() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    anna.deliver(simple("here"));
    for requests in [2, 3, 5] {
        server.quirks(|q| q.requests_per_connection = Some(requests));
        let user = mock::user(&server, "anna");
        let client = Client::new(&user).await;
        assert!(client.store.row("here").is_some());
    }
    // With NTLM nobody can sign in where every answer is the last.
    server.quirks(|q| q.requests_per_connection = Some(1));
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    assert_eq!(kind(&provider).await, ErrorKind::Unsupported);
    assert_eq!(anna.wrong_passwords(), 0);
    mock::check_only(&server);
}

/// Where a password goes with every request, that is no obstacle, not even for sending.
#[tokio::test]
async fn every_answer_may_be_the_last_of_its_connection() {
    let (server, anna) = start(&[Offer::Basic]).await;
    let bert = server.user("bert@example.org");
    server.quirks(|q| q.requests_per_connection = Some(1));
    let users = ["anna", "bert"].map(|name| mock::user(&server, name));
    let provider = users[0].provider();
    for subject in ["one", "two"] {
        let message = Bytes::from(letter(subject, &users[0], &[&users[1]], &[]));
        let env = envelope(&users[0], &[&users[1]]);
        provider.submit(&env, &message).await.unwrap();
    }
    assert_eq!(bert.messages("inbox").len(), 2);
    let drafts = anna.folder("drafts");
    append(&provider, &drafts, &simple("three"), Flags::DRAFT, None)
        .await
        .unwrap();
    assert_eq!(anna.messages("drafts").len(), 1);
    mock::check_only(&server);
}

/// The line may break in the middle of signing in. That says nothing about the server, so it is no
/// reason to give up for good or to fall back on something else.
#[tokio::test]
async fn an_accident_while_signing_in_is_no_verdict() {
    let (server, anna) = start(&[Offer::Ntlm, Offer::Basic]).await;
    let user = mock::user(&server, "anna");
    let relay = Relay::new(&user).await;
    MailProvider::verify(&user.provider_at(&relay.url))
        .await
        .unwrap();
    let (up, down) = relay.traffic();
    let mut survived = 0;
    for part in 0..40 {
        for fault in [
            relay::Fault::CutAnswer(part * down / 40),
            relay::Fault::CutRequest(part * up / 40),
            relay::Fault::LoseAnswer(part * up / 40),
        ] {
            let provider = user.provider_at(&relay.url);
            relay.arm(fault);
            let outcome = verify(&provider).await;
            assert!(relay.disarm(), "{fault:?}");
            match outcome {
                Ok(features) => {
                    assert_eq!(features.last().unwrap(), "NTLM", "{fault:?}");
                    survived += 1;
                }
                Err(e) => assert!(e.is_transient(), "{fault:?}: {e:?}"),
            }
            assert_eq!(verify(&provider).await.unwrap().last().unwrap(), "NTLM");
        }
    }
    assert!(survived > 0);
    assert_eq!(anna.wrong_passwords(), 0);
    server.violations();
}

/// After a night in which the computer slept, or in another network, a connection may look well and
/// be dead. What must not be sent twice does not go over it before it has shown that it lives.
#[tokio::test]
async fn a_message_does_not_go_out_on_a_dead_connection() {
    async fn send_twice(offers: &[Offer], forgets: bool) {
        let (server, _) = start(offers).await;
        server.quirks(|q| q.forgets_sign_in = forgets);
        let bert = server.user("bert@example.org");
        let users = ["anna", "bert"].map(|name| mock::user(&server, name));
        let relay = Relay::new(&users[0]).await;
        let provider = users[0].provider_at(&relay.url);
        let send = async |subject: &str| {
            let message = Bytes::from(letter(subject, &users[0], &[&users[1]], &[]));
            let env = envelope(&users[0], &[&users[1]]);
            provider.submit(&env, &message).await
        };
        // Often enough to find out that every request has to sign in.
        for subject in ["one", "two", "three"] {
            send(subject).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(2500)).await;
        relay.go_silent();
        let begun = std::time::Instant::now();
        send("four").await.unwrap();
        assert!(begun.elapsed() < Duration::from_secs(60));
        assert_eq!(bert.messages("inbox").len(), 4);
        mock::check_only(&server);
    }
    tokio::join!(
        send_twice(&[Offer::Ntlm], false),
        send_twice(&[Offer::Ntlm], true),
        send_twice(&[Offer::Basic], false),
    );
}

#[tokio::test]
async fn a_connection_that_has_died_in_the_meantime_is_replaced() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    verify(&provider).await.unwrap();
    server.fail(Fault::new("GetFolder", Trouble::BreakBefore));
    verify(&provider).await.unwrap();
    // If it goes on like this, something else is wrong.
    server.fail(Fault::new("GetFolder", Trouble::BreakBefore).times(2));
    assert_eq!(kind(&provider).await, ErrorKind::Network);
    // What may have happened already is not simply repeated.
    let inbox = anna.folder("inbox");
    server.fail(Fault::new("CreateItem", Trouble::BreakAfter));
    let error = append(&provider, &inbox, &simple("once"), Flags::SEEN, None)
        .await
        .unwrap_err();
    assert!(
        matches!(error.kind, ErrorKind::Uncertain | ErrorKind::Network),
        "{error:?}"
    );
    assert_eq!(anna.messages("inbox").len(), 1);
    mock::check_only(&server);
}

#[tokio::test]
async fn not_every_address_is_that_of_exchange() {
    let (server, _) = start(&[Offer::Ntlm]).await;
    let at = |url: String| {
        let net = NetContext::new(NetOptions::default()).unwrap();
        EwsProvider::new(net, url, "anna".into(), Source::password(PASSWORD))
    };
    let host = server.url().replace("/EWS/Exchange.asmx", "");
    verify(&at(host.clone())).await.unwrap();
    verify(&at(host.clone() + "/ews")).await.unwrap_err();
    assert_eq!(
        kind(&at(host.clone() + "/owa/")).await,
        ErrorKind::Unsupported
    );
    for (url, expected) in [
        ("", ErrorKind::Invalid),
        ("mail example", ErrorKind::Invalid),
        ("ftp://127.0.0.1/", ErrorKind::Invalid),
        ("http://192.0.2.1/EWS/Exchange.asmx", ErrorKind::TlsRequired),
        ("https://127.0.0.1:1/EWS/Exchange.asmx", ErrorKind::Network),
    ] {
        assert_eq!(kind(&at(url.into())).await, expected, "{url}");
    }
    server.violations();
}

#[tokio::test]
async fn a_busy_server_says_how_long_to_wait() {
    let (server, _) = start(&[Offer::Ntlm]).await;
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    server.fail(Fault::throttled("GetFolder", 1500));
    let error = verify(&provider).await.unwrap_err();
    assert_eq!(
        (error.kind, error.retry_after),
        (ErrorKind::RateLimited, Some(Duration::from_millis(1500)))
    );
    for (trouble, expected, wait) in [
        (
            Trouble::Refuse {
                status: 503,
                code: String::new(),
                back_off: Some(7000),
            },
            ErrorKind::RateLimited,
            Some(7),
        ),
        (
            Trouble::Refuse {
                status: 503,
                code: String::new(),
                back_off: None,
            },
            ErrorKind::Network,
            None,
        ),
        (
            Trouble::Refuse {
                status: 502,
                code: String::new(),
                back_off: None,
            },
            ErrorKind::Network,
            None,
        ),
        (
            Trouble::Refuse {
                status: 403,
                code: String::new(),
                back_off: None,
            },
            ErrorKind::Permission,
            None,
        ),
        (
            Trouble::Refuse {
                status: 500,
                code: "ErrorMailboxMoveInProgress".into(),
                back_off: None,
            },
            ErrorKind::Network,
            None,
        ),
        (
            Trouble::Refuse {
                status: 500,
                code: "ErrorTooManyObjectsOpened".into(),
                back_off: None,
            },
            ErrorKind::RateLimited,
            None,
        ),
        (
            Trouble::Refuse {
                status: 500,
                code: "ErrorSomethingNew".into(),
                back_off: None,
            },
            ErrorKind::Protocol,
            None,
        ),
    ] {
        server.fail(Fault::new("GetFolder", trouble.clone()));
        let error = verify(&provider).await.unwrap_err();
        assert_eq!(
            (error.kind, error.retry_after),
            (expected, wait.map(Duration::from_secs)),
            "{trouble:?}"
        );
        assert!(
            !error.message.contains("Error") && !error.message.contains("anna"),
            "{error:?}"
        );
    }
    verify(&provider).await.unwrap();
    mock::check_only(&server);
}

#[tokio::test]
async fn older_servers_are_spoken_to_in_their_language() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    let curious = |subject: &str| {
        simple(subject).replacen(
            "\r\n",
            "\r\nDisposition-Notification-To: someone@example.org\r\n",
            1,
        )
    };
    for (version, name) in [
        ([15, 0, 516, 32], "Exchange 2013"),
        ([15, 0, 847, 32], "Exchange 2013"),
        ([15, 1, 2507, 6], "Exchange 2016"),
    ] {
        server.quirks(|q| q.version = version);
        let user = mock::user(&server, "anna");
        for subject in ["read", "deleted", "moved"] {
            anna.deliver(curious(subject));
        }
        let client = Client::new(&user).await;
        let features = verify(&client.provider).await.unwrap();
        assert!(features[0].starts_with(name), "{features:?}");
        flag(
            &client.provider,
            &[client.r("read")],
            Flags::SEEN,
            Flags::empty(),
        )
        .await
        .unwrap();
        client
            .apply(RemoteOp::Delete {
                refs: vec![client.r("deleted")],
            })
            .await;
        let trash = client.folder(MailboxRole::Trash);
        client
            .apply(RemoteOp::Move {
                refs: vec![client.r("moved")],
                from: client.folder(MailboxRole::Inbox),
                to: trash,
            })
            .await;
        assert_eq!(server.receipts(), [""; 0], "{version:?}");
        assert!(anna.messages("inbox").iter().all(|m| m.read));
        for message in anna
            .messages("inbox")
            .iter()
            .chain(&anna.messages("deleteditems"))
        {
            anna.delete(&message.id);
        }
    }
    // Before 2013 there is too much that is missing.
    server.quirks(|q| q.version = [14, 3, 123, 3]);
    let provider = provider_as(&server, "anna", Source::password(PASSWORD));
    assert_eq!(kind(&provider).await, ErrorKind::Unsupported);
}

#[tokio::test]
async fn too_large_for_the_web_server_or_for_exchange() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    let bert = server.user("bert@example.org");
    server.quirks(|q| {
        q.max_message_size = 300_000;
        q.max_request_size = 1_000_000;
    });
    let user = mock::user(&server, "anna");
    let other = mock::user(&server, "bert");
    let provider = user.provider();
    let caps = MailSubmitter::verify(&provider).await.unwrap();
    assert_eq!(caps.max_size, Some(300_000));
    let env = envelope(&user, &[&other]);
    for size in [400_000, 900_000, 9_000_000] {
        let message =
            letter("large", &user, &[&other], &[]) + &"Filler text.\r\n".repeat(size / 14);
        let error = provider
            .submit(&env, &Bytes::from(message.clone()))
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Quota, "{size}: {error:?}");
    }
    let small = letter("small", &user, &[&other], &[]);
    provider.submit(&env, &Bytes::from(small)).await.unwrap();
    assert_eq!(bert.messages("inbox").len(), 1);
    // Storing has only the limit of the web server.
    let sent = anna.folder("sentitems");
    let large = simple("large") + &"Filler text.\r\n".repeat(9_000_000 / 14);
    let error = append(&provider, &sent, &large, Flags::SEEN, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Quota, "{error:?}");
    anna.set_full(true);
    let error = append(&provider, &sent, &simple("full"), Flags::SEEN, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Quota, "{error:?}");
    mock::check_only(&server);
}

/// Whatever is dropped at whatever moment, the next request gets its own answer, and nothing is
/// used up.
#[tokio::test]
async fn abandoned_requests_do_no_harm() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    let names: Vec<String> = (0..30).map(|n| format!("folder {n}")).collect();
    for name in &names {
        anna.add_folder("msgfolderroot", name);
        anna.store(name, simple(name), 1_700_000_000);
    }
    server.latency(Duration::from_millis(1));
    let user = mock::user(&server, "anna");
    let client = Client::new(&user).await;
    let (mut dropped, mut done, mut polls) = (0, 0, 0);
    for round in 0..400 {
        let name = &names[round % names.len()];
        let r = [client.r(name)];
        let sink = Sink::default();
        let request = ContentRequest {
            token: 1,
            r#ref: r[0].clone(),
            parts: client.row(name).parts,
            want_raw: round % 3 == 0,
            max_part_bytes: 1000,
        };
        let work = async {
            if round % 2 == 0 {
                let found = client.provider.fetch_messages(&r).await.unwrap();
                assert_eq!(store::headers(&found[0]).subject, *name);
            } else {
                client
                    .provider
                    .fetch_content(vec![request], Priority::Interactive, &sink)
                    .await
                    .unwrap();
                assert_eq!(sink.0.lock().unwrap().len(), 1);
            }
        };
        // From none at all up to the end, and again.
        match dropped_after(polls, round % 4 < 2, work).await {
            None => {
                dropped += 1;
                polls += round % 2;
            }
            Some(()) => {
                done += 1;
                polls = 0;
            }
        }
    }
    assert!(dropped > 100 && done > 3, "{dropped} {done}");
    // Every permit is there again.
    server.latency(Duration::ZERO);
    let many = (0..40).map(|_| verify(&client.provider));
    let many = futures_util::future::join_all(many);
    for outcome in tokio::time::timeout(LONG, many).await.unwrap() {
        outcome.unwrap();
    }
    mock::check_only(&server);
}

/// The server allows 27 requests at a time by default. Other programs of the user want some too.
#[tokio::test]
async fn few_requests_at_a_time() {
    let (server, anna) = start(&[Offer::Ntlm]).await;
    for n in 0..120 {
        anna.store("inbox", simple(&format!("m {n}")), 1_700_000_000 + n);
    }
    server.quirks(|q: &mut Quirks| q.max_requests = 7);
    server.latency(Duration::from_millis(3));
    let user = mock::user(&server, "anna");
    let client = Client::new(&user).await;
    let rows = client.store.rows();
    let refs: Vec<RemoteRef> = rows
        .iter()
        .map(|row| RemoteRef::Id(row.id.clone()))
        .collect();
    let inbox = client.folder(MailboxRole::Inbox);
    let scope = client.scope(&inbox);
    let fetches = futures_util::future::join_all(
        refs.chunks(5)
            .map(|some| client.provider.fetch_messages(some)),
    );
    let syncs = futures_util::future::join_all((0..5).map(|_| async {
        let store = store::Store::default();
        store.learn(&client.mailboxes);
        store.sync(&client.provider, scope).await
    }));
    let (messages, syncs) = tokio::join!(fetches, syncs);
    assert_eq!(
        messages
            .into_iter()
            .map(|m| m.unwrap().len())
            .sum::<usize>(),
        120
    );
    syncs.into_iter().for_each(Result::unwrap);
    mock::check_only(&server);
}

#[tokio::test]
async fn closed_is_closed() {
    let (server, _) = start(&[Offer::Ntlm]).await;
    let provider = provider_as(
        &server,
        &format!("{DOMAIN}\\anna"),
        Source::password(PASSWORD),
    );
    assert_eq!(provider.security(), None);
    verify(&provider).await.unwrap();
    assert!(provider.security().is_some());
    provider.trim().await;
    assert_eq!(provider.security(), None);
    verify(&provider).await.unwrap();
    provider.close().await;
    assert_eq!(kind(&provider).await, ErrorKind::Cancelled);
}
