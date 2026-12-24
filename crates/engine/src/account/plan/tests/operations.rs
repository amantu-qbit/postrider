//! What becomes of the changes of the user when some of them do not work.

use super::*;

/// The queue of an account, and a server that carries out only some of it.
struct Queue {
    waiting: Vec<i64>,
    /// When which one was tried, in seconds.
    tried: Vec<(u64, i64)>,
    began: Instant,
    now: Instant,
}

impl Queue {
    fn new(now: Instant, waiting: impl IntoIterator<Item = i64>) -> Self {
        Self {
            waiting: waiting.into_iter().collect(),
            tried: Vec::new(),
            began: now,
            now,
        }
    }

    /// Do what the plan says for so many seconds, one operation at a time.
    fn send(&mut self, p: &mut Plan, for_seconds: u64, answer: impl Fn(i64) -> Result<(), Error>) {
        let end = self.now + seconds(for_seconds);
        while let Some(at) = p.next_at(self.now).filter(|at| *at <= end) {
            self.now = self.now.max(at);
            match p.next(self.now) {
                Some(Piece::Operation) => {}
                // From time to time, whatever becomes of the changes.
                Some(Piece::Mailboxes) => {
                    p.listed(self.now);
                    continue;
                }
                Some(Piece::Ask) => {
                    let all = p.to_ask(self.now);
                    p.asked(self.now, &all, &[]);
                    continue;
                }
                other => panic!("{other:?} is not due"),
            }
            let except = |ids: Vec<i64>| self.waiting.iter().find(|id| !ids.contains(id)).copied();
            let Some(id) = p.left_out(self.now).into_iter().find_map(except) else {
                p.operations_wait_for(self.now, &[]);
                continue;
            };
            self.tried.push(((self.now - self.began).as_secs(), id));
            match answer(id) {
                Ok(()) => {
                    self.waiting.retain(|w| *w != id);
                    p.operations_over(&[id]);
                }
                Err(e) => drop(p.operations_failed(self.now, vec![id], &e, false)),
            }
        }
        self.now = end;
    }
    fn times(&self, id: i64) -> Vec<u64> {
        self.tried
            .iter()
            .filter(|(_, t)| *t == id)
            .map(|(at, _)| *at)
            .collect()
    }
}

/// Every one that is even is not to the taste of this server.
fn only_odd(error: Error) -> impl Fn(i64) -> Result<(), Error> {
    move |id| {
        if id % 2 == 0 {
            Err(error.clone())
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn what_the_server_puts_off_does_not_hold_up_the_others() {
    let now = Instant::now();
    let mut p = quiet(now);
    let mut q = Queue::new(now, [2]);
    // It says so again and again, and wants to be left alone longer each time.
    let later = Error::rate_limited("not now").with_retry_after(seconds(200));
    p.may_send();
    q.send(&mut p, 420, only_odd(later.clone()));
    assert!((2..=4).contains(&q.times(2).len()), "{:?}", q.tried);
    for id in [3, 5, 7] {
        q.waiting.push(id);
        p.may_send();
        let asked_at = (q.now - now).as_secs();
        q.send(&mut p, 10, only_odd(later.clone()));
        assert_eq!(q.times(id), [asked_at], "at once");
    }
    // It does not want this one either, but the one behind it.
    q.waiting.extend([4, 9]);
    p.may_send();
    q.send(&mut p, 10, only_odd(Error::rate_limited("not now")));
    assert_eq!(q.waiting, [2, 4], "{:?}", q.tried);
}

#[tokio::test]
async fn a_server_that_changes_nothing_is_not_asked_about_each_of_a_thousand_changes() {
    let now = Instant::now();
    let mut p = quiet(now);
    let mut q = Queue::new(now, 1..=1000);
    p.may_send();
    q.send(&mut p, 800, |_| Err(Error::internal("not today")));
    assert!((15..=60).contains(&q.tried.len()), "{:?}", q.tried);
    // The user soon hears what becomes of the first ones. The store gives up after some attempts.
    assert!(
        q.times(1).len() >= 5 && q.times(2).len() >= 5,
        "{:?}",
        q.tried
    );
    // It has got over it.
    q.send(&mut p, 600, |_| Ok(()));
    assert_eq!(q.waiting.len(), 0);
}

#[tokio::test]
async fn what_ends_the_connection_each_time_is_decided_within_minutes() {
    let now = Instant::now();
    let mut p = quiet(now);
    let mut q = Queue::new(now, 1..=9);
    p.may_send();
    // The store gives up after the sixth attempt.
    q.send(&mut p, 600, only_odd(Error::network("lost")));
    for id in [1, 3, 5, 7, 9] {
        assert!(
            q.times(id)[0] <= 10,
            "the good ones do not wait for the others: {:?}",
            q.tried
        );
    }
    for id in [2, 4, 6, 8] {
        let times = q.times(id);
        assert!(times.len() >= 6 && times[5] <= 450, "{times:?}");
    }
}

#[tokio::test]
async fn retries_take_turns_when_connections_are_lost() {
    let now = Instant::now();
    let mut p = quiet(now);
    let mut q = Queue::new(now, (2..=60).step_by(2));
    p.may_send();
    let end = 800;
    while (q.now - now).as_secs() < end {
        let tried = q.tried.len();
        q.send(&mut p, 1, only_odd(Error::network("lost")));
        // Every attempt costs a connection, and some servers count how often we sign in.
        (tried..q.tried.len()).for_each(|_| p.lost(q.now, Duration::ZERO));
    }
    let n = q.tried.len() as u64;
    assert!(
        n <= 10 + end / 60 * 2,
        "{n} connections in {end} s: {:?}",
        q.tried
    );
}

#[tokio::test]
async fn a_part_of_what_has_failed_is_a_new_attempt() {
    let now = Instant::now();
    let mut p = quiet(now);
    let error = Error::protocol("one of them is the culprit");
    let resting = |p: &Plan, at| p.left_out(at).pop().unwrap();
    let mut part: Vec<i64> = (1..=8).collect();
    let mut at = now;
    for _ in 0..5 {
        p.operations_failed(at, part.clone(), &error, false);
        p.operations_wait_for(at, &[]);
        assert_eq!(resting(&p, at), part);
        at = p.next_at(at).unwrap();
    }
    assert!(at > now + seconds(200), "it rests longer each time");
    assert!(p.have_failed(&[3]) && !p.have_failed(&[9]));
    // The store hands out one half after the other, until it is clear which one it is.
    while part.len() > 1 {
        assert_eq!(resting(&p, at), [0; 0]);
        let (left, right) = part.split_at(part.len() / 2);
        p.operations_failed(at, left.to_vec(), &error, false);
        assert_eq!(resting(&p, at), left, "the other half can be tried at once");
        p.operations_over(right);
        p.operations_wait_for(at, &[]);
        let next = p.next_at(at).unwrap();
        assert!(next <= at + seconds(2), "and this one is a new attempt");
        (part, at) = (left.to_vec(), next);
    }
    assert_eq!(p.left_out(at), [vec![1], vec![]]);
}

#[tokio::test]
async fn what_was_tried_together_with_a_known_failure_gets_another_chance_soon() {
    let now = Instant::now();
    let mut p = quiet(now);
    let error = Error::rate_limited("not now");
    let mut at = now;
    for _ in 0..4 {
        p.operations_failed(at, vec![1], &error, false);
        p.operations_wait_for(at, &[]);
        at = p.next_at(at).unwrap();
    }
    // These have come while the next attempt was being prepared, and are of the same kind.
    assert_eq!(p.operations_failed(at, vec![1, 2, 3], &error, false), 5);
    let soon = at + seconds(2);
    assert_eq!(
        p.left_out(soon),
        [vec![1, 2, 3], vec![1]],
        "without the first one"
    );
    assert_eq!(p.operations_failed(soon, vec![2, 3], &error, false), 2);
    p.operations_over(&[2, 3]);
    assert!(p.have_failed(&[1]) && !p.have_failed(&[2, 3]));
    assert_eq!(
        p.left_out(at + seconds(60)),
        [vec![1]],
        "and that one still rests for minutes"
    );
}

#[tokio::test]
async fn a_pause_that_ends_while_the_queue_is_looked_through_is_over() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.operations_failed(now, vec![1], &Error::network("lost"), false);
    assert_eq!(p.left_out(now), [vec![1]]);
    p.operations_wait_for(now, &[]);
    // The store has needed so long to say that there is nothing else.
    let later = now + seconds(2);
    assert_eq!(p.next(later), Some(Piece::Operation));
    assert_eq!(p.left_out(later), [vec![1], vec![]]);
}

#[tokio::test]
async fn the_next_change_of_the_same_message_follows_as_soon_as_the_first_one_is_over() {
    let now = Instant::now();
    let error = Error::network("lost");
    let ends: [fn(&mut Plan, Instant, &Error); 2] = [
        |p, _, _| p.operations_over(&[1, 2]),
        // One of them has worked.
        |p, at, e| {
            p.operations_failed(at, vec![1, 2], e, true);
        },
    ];
    for end in ends {
        let mut p = quiet(now);
        p.operations_failed(now, vec![1, 2], &error, false);
        // The user does something else with these messages. The store hands it out when the first change is over.
        p.may_send();
        p.operations_wait_for(now, &[]);
        let at = p.next_at(now).unwrap();
        assert_eq!(p.next(at), Some(Piece::Operation), "the first one again");
        end(&mut p, at, &error);
        assert_eq!(p.next(at), Some(Piece::Operation), "and what was behind it");
        p.operations_wait_for(at, &[]);
        assert_ne!(p.next(at), Some(Piece::Operation), "once is enough");
    }
}

#[tokio::test]
async fn an_operation_that_waits_for_a_sync_does_not_keep_the_worker_busy() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.operations_failed(now, vec![1], &Error::not_found("where is it?"), false);
    let at = p.next_at(now).unwrap();
    assert_eq!(p.next(at), Some(Piece::Operation));
    // The store does not hand it out before `Work` has been read.
    p.operations_wait_for(at, &["Work".into()]);
    assert_eq!(p.next(at), Some(Piece::Sync(2)));
    p.synced(at, 2, false);
    p.have_texts();
    assert_eq!(p.next(at), Some(Piece::Operation));
    assert!(p.have_failed(&[1]), "it is not forgotten that it was tried");
    // Something else is resting, so this one may still be there.
    p.operations_failed(
        at,
        vec![2],
        &Error::rate_limited("x").with_retry_after(seconds(1000)),
        false,
    );
    p.operations_wait_for(at, &[]);
    assert!(
        p.next_at(at).unwrap() > at + seconds(300),
        "nobody knows more than before"
    );
    // Unless there is a reason to look again.
    p.operations.stuck.over();
    p.may_send_at(at + seconds(60));
    assert_eq!(p.next_at(at), Some(at + seconds(60)));
    assert_eq!(p.next(at + seconds(60)), Some(Piece::Operation));
}

#[tokio::test]
async fn nobody_waits_for_ever_for_a_mailbox_that_cannot_be_read() {
    let now = Instant::now();
    for error in [
        Error::network("lost"),
        Error::auth("not you"),
        Error::protocol("what?"),
    ] {
        for (piece, older) in [(Piece::Sync(2), false), (Piece::Backfill(2), true)] {
            let mut p = quiet(now);
            p.scopes[2].complete = !older;
            let unreadable = |p: &Plan, at| {
                p.unreadable(at, older)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            // The worker does everything that is due, and sees to the queue whenever the plan wants it to.
            let (mut at, mut tries) = (now, 0);
            while unreadable(&p, at).is_empty() {
                p.have_texts();
                match p.next(at) {
                    Some(Piece::Operation) => p.operations_wait_for(at, &[]),
                    Some(it) if it == piece => {
                        p.failed(at, it, error.clone());
                        tries += 1;
                    }
                    None if tries == 0 => p.scopes[2].due = true,
                    None => at = p.next_at(at).unwrap(),
                    Some(other) => panic!("{other:?} is not due"),
                }
                assert!(
                    tries < 20 && at < now + seconds(800),
                    "{piece:?} {error:?}: {tries}, {:?}",
                    at - now
                );
            }
            assert!(
                tries > 1 && at >= now + seconds(300),
                "{piece:?} {error:?}: {tries}, {:?}",
                at - now
            );
            assert_eq!(unreadable(&p, at), ["Work"]);
            assert_eq!(p.unreadable(at, !older).count(), 0);
            assert_eq!(
                p.next(at),
                Some(Piece::Operation),
                "whoever waits for it has to hear of it"
            );
            p.operations_wait_for(at, &[]);
            assert_ne!(p.next(at), Some(Piece::Operation), "once is enough");
            // The computer was asleep, or the user asks for news: what is done now waits for the next attempt.
            p.add(at, &wanted(|w| w.wake = true));
            assert_eq!(unreadable(&p, at), [""; 0]);
            p.failed(at, piece, error.clone());
            assert_eq!(unreadable(&p, at), ["Work"]);
            assert_eq!(p.next(at), Some(Piece::Operation));
            // It works after all.
            if older {
                p.backfilled(2, 1, true)
            } else {
                p.synced(at, 2, false)
            }
            assert_eq!(unreadable(&p, at), [""; 0]);
        }
    }
}
