use super::*;
use crate::{
    session::SHORT,
    testing::{Scripted, connector, password},
    wire::command::Command,
};

const LOGIN: &str = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
    C: %a AUTHENTICATE PLAIN *
    S: %a OK [CAPABILITY IMAP4rev1] in";
const FULL: &str = "S: * BYE Too many simultaneous connections";

fn script(rest: &str) -> String {
    format!("{LOGIN}\n{rest}")
}

fn pool(server: &Scripted) -> Pool {
    Pool::new(connector(server.port, password("secret")))
}

async fn noop(lease: &mut Lease<'_>) -> Result<()> {
    lease
        .session()
        .ask(Command::new("NOOP"), SHORT)
        .await?
        .map(drop)
        .map_err(Into::into)
}

fn open_connections(p: &Pool) -> usize {
    let s = p.state();
    [&s.interactive, &s.bulk]
        .iter()
        .filter(|s| !matches!(s, Slot::Empty))
        .count()
}

#[tokio::test]
async fn connections_are_reused_and_each_kind_of_work_has_its_own() {
    let one =
        script("C: %a NOOP\nS: %a OK\nC: %a NOOP\nS: %a OK\nC: %a LOGOUT\nS: * BYE\nS: %a OK");
    let two = script("C: %a LOGOUT\nS: * BYE\nS: %a OK");
    let server = Scripted::new(&[&one, &two]);
    let p = pool(&server);
    for _ in 0..2 {
        noop(&mut p.take(Lane::Interactive).await.unwrap())
            .await
            .unwrap();
        assert_eq!(open_connections(&p), 1);
    }
    let first = p.take(Lane::Interactive).await.unwrap();
    drop(p.take(Lane::Bulk).await.unwrap());
    // The user's connection is busy, so more of the user's work goes to the other one.
    let borrowed = p.take(Lane::Interactive).await.unwrap();
    assert_eq!(borrowed.place.lane, Lane::Bulk);
    drop(first);
    // But not the other way round.
    let waiting = tokio::time::timeout(Duration::from_millis(50), p.take(Lane::Bulk)).await;
    assert!(waiting.is_err() && p.state().waiting.is_empty());
    drop(borrowed);
    p.trim().await;
    assert_eq!(
        (open_connections(&p), p.connector.memory.security()),
        (0, None)
    );
    server.finish();
}

#[tokio::test]
async fn a_connection_left_in_the_middle_is_not_used_again() {
    let one = script("C: %a NOOP\nwait 100");
    let two = script("C: %a NOOP\nS: %a OK");
    let server = Scripted::new(&[&one, &two]);
    let p = pool(&server);
    let mut lease = p.take(Lane::Bulk).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), noop(&mut lease))
            .await
            .is_err()
    );
    drop(lease);
    noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
    server.finish();
}

#[tokio::test]
async fn work_starts_over_when_the_connection_had_died() {
    // Some servers say goodbye, and it waits for us to read it.
    for end in ["", "\nS: * BYE Autologout; idle for too long"] {
        let one = script("C: %a NOOP\nS: %a OK") + end;
        let two = script("C: %a NOOP\nS: %a OK\nC: %a NOOP") + end;
        let server = Scripted::new(&[&one, &two]);
        let p = pool(&server);
        let mut runs = 0;
        for _ in 0..2 {
            let result: Result<()> = async {
                on_connection!(p, Lane::Bulk, |lease| {
                    runs += 1;
                    noop(lease).await
                })
            }
            .await;
            result.unwrap();
            // Lets the end of the first connection arrive.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(runs, 3);
        // One that dies during the work is an error.
        let mut lease = p.take(Lane::Bulk).await.unwrap();
        let e = lease
            .session()
            .ask(Command::new("NOOP"), SHORT)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
        drop(lease);
        server.finish();
    }
}

#[tokio::test]
async fn sleep_and_age() {
    let server = Scripted::new(&[
        LOGIN,
        LOGIN,
        &script("C: %a NOOP\nS: %a OK\nC: %b NOOP\nS: %b OK"),
    ]);
    let p = pool(&server);
    let age = |by: Duration, asleep: bool| {
        let mut s = p.state();
        let Slot::Idle(_, since) = &mut s.bulk else {
            panic!("not idle")
        };
        *since = Moment::before(by, if asleep { by } else { Duration::ZERO });
    };
    for (by, asleep) in [
        (Duration::from_secs(60), true),
        (Duration::from_secs(26 * 60), false),
    ] {
        drop(p.take(Lane::Bulk).await.unwrap());
        age(by, asleep);
    }
    drop(p.take(Lane::Bulk).await.unwrap());
    // This one is asked before it is trusted.
    age(Duration::from_secs(60), false);
    noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
    server.finish();
}

#[tokio::test]
async fn two_connections_are_shared_with_the_user_first() {
    let work = script("C: %a NOOP\nS: %a OK\nC: %a NOOP\nS: %a OK\nC: %a NOOP\nS: %a OK");
    let server = Scripted::new(&[&work, FULL]);
    let p = pool(&server);
    let mut bulk = p.take(Lane::Bulk).await.unwrap();
    assert!(!bulk.wanted()());
    let order = Mutex::new(Vec::new());
    tokio::join!(
        async {
            noop(&mut p.take(Lane::Interactive).await.unwrap())
                .await
                .unwrap();
            order.lock().unwrap().push("user");
        },
        async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
            order.lock().unwrap().push("bulk");
        },
        async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(bulk.wanted()());
            noop(&mut bulk).await.unwrap();
            drop(bulk);
        }
    );
    assert_eq!(order.into_inner().unwrap(), ["user", "bulk"]);
    assert_eq!(open_connections(&p), 1);
    server.finish();
}

#[tokio::test]
async fn with_a_single_connection_there_is_no_push() {
    let server = Scripted::new(&[
        &script("wait 100"),
        FULL,
        &script("C: %a NOOP\nS: %a OK"),
        FULL,
    ]);
    let p = pool(&server);
    let push = p.open_push().await.unwrap();
    let ((), ()) = tokio::join!(
        async {
            p.push_has_to_end().await;
            drop(push);
        },
        async {
            noop(&mut p.take(Lane::Interactive).await.unwrap())
                .await
                .unwrap()
        }
    );
    assert_eq!(
        p.open_push().await.err().map(|e| e.kind),
        Some(ErrorKind::Unsupported)
    );
    // Later it is tried again.
    p.state().no_push = Instant::now().checked_sub(MODEST);
    assert_eq!(
        p.open_push().await.err().map(|e| e.kind),
        Some(ErrorKind::Unsupported)
    );
    server.finish();
}

#[tokio::test]
async fn others_may_have_all_the_connections() {
    let server = Scripted::new(&[FULL, FULL]);
    let p = pool(&server);
    assert!(is_connection_limit(
        &p.take(Lane::Bulk).await.err().unwrap()
    ));
    assert!(is_connection_limit(&p.open_push().await.err().unwrap()));
    assert!(!p.is_without_push() && !p.state().push);
    server.finish();
}

#[tokio::test]
async fn closing_ends_the_waiting() {
    let server = Scripted::new(&[LOGIN]);
    let p = pool(&server);
    let lease = p.take(Lane::Bulk).await.unwrap();
    let (waiting, ()) = tokio::join!(p.take(Lane::Bulk), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        p.close().await;
    });
    assert_eq!(waiting.err().map(|e| e.kind), Some(ErrorKind::Cancelled));
    drop(lease);
    assert_eq!(open_connections(&p), 0);
    server.finish();
}

/// From the second connection on, a login to Dovecot is not waited for. So it is the first command
/// that fails when there are too many connections, although it has nothing to do with it.
fn late_refusal(code: &str) -> [String; 2] {
    let hello = "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] Dovecot ready.\nC: %a AUTHENTICATE PLAIN *";
    let limit =
        "Maximum number of connections from user+IP exceeded (mail_max_userip_connections=10)";
    [
        format!(
            "{hello}\nS: %a OK [CAPABILITY IMAP4rev1 IDLE] Logged in\nC: %b NOOP\nS: %b OK\nC: %c NOOP\nS: %c OK"
        ),
        format!("{hello}\nC: %b *\nS: %a NO [{code}] {limit}"),
    ]
}

#[tokio::test]
async fn a_late_refusal_leads_to_sharing() {
    for code in ["UNAVAILABLE", "LIMIT"] {
        let [one, two] = late_refusal(code);
        let server = Scripted::new(&[&one, &two]);
        let p = pool(&server);
        noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
        let result: Result<()> =
            async { on_connection!(p, Lane::Interactive, |lease| noop(lease).await) }.await;
        result.expect("done on the connection that exists");
        assert_eq!(open_connections(&p), 1);
        server.finish();
    }
}

#[tokio::test]
async fn a_late_refusal_ends_push() {
    let [one, two] = late_refusal("LIMIT");
    let server = Scripted::new(&[&one, &two]);
    let p = pool(&server);
    noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
    let scope = pr_types::SyncScope {
        id: "INBOX".into(),
        mailboxes: vec!["INBOX".into()],
        rank: 0,
        poll: None,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let e = crate::watch::watch(&p, &crate::facts::Facts::default(), &[scope], &tx)
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, p.is_without_push()),
        (ErrorKind::Unsupported, true)
    );
    assert!(rx.try_recv().is_err());
    noop(&mut p.take(Lane::Bulk).await.unwrap()).await.unwrap();
    server.finish();
}
