//! With a proxy that knows where names lead, so that nothing leaves this computer.

use super::*;
use crate::account::Servers;
use pr_testbed::{Server, Testbed};
use pr_types::api::{ProxyKind, ProxySettings};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mood {
    Works,
    Answers(&'static str),
    Silent,
}

/// An HTTP proxy.
struct FakeProxy {
    port: u16,
    shared: Arc<Shared>,
}

struct Shared {
    mood: Mood,
    /// Where names lead on this computer.
    places: BTreeMap<String, u16>,
    /// What it was asked for, with the login if there was one.
    asked: Mutex<Vec<String>>,
    open: AtomicUsize,
}

impl FakeProxy {
    async fn new(mood: Mood, places: &[(&str, u16)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shared = Arc::new(Shared {
            mood,
            places: places
                .iter()
                .map(|(name, port)| ((*name).to_owned(), *port))
                .collect(),
            asked: Mutex::default(),
            open: AtomicUsize::new(0),
        });
        let port = listener.local_addr().unwrap().port();
        let me = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let me = me.clone();
                tokio::spawn(async move {
                    me.open.fetch_add(1, Ordering::SeqCst);
                    let _ = me.serve(stream).await;
                    me.open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self { port, shared }
    }

    fn settings(&self) -> ProxySettings {
        let kind = ProxyKind::Http;
        ProxySettings {
            kind,
            host: "127.0.0.1".into(),
            port: self.port,
            username: None,
            password: None,
        }
    }
    fn asked(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .shared
                .asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
    fn open(&self) -> usize {
        self.shared.open.load(Ordering::SeqCst)
    }
}

impl Shared {
    async fn serve(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await?);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let target = head.split(' ').nth(1).unwrap_or_default().to_owned();
        let login = head
            .lines()
            .find_map(|l| l.strip_prefix("Proxy-Authorization: Basic "));
        let asked = login.map_or_else(|| target.clone(), |login| format!("{target} {login}"));
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(asked);
        match (self.mood, self.places.get(&target)) {
            (Mood::Silent, _) => std::future::pending().await,
            (Mood::Answers(status), _) => {
                stream
                    .write_all(format!("HTTP/1.1 {status}\r\n\r\n").as_bytes())
                    .await
            }
            (Mood::Works, None) => stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await,
            (Mood::Works, Some(port)) => {
                let mut there = TcpStream::connect(("127.0.0.1", *port)).await?;
                stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
                copy_bidirectional(&mut stream, &mut there).await?;
                Ok(())
            }
        }
    }
}

/// Accepts connections and says nothing.
async fn somebody() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut all = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            all.push(stream);
        }
    });
    port
}

/// A desk with an account whose server is asked for STARTTLS, so that a connection needs no certificate.
async fn desk_with_account() -> Desk {
    let d = Desk::new().await;
    let mail = d.internet.world_mail("imap.example.org");
    d.internet.add("imap.example.org", 143, "right", &mail);
    let mut req = request("anna@example.org", "right");
    let start_tls = ServerConfig {
        tls: TlsMode::StartTls,
        ..server("imap.example.org", 143, "anna@example.org")
    };
    req.config.incoming = Incoming::Imap { server: start_tls };
    add(&d.session, req).await.unwrap();
    d
}

#[tokio::test]
async fn a_proxy_is_tried_with_the_server_of_the_first_account() {
    let d = desk_with_account().await;
    let proxy = FakeProxy::new(Mood::Works, &[("imap.example.org:143", somebody().await)]).await;
    try_proxy(&d.session, proxy.settings()).await.unwrap();
    assert_eq!(proxy.asked(), ["imap.example.org:143"]);
    // It is not used for anything else.
    assert_eq!(d.session.settings().proxy, None);
    assert!(!d.session.net().uses_proxy());
}

#[tokio::test]
async fn it_says_what_is_wrong_the_proxy_its_login_or_the_server() {
    let d = desk_with_account().await;
    let message = async |mood, places: &[(&str, u16)]| {
        let proxy = FakeProxy::new(mood, places).await;
        let e = try_proxy(&d.session, proxy.settings()).await.unwrap_err();
        assert_eq!(proxy.asked()[0], "imap.example.org:143");
        (e.kind, e.message)
    };
    let (kind, text) = message(Mood::Answers("407 Proxy Authentication Required"), &[]).await;
    assert_eq!(
        (kind, text.as_str()),
        (
            ErrorKind::Network,
            "The proxy asks for a user name and password"
        )
    );
    let (kind, text) = message(Mood::Works, &[]).await;
    assert!(
        kind == ErrorKind::Network && text.contains("imap.example.org could not be reached"),
        "{text}"
    );
    let (kind, text) = message(Mood::Answers("403 Forbidden"), &[]).await;
    assert!(
        kind == ErrorKind::Network && text.contains("does not allow"),
        "{text}"
    );
    let (kind, text) = message(Mood::Silent, &[]).await;
    assert!(
        kind == ErrorKind::Timeout && text.contains("The proxy answers, but not"),
        "{text}"
    );

    let nobody = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let settings = |host: &str, port| {
        let kind = ProxyKind::Socks5;
        ProxySettings {
            kind,
            host: host.into(),
            port,
            username: None,
            password: None,
        }
    };
    let e = try_proxy(&d.session, settings("127.0.0.1", nobody))
        .await
        .unwrap_err();
    // Windows tries for two seconds to reach a port where nobody listens. We have given up by then.
    let is_slow = cfg!(windows) && e.kind == ErrorKind::Timeout;
    assert!(
        (e.kind == ErrorKind::Network || is_slow) && e.message.starts_with("Proxy: "),
        "{}",
        e.message
    );
    for (host, port) in [("", 80), ("not a name", 80), ("proxy.example.org", 0)] {
        assert_eq!(
            try_proxy(&d.session, settings(host, port))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
    }
}

#[tokio::test]
async fn the_stored_password_is_used_for_the_proxy_it_belongs_to() {
    let d = desk_with_account().await;
    let proxy = FakeProxy::new(Mood::Works, &[("imap.example.org:143", somebody().await)]).await;
    let login = |name: &str, password: Option<&str>| ProxySettings {
        username: Some(name.into()),
        password: password.map(Secret::from),
        ..proxy.settings()
    };
    assert_eq!(
        try_proxy(&d.session, login("me", None))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    let settings = Settings {
        proxy: Some(login("me", Some("pw"))),
        ..Settings::default()
    };
    d.session.set_settings(settings);
    try_proxy(&d.session, login("me", None)).await.unwrap();
    // "me:pw" in Base64
    assert_eq!(proxy.asked(), ["imap.example.org:143 bWU6cHc="]);
    let other = FakeProxy::new(Mood::Works, &[]).await;
    let elsewhere = ProxySettings {
        port: other.port,
        ..login("me", None)
    };
    assert_eq!(
        try_proxy(&d.session, elsewhere).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert_eq!(other.asked(), [""; 0]);
}

#[tokio::test]
async fn without_an_account_a_public_server_is_asked_and_then_another() {
    let d = Desk::new().await;
    let proxy = FakeProxy::new(Mood::Works, &[]).await;
    try_proxy(&d.session, proxy.settings()).await.unwrap_err();
    assert_eq!(
        proxy.asked(),
        ["imap.gmail.com:993", "outlook.office365.com:993"]
    );
}

/// The real way through a proxy, with a real server behind it.
#[tokio::test]
async fn after_another_proxy_was_chosen_nothing_goes_through_the_old_one() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-proxy");
    tb.deliver(
        &user,
        b"From: a@example.org\r\nSubject: First\r\nMessage-ID: <1@example.org>\r\n\r\nHello\r\n",
    );
    let ports = (tb.stalwart(), tb.submission(Server::Stalwart));
    let places = [
        ("pop.stalwart.test:995", ports.0.pop3s),
        ("smtp.stalwart.test:465", ports.1.submissions),
    ];
    let (old, new) = (
        FakeProxy::new(Mood::Works, &places).await,
        FakeProxy::new(Mood::Works, &places).await,
    );

    let dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(Bus::default());
    let store = open_store(dir.path()).await;
    let settings = Settings {
        proxy: Some(old.settings()),
        ..Settings::default()
    };
    let session = Session::new(Parts {
        options: Arc::new(crate::EngineOptions {
            extra_roots: std::fs::read(tb.ca_file()).unwrap(),
            ..options(dir.path())
        }),
        host: Arc::new(FakeHost::default()),
        paths: Arc::new(AllowedPaths::default()),
        bus,
        store,
        master: MasterKey::from_bytes(&[7; 32]).unwrap(),
        connect: Arc::new(Servers),
        settings: settings.clone(),
        hurry: 1,
    });
    let session = session.unwrap();
    session.begin().await.unwrap();
    let mut req = request(&user.name, &user.password);
    req.config = AccountConfig {
        incoming: Incoming::Pop3 {
            server: server("pop.stalwart.test", 995, &user.name),
            keep_days: None,
        },
        outgoing: Outgoing::Smtp {
            server: server("smtp.stalwart.test", 465, &user.name),
        },
        ..req.config
    };
    let id = add(&session, req).await.unwrap().id;
    let d = Desk {
        session,
        events: Bus::default().subscribe(),
        internet: Arc::default(),
        dir,
    };
    d.until_inbox(&["First"]).await;
    assert!(!old.asked().is_empty() && old.open() > 0 && new.asked().is_empty());

    d.session.set_settings(Settings {
        proxy: Some(new.settings()),
        ..settings
    });
    d.session.reconnect().await.unwrap();
    d.until("the old proxy has nothing left", async || old.open() == 0)
        .await;
    d.until_idle(id).await;
    d.session
        .account(id)
        .unwrap()
        .link
        .submitter
        .verify()
        .await
        .unwrap();
    assert!(
        new.asked()
            .iter()
            .any(|a| a.starts_with("smtp.stalwart.test")),
        "sending goes the new way"
    );
    assert_eq!(old.asked(), [""; 0]);

    // A proxy that makes no sense is no reason to go without one.
    let broken = ProxySettings {
        host: "not a name".into(),
        ..new.settings()
    };
    d.session.set_settings(Settings {
        proxy: Some(broken),
        ..Settings::default()
    });
    assert_eq!(
        d.session.reconnect().await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert!(d.session.net().uses_proxy());
    d.until("it cannot connect", async || {
        d.session.account(id).unwrap().status().error.is_some()
    })
    .await;
    d.session.end().await.unwrap();
}
