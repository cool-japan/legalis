//! A level in the memory of this process.

use super::entry::Entry;
use super::{CacheConfig, InvalidationStrategy, Level, lock};
use crate::service_error::ServiceResult;
use std::collections::HashMap;
use std::sync::Mutex;

struct Slot {
    entry: Entry,
    /// Numbers of the operations that stored and last used it. The clock is
    /// too coarse to order them.
    stored: u64,
    used: u64,
    uses: u64,
}

#[derive(Default)]
struct Slots {
    slots: HashMap<String, Slot>,
    operations: u64,
}

pub(super) struct MemoryLevel {
    strategy: InvalidationStrategy,
    ttl_seconds: u64,
    max_size: usize,
    state: Mutex<Slots>,
}

impl MemoryLevel {
    pub(super) fn new(config: &CacheConfig) -> Self {
        Self {
            strategy: config.invalidation_strategy,
            ttl_seconds: config.ttl_seconds,
            max_size: config.max_size,
            state: Mutex::default(),
        }
    }

    /// Makes room for one entry, stored at `now`.
    fn make_room(&self, slots: &mut HashMap<String, Slot>, now: i64) {
        if self.strategy == InvalidationStrategy::Ttl {
            slots.retain(|_, slot| {
                let age = now.saturating_sub(slot.entry.stored_at);
                u64::try_from(age).unwrap_or(0) < self.ttl_seconds
            });
        }
        while slots.len() >= self.max_size {
            let order = |slot: &Slot| match self.strategy {
                InvalidationStrategy::Lru => (0, slot.used),
                InvalidationStrategy::Lfu => (slot.uses, slot.used),
                _ => (0, slot.stored),
            };
            let Some(first) = slots
                .iter()
                .min_by_key(|(_, slot)| order(slot))
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            slots.remove(&first);
        }
    }
}

impl Level for MemoryLevel {
    fn get(&self, key: &str) -> ServiceResult<Option<Entry>> {
        let mut state = lock(&self.state);
        state.operations += 1;
        let now = state.operations;
        Ok(state.slots.get_mut(key).map(|slot| {
            slot.used = now;
            slot.uses += 1;
            slot.entry.clone()
        }))
    }

    fn put(&self, entry: &Entry, _ttl: Option<u64>) -> ServiceResult<()> {
        if self.max_size == 0 {
            return Ok(());
        }
        let mut state = lock(&self.state);
        state.operations += 1;
        let now = state.operations;
        let before = state.slots.remove(&entry.key);
        if state.slots.len() >= self.max_size {
            self.make_room(&mut state.slots, entry.stored_at);
        }
        let slot = Slot {
            entry: entry.clone(),
            stored: now,
            used: now,
            uses: before.map_or(0, |slot| slot.uses),
        };
        state.slots.insert(entry.key.clone(), slot);
        Ok(())
    }

    fn delete(&self, key: &str) -> ServiceResult<()> {
        lock(&self.state).slots.remove(key);
        Ok(())
    }

    fn clear(&self) -> ServiceResult<()> {
        lock(&self.state).slots.clear();
        Ok(())
    }

    fn len(&self) -> Option<usize> {
        Some(lock(&self.state).slots.len())
    }
}
