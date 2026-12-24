//! Numbers that only depend on a seed, so that a failure can be repeated.

use std::collections::BTreeSet;

pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    fn roll(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.roll() % n.max(1) as u64) as usize
    }
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub fn pick<T: Clone>(&mut self, from: &[T]) -> Option<T> {
        from.get(self.below(from.len())).cloned()
    }
    /// Up to `n` different ones.
    pub fn some<T: Clone + Ord>(&mut self, from: &[T], n: usize) -> Vec<T> {
        let count = 1 + self.below(n);
        (0..count)
            .filter_map(|_| self.pick(from))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}
