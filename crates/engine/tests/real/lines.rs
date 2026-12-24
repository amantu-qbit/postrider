//! Lines between the program and a server that break, again and again.

use crate::desk::*;
use pr_testbed::lag::{Fault, Lag, Side};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Somebody whose server is behind `line`.
fn behind(tb: &Testbed, user: &User, line: &Lag) -> AccountConfig {
    if user.server == Server::Stalwart {
        let mut config = jmap(tb, user);
        config.incoming = Incoming::Jmap {
            session_url: format!("https://localhost:{}/jmap/session", line.port()),
            username: user.name.clone(),
        };
        return config;
    }
    AccountConfig {
        incoming: Incoming::Imap {
            server: server(tb.host(), line.port(), &user.name),
        },
        ..imap(tb, user)
    }
}

/// A line to this user's server.
fn line(tb: &Testbed, user: &User) -> Lag {
    let port = match user.server {
        // Behind the other port, Stalwart names addresses that lead past the line.
        Server::Stalwart => tb.jmap().https_any_port,
        _ => tb.ports(user.server).imaps,
    };
    Lag::to((tb.host(), port))
}

/// Compression does not make much less of it, for a line that breaks after so many bytes.
fn letter(n: usize) -> Vec<u8> {
    let ids: String = (0..6)
        .map(|i| {
            format!(
                " <{}@lines.example>",
                blake3::hash(&[n, i].map(usize::to_le_bytes).concat())
            )
        })
        .collect();
    format!(
        "From: Ann <ann{n}@example.org>\r\nTo: Me <me@example.com>\r\nSubject: Letter {n}\r\n\
         Message-ID: <{n}@lines.example>\r\nReferences:{ids}\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\n\r\n\
         Number {n}\r\n"
    )
    .into_bytes()
}

/// In a train, a connection lives for some seconds. Everything that has come through once stays, so that the first
/// sync of a large mailbox ends all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_sync_ends_although_the_line_breaks_all_the_time() {
    const LETTERS: usize = 1200;
    for kind in [Server::Full, Server::Minimal, Server::Stalwart] {
        let Some(tb) = testbed() else { return };
        let user = tb.user_on(kind, "engine-lines");
        tokio::task::block_in_place(|| {
            let all: Vec<_> = (0..LETTERS).map(letter).collect();
            let all: Vec<(&[u8], &[&str], i64)> = all
                .iter()
                .zip(0..)
                .map(|(l, i)| (l.as_slice(), &[] as &[&str], 1_700_000_000 + i * 60))
                .collect();
            tb.imap(&user).append_all("INBOX", &all);
        });
        let line = line(&tb, &user);
        let d = Desk::new(&tb).await;
        let id = d.add(&user, behind(&tb, &user, &line)).await.unwrap().id;
        line.inject(Fault::after_bytes(Side::Server, 70_000).repeated());
        let start = Instant::now();
        let mut last = 0;
        while (d.inbox(id).await as usize) < LETTERS {
            let there = d.inbox(id).await;
            if there != last {
                println!(
                    "{kind:?}: {there} after {:.1} s, {} connections",
                    start.elapsed().as_secs_f64(),
                    line.connections()
                );
                last = there;
            }
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "{kind:?}: only {there} are there"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        println!(
            "{kind:?}: all are there after {:.1} s and {} losses",
            start.elapsed().as_secs_f64(),
            line.fired()
        );
        assert!(
            line.fired() >= 3,
            "{kind:?}: the line was good all the time"
        );
        line.clear_faults();
        d.engine.wake();
        d.until_idle(id).await;
        let mut subjects = BTreeSet::new();
        for offset in (0..LETTERS as u32).step_by(200) {
            let view = View::All {
                account_id: Some(id),
            };
            let page = d
                .engine
                .threads_list(ListReq {
                    view,
                    offset,
                    limit: 200,
                    preview: false,
                })
                .await
                .unwrap();
            assert_eq!(page.total as usize, LETTERS);
            subjects.extend(page.items.into_iter().map(|t| t.subject));
        }
        assert_eq!(subjects.len(), LETTERS, "{kind:?}");
        d.engine.stop().await;
        tb.remove(&user);
    }
}
