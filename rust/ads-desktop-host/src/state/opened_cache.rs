//! Bounded LRU cache (`cap = 8`) for [`OpenedScan`] handles paired with per-ULID async `RwLock`s.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use ads_app::{OpenedScan, ScanView};
use ads_config::WorkspaceStore;
use tokio::sync::RwLock;

use crate::HostError;

/// Maximum number of `OpenedScan` handles kept in the bounded LRU cache.
pub const OPENED_SCAN_CACHE_CAPACITY: usize = 8;

/// Bounded LRU cache (`cap = 8`) for [`OpenedScan`] handles paired with per-ULID async `RwLock`s.
pub struct OpenedScanCache {
    ulid_locks: Mutex<HashMap<String, Arc<RwLock<()>>>>,
    cache: Mutex<VecDeque<(String, Arc<OpenedScan>)>>,
    capacity: usize,
}

impl fmt::Debug for OpenedScanCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("OpenedScanCache")
            .field("len", &len)
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl Default for OpenedScanCache {
    fn default() -> Self {
        Self::new(OPENED_SCAN_CACHE_CAPACITY)
    }
}

impl OpenedScanCache {
    /// Creates a new bounded [`OpenedScanCache`].
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            ulid_locks: Mutex::new(HashMap::new()),
            cache: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            capacity: capacity.max(1),
        }
    }

    /// Returns (or creates) the per-ULID async [`RwLock`].
    #[must_use]
    pub fn ulid_lock(&self, ulid: &str) -> Arc<RwLock<()>> {
        let mut locks = self
            .ulid_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = locks.get(ulid) {
            return Arc::clone(existing);
        }
        let lock = Arc::new(RwLock::new(()));
        locks.insert(ulid.to_owned(), Arc::clone(&lock));
        lock
    }

    /// Returns a cached [`OpenedScan`] (promoting it to MRU) or opens it from `store`.
    pub fn get_or_open(
        &self,
        store: &WorkspaceStore,
        ulid: &str,
    ) -> Result<Arc<OpenedScan>, HostError> {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(pos) = cache.iter().position(|(key, _)| key == ulid) {
                if let Some(entry) = cache.remove(pos) {
                    let scan = Arc::clone(&entry.1);
                    cache.push_back(entry);
                    return Ok(scan);
                }
            }
        }

        let opened = Arc::new(ScanView::from_workspace_store(store).open_scan(ulid)?);
        let evicted_ulid = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(pos) = cache.iter().position(|(key, _)| key == ulid) {
                cache.remove(pos);
            }
            let evicted = if cache.len() >= self.capacity {
                cache.pop_front().map(|(evicted_key, _)| evicted_key)
            } else {
                None
            };
            cache.push_back((ulid.to_owned(), Arc::clone(&opened)));
            evicted
        };

        if let Some(evicted_key) = evicted_ulid {
            self.remove_ulid_lock(&evicted_key);
        }

        Ok(opened)
    }

    /// Evicts `ulid` from the LRU cache if present.
    pub fn evict(&self, ulid: &str) {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pos) = cache.iter().position(|(key, _)| key == ulid) {
            cache.remove(pos);
        }
    }

    /// Removes the per-ULID lock entry once no other strong references exist.
    pub fn remove_ulid_lock(&self, ulid: &str) {
        let mut locks = self
            .ulid_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = locks.get(ulid) {
            if Arc::strong_count(lock) == 1 {
                locks.remove(ulid);
            }
        }
    }

    /// Returns the number of currently cached scan handles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns `true` if no scans are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the number of tracked per-ULID locks (used in tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn lock_count(&self) -> usize {
        self.ulid_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}
