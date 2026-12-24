//! Push, on real servers.

mod common;

use common::{Client, Setup, append, mail, on_every_server, set};
use pr_testbed::{Server, lag::Lag};
use pr_types::*;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};

/// Listens in the background.
struct Ears {
    signals: mpsc::Receiver<RemoteSignal>,
    task: JoinHandle<Result<()>>,
}

impl Ears {
    /// Returns when the server is listening to.
    async fn new(client: &Client) -> Result<Self> {
        let scopes = client.scopes().await;
        let provider = client.provider.clone();
        let (tx, mut signals) = mpsc::channel(64);
        let task = tokio::spawn(async move { provider.watch(&scopes, tx).await });
        match timeout(Duration::from_secs(20), signals.recv())
            .await
            .expect("something is said soon")
        {
            Some(signal) => assert_eq!(signal, RemoteSignal::Listening),
            None => return Err(task.await.unwrap().unwrap_err()),
        }
        Ok(Self { signals, task })
    }

    /// Everything that is said until it is quiet for a while.
    async fn hear(&mut self) -> (BTreeSet<String>, usize) {
        let (mut changed, mut count) = (BTreeSet::new(), 0);
        let mut wait = Duration::from_secs(5);
        while let Ok(signal) = timeout(wait, self.signals.recv()).await {
            count += 1;
            wait = Duration::from_millis(900);
            match signal.expect("the watch goes on") {
                RemoteSignal::Changed { scopes } => changed.extend(scopes),
                RemoteSignal::MailboxesChanged => {
                    changed.insert("*".into());
                }
                RemoteSignal::Listening => panic!("that was said already"),
            }
        }
        (changed, count)
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn news(s: Setup) {
    let folder = s.with_folder("Work");
    let mut other = s.other();
    let a = append(&mut other, "INBOX", 0..10);
    let b = append(&mut other, &folder, 10..20);
    let client = s.client();
    client.everything().await;
    let mut ears = match Ears::new(&client).await {
        Ok(ears) => ears,
        Err(e) => {
            assert_eq!(
                (s.server(), e.kind),
                (Server::Minimal, ErrorKind::Unsupported)
            );
            return;
        }
    };
    // What has not changed is no news.
    let quiet = timeout(Duration::from_millis(1500), ears.signals.recv()).await;
    assert!(quiet.is_err(), "{quiet:?}");

    append(&mut other, "INBOX", 20..40);
    let (heard, count) = ears.hear().await;
    assert_eq!(heard, set(&["INBOX"]));
    assert!(count <= 10, "{count} signals");
    other.store("INBOX", &a[3..4], "+FLAGS", &["\\Flagged"]);
    assert_eq!(ears.hear().await.0, set(&["INBOX"]));
    other.expunge("INBOX", &a[5..7]);
    assert_eq!(ears.hear().await.0, set(&["INBOX"]));

    append(&mut other, &folder, 40..41);
    assert_eq!(ears.hear().await.0, set(&[&folder]));
    other.expunge(&folder, &b[..1]);
    assert_eq!(ears.hear().await.0, set(&[&folder]));
    if s.server() == Server::Full {
        other.store(&folder, &b[3..4], "+FLAGS", &["\\Flagged"]);
        assert_eq!(ears.hear().await.0, set(&[&folder]));
    }
    // A new folder, a new name, and one less.
    other.create("Later");
    assert!(ears.hear().await.0.contains("*"));
    client.list().await;
    other.rename("Later", "Much later");
    if s.server() != Server::Full {
        // Dovecot 2.3 says that only together with the next event.
        assert!(ears.hear().await.0.contains("*"));
    }
    client.list().await;
    other.delete("Much later");
    assert!(ears.hear().await.0.contains("*"));
    client.list().await;

    // All connections of the account are used at once.
    client.sync("INBOX").await;
    append(&mut other, "INBOX", 50..51);
    assert_eq!(ears.hear().await.0, set(&["INBOX"]));
    client.sync_all().await;
    client.compare(&mut other, &[]);
    client.provider.close().await;
    let ended = timeout(Duration::from_secs(5), &mut ears.task)
        .await
        .expect("closing ends it")
        .unwrap();
    assert_eq!(ended.unwrap_err().kind, ErrorKind::Cancelled);
}

on_every_server!(news);

/// Mail from outside arrives while we listen. Then the network fails, and later comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivery_and_a_lost_connection() {
    for server in [Server::Full, Server::Stalwart] {
        let Some(s) = Setup::new(server, "delivery") else {
            return;
        };
        let lag = Lag::to((s.testbed.host(), s.testbed.ports(server).imap_plain));
        let client = s.client_at("127.0.0.1", lag.port());
        client.everything().await;
        let mut ears = Ears::new(&client).await.unwrap();
        let sent = Instant::now();
        s.testbed.deliver(&s.user, &mail(1));
        assert_eq!(ears.hear().await.0, set(&["INBOX"]));
        assert!(sent.elapsed() < Duration::from_secs(3));
        client.sync("INBOX").await;
        assert_eq!(client.store.rows_in("INBOX").len(), 1);

        lag.cut();
        let ended = timeout(Duration::from_secs(5), &mut ears.task)
            .await
            .expect("this is noticed at once")
            .unwrap();
        assert_eq!(ended.unwrap_err().kind, ErrorKind::Network);
        s.testbed.deliver(&s.user, &mail(2));
        let mut ears = Ears::new(&client).await.unwrap();
        // What has happened in between is for `changed`. Stalwart counts for the whole account, and
        // names more.
        assert!(client.catch_up().await.contains(&"INBOX".to_owned()));
        assert_eq!(client.store.rows_in("INBOX").len(), 2);
        s.testbed.deliver(&s.user, &mail(3));
        assert_eq!(ears.hear().await.0, set(&["INBOX"]));
    }
}
