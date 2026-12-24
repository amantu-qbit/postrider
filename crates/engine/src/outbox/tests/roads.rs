//! When a server is asked again, and which messages wait for the answer.

use super::super::road::{Next, Now, Roads};
use super::*;
use crate::account::Account;
use pr_types::Error;
use std::time::Instant;

const M1: OutboxId = OutboxId(1);
const M2: OutboxId = OutboxId(2);
const MINUTE: Duration = Duration::from_secs(60);

/// Two accounts, and a clock that is moved by hand.
struct Day {
    _bench: Bench,
    one: Arc<Account>,
    other: Arc<Account>,
    roads: Roads,
    begun: Instant,
    now: Duration,
}

impl Day {
    async fn begin() -> Self {
        let server = FakeServer::new(Style::Folders);
        let b = Bench::idle(server.clone()).await;
        let one = b.add_account("one@example.com", &server).await;
        let other = b.add_account("other@example.com", &server).await;
        let (one, other) = (
            b.session.account(one).unwrap(),
            b.session.account(other).unwrap(),
        );
        let mut roads = Roads::default();
        roads.set_busy(one.id, false);
        roads.set_busy(other.id, false);
        roads.renew(&[one.clone(), other.clone()]);
        Self {
            _bench: b,
            one,
            other,
            roads,
            begun: Instant::now(),
            now: Duration::ZERO,
        }
    }
    fn now(&self) -> Now {
        Now::at(self.begun + self.now)
    }
    fn passes(&mut self, d: Duration) {
        self.now += d;
    }
    fn fails(&mut self, message: OutboxId, kind: ErrorKind) -> Next {
        let (now, e) = (self.now(), Error::new(kind, "x"));
        let next = self.roads.failed(&self.one, message, &e, now);
        if next == Next::WhenOpen {
            self.roads.rests(self.one.id, message, kind);
        }
        next
    }
    fn answers(&mut self, answer: Result<(), ErrorKind>) {
        let now = self.now();
        let answer = answer.map_err(|k| Error::new(k, "x"));
        self.roads
            .answered(&self.one, answer.as_ref().copied(), now);
    }
    /// How long until the server is asked, in minutes after now. The clock is there then.
    fn next_question(&mut self) -> f64 {
        let (due, soonest) = self.roads.questions(self.now());
        if due.contains(&self.one.id) {
            return 0.0;
        }
        let wait = soonest.expect("nobody will ask");
        self.passes(wait);
        assert_eq!(self.roads.questions(self.now()).0, [self.one.id]);
        wait.as_secs_f64() / 60.0
    }
    /// All distances between questions that the server answers this way.
    fn questions(&mut self, answer: ErrorKind, during: Duration) -> Vec<f64> {
        let (end, mut out) = (self.now + during, Vec::new());
        while self.now < end {
            out.push(self.next_question());
            self.answers(Err(answer));
        }
        out
    }
    fn wakes(&mut self) -> Vec<OutboxId> {
        std::iter::from_fn(|| self.roads.wakes()).collect()
    }
}

#[test]
fn without_a_network_the_server_is_asked_less_and_less_often() {
    run(async {
        let mut d = Day::begin().await;
        assert_eq!(d.fails(M1, ErrorKind::Network), Next::WhenOpen);
        assert_eq!(
            d.roads.closed(d.one.id).map(|e| e.kind),
            Some(ErrorKind::Network)
        );
        assert!(d.roads.closed(d.other.id).is_none());
        let waits = d.questions(ErrorKind::Network, 24 * 60 * MINUTE);
        assert!(waits[0] < 0.03, "{waits:?}");
        assert!(waits[1..].iter().all(|w| *w <= 6.25), "{waits:?}");
        assert!(waits.len() < 24 * 13 + 12, "{}", waits.len());
        assert!(d.wakes().is_empty());
        d.answers(Ok(()));
        assert_eq!(d.wakes(), [M1]);
        assert!(d.wakes().is_empty(), "once");
    });
}

#[test]
fn what_only_the_user_may_send_again_comes_back_by_itself() {
    run(async {
        let mut d = Day::begin().await;
        let (one, error) = (d.one.id, Error::network("x"));
        assert_eq!(
            d.roads.returns(one, M1, d.now()),
            None,
            "it can be made due"
        );
        d.roads.divide(M1);
        let next = d.roads.failed(&d.one, M1, &error, d.now());
        assert_eq!(next, Next::WhenOpen);
        assert!(d.roads.returns(one, M1, d.now()).unwrap() < Duration::from_secs(2));
        // It needs somebody who asks, like all others.
        let waits = d.questions(ErrorKind::Network, 60 * MINUTE);
        assert!(waits.len() > 10, "{waits:?}");
        assert_eq!(d.roads.returns(one, M1, d.now()), Some(MINUTE));
        d.answers(Ok(()));
        assert!(d.wakes().is_empty(), "nobody makes it due");
        assert_eq!(d.roads.returns(one, M1, d.now()), Some(Duration::ZERO));
        d.roads.forget(one, M1);
        assert_eq!(d.roads.returns(one, M1, d.now()), None);
    });
}

#[test]
fn a_refused_password_is_not_tried_again_and_again() {
    run(async {
        let mut d = Day::begin().await;
        assert_eq!(d.fails(M1, ErrorKind::Auth), Next::WhenOpen);
        let waits = d.questions(ErrorKind::Auth, 24 * 60 * MINUTE);
        assert!(waits[0] >= 3.7, "{waits:?}");
        // Few enough for every server that locks an account after ten attempts in an hour.
        assert!(waits.len() <= 18, "{waits:?}");
        d.answers(Ok(()));
        assert_eq!(d.wakes(), [M1]);
    });
}

#[test]
fn after_a_night_in_a_hotel_the_mail_goes_out_within_minutes() {
    run(async {
        let mut d = Day::begin().await;
        for kind in [ErrorKind::Certificate, ErrorKind::TlsRequired] {
            assert_eq!(d.fails(M1, kind), Next::WhenOpen);
            let waits = d.questions(kind, 10 * 60 * MINUTE);
            assert!(waits[0] < 0.5, "{waits:?}");
            assert!(waits.iter().all(|w| *w <= 18.75), "{waits:?}");
            assert!(waits.len() < 60, "{waits:?}");
            // Where one gets through, others may as well.
            d.roads.network_changed(d.now());
            assert_eq!(d.next_question(), 0.0);
            d.answers(Ok(()));
            assert_eq!(d.wakes(), [M1]);
            d.roads.passed(d.one.id, d.now());
        }
    });
}

#[test]
fn a_new_reason_is_shown_and_an_old_one_is_not_repeated() {
    run(async {
        let mut d = Day::begin().await;
        d.fails(M1, ErrorKind::Network);
        d.next_question();
        d.answers(Err(ErrorKind::Timeout));
        assert!(d.wakes().is_empty(), "for the user this is the same");
        d.next_question();
        d.answers(Err(ErrorKind::Auth));
        // It is handed out and comes back with the new reason.
        assert_eq!(d.wakes(), [M1]);
        d.roads.rests(d.one.id, M1, ErrorKind::Auth);
        assert!(d.wakes().is_empty());
        d.next_question();
        d.answers(Err(ErrorKind::Network));
        assert_eq!(d.wakes(), [M1]);
    });
}

#[test]
fn a_message_that_the_server_cannot_stand_waits_alone() {
    run(async {
        let mut d = Day::begin().await;
        // The server has just let us in, and the connection breaks as soon as it sees this message.
        d.fails(M1, ErrorKind::Network);
        d.next_question();
        d.answers(Ok(()));
        d.wakes();
        let Next::After(first) = d.fails(M1, ErrorKind::Network) else {
            panic!("it is not the road")
        };
        assert!(d.roads.closed(d.one.id).is_none(), "others may go");
        d.roads.passed(d.one.id, d.now());
        d.passes(first);
        // Later nobody knows what it was, so the server is asked first.
        d.passes(2 * MINUTE);
        assert_eq!(d.fails(M1, ErrorKind::Network), Next::WhenOpen);
        d.next_question();
        d.answers(Ok(()));
        d.wakes();
        let Next::After(second) = d.fails(M1, ErrorKind::Network) else {
            panic!("it is not the road")
        };
        assert!(second > first * 2, "{first:?} {second:?}");
    });
}

#[test]
fn a_server_that_fails_with_every_message_is_left_alone_for_a_while() {
    run(async {
        let mut d = Day::begin().await;
        assert!(matches!(
            d.fails(M1, ErrorKind::RateLimited),
            Next::After(_)
        ));
        assert!(matches!(
            d.fails(M2, ErrorKind::RateLimited),
            Next::After(_)
        ));
        assert!(d.roads.closed(d.one.id).is_none());
        assert!(matches!(
            d.fails(OutboxId(3), ErrorKind::RateLimited),
            Next::After(_)
        ));
        assert!(d.roads.closed(d.one.id).is_some());
        d.roads.rests(d.one.id, OutboxId(4), ErrorKind::RateLimited);
        assert!(d.next_question() >= 0.7);
        d.answers(Ok(()));
        assert_eq!(d.wakes(), [OutboxId(4)]);
        // One success, and everything is well.
        d.roads.passed(d.one.id, d.now());
        d.fails(M2, ErrorKind::RateLimited);
        assert!(d.roads.closed(d.one.id).is_none());
    });
}

#[test]
fn a_server_that_names_a_time_is_not_disturbed_before() {
    run(async {
        let mut d = Day::begin().await;
        let mut e = Error::new(ErrorKind::RateLimited, "Too much today");
        e.retry_after = Some(20 * MINUTE);
        for n in 1..=3 {
            // It may mean the recipient, so others may try, but not all of them.
            assert!(d.roads.closed(d.one.id).is_none());
            let next = d.roads.failed(&d.one, OutboxId(n), &e, d.now());
            let Next::After(wait) = next else {
                panic!("{next:?}")
            };
            assert!(wait >= 20 * MINUTE);
        }
        d.roads.rests(d.one.id, OutboxId(4), e.kind);
        assert!(d.next_question() >= 20.0);
        // Nor does one keep us silent for as long as it likes.
        e.retry_after = Some(Duration::from_secs(u64::MAX));
        let now = d.now();
        d.roads.answered(&d.one, Err(&e), now);
        assert!(d.next_question() <= 80.0);
    });
}

#[test]
fn what_nobody_understands_ends_after_a_few_attempts() {
    run(async {
        let mut d = Day::begin().await;
        let mut waits = Vec::new();
        loop {
            match d.fails(M1, ErrorKind::Protocol) {
                Next::After(w) => waits.push(w),
                Next::Never => break,
                Next::WhenOpen => panic!("the server is there"),
            }
            // Others go through.
            d.roads.passed(d.one.id, d.now());
        }
        assert_eq!(waits.len(), 3);
        assert!(waits.is_sorted(), "{waits:?}");
        // The user tries again.
        d.roads.forget(d.one.id, M1);
        assert!(matches!(d.fails(M1, ErrorKind::Protocol), Next::After(_)));
        assert_eq!(d.fails(M2, ErrorKind::Quota), Next::Never);
    });
}

#[test]
fn the_network_the_user_and_new_settings_make_the_next_question_come_at_once() {
    run(async {
        let mut d = Day::begin().await;
        d.fails(M1, ErrorKind::Network);
        d.questions(ErrorKind::Network, 60 * MINUTE);
        d.roads.network_changed(d.now());
        assert_eq!(d.next_question(), 0.0);
        d.answers(Err(ErrorKind::Network));
        assert!(d.next_question() > 0.0);
        d.answers(Err(ErrorKind::Network));
        d.roads.ask_now(d.one.id, d.now());
        assert_eq!(d.next_question(), 0.0);

        // A wrong password does not get better with another network.
        d.answers(Err(ErrorKind::Auth));
        d.roads.network_changed(d.now());
        d.roads.ask_now(d.one.id, d.now());
        assert!(d.next_question() > 3.0);
        d.answers(Err(ErrorKind::Auth));
        d.roads.accounts_changed(d.now());
        assert_eq!(d.next_question(), 0.0);
        d.answers(Err(ErrorKind::Auth));
        d.wakes();
        d.roads.rests(d.one.id, M1, ErrorKind::Auth);

        // The same account with a new password. Of the old one nothing counts.
        let row = d._bench.session.store.account(d.one.id).await.unwrap();
        d._bench.session.start_account(row).await.unwrap();
        d.one = d._bench.session.account(d.one.id).unwrap();
        d.roads.renew(&[d.one.clone(), d.other.clone()]);
        assert!(d.roads.closed(d.one.id).is_none());
        assert_eq!(d.wakes(), [M1]);
    });
}

#[test]
fn messages_wait_until_their_account_is_there() {
    run(async {
        let mut d = Day::begin().await;
        d.roads = Roads::default();
        d.roads.rests(d.one.id, M1, ErrorKind::Network);
        d.roads.renew(std::slice::from_ref(&d.other));
        assert!(d.wakes().is_empty());
        d.roads.renew(&[d.one.clone(), d.other.clone()]);
        d.roads.set_busy(d.one.id, true);
        assert_eq!(d.roads.busy(), [d.one.id]);
        assert!(d.wakes().is_empty());
        d.roads.set_busy(d.one.id, false);
        assert_eq!(d.wakes(), [M1]);
    });
}

#[test]
fn a_lost_connection_is_found_out_by_a_question_and_not_by_the_next_message() {
    run(async {
        let mut d = Day::begin().await;
        d.answers(Ok(()));
        d.roads.lost(&d.one, d.now());
        assert!(d.roads.closed(d.one.id).is_some());
        d.roads.rests(d.one.id, M2, ErrorKind::Network);
        assert!(d.next_question() < 0.03);
    });
}

#[test]
fn an_account_without_a_connection_is_suspected_only_if_nothing_speaks_for_the_server() {
    run(async {
        let mut d = Day::begin().await;
        let e = Error::network("x");
        d.roads.passed(d.one.id, d.now());
        d.passes(MINUTE);
        assert!(
            !d.roads.suspect(&d.one, &e, d.now()),
            "it worked a minute ago"
        );
        d.passes(5 * MINUTE);
        assert!(d.roads.suspect(&d.one, &e, d.now()));
        d.roads.rests(d.one.id, M1, e.kind);
        assert_eq!(d.next_question(), 0.0);
    });
}

#[test]
fn one_problem_is_told_once_and_again_when_it_comes_back() {
    run(async {
        let mut d = Day::begin().await;
        assert!(d.roads.may_complain(d.one.id, "password", d.now()));
        assert!(!d.roads.may_complain(d.one.id, "password", d.now()));
        assert!(d.roads.may_complain(d.other.id, "password", d.now()));
        assert!(d.roads.may_complain(d.one.id, "switched off", d.now()));
        d.passes(2 * MINUTE);
        assert!(d.roads.may_complain(d.one.id, "switched off", d.now()));
    });
}
