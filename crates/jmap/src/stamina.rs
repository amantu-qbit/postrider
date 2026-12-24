//! How much to ask for at once. In a train a connection lives for some seconds, and an answer that does not come through
//! as a whole is worth nothing: whoever asked for as much again would get nowhere.

use pr_types::{ErrorKind, Result};
use std::sync::atomic::{AtomicU32, Ordering};

/// Then a page of 250 messages has become one of 7.
const LEAST: u32 = 5;

/// How often the usual amount is halved at the moment.
#[derive(Default)]
pub(crate) struct Stamina(AtomicU32);

impl Stamina {
    /// Something large was asked for, and this came of it.
    pub fn learn<T>(&self, result: &Result<T>) {
        let level = self.0.load(Ordering::Relaxed);
        let level = match result {
            Ok(_) => level.saturating_sub(1),
            Err(e) if matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout) => {
                (level + 1).min(LEAST)
            }
            Err(_) => level,
        };
        self.0.store(level, Ordering::Relaxed);
    }

    /// As much of `usual` as can be expected to come through.
    pub fn part_of(&self, usual: usize) -> usize {
        (usual >> self.0.load(Ordering::Relaxed)).max(1)
    }

    /// Whether several requests may be under way together.
    pub fn is_good(&self) -> bool {
        self.0.load(Ordering::Relaxed) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Error;

    #[test]
    fn less_is_asked_for_on_a_line_that_breaks() {
        let s = Stamina::default();
        assert_eq!((s.part_of(250), s.is_good()), (250, true));
        s.learn::<()>(&Err(Error::protocol("not the line")));
        assert_eq!(s.part_of(250), 250);
        for _ in 0..20 {
            s.learn::<()>(&Err(Error::network("gone")));
        }
        assert_eq!(
            (s.part_of(250), s.part_of(50), s.part_of(3), s.is_good()),
            (7, 1, 1, false)
        );
        for _ in 0..5 {
            s.learn(&Ok(()));
        }
        assert_eq!((s.part_of(250), s.is_good()), (250, true));
    }
}
