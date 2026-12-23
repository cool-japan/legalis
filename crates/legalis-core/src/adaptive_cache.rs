//! Adaptive caching strategies for optimizing condition evaluation performance.
//!
//! This module provides intelligent caching that automatically adjusts its behavior
//! based on access patterns and hit rates. The cache can switch between different
//! eviction policies to optimize for the current workload.
//!
//! ## Policies
//!
//! - `LRU` evicts the entry whose last access is oldest (a `get` counts as
//!   an access).
//! - `LFU` evicts the entry with the fewest accesses, oldest first among
//!   equals.
//! - `ARC` is the Adaptive Replacement Cache of Megiddo and Modha
//!   ("ARC: A Self-Tuning, Low Overhead Replacement Cache", USENIX FAST
//!   2003, Figure 4): resident lists `T1` (seen once) and `T2` (seen at
//!   least twice), ghost lists `B1` and `B2` of recently evicted keys, and
//!   an adaptive target `p` for the size of `T1` that moves when a ghost
//!   list is hit. Lists are ordered maps keyed by a logical clock, so every
//!   operation costs O(log n). The lists are kept up to date under every
//!   policy, so switching to `ARC` later starts from a consistent state;
//!   the ghost lists are bounded as the paper requires (`|T1|+|B1| <= c`,
//!   total at most `2c`).
//!
//! ## Features
//!
//! - **Adaptive Policy Selection**: after each window of requests
//!   ([`AdaptiveCache::new`]: 1000) with a hit rate below one half the
//!   policy rotates LRU, LFU, ARC. This is a heuristic, not a proof of
//!   optimality.
//! - **Dynamic Sizing** (opt in, [`AdaptiveCache::with_sizing`]): hill
//!   climbing on the objective `hit_rate - size_penalty * relative_size`,
//!   measured over fixed windows of `get` requests, within `[min, max]`.
//!   The cache does not sense memory pressure: the size penalty is the
//!   only cost it knows. Without `with_sizing` the capacity is fixed.
//! - **Performance Monitoring**: Tracks hit rate, miss rate, and eviction statistics
//! - **Multiple Eviction Policies**: LRU (Least Recently Used), LFU (Least Frequently Used), ARC (Adaptive Replacement Cache)
//!
//! ## Example
//!
//! ```
//! use legalis_core::adaptive_cache::AdaptiveCache;
//!
//! let mut cache = AdaptiveCache::new(100);
//!
//! // Insert entries
//! cache.insert("key1".to_string(), true);
//! cache.insert("key2".to_string(), false);
//!
//! // Retrieve entries
//! assert_eq!(cache.get(&"key1".to_string()), Some(&true));
//! assert_eq!(cache.get(&"key3".to_string()), None);
//!
//! // Check statistics
//! let stats = cache.stats();
//! assert_eq!(stats.total_requests(), 2);
//! assert!((stats.hit_rate() - 0.5).abs() < 0.001); // 1 hit, 1 miss
//! ```

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

/// Eviction policy for cache entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvictionPolicy {
    /// Least Recently Used - evicts entries that haven't been accessed recently
    LRU,
    /// Least Frequently Used - evicts entries with lowest access count
    LFU,
    /// Adaptive Replacement Cache - balances recency and frequency
    ARC,
}

impl std::fmt::Display for EvictionPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvictionPolicy::LRU => write!(f, "LRU (Least Recently Used)"),
            EvictionPolicy::LFU => write!(f, "LFU (Least Frequently Used)"),
            EvictionPolicy::ARC => write!(f, "ARC (Adaptive Replacement Cache)"),
        }
    }
}

/// Statistics for cache performance monitoring.
///
/// # Example
///
/// ```
/// use legalis_core::adaptive_cache::CacheStats;
///
/// let mut stats = CacheStats::new();
/// stats.record_hit();
/// stats.record_hit();
/// stats.record_miss();
///
/// assert_eq!(stats.total_requests(), 3);
/// assert_eq!(stats.hits, 2);
/// assert_eq!(stats.misses, 1);
/// assert!((stats.hit_rate() - 0.666).abs() < 0.01);
/// ```
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    /// Number of cache hits
    pub hits: u64,
    /// Number of cache misses
    pub misses: u64,
    /// Number of evictions
    pub evictions: u64,
    /// Number of insertions
    pub insertions: u64,
}

impl CacheStats {
    /// Creates new cache statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a cache hit.
    pub fn record_hit(&mut self) {
        self.hits += 1;
    }

    /// Records a cache miss.
    pub fn record_miss(&mut self) {
        self.misses += 1;
    }

    /// Records an eviction.
    pub fn record_eviction(&mut self) {
        self.evictions += 1;
    }

    /// Records an insertion.
    pub fn record_insertion(&mut self) {
        self.insertions += 1;
    }

    /// Returns the total number of requests (hits + misses).
    pub fn total_requests(&self) -> u64 {
        self.hits + self.misses
    }

    /// Returns the hit rate as a percentage (0.0 to 1.0).
    pub fn hit_rate(&self) -> f64 {
        let total = self.total_requests();
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Returns the miss rate as a percentage (0.0 to 1.0).
    pub fn miss_rate(&self) -> f64 {
        1.0 - self.hit_rate()
    }

    /// Resets all statistics.
    pub fn reset(&mut self) {
        self.hits = 0;
        self.misses = 0;
        self.evictions = 0;
        self.insertions = 0;
    }
}

/// Which resident list an entry is in (ARC's `T1` and `T2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resident {
    /// Seen exactly once since it entered the cache.
    T1,
    /// Seen at least twice.
    T2,
}

/// Which ghost list a key of an evicted entry is in (ARC's `B1` and `B2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ghost {
    B1,
    B2,
}

/// Entry metadata for tracking access patterns.
#[derive(Debug, Clone)]
struct CacheEntry<V> {
    value: V,
    access_count: u64,
    /// Logical time of the last access; unique per entry, so it is also
    /// the key of the entry in its recency list.
    last_access: u64,
    list: Resident,
}

/// An error in the configuration of dynamic sizing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheConfigError {
    /// `min_capacity` is zero or larger than `max_capacity`.
    InvalidBounds {
        /// The requested lower bound.
        min: usize,
        /// The requested upper bound.
        max: usize,
    },
    /// The initial capacity lies outside `[min_capacity, max_capacity]`.
    CapacityOutOfBounds {
        /// The requested initial capacity.
        capacity: usize,
    },
    /// `window` or `step` is zero.
    ZeroWindowOrStep,
    /// `size_penalty` is not a finite number in `[0, 1]`.
    InvalidPenalty,
}

impl std::fmt::Display for CacheConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBounds { min, max } => {
                write!(f, "invalid capacity bounds: min {min}, max {max}")
            }
            Self::CapacityOutOfBounds { capacity } => {
                write!(f, "initial capacity {capacity} is outside the bounds")
            }
            Self::ZeroWindowOrStep => write!(f, "window and step must be at least 1"),
            Self::InvalidPenalty => write!(f, "size penalty must be a number in [0, 1]"),
        }
    }
}

impl std::error::Error for CacheConfigError {}

/// Configuration of dynamic cache sizing (hill climbing).
///
/// Every `window` calls of [`AdaptiveCache::get`] the cache computes the
/// objective `J = hit_rate - size_penalty * (capacity - min) / (max - min)`
/// for the window. If `J` did not get worse than in the previous window the
/// capacity moves `step` entries in the same direction as the last move,
/// otherwise in the opposite direction; at a bound the direction turns
/// around. The capacity always stays within `[min_capacity, max_capacity]`.
///
/// # Example
///
/// ```
/// use legalis_core::adaptive_cache::{AdaptiveCache, SizingConfig};
///
/// let cfg = SizingConfig::new(2, 64, 100, 2, 0.5);
/// let cache: AdaptiveCache<u32, u32> = AdaptiveCache::with_sizing(8, cfg).unwrap();
/// assert_eq!(cache.capacity(), 8);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SizingConfig {
    /// The smallest capacity the cache may shrink to (at least 1).
    pub min_capacity: usize,
    /// The largest capacity the cache may grow to.
    pub max_capacity: usize,
    /// Number of `get` requests per measurement window (at least 1).
    pub window: u64,
    /// Entries added or removed per adjustment (at least 1).
    pub step: usize,
    /// Cost of a full-size cache relative to a hit rate of 1.0, in `[0, 1]`.
    /// With 0 the cache grows to the maximum whenever that helps at all.
    pub size_penalty: f64,
}

impl SizingConfig {
    /// A sizing configuration; it is validated by
    /// [`AdaptiveCache::with_sizing`].
    #[must_use]
    pub const fn new(
        min_capacity: usize,
        max_capacity: usize,
        window: u64,
        step: usize,
        size_penalty: f64,
    ) -> Self {
        Self {
            min_capacity,
            max_capacity,
            window,
            step,
            size_penalty,
        }
    }

    fn validate(&self, capacity: usize) -> Result<(), CacheConfigError> {
        if self.min_capacity == 0 || self.min_capacity > self.max_capacity {
            return Err(CacheConfigError::InvalidBounds {
                min: self.min_capacity,
                max: self.max_capacity,
            });
        }
        if capacity < self.min_capacity || capacity > self.max_capacity {
            return Err(CacheConfigError::CapacityOutOfBounds { capacity });
        }
        if self.window == 0 || self.step == 0 {
            return Err(CacheConfigError::ZeroWindowOrStep);
        }
        if !(self.size_penalty.is_finite() && (0.0..=1.0).contains(&self.size_penalty)) {
            return Err(CacheConfigError::InvalidPenalty);
        }
        Ok(())
    }
}

/// State of the hill climber.
#[derive(Debug, Clone)]
struct SizingState {
    config: SizingConfig,
    window_requests: u64,
    window_hits: u64,
    previous_objective: Option<f64>,
    growing: bool,
}

/// A snapshot of the lists of the ARC algorithm, least recently used key
/// first in every list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArcState<K> {
    /// Target size of `T1` (the adaptive parameter `p` of the paper).
    pub target_t1: usize,
    /// Resident keys seen once.
    pub t1: Vec<K>,
    /// Resident keys seen at least twice.
    pub t2: Vec<K>,
    /// Ghost keys evicted from `T1`.
    pub b1: Vec<K>,
    /// Ghost keys evicted from `T2`.
    pub b2: Vec<K>,
}

/// Adaptive cache that automatically adjusts its behavior based on workload.
///
/// The cache monitors hit rates to choose among the LRU, LFU and ARC
/// eviction policies (see the module documentation) and, when built with
/// [`AdaptiveCache::with_sizing`], to adjust its capacity.
///
/// # Example
///
/// ```
/// use legalis_core::adaptive_cache::{AdaptiveCache, EvictionPolicy};
///
/// let mut cache = AdaptiveCache::new(3);
///
/// cache.insert("a".to_string(), 1);
/// cache.insert("b".to_string(), 2);
/// cache.insert("c".to_string(), 3);
///
/// assert_eq!(cache.len(), 3);
/// assert_eq!(cache.get(&"a".to_string()), Some(&1));
/// assert_eq!(cache.get(&"b".to_string()), Some(&2));
/// assert_eq!(cache.get(&"c".to_string()), Some(&3));
/// ```
#[derive(Debug, Clone)]
pub struct AdaptiveCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    capacity: usize,
    entries: HashMap<K, CacheEntry<V>>,
    /// `T1` by last access.
    t1: BTreeMap<u64, K>,
    /// `T2` by last access.
    t2: BTreeMap<u64, K>,
    /// All resident entries by (access count, last access) for LFU.
    by_frequency: BTreeMap<(u64, u64), K>,
    /// `B1` by time of eviction.
    b1: BTreeMap<u64, K>,
    /// `B2` by time of eviction.
    b2: BTreeMap<u64, K>,
    ghosts: HashMap<K, (Ghost, u64)>,
    /// ARC's adaptive target size of `T1`.
    target_t1: usize,
    current_policy: EvictionPolicy,
    stats: CacheStats,
    access_counter: u64,
    adaptation_threshold: u64,
    last_adaptation_requests: u64,
    last_adaptation_hits: u64,
    sizing: Option<SizingState>,
}

impl<K, V> AdaptiveCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    /// Creates a new adaptive cache with the specified capacity.
    ///
    /// A cache of capacity 0 stores nothing.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::adaptive_cache::AdaptiveCache;
    ///
    /// let cache: AdaptiveCache<String, bool> = AdaptiveCache::new(100);
    /// assert_eq!(cache.capacity(), 100);
    /// ```
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::with_capacity(capacity.min(1 << 16)),
            t1: BTreeMap::new(),
            t2: BTreeMap::new(),
            by_frequency: BTreeMap::new(),
            b1: BTreeMap::new(),
            b2: BTreeMap::new(),
            ghosts: HashMap::new(),
            target_t1: 0,
            current_policy: EvictionPolicy::LRU,
            stats: CacheStats::new(),
            access_counter: 0,
            adaptation_threshold: 1000,
            last_adaptation_requests: 0,
            last_adaptation_hits: 0,
            sizing: None,
        }
    }

    /// Creates a cache whose capacity is adjusted by hill climbing within
    /// the bounds of `config` (see [`SizingConfig`]).
    ///
    /// # Errors
    ///
    /// [`CacheConfigError`] when the bounds, window, step or penalty are
    /// invalid or `capacity` lies outside the bounds.
    pub fn with_sizing(capacity: usize, config: SizingConfig) -> Result<Self, CacheConfigError> {
        config.validate(capacity)?;
        let mut cache = Self::new(capacity);
        cache.sizing = Some(SizingState {
            config,
            window_requests: 0,
            window_hits: 0,
            previous_objective: None,
            growing: true,
        });
        Ok(cache)
    }

    /// Inserts a key-value pair into the cache.
    ///
    /// If the cache is full, an entry will be evicted according to the
    /// current policy. Inserting a key that is already present replaces its
    /// value and counts as an access.
    pub fn insert(&mut self, key: K, value: V) {
        self.stats.record_insertion();
        if self.capacity == 0 {
            return;
        }

        if self.entries.contains_key(&key) {
            self.touch(&key, Some(value));
            self.maybe_adapt_policy();
            return;
        }

        let ghost = self.ghosts.get(&key).map(|(list, _)| *list);
        match ghost {
            Some(Ghost::B1) => {
                // Case II of the paper: a recently evicted once-seen key
                // came back, so T1 was too small.
                let delta = (self.b2.len() / self.b1.len().max(1)).max(1);
                self.target_t1 = (self.target_t1 + delta).min(self.capacity);
                self.drop_ghost(&key);
                self.make_room(false);
                self.attach_new(key, value, Resident::T2);
            }
            Some(Ghost::B2) => {
                // Case III: a key of T2 came back, so T2 was too small.
                let delta = (self.b1.len() / self.b2.len().max(1)).max(1);
                self.target_t1 = self.target_t1.saturating_sub(delta);
                self.drop_ghost(&key);
                self.make_room(true);
                self.attach_new(key, value, Resident::T2);
            }
            None => {
                self.make_room_for_new();
                self.attach_new(key, value, Resident::T1);
            }
        }
        self.trim_ghosts();
        self.maybe_adapt_policy();
    }

    /// Retrieves a value from the cache.
    ///
    /// Returns `None` if the key is not found. A hit counts as an access
    /// for every policy.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let hit = self.entries.contains_key(key);
        if hit {
            self.stats.record_hit();
            self.touch(key, None);
        } else {
            self.stats.record_miss();
        }
        self.record_window(hit);
        if hit {
            self.entries.get(key).map(|entry| &entry.value)
        } else {
            None
        }
    }

    /// Removes an entry from the cache.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.drop_ghost(key);
        self.detach(key).map(|entry| entry.value)
    }

    /// Clears all entries from the cache. Statistics are kept.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.t1.clear();
        self.t2.clear();
        self.by_frequency.clear();
        self.b1.clear();
        self.b2.clear();
        self.ghosts.clear();
        self.target_t1 = 0;
    }

    /// Returns the current cache capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of entries currently in the cache.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the current eviction policy.
    pub fn current_policy(&self) -> EvictionPolicy {
        self.current_policy
    }

    /// Returns cache statistics.
    pub fn stats(&self) -> &CacheStats {
        &self.stats
    }

    /// Manually sets the eviction policy.
    pub fn set_policy(&mut self, policy: EvictionPolicy) {
        self.current_policy = policy;
    }

    /// Changes the capacity, evicting entries (by the current policy) while
    /// the cache holds more than `new_capacity`. With dynamic sizing the new
    /// capacity must lie within the configured bounds; it is clamped to
    /// them.
    pub fn resize(&mut self, new_capacity: usize) {
        let new_capacity = match &self.sizing {
            Some(state) => new_capacity.clamp(state.config.min_capacity, state.config.max_capacity),
            None => new_capacity,
        };
        self.capacity = new_capacity;
        while self.entries.len() > self.capacity {
            if !self.evict_one(false) {
                break;
            }
        }
        self.target_t1 = self.target_t1.min(self.capacity);
        self.trim_ghosts();
    }

    /// A snapshot of the ARC lists and the adaptive target `p`.
    pub fn arc_state(&self) -> ArcState<K> {
        ArcState {
            target_t1: self.target_t1,
            t1: self.t1.values().cloned().collect(),
            t2: self.t2.values().cloned().collect(),
            b1: self.b1.values().cloned().collect(),
            b2: self.b2.values().cloned().collect(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        let tick = self.access_counter;
        self.access_counter += 1;
        tick
    }

    /// Inserts a new entry into the indices.
    fn attach_new(&mut self, key: K, value: V, list: Resident) {
        let tick = self.next_tick();
        let entry = CacheEntry {
            value,
            access_count: 1,
            last_access: tick,
            list,
        };
        self.attach(key, entry);
    }

    fn attach(&mut self, key: K, entry: CacheEntry<V>) {
        match entry.list {
            Resident::T1 => self.t1.insert(entry.last_access, key.clone()),
            Resident::T2 => self.t2.insert(entry.last_access, key.clone()),
        };
        self.by_frequency
            .insert((entry.access_count, entry.last_access), key.clone());
        self.entries.insert(key, entry);
    }

    /// Takes a resident entry out of every index.
    fn detach(&mut self, key: &K) -> Option<CacheEntry<V>> {
        let entry = self.entries.remove(key)?;
        match entry.list {
            Resident::T1 => self.t1.remove(&entry.last_access),
            Resident::T2 => self.t2.remove(&entry.last_access),
        };
        self.by_frequency
            .remove(&(entry.access_count, entry.last_access));
        Some(entry)
    }

    /// Records an access of a resident entry (optionally replacing its
    /// value): it moves to the most recent end of `T2`.
    fn touch(&mut self, key: &K, new_value: Option<V>) {
        let Some(mut entry) = self.detach(key) else {
            return;
        };
        if let Some(value) = new_value {
            entry.value = value;
        }
        entry.access_count += 1;
        entry.last_access = self.next_tick();
        entry.list = Resident::T2;
        self.attach(key.clone(), entry);
    }

    fn drop_ghost(&mut self, key: &K) {
        if let Some((list, stamp)) = self.ghosts.remove(key) {
            match list {
                Ghost::B1 => self.b1.remove(&stamp),
                Ghost::B2 => self.b2.remove(&stamp),
            };
        }
    }

    fn add_ghost(&mut self, key: K, list: Ghost) {
        let stamp = self.next_tick();
        match list {
            Ghost::B1 => self.b1.insert(stamp, key.clone()),
            Ghost::B2 => self.b2.insert(stamp, key.clone()),
        };
        self.ghosts.insert(key, (list, stamp));
    }

    /// Drops the oldest ghost of one list.
    fn drop_oldest_ghost(&mut self, list: Ghost) {
        let oldest = match list {
            Ghost::B1 => self.b1.first_key_value().map(|(_, k)| k.clone()),
            Ghost::B2 => self.b2.first_key_value().map(|(_, k)| k.clone()),
        };
        if let Some(key) = oldest {
            self.drop_ghost(&key);
        }
    }

    /// Keeps the ghost lists within the bounds of the paper:
    /// `|T1| + |B1| <= c` and `|T1| + |T2| + |B1| + |B2| <= 2c`.
    fn trim_ghosts(&mut self) {
        while self.t1.len() + self.b1.len() > self.capacity && !self.b1.is_empty() {
            self.drop_oldest_ghost(Ghost::B1);
        }
        while self.entries.len() + self.b1.len() + self.b2.len() > 2 * self.capacity {
            if !self.b2.is_empty() {
                self.drop_oldest_ghost(Ghost::B2);
            } else if !self.b1.is_empty() {
                self.drop_oldest_ghost(Ghost::B1);
            } else {
                break;
            }
        }
    }

    /// Case IV of the paper for a key that is in no list, then eviction
    /// until there is room.
    fn make_room_for_new(&mut self) {
        if self.current_policy == EvictionPolicy::ARC {
            let l1 = self.t1.len() + self.b1.len();
            if l1 >= self.capacity {
                if self.t1.len() < self.capacity {
                    self.drop_oldest_ghost(Ghost::B1);
                } else if let Some(key) = self.t1.first_key_value().map(|(_, k)| k.clone()) {
                    // T1 alone fills the cache: the oldest entry leaves
                    // without a ghost.
                    self.detach(&key);
                    self.stats.record_eviction();
                }
            } else {
                let total = self.entries.len() + self.b1.len() + self.b2.len();
                if total >= 2 * self.capacity {
                    self.drop_oldest_ghost(Ghost::B2);
                }
            }
        }
        self.make_room(false);
    }

    /// Evicts until one more entry fits.
    fn make_room(&mut self, incoming_in_b2: bool) {
        while self.entries.len() >= self.capacity {
            if !self.evict_one(incoming_in_b2) {
                break;
            }
        }
    }

    /// Evicts one entry according to the current policy; its key becomes a
    /// ghost. Returns false when the cache is empty.
    fn evict_one(&mut self, incoming_in_b2: bool) -> bool {
        let Some(victim) = self.pick_victim(incoming_in_b2) else {
            return false;
        };
        let Some(entry) = self.detach(&victim) else {
            return false;
        };
        self.stats.record_eviction();
        let list = match entry.list {
            Resident::T1 => Ghost::B1,
            Resident::T2 => Ghost::B2,
        };
        self.add_ghost(victim, list);
        self.trim_ghosts();
        true
    }

    fn pick_victim(&self, incoming_in_b2: bool) -> Option<K> {
        let oldest_t1 = self.t1.first_key_value();
        let oldest_t2 = self.t2.first_key_value();
        match self.current_policy {
            EvictionPolicy::LRU => match (oldest_t1, oldest_t2) {
                (Some((a, ka)), Some((b, kb))) => Some(if a < b { ka } else { kb }.clone()),
                (Some((_, k)), None) | (None, Some((_, k))) => Some(k.clone()),
                (None, None) => None,
            },
            EvictionPolicy::LFU => self.by_frequency.first_key_value().map(|(_, k)| k.clone()),
            EvictionPolicy::ARC => {
                // REPLACE(x, p) of the paper.
                let t1_len = self.t1.len();
                let from_t1 = t1_len >= 1
                    && ((incoming_in_b2 && t1_len == self.target_t1) || t1_len > self.target_t1);
                let chosen = if from_t1 {
                    oldest_t1
                } else {
                    oldest_t2.or(oldest_t1)
                };
                chosen.map(|(_, k)| k.clone())
            }
        }
    }

    /// Counts a `get` in the sizing window and adjusts the capacity at the
    /// end of the window.
    fn record_window(&mut self, hit: bool) {
        let Some(state) = self.sizing.as_mut() else {
            return;
        };
        state.window_requests += 1;
        state.window_hits += u64::from(hit);
        if state.window_requests < state.config.window {
            return;
        }
        let config = state.config;
        let hit_rate = state.window_hits as f64 / state.window_requests as f64;
        let span = (config.max_capacity - config.min_capacity).max(1) as f64;
        let relative_size = (self.capacity - config.min_capacity) as f64 / span;
        let objective = hit_rate - config.size_penalty * relative_size;
        let mut growing = state.growing;
        if let Some(previous) = state.previous_objective
            && objective < previous
        {
            growing = !growing;
        }
        // At a bound the only possible move is back inside.
        if growing && self.capacity >= config.max_capacity {
            growing = false;
        } else if !growing && self.capacity <= config.min_capacity {
            growing = true;
        }
        state.growing = growing;
        state.previous_objective = Some(objective);
        state.window_requests = 0;
        state.window_hits = 0;
        let target = if growing {
            self.capacity.saturating_add(config.step)
        } else {
            self.capacity.saturating_sub(config.step)
        };
        self.resize(target);
    }

    /// Checks if the policy should be adapted based on performance: after
    /// every `adaptation_threshold` requests, a hit rate below one half in
    /// that window rotates the policy.
    fn maybe_adapt_policy(&mut self) {
        let total = self.stats.total_requests();
        if total - self.last_adaptation_requests < self.adaptation_threshold {
            return;
        }
        let window_requests = total - self.last_adaptation_requests;
        let window_hits = self.stats.hits - self.last_adaptation_hits;
        self.last_adaptation_requests = total;
        self.last_adaptation_hits = self.stats.hits;

        let hit_rate = window_hits as f64 / window_requests as f64;
        if hit_rate < 0.5 {
            self.current_policy = match self.current_policy {
                EvictionPolicy::LRU => EvictionPolicy::LFU,
                EvictionPolicy::LFU => EvictionPolicy::ARC,
                EvictionPolicy::ARC => EvictionPolicy::LRU,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cache_stats() {
        let mut stats = CacheStats::new();
        stats.record_hit();
        stats.record_hit();
        stats.record_miss();

        assert_eq!(stats.total_requests(), 3);
        assert_eq!(stats.hits, 2);
        assert_eq!(stats.misses, 1);
        assert!((stats.hit_rate() - 0.666).abs() < 0.01);
    }

    #[test]
    fn test_adaptive_cache_basic() {
        let mut cache: AdaptiveCache<String, i32> = AdaptiveCache::new(3);

        cache.insert("a".to_string(), 1);
        cache.insert("b".to_string(), 2);
        cache.insert("c".to_string(), 3);

        assert_eq!(cache.get(&"a".to_string()), Some(&1));
        assert_eq!(cache.get(&"b".to_string()), Some(&2));
        assert_eq!(cache.get(&"c".to_string()), Some(&3));
        assert_eq!(cache.get(&"d".to_string()), None);
    }

    #[test]
    fn test_cache_eviction() {
        let mut cache: AdaptiveCache<String, i32> = AdaptiveCache::new(2);

        cache.insert("a".to_string(), 1);
        cache.insert("b".to_string(), 2);
        cache.insert("c".to_string(), 3); // Should evict 'a'

        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"a".to_string()), None); // 'a' was evicted
        assert_eq!(cache.get(&"b".to_string()), Some(&2));
        assert_eq!(cache.get(&"c".to_string()), Some(&3));
    }

    #[test]
    fn test_cache_remove() {
        let mut cache: AdaptiveCache<String, i32> = AdaptiveCache::new(3);

        cache.insert("a".to_string(), 1);
        cache.insert("b".to_string(), 2);

        assert_eq!(cache.remove(&"a".to_string()), Some(1));
        assert_eq!(cache.get(&"a".to_string()), None);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn test_cache_clear() {
        let mut cache: AdaptiveCache<String, i32> = AdaptiveCache::new(3);

        cache.insert("a".to_string(), 1);
        cache.insert("b".to_string(), 2);

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn test_eviction_policy_display() {
        assert_eq!(
            format!("{}", EvictionPolicy::LRU),
            "LRU (Least Recently Used)"
        );
        assert_eq!(
            format!("{}", EvictionPolicy::LFU),
            "LFU (Least Frequently Used)"
        );
        assert_eq!(
            format!("{}", EvictionPolicy::ARC),
            "ARC (Adaptive Replacement Cache)"
        );
    }

    #[test]
    fn test_manual_policy_switch() {
        let mut cache: AdaptiveCache<String, i32> = AdaptiveCache::new(3);
        assert_eq!(cache.current_policy(), EvictionPolicy::LRU);

        cache.set_policy(EvictionPolicy::LFU);
        assert_eq!(cache.current_policy(), EvictionPolicy::LFU);
    }

    fn run_trace(cache: &mut AdaptiveCache<u32, u32>, trace: &[u32]) {
        for &key in trace {
            if cache.get(&key).is_none() {
                cache.insert(key, key * 10);
            }
        }
    }

    // Reference values: an independent Python transcription of Figure 4 of
    // Megiddo and Modha (FAST 2003) run on this trace with c = 4.
    const ARC_TRACE: [u32; 80] = [
        0, 10, 0, 9, 0, 10, 0, 2, 7, 6, 10, 10, 5, 3, 2, 1, 2, 0, 6, 2, 1, 0, 2, 5, 1, 10, 2, 10,
        3, 4, 1, 0, 4, 8, 3, 1, 2, 10, 1, 10, 0, 0, 2, 5, 6, 11, 0, 1, 4, 2, 0, 6, 0, 1, 1, 11, 10,
        10, 8, 1, 0, 4, 0, 0, 0, 2, 0, 10, 1, 0, 11, 0, 1, 2, 0, 0, 0, 0, 1, 9,
    ];

    #[test]
    fn arc_matches_the_paper_algorithm_on_a_reference_trace() {
        let mut cache: AdaptiveCache<u32, u32> = AdaptiveCache::new(4);
        cache.set_policy(EvictionPolicy::ARC);
        run_trace(&mut cache, &ARC_TRACE[..20]);
        let s = cache.arc_state();
        assert_eq!(
            (s.t1, s.t2, s.b1, s.b2, s.target_t1),
            (vec![6], vec![10, 0, 2], vec![5, 3, 1], vec![], 0)
        );
        run_trace(&mut cache, &ARC_TRACE[20..40]);
        let s = cache.arc_state();
        assert_eq!(
            (s.t1, s.t2, s.b1, s.b2, s.target_t1),
            (vec![], vec![3, 2, 1, 10], vec![6, 8], vec![0, 4], 0)
        );
        run_trace(&mut cache, &ARC_TRACE[40..]);
        let s = cache.arc_state();
        assert_eq!(
            (s.t1, s.t2, s.b1, s.b2, s.target_t1),
            (vec![9], vec![2, 0, 1], vec![5], vec![4, 10, 11], 1)
        );
    }

    #[test]
    fn lru_get_refreshes_recency() {
        let mut cache: AdaptiveCache<&str, i32> = AdaptiveCache::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.insert("c", 3);
        // 0.1.6 kept insertion order and evicted "a" here.
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"b"), None);
    }

    #[test]
    fn lfu_evicts_the_least_frequent_oldest_first() {
        let mut cache: AdaptiveCache<&str, i32> = AdaptiveCache::new(3);
        cache.set_policy(EvictionPolicy::LFU);
        cache.insert("a", 1);
        cache.insert("b", 2);
        cache.insert("c", 3);
        cache.get(&"a");
        cache.get(&"a");
        cache.get(&"c");
        cache.insert("d", 4); // b has the lowest count
        assert_eq!(cache.get(&"b"), None);
        cache.insert("e", 5); // d (1) is below c (2) and a (3)
        assert_eq!(cache.get(&"d"), None);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
    }

    #[test]
    fn arc_is_scan_resistant_where_lru_is_not() {
        let hot: Vec<u32> = (0..4).collect();
        let run = |policy| {
            let mut cache: AdaptiveCache<u32, u32> = AdaptiveCache::new(8);
            cache.set_policy(policy);
            for _ in 0..3 {
                run_trace(&mut cache, &hot);
            }
            // A one-time scan of 20 cold keys.
            let scan: Vec<u32> = (100..120).collect();
            run_trace(&mut cache, &scan);
            hot.iter().filter(|k| cache.get(k).is_some()).count()
        };
        assert_eq!(run(EvictionPolicy::ARC), 4);
        assert_eq!(run(EvictionPolicy::LRU), 0);
    }

    #[test]
    fn inserting_an_existing_key_replaces_without_growing() {
        let mut cache: AdaptiveCache<&str, i32> = AdaptiveCache::new(2);
        cache.insert("a", 1);
        cache.insert("a", 2);
        cache.insert("b", 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"a"), Some(&2));
        cache.insert("c", 4);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn zero_capacity_stores_nothing() {
        let mut cache: AdaptiveCache<u8, u8> = AdaptiveCache::new(0);
        cache.insert(1, 1);
        assert!(cache.is_empty());
        assert_eq!(cache.get(&1), None);
    }

    #[test]
    fn indices_stay_consistent_under_random_operations() {
        use crate::sim_rng::SimRng;
        for policy in [
            EvictionPolicy::LRU,
            EvictionPolicy::LFU,
            EvictionPolicy::ARC,
        ] {
            let mut rng = SimRng::seed_from_u64(7);
            let mut cache: AdaptiveCache<u64, u64> = AdaptiveCache::new(6);
            cache.set_policy(policy);
            for step in 0..4000u64 {
                let key = rng.gen_range_u64(0, 20).unwrap_or(0);
                match rng.gen_range_u64(0, 10).unwrap_or(0) {
                    0..=4 => {
                        cache.get(&key);
                    }
                    5..=8 => cache.insert(key, step),
                    _ => {
                        cache.remove(&key);
                    }
                }
                if step % 500 == 499 {
                    cache.resize(3 + (step as usize / 500) % 6);
                }
                let s = cache.arc_state();
                let c = cache.capacity();
                assert_eq!(s.t1.len() + s.t2.len(), cache.len());
                assert_eq!(cache.by_frequency.len(), cache.len());
                assert!(cache.len() <= c);
                assert!(s.t1.len() + s.b1.len() <= c);
                assert!(cache.len() + s.b1.len() + s.b2.len() <= 2 * c);
                assert!(s.target_t1 <= c);
                assert_eq!(cache.ghosts.len(), s.b1.len() + s.b2.len());
                for key in s.b1.iter().chain(s.b2.iter()) {
                    assert!(!cache.entries.contains_key(key));
                }
            }
        }
    }

    #[test]
    fn resize_shrinks_by_evicting() {
        let mut cache: AdaptiveCache<u32, u32> = AdaptiveCache::new(5);
        for k in 0..5 {
            cache.insert(k, k);
        }
        cache.resize(2);
        assert_eq!(cache.capacity(), 2);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&4).is_some() && cache.get(&3).is_some());
    }

    #[test]
    fn sizing_configuration_is_validated() {
        let ok = SizingConfig::new(2, 10, 50, 1, 0.1);
        assert!(AdaptiveCache::<u8, u8>::with_sizing(5, ok).is_ok());
        assert_eq!(
            AdaptiveCache::<u8, u8>::with_sizing(5, SizingConfig::new(0, 10, 50, 1, 0.1)).err(),
            Some(CacheConfigError::InvalidBounds { min: 0, max: 10 })
        );
        assert_eq!(
            AdaptiveCache::<u8, u8>::with_sizing(11, ok).err(),
            Some(CacheConfigError::CapacityOutOfBounds { capacity: 11 })
        );
        assert_eq!(
            AdaptiveCache::<u8, u8>::with_sizing(5, SizingConfig::new(2, 10, 0, 1, 0.1)).err(),
            Some(CacheConfigError::ZeroWindowOrStep)
        );
        assert_eq!(
            AdaptiveCache::<u8, u8>::with_sizing(5, SizingConfig::new(2, 10, 5, 1, f64::NAN)).err(),
            Some(CacheConfigError::InvalidPenalty)
        );
    }

    /// Uniform random keys from `0..universe`.
    fn drive_uniform(cache: &mut AdaptiveCache<u64, u64>, universe: u64, requests: u64, seed: u64) {
        use crate::sim_rng::SimRng;
        let mut rng = SimRng::seed_from_u64(seed);
        for _ in 0..requests {
            let key = rng.gen_range_u64(0, universe).unwrap_or(0);
            if cache.get(&key).is_none() {
                cache.insert(key, key);
            }
        }
    }

    #[test]
    fn dynamic_sizing_grows_to_the_working_set_and_stops() {
        // Hit rate of a uniform workload over 64 keys is about capacity/64,
        // so with a penalty of 0.5 over [4, 128] growth pays until 64.
        let cfg = SizingConfig::new(4, 128, 2000, 4, 0.5);
        let mut cache = AdaptiveCache::with_sizing(8, cfg).unwrap();
        drive_uniform(&mut cache, 64, 200_000, 1);
        assert!(
            (52..=84).contains(&cache.capacity()),
            "capacity {}",
            cache.capacity()
        );
    }

    #[test]
    fn dynamic_sizing_shrinks_for_a_small_working_set() {
        let cfg = SizingConfig::new(4, 128, 2000, 4, 0.5);
        let mut cache = AdaptiveCache::with_sizing(100, cfg).unwrap();
        drive_uniform(&mut cache, 16, 200_000, 2);
        assert!(
            (12..=32).contains(&cache.capacity()),
            "capacity {}",
            cache.capacity()
        );
    }

    #[test]
    fn dynamic_sizing_respects_its_bounds() {
        let cfg = SizingConfig::new(10, 20, 100, 3, 0.0);
        let mut cache = AdaptiveCache::with_sizing(15, cfg).unwrap();
        drive_uniform(&mut cache, 1000, 20_000, 3);
        assert!((10..=20).contains(&cache.capacity()));
        assert!(cache.len() <= cache.capacity());
        cache.resize(500);
        assert_eq!(cache.capacity(), 20);
    }

    #[test]
    fn fixed_capacity_without_sizing() {
        let mut cache = AdaptiveCache::new(10);
        drive_uniform(&mut cache, 1000, 20_000, 4);
        assert_eq!(cache.capacity(), 10);
    }
}
