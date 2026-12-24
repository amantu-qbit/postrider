//! The end of the program, at any moment.

use super::*;
use std::time::Instant;
use tokio::sync::Notify;

const WAIT: Duration = Duration::from_secs(5);

fn states(all: &[OutboxItem]) -> Vec<(&str, OutboxState)> {
    let mut all: Vec<_> = all.iter().map(|i| (i.subject.as_str(), i.state)).collect();
    all.sort_by_key(|(s, _)| *s);
    all
}

#[test]
fn quitting_sends_what_could_still_be_taken_back() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            for n in 0..5 {
                sent(&b, &[ANN], &format!("n {n}")).await;
            }
            let mut later = request(draft(&b, &[ANN], "later").await);
            later.send_at = Some(b.session.now() + HOUR);
            send(&b.session, later).await.unwrap();
            let start = Instant::now();
            let left = finish(&b.session, WAIT).await.unwrap();
            println!("{style:?}: 5 messages in {:?}", start.elapsed());
            let planned = [("later", OutboxState::Scheduled)];
            assert_eq!(states(&left), planned, "nobody will send it at that time");
            assert_eq!(b.server.submitted().len(), 5);
            // Nothing is left to be done for them the next time but the planned one.
            b.restart().await;
            pass(&b, HOUR + 5);
            at_rest(&b).await;
            let mut got = subjects(&b.server);
            got.sort();
            assert_eq!(got, ["later", "n 0", "n 1", "n 2", "n 3", "n 4"]);
        }
    });
}

#[test]
fn quitting_with_nothing_to_send_takes_no_time() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let start = Instant::now();
        for _ in 0..10 {
            assert!(finish(&b.session, WAIT).await.unwrap().is_empty());
        }
        assert!(start.elapsed() < WAIT / 2, "{:?}", start.elapsed());
    });
}

#[test]
fn quitting_without_a_connection_says_what_remains() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
        b.server.offline(true);
        b.until("it is offline", || async { !b.account().is_online() })
            .await;
        sent(&b, &[ANN], "one").await;
        let mut planned = request(draft(&b, &[ANN], "planned").await);
        planned.send_at = Some(b.session.now() + HOUR);
        send(&b.session, planned).await.unwrap();
        let start = Instant::now();
        let left = finish(&b.session, WAIT).await.unwrap();
        assert!(
            start.elapsed() < WAIT / 2,
            "nobody has to wait: {:?}",
            start.elapsed()
        );
        let waits = OutboxState::Waiting;
        let planned = ("planned", OutboxState::Scheduled);
        assert_eq!(states(&left), [("one", waits), planned]);

        // The time of the other comes while nobody runs.
        pass(&b, 2 * HOUR);
        let left = finish(&b.session, WAIT).await.unwrap();
        assert_eq!(states(&left), [("one", waits), ("planned", waits)]);
        b.restart().await;
        b.server.offline(false);
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        assert_eq!(got, ["one", "planned"]);
    });
}

#[test]
fn a_slow_server_does_not_keep_the_program_from_ending() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let quick = FakeServer::new(Style::Labels);
        let other = joined(&b, "other@example.net", &quick).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
        let slow = sent(&b, &[ANN], "slow").await;
        sent(&b, &[ANN], "next").await;
        for n in 0..3 {
            let d = draft_from(&b.session, other, &[BOB], &format!("n {n}")).await;
            send(&b.session, request(d)).await.unwrap();
        }
        // Enough for the others, even if this computer is busy.
        let wait = Duration::from_secs(3);
        let start = Instant::now();
        let left = finish(&b.session, wait).await.unwrap();
        assert!(
            (wait..wait * 2).contains(&start.elapsed()),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(quick.submitted().len(), 3, "the others do not suffer");
        use OutboxState::*;
        let after = states(&left);
        assert_eq!(after[1], ("slow", Sending));
        assert!(
            matches!(after[0], ("next", Scheduled | Waiting)),
            "{after:?}"
        );

        // The answer comes while the program is closing.
        let session = b.session.clone();
        let closing = tokio::spawn(async move { session.end().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.notify_one();
        closing.await.unwrap().unwrap();
        b.restart().await;
        assert!(state(&b, slow).await.is_none_or(|s| s == Sent));
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["slow", "next"]);
    });
}

#[test]
fn what_was_cut_off_is_in_doubt_and_told_the_next_time() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
        let id = sent(&b, &[ANN], "Lunch").await;
        b.until("the server has it", || async {
            let left = finish(&b.session, Duration::from_millis(100)).await;
            // It counts as being sent a moment before that.
            let is_there = b.server.count(Call::Submit) == 1;
            states(&left.unwrap()) == [("Lunch", OutboxState::Sending)] && is_there
        })
        .await;
        // Nobody answers for as long as anybody waits.
        b.restart().await;
        let mut ears = Ears::of(&mut b);
        let i = until(&b, id, OutboxState::Uncertain).await.unwrap();
        assert_eq!(i.error.map(|e| e.kind), Some(ErrorKind::Uncertain));
        assert!(ears.next().await.1.contains("Lunch"));
        assert!(ears.all().await.is_empty());
        // And nothing goes on behind the back of the user.
        gate.notify_one();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(b.server.submitted().is_empty());
        send_now(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
    });
}

#[test]
fn a_key_pressed_just_before_the_end_still_counts() {
    run(async {
        for n in 0..12u64 {
            let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
            let d = draft(&b, &[ANN], "Lunch").await;
            let s = b.session.clone();
            let press = tokio::spawn(async move { send(&s, request(d)).await });
            tokio::time::sleep(Duration::from_micros(n * 900)).await;
            let left = finish(&b.session, WAIT).await.unwrap();
            assert_eq!(states(&left), []);
            let sent = press.await.unwrap();
            // Whoever is told that it is sent can rely on it.
            sent.unwrap();
            b.restart().await;
            pass(&b, 20);
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["Lunch"]);
        }
    });
}

#[test]
fn ten_accounts_send_at_the_same_time_before_the_end() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let servers: Vec<FakeServer> = (0..10).map(|_| FakeServer::new(Style::Folders)).collect();
        let mut gates = Vec::new();
        for (n, server) in servers.iter().enumerate() {
            let account = joined(&b, &format!("me{n}@example.net"), server).await;
            let gate = Arc::new(Notify::new());
            server.fault(Call::Submit, Fault::Hold(gate.clone()));
            gates.push(gate);
            let d = draft_from(&b.session, account, &[ANN], &format!("n {n}")).await;
            send(&b.session, request(d)).await.unwrap();
        }
        let s = b.session.clone();
        let end = tokio::spawn(async move { finish(&s, Duration::from_secs(10)).await });
        b.until("all of them are asked at once", || async {
            servers.iter().all(|s| s.count(Call::Submit) == 1)
        })
        .await;
        gates.iter().for_each(|g| g.notify_one());
        assert!(end.await.unwrap().unwrap().is_empty());
        assert!(servers.iter().all(|s| s.submitted().len() == 1));
    });
}

#[test]
fn locking_in_the_middle_loses_nothing() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
        for n in 0..6u64 {
            for m in 0..4 {
                sent(&b, &[ANN], &format!("{n} {m}")).await;
            }
            pass(&b, 12);
            tokio::time::sleep(Duration::from_millis(n * 3)).await;
            // Ends the session, whatever it is doing.
            b.restart().await;
        }
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        let all = (0..6).flat_map(|n| (0..4).map(move |m| format!("{n} {m}")));
        assert_eq!(got, all.collect::<Vec<_>>());
    });
}
