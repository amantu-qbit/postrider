//! What was used last, as much of it as there is room for.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

pub(super) struct Latest<K, V> {
    room: usize,
    kept: Mutex<Kept<K, V>>,
}

struct Kept<K, V> {
    /// The latest is the last one.
    list: VecDeque<Entry<K, V>>,
    weight: usize,
    era: Era,
}

struct Entry<K, V> {
    key: K,
    value: V,
    weight: usize,
}

/// Ends whenever everything is dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Era(u64);

impl<K: PartialEq, V: Clone> Latest<K, V> {
    /// `room` in bytes.
    pub fn new(room: usize) -> Self {
        Self {
            room,
            kept: Mutex::new(Kept {
                list: VecDeque::new(),
                weight: 0,
                era: Era::default(),
            }),
        }
    }

    pub fn get(&self, key: &K) -> Option<V> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let at = kept.list.iter().position(|e| e.key == *key)?;
        let entry = kept.list.remove(at)?;
        let value = entry.value.clone();
        kept.list.push_back(entry);
        Some(value)
    }

    /// Without counting as a use.
    pub fn peek(&self, keys: &[K]) -> Vec<Option<V>> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        keys.iter()
            .map(|key| {
                kept.list
                    .iter()
                    .find(|e| e.key == *key)
                    .map(|e| e.value.clone())
            })
            .collect()
    }

    /// To be asked before the work for an entry begins.
    pub fn era(&self) -> Era {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner).era
    }

    /// Does nothing if everything was dropped since `era`: what somebody asked for before the interface
    /// was locked may not turn up in memory afterwards.
    pub fn put(&self, key: K, value: V, weight: usize, era: Era) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if weight > self.room || era != kept.era {
            return;
        }
        if let Some(at) = kept.list.iter().position(|e| e.key == key)
            && let Some(old) = kept.list.remove(at)
        {
            kept.weight = kept.weight.saturating_sub(old.weight);
        }
        while kept.weight + weight > self.room
            && let Some(old) = kept.list.pop_front()
        {
            kept.weight = kept.weight.saturating_sub(old.weight);
        }
        kept.weight += weight;
        kept.list.push_back(Entry { key, value, weight });
    }

    pub fn clear(&self) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        *kept = Kept {
            list: VecDeque::new(),
            weight: 0,
            era: Era(kept.era.0 + 1),
        };
    }

    #[cfg(test)]
    pub fn weight(&self) -> usize {
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .weight
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_not_used_for_longest_makes_room() {
        let l = Latest::new(10);
        let era = l.era();
        for k in 1..=3 {
            l.put(k, k * 10, 3, era);
        }
        assert_eq!(l.get(&1), Some(10));
        l.put(4, 40, 3, era);
        assert_eq!(l.peek(&[1, 2, 3, 4]), [Some(10), None, Some(30), Some(40)]);
        assert_eq!(l.weight(), 9);
        // The same once more takes the place of the old one.
        l.put(4, 41, 4, era);
        assert_eq!((l.get(&4), l.weight()), (Some(41), 10));
        // One that is larger than everything is not worth it.
        l.put(5, 50, 11, era);
        assert_eq!((l.get(&5), l.weight()), (None, 10));
    }

    #[test]
    fn nothing_from_before_a_lock_turns_up_after_it() {
        let l = Latest::new(10);
        let before = l.era();
        l.put(1, 1, 1, before);
        l.clear();
        l.put(2, 2, 1, before);
        assert_eq!((l.get(&1), l.get(&2), l.weight()), (None, None, 0));
        l.put(3, 3, 1, l.era());
        assert_eq!(l.get(&3), Some(3));
    }
}
