// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

pub const BLOCK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub revision: String,
    pub offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheClass {
    Demand,
    Speculative,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheStats {
    pub budget: u64,
    pub used: u64,
    pub demand_bytes: u64,
    pub speculative_bytes: u64,
    pub entries: usize,
    pub hits: u64,
    pub misses: u64,
    pub promotions: u64,
    pub prefetch_blocks: u64,
    pub evictions: u64,
}

struct Entry {
    data: Arc<[u8]>,
    class: CacheClass,
    stamp: u64,
}

struct Inner {
    entries: HashMap<CacheKey, Entry>,
    demand: BTreeMap<u64, CacheKey>,
    speculative: BTreeMap<u64, CacheKey>,
    stats: CacheStats,
    clock: u64,
}

pub struct RamCache {
    inner: Mutex<Inner>,
}

impl Inner {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn remove(&mut self, key: &CacheKey, eviction: bool) -> Option<Entry> {
        let entry = self.entries.remove(key)?;
        let bytes = entry.data.len() as u64;

        match entry.class {
            CacheClass::Demand => {
                self.demand.remove(&entry.stamp);
                self.stats.demand_bytes -= bytes;
            }
            CacheClass::Speculative => {
                self.speculative.remove(&entry.stamp);
                self.stats.speculative_bytes -= bytes;
            }
        }

        self.stats.used -= bytes;
        self.stats.entries = self.entries.len();

        if eviction {
            self.stats.evictions += 1;
        }

        Some(entry)
    }

    fn evict(&mut self, class: CacheClass) -> bool {
        let key = match class {
            CacheClass::Demand => self.demand.first_key_value(),
            CacheClass::Speculative => self.speculative.first_key_value(),
        }
        .map(|(_, key)| key.clone());

        if let Some(key) = key {
            self.remove(&key, true);
            true
        } else {
            false
        }
    }

    fn trim(&mut self) {
        while self.stats.speculative_bytes > self.stats.budget / 4 {
            if !self.evict(CacheClass::Speculative) {
                break;
            }
        }

        while self.stats.used > self.stats.budget {
            if !self.evict(CacheClass::Speculative) && !self.evict(CacheClass::Demand) {
                break;
            }
        }
    }

    fn add(&mut self, key: CacheKey, data: Arc<[u8]>, class: CacheClass) {
        let stamp = self.tick();
        let bytes = data.len() as u64;

        match class {
            CacheClass::Demand => {
                self.demand.insert(stamp, key.clone());
                self.stats.demand_bytes += bytes;
            }
            CacheClass::Speculative => {
                self.speculative.insert(stamp, key.clone());
                self.stats.speculative_bytes += bytes;
            }
        }

        self.entries.insert(key, Entry { data, class, stamp });

        self.stats.used += bytes;
        self.stats.entries = self.entries.len();
    }
}

impl RamCache {
    pub fn new(budget: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                demand: BTreeMap::new(),
                speculative: BTreeMap::new(),
                stats: CacheStats {
                    budget,
                    ..CacheStats::default()
                },
                clock: 0,
            }),
        }
    }

    pub fn get(&self, key: &CacheKey) -> Option<Arc<[u8]>> {
        let mut c = self.inner.lock().unwrap();

        let Some(entry) = c.remove(key, false) else {
            c.stats.misses += 1;
            return None;
        };

        c.stats.hits += 1;

        if entry.class == CacheClass::Speculative {
            c.stats.promotions += 1;
        }

        let data = Arc::clone(&entry.data);

        c.add(key.clone(), entry.data, CacheClass::Demand);

        Some(data)
    }

    // Internal flight recheck without counting
    // another demand hit or miss.
    pub(crate) fn recheck(&self, key: &CacheKey) -> Option<Arc<[u8]>> {
        let c = self.inner.lock().unwrap();

        c.entries.get(key).map(|entry| Arc::clone(&entry.data))
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.inner.lock().unwrap().entries.contains_key(key)
    }

    pub fn insert(&self, key: CacheKey, data: Arc<[u8]>, class: CacheClass) -> bool {
        let bytes = data.len() as u64;

        if bytes == 0 || bytes > BLOCK_BYTES as u64 || key.offset % BLOCK_BYTES as u64 != 0 {
            return false;
        }

        let mut c = self.inner.lock().unwrap();

        if bytes > c.stats.budget {
            return false;
        }

        if let Some(old) = c.entries.get(&key) {
            if old.class == CacheClass::Demand || class == CacheClass::Speculative {
                return true;
            }

            c.remove(&key, false);
        }

        if class == CacheClass::Speculative {
            let limit = c.stats.budget / 4;

            if bytes > limit || c.stats.demand_bytes + bytes > c.stats.budget {
                return false;
            }

            while c.stats.speculative_bytes + bytes > limit || c.stats.used + bytes > c.stats.budget
            {
                if !c.evict(CacheClass::Speculative) {
                    return false;
                }
            }
        } else {
            while c.stats.used + bytes > c.stats.budget {
                if !c.evict(CacheClass::Speculative) && !c.evict(CacheClass::Demand) {
                    return false;
                }
            }
        }

        c.add(key, data, class);

        if class == CacheClass::Speculative {
            c.stats.prefetch_blocks += 1;
        }

        true
    }

    pub fn set_budget(&self, budget: u64) {
        let mut c = self.inner.lock().unwrap();

        c.stats.budget = budget;
        c.trim();
    }

    pub fn clear(&self) {
        let mut c = self.inner.lock().unwrap();

        c.entries.clear();
        c.demand.clear();
        c.speculative.clear();

        c.stats.used = 0;
        c.stats.entries = 0;
        c.stats.demand_bytes = 0;
        c.stats.speculative_bytes = 0;
    }

    pub fn stats(&self) -> CacheStats {
        self.inner.lock().unwrap().stats
    }
}

pub fn guarded_budget(
    configured: u64,
    current: u64,
    used: u64,
    reserve: u64,
    memory: Option<(u64, u64)>,
) -> u64 {
    const GROW_STEP: u64 = 64 * 1024 * 1024;

    let Some((total, available)) = memory else {
        return configured.min(current);
    };

    let reserve = reserve.min(total / 4);

    let target = configured.min(used.saturating_add(available).saturating_sub(reserve));

    target.min(current.saturating_add(GROW_STEP))
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: u64 = BLOCK_BYTES as u64;

    fn key(n: u64) -> CacheKey {
        CacheKey {
            revision: "fixture".into(),
            offset: n * B,
        }
    }

    fn block() -> Arc<[u8]> {
        vec![0u8; BLOCK_BYTES].into()
    }

    #[test]
    fn demand_hit_and_miss() {
        let c = RamCache::new(4 * B);

        assert!(c.get(&key(0)).is_none());
        assert!(c.insert(key(0), block(), CacheClass::Demand));
        assert!(c.get(&key(0)).is_some());

        let s = c.stats();

        assert_eq!(s.hits, 1);
        assert_eq!(s.misses, 1);
        assert_eq!(s.used, B);
    }

    #[test]
    fn internal_recheck_preserves_statistics() {
        let c = RamCache::new(8 * B);

        assert!(c.get(&key(0)).is_none());
        assert!(c.recheck(&key(0)).is_none());

        assert!(c.insert(key(0), block(), CacheClass::Demand,));

        assert!(c.recheck(&key(0)).is_some());

        let stats = c.stats();

        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 0);

        assert!(c.get(&key(0)).is_some());

        assert_eq!(c.stats().hits, 1);
    }

    #[test]
    fn speculative_limit() {
        let c = RamCache::new(8 * B);

        for n in 0..10 {
            assert!(c.insert(key(n), block(), CacheClass::Speculative));
        }

        assert_eq!(c.stats().speculative_bytes, 2 * B);
        assert_eq!(c.stats().entries, 2);
    }

    #[test]
    fn speculative_cannot_evict_demand() {
        let c = RamCache::new(4 * B);

        for n in 0..4 {
            assert!(c.insert(key(n), block(), CacheClass::Demand));
        }

        assert!(!c.insert(key(4), block(), CacheClass::Speculative));

        assert_eq!(c.stats().demand_bytes, 4 * B);
        assert_eq!(c.stats().evictions, 0);
    }

    #[test]
    fn demand_evicts_speculative_first() {
        let c = RamCache::new(4 * B);

        for n in 0..3 {
            c.insert(key(n), block(), CacheClass::Demand);
        }

        c.insert(key(3), block(), CacheClass::Speculative);
        c.insert(key(4), block(), CacheClass::Demand);

        assert!(!c.contains(&key(3)));
        assert!(c.contains(&key(0)));
        assert_eq!(c.stats().demand_bytes, 4 * B);
    }

    #[test]
    fn speculative_hit_promotes() {
        let c = RamCache::new(4 * B);

        c.insert(key(0), block(), CacheClass::Speculative);

        assert!(c.get(&key(0)).is_some());

        let s = c.stats();

        assert_eq!(s.speculative_bytes, 0);
        assert_eq!(s.demand_bytes, B);
        assert_eq!(s.promotions, 1);
    }

    #[test]
    fn legacy_prefetch_block_accounting() {
        let c = RamCache::new(8 * B);

        assert!(c.insert(key(0), block(), CacheClass::Speculative));
        assert_eq!(c.stats().prefetch_blocks, 1);

        // Duplicate admission must not increment the counter.
        assert!(c.insert(key(0), block(), CacheClass::Speculative));
        assert_eq!(c.stats().prefetch_blocks, 1);

        // Joined speculative work is not a ready cache hit.
        assert!(c.insert(key(0), block(), CacheClass::Demand));
        assert_eq!(c.stats().promotions, 0);
        assert_eq!(c.stats().hits, 0);
        assert_eq!(c.stats().demand_bytes, B);

        // A ready speculative block is a real prefetch hit.
        assert!(c.insert(key(1), block(), CacheClass::Speculative));
        assert!(c.get(&key(1)).is_some());
        assert_eq!(c.stats().prefetch_blocks, 2);
        assert_eq!(c.stats().promotions, 1);
        assert_eq!(c.stats().hits, 1);

        // Clear preserves cumulative statistics.
        c.clear();
        assert_eq!(c.stats().prefetch_blocks, 2);
        assert_eq!(c.stats().promotions, 1);

        // Rejected admission is not a cached block.
        c.set_budget(0);
        assert!(!c.insert(key(2), block(), CacheClass::Speculative));
        assert_eq!(c.stats().prefetch_blocks, 2);
    }

    #[test]
    fn demand_lru() {
        let c = RamCache::new(2 * B);

        c.insert(key(0), block(), CacheClass::Demand);
        c.insert(key(1), block(), CacheClass::Demand);

        c.get(&key(0));

        c.insert(key(2), block(), CacheClass::Demand);

        assert!(c.contains(&key(0)));
        assert!(!c.contains(&key(1)));
    }

    #[test]
    fn budget_shrink() {
        let c = RamCache::new(8 * B);

        for n in 0..8 {
            c.insert(key(n), block(), CacheClass::Demand);
        }

        c.set_budget(2 * B);

        assert_eq!(c.stats().used, 2 * B);
        assert_eq!(c.stats().entries, 2);

        c.set_budget(0);

        assert_eq!(c.stats().used, 0);
        assert_eq!(c.stats().entries, 0);
    }

    #[test]
    fn revision_isolation() {
        let c = RamCache::new(4 * B);

        c.insert(key(0), block(), CacheClass::Demand);

        let other = CacheKey {
            revision: "changed".into(),
            offset: 0,
        };

        assert!(c.get(&other).is_none());
    }

    #[test]
    fn partial_final_block() {
        let c = RamCache::new(4 * B);

        let data: Arc<[u8]> = vec![1u8; 123].into();

        assert!(c.insert(key(0), data, CacheClass::Demand));

        assert_eq!(c.stats().used, 123);
    }

    #[test]
    fn clear_cache() {
        let c = RamCache::new(4 * B);

        c.insert(key(0), block(), CacheClass::Demand);
        c.clear();

        assert_eq!(c.stats().used, 0);
        assert_eq!(c.stats().entries, 0);
        assert_eq!(c.stats().budget, 4 * B);
    }

    #[test]
    fn memory_guard() {
        const M: u64 = 1024 * 1024;

        assert_eq!(
            guarded_budget(
                1024 * M,
                128 * M,
                128 * M,
                512 * M,
                Some((8192 * M, 4096 * M))
            ),
            192 * M
        );

        assert_eq!(
            guarded_budget(
                1024 * M,
                128 * M,
                128 * M,
                512 * M,
                Some((8192 * M, 256 * M))
            ),
            0
        );

        assert_eq!(
            guarded_budget(1024 * M, 128 * M, 128 * M, 512 * M, None),
            128 * M
        );
    }

    #[test]
    fn concurrent_access() {
        let c = Arc::new(RamCache::new(8 * B));

        std::thread::scope(|scope| {
            for worker in 0..4u64 {
                let c = Arc::clone(&c);

                scope.spawn(move || {
                    for n in 0..32u64 {
                        let k = key(worker * 32 + n);

                        c.insert(k.clone(), block(), CacheClass::Demand);

                        c.get(&k);
                    }
                });
            }
        });

        let s = c.stats();

        assert!(s.used <= s.budget);
        assert_eq!(s.used, s.demand_bytes);
    }
}
