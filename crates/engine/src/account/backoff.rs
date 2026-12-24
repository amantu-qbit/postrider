//! When to try again after something went wrong.

use pr_types::{Error, ErrorKind};
use std::time::Duration;

const MINUTE: u64 = 60;
/// No server may silence us for longer than this.
const LONGEST_RETRY_AFTER: Duration = Duration::from_secs(60 * MINUTE);

/// How long to wait after the first failure, how long after the second, and at most. From the second on
/// it doubles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Patience {
    first: u64,
    second: u64,
    longest: u64,
}

impl Patience {
    /// Somebody waits, and as a rule it is over in a moment.
    pub const SHORT: Self = Self::seconds(1, 2, 5 * MINUTE);
    /// The same for a program on this computer, such as Proton Mail Bridge. Asking it costs nothing, and when the user
    /// has started it, mail is expected.
    pub const NEARBY: Self = Self::seconds(1, 2, 15);
    /// The server cannot cope with something, and may never be able to.
    pub const STUBBORN: Self = Self::seconds(MINUTE, 5 * MINUTE, 60 * MINUTE);
    /// It cannot be the right server. Nobody is told a password before that is clear, so asking again costs nothing,
    /// and as a rule it is only the network: in a hotel somebody else answers until the user has signed in to it.
    pub const DISTRUST: Self = Self::seconds(20, MINUTE, 15 * MINUTE);
    /// Nothing can be stored on this device. No server is bothered by our looking again, and the user expects mail as
    /// soon as there is room.
    pub const NO_ROOM: Self = Self::seconds(15, 30, 2 * MINUTE);
    /// Without the user nothing will improve, but some servers refuse a correct password for a while.
    /// Rare enough that none of them locks the account because of us.
    pub const SIGN_IN: Self = Self::seconds(5 * MINUTE, 30 * MINUTE, 120 * MINUTE);

    pub const fn seconds(first: u64, second: u64, longest: u64) -> Self {
        Self {
            first,
            second,
            longest,
        }
    }

    /// For a connection.
    pub fn with(error: &Error) -> Self {
        match error.kind {
            kind if kind.is_transient() => Self::SHORT,
            ErrorKind::Certificate | ErrorKind::TlsRequired => Self::DISTRUST,
            kind if refuses_us(kind) => Self::SIGN_IN,
            ErrorKind::Storage => Self::NO_ROOM,
            _ => Self::STUBBORN,
        }
    }

    /// For a connection to a program on this computer.
    pub fn nearby(error: &Error) -> Self {
        if error.kind.is_transient() {
            Self::NEARBY
        } else {
            Self::with(error)
        }
    }

    /// If it has failed `n` times before.
    fn wait(self, n: u32) -> u64 {
        let doubled = |n: u32| self.second.saturating_mul(1 << n.min(20));
        n.checked_sub(1)
            .map_or(self.first, doubled)
            .min(self.longest)
    }
}

/// The server does not let us in, or we do not trust it.
pub(super) fn refuses_us(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Auth | ErrorKind::Certificate | ErrorKind::TlsRequired
    )
}

/// Counts failures in a row.
#[derive(Debug, Default, Clone)]
pub(crate) struct Backoff {
    /// Those that say nothing about whether we are let in.
    others: u32,
    /// Refusals count on their own: a line that was lost ten times has not refused a password ten times, and one
    /// refusal after that must not keep mail away for hours.
    refusals: u32,
}

impl Backoff {
    /// It worked. The next failure is the first one again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    /// So many in a row.
    pub fn times(&self) -> u32 {
        self.others.saturating_add(self.refusals)
    }

    /// How long to wait after this failure.
    pub fn failed(&mut self, error: &Error, patience: Patience) -> Duration {
        let wait = Self::next(
            if refuses_us(error.kind) {
                &mut self.refusals
            } else {
                &mut self.others
            },
            patience,
        );
        error
            .retry_after
            .map_or(wait, |r| wait.max(r.min(LONGEST_RETRY_AFTER)))
    }

    /// The same after an attempt that has not led anywhere, though nothing went wrong.
    pub fn in_vain(&mut self, patience: Patience) -> Duration {
        Self::next(&mut self.others, patience)
    }

    fn next(times: &mut u32, patience: Patience) -> Duration {
        let wait = patience.wait(*times);
        *times = times.saturating_add(1);
        // Spread, so that not everybody comes back in the same second after a server has restarted.
        Duration::from_secs(wait).mul_f64(rand::random_range(0.75..1.25))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(kind: ErrorKind, n: usize) -> Vec<u64> {
        let (mut b, e) = (Backoff::default(), Error::new(kind, "x"));
        (0..n)
            .map(|_| b.failed(&e, Patience::with(&e)).as_secs_f64().round() as u64)
            .collect()
    }

    #[test]
    fn a_short_interruption_is_over_quickly_and_a_long_one_costs_little() {
        let w = waits(ErrorKind::Network, 12);
        assert!(w[0] <= 1 && w[1] <= 3 && w[2] <= 5, "{w:?}");
        assert!(w[9..].iter().all(|s| (225..=375).contains(s)), "{w:?}");
        assert!(waits(ErrorKind::Network, 80).iter().all(|s| *s <= 375));
    }

    #[test]
    fn a_bad_line_does_not_count_as_a_wrong_password() {
        let mut b = Backoff::default();
        let mut wait = |kind: ErrorKind| {
            let e = Error::new(kind, "x");
            b.failed(&e, Patience::with(&e)).as_secs()
        };
        for _ in 0..10 {
            wait(ErrorKind::Network);
        }
        assert!(wait(ErrorKind::Auth) <= 375);
        // A password that stays wrong is not tried more often because the line is bad, too.
        assert!(wait(ErrorKind::Network) >= 225);
        assert!(wait(ErrorKind::Auth) >= 1350);
        assert_eq!(b.times(), 13);
    }

    #[test]
    fn a_program_on_this_computer_is_found_soon_after_it_was_started() {
        let waits = |kind: ErrorKind| {
            let (mut b, e) = (Backoff::default(), Error::new(kind, "x"));
            let mut wait = || b.failed(&e, Patience::nearby(&e)).as_secs_f64();
            (0..40).map(|_| wait()).collect::<Vec<_>>()
        };
        let w = waits(ErrorKind::Network);
        assert!(w.iter().all(|s| *s < 19.0), "{w:?}");
        // It is as strict about passwords as others are.
        assert!(waits(ErrorKind::Auth)[0] >= 225.0);
    }

    #[test]
    fn a_refused_password_is_not_repeated_until_the_account_is_locked() {
        // Five attempts in ten minutes are enough for some servers.
        let w = waits(ErrorKind::Auth, 5);
        assert!(w[0] >= 225 && w[0] + w[1] >= 1500 && w[3] >= 5400, "{w:?}");
    }

    #[test]
    fn after_a_night_in_a_hotel_the_mail_is_there_within_minutes() {
        for kind in [ErrorKind::Certificate, ErrorKind::TlsRequired] {
            let w = waits(kind, 12);
            assert!(w[0] <= 25 && w[1] <= 75 && w[11] <= 1125, "{w:?}");
        }
    }

    #[test]
    fn once_there_is_room_on_the_disk_mail_arrives_again_soon() {
        let w = waits(ErrorKind::Storage, 12);
        assert!(
            w[0] <= 19 && w[1] <= 38 && w.iter().all(|s| *s <= 150),
            "{w:?}"
        );
    }

    #[test]
    fn what_a_server_cannot_do_is_asked_once_an_hour_in_the_end() {
        let w = waits(ErrorKind::Protocol, 8);
        assert!((45..=75).contains(&w[0]) && w[7] >= 2700, "{w:?}");
    }

    #[test]
    fn servers_are_heard_but_not_forever() {
        let wait = |after: u64| {
            let e = Error::rate_limited("x").with_retry_after(Duration::from_secs(after));
            Backoff::default().failed(&e, Patience::SHORT).as_secs()
        };
        assert_eq!(wait(120), 120);
        assert_eq!(wait(1_000_000), 3600);
        assert!(wait(0) <= 1);
    }

    #[test]
    fn success_starts_over() {
        let mut b = Backoff::default();
        for _ in 0..10 {
            b.failed(&Error::network("x"), Patience::SHORT);
        }
        b.reset();
        assert!(b.failed(&Error::network("x"), Patience::SHORT) < Duration::from_secs(2));
    }
}
