//! Randomness that gives the same mailbox for the same seed, on every machine and for ever.
//!
//! Functions such as `exp` and `sin` are avoided in the whole generator: their last digit depends on
//! the system. Basic arithmetic and square roots do not.

/// SplitMix64. Small, fast and good enough to choose words.
#[derive(Debug, Clone)]
pub(super) struct Rng(u64);

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Rng {
    /// A sequence of its own for every combination of numbers. Things that are generated from
    /// their own sequence do not change when something else is generated differently.
    pub fn new(seed: u64, path: &[u64]) -> Self {
        Self(path.iter().fold(mix(seed), |state, &n| {
            mix(state.wrapping_mul(31).wrapping_add(n + 1))
        }))
    }

    /// For things that are identified by a word.
    pub fn for_word(seed: u64, word: &str) -> Self {
        let hash = word.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        Self::new(seed, &[hash])
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    /// A number from 0 to `n - 1`.
    pub fn below(&mut self, n: usize) -> usize {
        // The remainder is not perfectly even, which nobody will notice for lists of words.
        (self.next() % n.max(1) as u64) as usize
    }

    pub fn between(&mut self, low: i64, high: i64) -> i64 {
        low + self.below((high - low + 1).max(1) as usize) as i64
    }

    /// From 0 up to but not including 1.
    pub fn fraction(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn chance(&mut self, probability: f64) -> bool {
        self.fraction() < probability
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.below(list.len())]
    }

    /// Mostly around `median`, sometimes many times that: how long replies take and how large
    /// files are.
    pub fn skewed(&mut self, median: f64, spread: f64) -> f64 {
        // Close enough to a normal distribution.
        let normal: f64 = (0..12).map(|_| self.fraction()).sum::<f64>() - 6.0;
        // e^x, within a few percent for the numbers that occur here.
        let mut factor = (1.0 + normal * spread / 1024.0).max(0.0);
        for _ in 0..10 {
            factor *= factor;
        }
        median * factor
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n + 8);
        while out.len() < n {
            out.extend_from_slice(&self.next().to_le_bytes());
        }
        out.truncate(n);
        out
    }

    /// Letters and digits, as in ids.
    pub fn token(&mut self, n: usize) -> String {
        const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        (0..n).map(|_| char::from(*self.pick(DIGITS))).collect()
    }

    pub fn hex(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| char::from(*self.pick(b"0123456789abcdef")))
            .collect()
    }

    pub fn digits(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| char::from(*self.pick(b"0123456789")))
            .collect()
    }
}
