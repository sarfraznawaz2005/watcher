//! Compressed, in-memory history of file contents seen this session. Nothing is
//! written to disk or to the repository.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

pub const MAX_FILE: u64 = 32 << 20;
const MAX_HISTORY: usize = 48 << 20;
const MAX_PINNED: usize = 48 << 20;

struct Item {
    data: Vec<u8>,
    pinned: bool,
}

#[derive(Default)]
pub struct Store {
    items: HashMap<u64, Item>,
    order: VecDeque<u64>,
    history: usize,
    pinned: usize,
}

pub fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

impl Store {
    /// Keeps a version for the timeline; the oldest versions are dropped first.
    pub fn put(&mut self, bytes: &[u8]) -> u64 {
        let key = hash(bytes);
        if !self.items.contains_key(&key) {
            let data = lz4_flex::block::compress_prepend_size(bytes);
            self.history += data.len();
            self.items.insert(key, Item { data, pinned: false });
            self.order.push_back(key);
            while self.history > MAX_HISTORY && self.order.len() > 1 {
                let old = self.order.pop_front().unwrap();
                if self.items.get(&old).is_some_and(|i| !i.pinned) {
                    self.history -= self.items.remove(&old).unwrap().data.len();
                }
            }
        }
        key
    }

    /// Protects a version that a checkpoint depends on. False if over budget.
    pub fn pin(&mut self, key: u64) -> bool {
        match self.items.get_mut(&key) {
            Some(i) if i.pinned => true,
            Some(i) if self.pinned + i.data.len() <= MAX_PINNED => {
                i.pinned = true;
                self.pinned += i.data.len();
                self.history -= i.data.len();
                true
            }
            _ => false,
        }
    }

    pub fn unpin_all(&mut self) {
        for (k, i) in &mut self.items {
            if std::mem::take(&mut i.pinned) {
                self.pinned -= i.data.len();
                self.history += i.data.len();
                self.order.push_back(*k);
            }
        }
    }

    pub fn get(&self, key: u64) -> Option<Vec<u8>> {
        lz4_flex::block::decompress_size_prepended(&self.items.get(&key)?.data).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_pin_and_evict() {
        let mut s = Store::default();
        let a = s.put(b"hello");
        assert!(s.pin(a) && s.pin(a));
        // Incompressible data so the budget really is exceeded.
        let mut x = 1u64;
        let mut blob = |n: usize| -> Vec<u8> {
            (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
        };
        let first = s.put(&blob(8 << 20));
        for _ in 0..7 {
            s.put(&blob(8 << 20));
        }
        assert!(s.get(first).is_none());
        assert_eq!(s.get(a).unwrap(), b"hello");
        assert!(s.history <= MAX_HISTORY);
        s.unpin_all();
        assert_eq!(s.pinned, 0);
        assert_eq!(s.get(a).unwrap(), b"hello");
    }
}
