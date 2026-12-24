//! How often we make the server and the user wait, counted by a proxy.

mod common;

use common::{Client, Setup, append, on_every_server};
use pr_testbed::{
    Server,
    lag::{Lag, Side},
};
use pr_types::*;
use std::time::Duration;

/// Long enough that a busy machine does not turn one round trip into two.
const RTT: Duration = Duration::from_millis(150);

/// What a new connection costs before a client may say anything: one for the handshake of TCP, and
/// one until the server's greeting is here.
const GREETED: u64 = 2;

struct Meter {
    lag: Lag,
    trips: u64,
    bytes: u64,
}

impl Meter {
    fn new(s: &Setup) -> Self {
        Self {
            lag: Lag::to((s.testbed.host(), s.testbed.ports(s.server()).imap_plain)),
            trips: 0,
            bytes: 0,
        }
    }

    fn client(&self, s: &Setup, auth: AuthMethod) -> Client {
        let config = ServerConfig {
            host: "127.0.0.1".into(),
            port: self.lag.port(),
            tls: TlsMode::None,
            username: s.user.name.clone(),
            auth,
        };
        Client::new(config, &s.user.password)
    }

    fn start(&mut self) {
        self.lag.set_rtt(RTT);
        (self.trips, self.bytes) = (self.lag.round_trips(), self.lag.bytes(Side::Server));
    }

    /// The old connections say goodbye, which nobody waits for and which would be counted.
    async fn start_anew(&mut self) {
        while self.lag.open_connections() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.start();
    }

    /// Round trips and bytes received since the start.
    #[track_caller]
    fn stop(&mut self, what: &str) -> (u64, u64) {
        let used = (
            self.lag.round_trips() - self.trips,
            self.lag.bytes(Side::Server) - self.bytes,
        );
        self.lag.set_rtt(Duration::ZERO);
        eprintln!("{what}: {} round trips, {} bytes", used.0, used.1);
        used
    }
}

/// The computer wakes up, and nothing has happened in 50 folders.
async fn reconnect_with_nothing_changed(s: Setup) {
    let mut other = s.other();
    for i in 0..48 {
        let folder = s.folder(&format!("Folder {i:02}"));
        other.create(&folder);
        append(&mut other, &folder, i * 10..i * 10 + 2);
    }
    for auth in [AuthMethod::Plain, AuthMethod::Auto] {
        let mut meter = Meter::new(&s);
        let mut client = meter.client(&s, auth);
        client.everything().await;
        assert!(client.known_scopes().len() >= 49);
        client.trim().await;
        let connections = meter.lag.connections();
        meter.start_anew().await;
        assert_eq!(client.changed().await, Vec::<String>::new());
        let (trips, _) = meter.stop(&format!("{:?}, reconnect, {auth:?}", s.server()));
        assert_eq!(meter.lag.connections(), connections + 1);
        let most = match (s.server(), auth) {
            // Signing in and the question for all folders leave together.
            (Server::Full, AuthMethod::Plain) => 1,
            // SCRAM is a conversation, and our second message takes the rest along.
            (Server::Full, _) => 2,
            // Only Dovecot is known to read on while somebody signs in.
            (Server::Stalwart, _) => 2,
            // It wants to be asked before it is told a password.
            (Server::Minimal, _) => 3,
        };
        assert!(trips <= GREETED + most, "{trips} round trips");

        // On an open connection it is one.
        meter.start();
        assert_eq!(client.changed().await, Vec::<String>::new());
        assert_eq!(meter.stop("the same on an open connection").0, 1);

        // A new start has nothing to rely on. Then the server says what it can do along the way.
        client.restart();
        meter.start_anew().await;
        assert_eq!(client.changed().await, Vec::<String>::new());
        let (trips, _) = meter.stop("the same after a restart");
        // Then it is not known whether a command may follow the login at once.
        let most = match (s.server(), auth) {
            (Server::Minimal, _) => 3,
            (Server::Stalwart, _) | (_, AuthMethod::Plain) => 2,
            // The server's last word needs an answer, which goes ahead of it.
            (Server::Full, _) => 3,
        };
        assert!(trips <= GREETED + most, "{trips} round trips");
    }
}

/// What the user waits for when an account is added, and what every new message costs.
async fn screens_and_news(s: Setup) {
    let mut other = s.other();
    let uids = append(&mut other, "INBOX", 0..3000);
    let mut meter = Meter::new(&s);
    let client = meter.client(&s, AuthMethod::Auto);
    meter.start();
    client.provider.verify().await.unwrap();
    client.list().await;
    let scope = client.known_scopes().remove(0);
    let context = client.store.context("INBOX");
    let report = client.provider.sync(&scope, &context).await.unwrap();
    assert_eq!(report.added, 50);
    let (trips, _) = meter.stop(&format!(
        "{:?}, a new account, up to the first screen",
        s.server()
    ));
    // At most three for signing in, the inbox for `verify`, the list, and the messages.
    assert!(trips <= GREETED + 6, "{trips} round trips");

    meter.start();
    client.backfill("INBOX").await;
    let (trips, bytes) = meter.stop("the other 2950");
    assert!(trips <= 45, "{trips} round trips");
    assert!(bytes / 2950 < 1500, "{} bytes for each", bytes / 2950);
    client.compare(&mut other, &["INBOX"]);

    append(&mut other, "INBOX", 4000..4020);
    meter.start();
    assert_eq!(client.sync("INBOX").await.added, 20);
    let (trips, bytes) = meter.stop("twenty new messages");
    let is_minimal = s.server() == Server::Minimal;
    // Without mod-sequences flags are looked at, too.
    assert!(
        trips <= if is_minimal { 3 } else { 1 },
        "{trips} round trips"
    );
    assert!(bytes < 60_000, "{bytes} bytes");

    other.store(
        "INBOX",
        &uids[1000..1300],
        "+FLAGS",
        &["\\Seen", "\\Flagged"],
    );
    other.expunge("INBOX", &uids[1300..1310]);
    meter.start();
    let report = client.sync("INBOX").await;
    let (trips, bytes) = meter.stop("300 changed flags and ten deleted messages");
    assert!(report.updated >= 200 && report.removed == 10, "{report:?}");
    assert!(
        trips <= if is_minimal { 3 } else { 1 },
        "{trips} round trips"
    );
    assert!(bytes < 60_000, "{bytes} bytes");
    client.compare(&mut other, &["INBOX"]);

    meter.start();
    assert_eq!(client.sync("INBOX").await, SyncReport::default());
    let (trips, bytes) = meter.stop("nothing");
    assert!(
        trips <= if is_minimal { 2 } else { 1 },
        "{trips} round trips"
    );
    assert!(bytes < 25_000, "{bytes} bytes");
}

/// A thousand messages do not take longer than one.
async fn many_messages_at_once(s: Setup) {
    let (from, to) = (s.with_folder("From"), s.with_folder("To"));
    let mut other = s.other();
    append(&mut other, &from, 0..1000);
    let mut meter = Meter::new(&s);
    let client = meter.client(&s, AuthMethod::Auto);
    client.everything().await;
    let refs: Vec<RemoteRef> = {
        let inner = client.store.lock();
        inner
            .places
            .keys()
            .map(|(m, v, u)| RemoteRef::Uid {
                mailbox: m.clone(),
                uidvalidity: *v,
                uid: *u,
            })
            .collect()
    };
    assert_eq!(refs.len(), 1000);
    // So that no folder is open.
    client.trim().await;
    client.changed().await;
    meter.start();
    let op = RemoteOp::SetFlags {
        refs: refs.clone(),
        add: Flags::FLAGGED,
        remove: Flags::SEEN,
    };
    let out = client.provider.apply(op, false).await.unwrap();
    assert!(out.missing.is_empty() && out.failed.is_empty());
    let (trips, _) = meter.stop(&format!("{:?}, flags of 1000 messages", s.server()));
    assert!(trips <= 3, "{trips} round trips");
    meter.start();
    let out = client
        .provider
        .apply(
            RemoteOp::Move {
                refs,
                from,
                to: to.clone(),
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (out.moved.len(), out.missing.len(), out.failed.len()),
        (1000, 0, 0)
    );
    let (trips, _) = meter.stop("moving them");
    assert!(
        trips <= if s.server() == Server::Minimal { 6 } else { 2 },
        "{trips} round trips"
    );
    assert_eq!(other.uids(&to).len(), 1000);
}

on_every_server!(
    reconnect_with_nothing_changed,
    screens_and_news,
    many_messages_at_once
);
