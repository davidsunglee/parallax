//! One bounded cache, which evicts its least recently used entry when full.

use std::collections::HashMap;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// A bounded map from keys to shared values. A hit takes a read lock, so
/// concurrent hits do not queue; only a miss in a full cache scans for the
/// entry to evict.
#[derive(Debug)]
pub struct LruCache<K, V> {
    entries: RwLock<HashMap<K, Entry<V>>>,
    clock: AtomicU64,
    capacity: NonZeroUsize,
}

#[derive(Debug)]
struct Entry<V> {
    value: Arc<V>,
    last_used: AtomicU64,
}

impl<K: Hash + Eq + Clone, V> LruCache<K, V> {
    #[must_use]
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            clock: AtomicU64::new(0),
            capacity,
        }
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    /// The value cached under `key`, now the most recently used.
    pub fn get(&self, key: &K) -> Option<Arc<V>> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.get(key).map(|entry| {
            entry.last_used.store(self.tick(), Ordering::Relaxed);
            Arc::clone(&entry.value)
        })
    }

    /// Caches `value` under `key`, evicting the least recently used entry
    /// when the cache is full. A value another caller cached meanwhile is
    /// kept, and answered in place of `value`.
    pub fn insert(&self, key: K, value: V) -> Arc<V> {
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries.get(&key) {
            return Arc::clone(&entry.value);
        }
        if entries.len() >= self.capacity.get() {
            let oldest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
                .map(|(key, _)| key.clone());
            oldest.map(|oldest| entries.remove(&oldest));
        }
        let value = Arc::new(value);
        entries.insert(
            key,
            Entry {
                value: Arc::clone(&value),
                last_used: AtomicU64::new(self.tick()),
            },
        );
        value
    }

    /// The value cached under `key`, made and cached on a miss. `make` runs
    /// outside the lock.
    pub fn get_or_insert(&self, key: &K, make: impl FnOnce() -> V) -> Arc<V> {
        self.get(key)
            .unwrap_or_else(|| self.insert(key.clone(), make()))
    }
}
