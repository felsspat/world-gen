//! A cache many generator threads share: lookups only read, and a missing value is computed
//! once — threads asking for it at the same time wait for that one computation instead of
//! each doing it. When it grows past its limit it drops half its values (values are pure
//! functions of their key, so dropping them only costs time; dropping all at once made
//! every caller work them all out again at the same moment).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, OnceLock, RwLock};

pub struct OnceCache<K, V> {
    map: RwLock<HashMap<K, Arc<OnceLock<V>>>>,
    limit: usize,
}

impl<K: Eq + Hash + Copy, V: Clone> OnceCache<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            map: RwLock::new(HashMap::new()),
            limit,
        }
    }

    /// The value for `key`, computed by `make` if nobody has yet.
    pub fn get_or_make(&self, key: K, make: impl FnOnce() -> V) -> V {
        let slot = self.map.read().expect("cache").get(&key).cloned();
        let slot = match slot {
            Some(s) => s,
            None => {
                let mut map = self.map.write().expect("cache");
                if map.len() >= self.limit && !map.contains_key(&key) {
                    let mut i = 0usize;
                    map.retain(|_, _| {
                        i += 1;
                        i.is_multiple_of(2)
                    });
                }
                map.entry(key).or_default().clone()
            }
        };
        slot.get_or_init(make).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn values_are_made_once_even_when_asked_for_at_once() {
        let cache = Arc::new(OnceCache::<u32, u64>::new(100));
        let made = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (cache, made) = (cache.clone(), made.clone());
                std::thread::spawn(move || {
                    (0..50u32)
                        .map(|k| {
                            cache.get_or_make(k, || {
                                made.fetch_add(1, Ordering::SeqCst);
                                std::thread::sleep(std::time::Duration::from_micros(200));
                                k as u64 * 3
                            })
                        })
                        .sum::<u64>()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), (0..50u64).map(|k| k * 3).sum::<u64>());
        }
        assert_eq!(made.load(Ordering::SeqCst), 50);
        // Past the limit it starts over and still answers right.
        let small = OnceCache::<u32, u32>::new(4);
        for k in 0..20 {
            assert_eq!(small.get_or_make(k, || k + 1), k + 1);
        }
    }
}
