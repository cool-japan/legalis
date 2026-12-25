//! The per-origin logs of a [`super::PartitionTolerantStorage`] and the
//! record view resolved from them.

use super::{ConflictStrategy, VersionedRecord};
use crate::contexts::PARTITION_ENTRY_DOMAIN;
use crate::distributed::{NodeId, VectorClock};
use crate::{AuditError, AuditRecord, AuditResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// The version of the entry hash statement.
pub(super) const ENTRY_FORMAT: u32 = 1;

/// A vector clock: entries of each origin a write had seen (its own one
/// included). Never holds zeros.
pub(super) type Counts = BTreeMap<String, u64>;

/// One write, as replicated.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub(super) origin: String,
    pub(super) seq: u64,
    pub(super) clock: Counts,
    pub(super) previous: Option<String>,
    pub(super) hash: String,
    pub(super) record: AuditRecord,
}

#[derive(Serialize)]
struct HashView<'a> {
    format: u32,
    origin: &'a str,
    seq: u64,
    clock: &'a Counts,
    previous: Option<&'a str>,
    record: &'a AuditRecord,
}

pub(super) fn entry_hash(
    origin: &str,
    seq: u64,
    clock: &Counts,
    previous: Option<&str>,
    record: &AuditRecord,
) -> AuditResult<String> {
    let digest = legalis_crypto::canonical::canonical_digest(
        PARTITION_ENTRY_DOMAIN,
        &HashView {
            format: ENTRY_FORMAT,
            origin,
            seq,
            clock,
            previous,
            record,
        },
    )?;
    Ok(format!("sha256:{}", digest.to_hex()))
}

/// Whether `a` saw everything `b` saw, and more.
pub(super) fn dominates(a: &Counts, b: &Counts) -> bool {
    a != b && b.iter().all(|(k, v)| a.get(k).copied().unwrap_or(0) >= *v)
}

/// The place of an entry in the merged order: by the number of writes it
/// had seen, then by origin and sequence. A write that saw another one has
/// seen strictly more writes, so the order extends causality.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Key {
    seen: u64,
    origin: String,
    seq: u64,
}

#[derive(Debug, Clone)]
struct Resolved {
    winner: Key,
    others: Vec<Key>,
    conflicted: bool,
}

/// Why a replicated entry was not taken.
#[derive(Debug)]
pub(super) enum Refusal {
    /// Already held (a repeated reply).
    Duplicate,
    /// The origin had seen entries that this node does not hold yet; the
    /// entry is given back.
    Early(Box<Entry>),
    /// Anything else: the entry is refused and the rest of the message
    /// with it.
    Invalid(String),
}

#[derive(Debug, Default)]
pub(super) struct Logs {
    logs: BTreeMap<String, Vec<Entry>>,
    by_record: HashMap<Uuid, Vec<Key>>,
    order: BTreeSet<Key>,
    resolved: HashMap<Uuid, Resolved>,
}

impl Logs {
    pub(super) fn len(&self, origin: &str) -> u64 {
        self.logs.get(origin).map_or(0, |l| l.len() as u64)
    }

    pub(super) fn entry_count(&self) -> usize {
        self.logs.values().map(Vec::len).sum()
    }

    fn entry(&self, key: &Key) -> Option<&Entry> {
        let index = usize::try_from(key.seq.checked_sub(1)?).ok()?;
        self.logs.get(&key.origin)?.get(index)
    }

    /// Entries of `origin` after `after_seq`.
    pub(super) fn after(&self, origin: &str, after_seq: u64) -> &[Entry] {
        let log = self.logs.get(origin).map_or(&[][..], Vec::as_slice);
        let start = usize::try_from(after_seq)
            .unwrap_or(usize::MAX)
            .min(log.len());
        &log[start..]
    }

    pub(super) fn record_count(&self) -> usize {
        self.resolved.len()
    }

    /// The resolved records in merged order.
    pub(super) fn records(&self) -> impl Iterator<Item = &AuditRecord> {
        self.order
            .iter()
            .filter_map(|k| self.entry(k))
            .map(|e| &e.record)
    }

    pub(super) fn get(&self, id: &Uuid) -> Option<&AuditRecord> {
        let resolved = self.resolved.get(id)?;
        self.entry(&resolved.winner).map(|e| &e.record)
    }

    pub(super) fn head(&self) -> Option<String> {
        self.order
            .last()
            .and_then(|k| self.entry(k))
            .map(|e| e.record.record_hash.clone())
    }

    /// How many entries of each origin this node holds. That is also what a
    /// local write has seen: an entry is taken only after everything it had
    /// seen ([`Refusal::Early`]), so what an origin claims is never passed on
    /// without being held.
    fn held(&self) -> Counts {
        self.logs
            .iter()
            .filter(|(_, log)| !log.is_empty())
            .map(|(origin, log)| (origin.clone(), log.len() as u64))
            .collect()
    }

    /// A new local write: it has seen everything this node holds.
    pub(super) fn local_entry(&self, me: &str, record: AuditRecord) -> AuditResult<Entry> {
        let seq = self.len(me) + 1;
        let mut clock = self.held();
        clock.insert(me.to_string(), seq);
        let previous = self
            .logs
            .get(me)
            .and_then(|l| l.last())
            .map(|e| e.hash.clone());
        let hash = entry_hash(me, seq, &clock, previous.as_deref(), &record)?;
        Ok(Entry {
            origin: me.to_string(),
            seq,
            clock,
            previous,
            hash,
            record,
        })
    }

    pub(super) fn push_local(&mut self, entry: Entry, strategy: ConflictStrategy) {
        self.push(entry, strategy);
    }

    /// Checks a replicated entry of `entry.origin` against this node's log
    /// of that origin and takes it.
    pub(super) fn push_remote(
        &mut self,
        entry: Entry,
        me: &str,
        members: &BTreeSet<String>,
        strategy: ConflictStrategy,
    ) -> Result<(), Refusal> {
        let invalid = |why: String| Err(Refusal::Invalid(why));
        let origin = entry.origin.as_str();
        let len = self.len(origin);
        if entry.seq == 0 {
            return invalid(format!("entry 0 of {origin}"));
        }
        if entry.seq <= len {
            let held = self.after(origin, entry.seq - 1).first();
            return match held {
                Some(held) if held.hash == entry.hash => Err(Refusal::Duplicate),
                _ => invalid(format!(
                    "{origin} sent a second, different entry {} (equivocation)",
                    entry.seq
                )),
            };
        }
        if entry.seq != len + 1 {
            return invalid(format!(
                "entry {} of {origin} does not follow entry {len}",
                entry.seq
            ));
        }
        if entry.clock.get(origin) != Some(&entry.seq) {
            return invalid(format!("entry {} of {origin} has a wrong clock", entry.seq));
        }
        for (node, count) in &entry.clock {
            if *count == 0 || (node != me && !members.contains(node)) {
                return invalid(format!(
                    "entry {} of {origin} has a clock entry for {node:?}",
                    entry.seq
                ));
            }
        }
        if entry.clock.get(me).copied().unwrap_or(0) > self.len(me) {
            return invalid(format!(
                "entry {} of {origin} claims writes of this node that it never made",
                entry.seq
            ));
        }
        let last = self.logs.get(origin).and_then(|l| l.last());
        if entry.previous.as_deref() != last.map(|e| e.hash.as_str()) {
            return invalid(format!(
                "entry {} of {origin} does not link to entry {len}",
                entry.seq
            ));
        }
        if let Some(last) = last
            && !dominates(&entry.clock, &last.clock)
        {
            return invalid(format!(
                "the clock of entry {} of {origin} goes backwards",
                entry.seq
            ));
        }
        match entry_hash(
            origin,
            entry.seq,
            &entry.clock,
            entry.previous.as_deref(),
            &entry.record,
        ) {
            Ok(hash) if hash == entry.hash => {}
            _ => {
                return invalid(format!(
                    "entry {} of {origin} does not match its hash",
                    entry.seq
                ));
            }
        }
        if entry
            .clock
            .iter()
            .any(|(node, count)| node != origin && *count > self.len(node))
        {
            return Err(Refusal::Early(Box::new(entry)));
        }
        self.push(entry, strategy);
        Ok(())
    }

    fn push(&mut self, entry: Entry, strategy: ConflictStrategy) {
        let key = Key {
            seen: entry
                .clock
                .values()
                .fold(0, |sum, n| sum.saturating_add(*n)),
            origin: entry.origin.clone(),
            seq: entry.seq,
        };
        let id = entry.record.id;
        self.by_record.entry(id).or_default().push(key);
        self.logs
            .entry(entry.origin.clone())
            .or_default()
            .push(entry);
        self.resolve(id, strategy);
    }

    /// Picks the version of record `id` that the view shows.
    fn resolve(&mut self, id: Uuid, strategy: ConflictStrategy) {
        let Some(candidates) = self.by_record.get(&id) else {
            return;
        };
        let clocks: Vec<(&Key, &Entry)> = candidates
            .iter()
            .filter_map(|k| self.entry(k).map(|e| (k, e)))
            .collect();
        let mut maxima: Vec<(&Key, &Entry)> = clocks
            .iter()
            .filter(|(_, e)| !clocks.iter().any(|(_, o)| dominates(&o.clock, &e.clock)))
            .copied()
            .collect();
        maxima.sort_by(|(ka, a), (kb, b)| {
            (a.record.timestamp, &ka.origin, ka.seq).cmp(&(b.record.timestamp, &kb.origin, kb.seq))
        });
        let keys: Vec<Key> = maxima.iter().map(|(k, _)| (*k).clone()).collect();
        let Some(last) = keys.last().cloned() else {
            return;
        };
        let resolved = if keys.len() == 1 {
            Resolved {
                winner: last,
                others: Vec::new(),
                conflicted: false,
            }
        } else {
            match strategy {
                ConflictStrategy::LastWriteWins => Resolved {
                    winner: last,
                    others: Vec::new(),
                    conflicted: false,
                },
                ConflictStrategy::FirstWriteWins => Resolved {
                    winner: keys[0].clone(),
                    others: Vec::new(),
                    conflicted: false,
                },
                ConflictStrategy::KeepAll | ConflictStrategy::Custom => Resolved {
                    others: keys[..keys.len() - 1].to_vec(),
                    winner: last,
                    conflicted: true,
                },
            }
        };
        if let Some(old) = self.resolved.insert(id, resolved.clone()) {
            self.order.remove(&old.winner);
        }
        self.order.insert(resolved.winner);
    }

    /// The records whose concurrent versions are kept.
    pub(super) fn conflicted(&self) -> AuditResult<Vec<VersionedRecord>> {
        let mut out = Vec::new();
        for key in &self.order {
            let Some(entry) = self.entry(key) else {
                continue;
            };
            let Some(resolved) = self.resolved.get(&entry.record.id) else {
                continue;
            };
            if !resolved.conflicted {
                continue;
            }
            out.push(VersionedRecord {
                record: entry.record.clone(),
                vector_clock: vector_clock(&entry.clock)?,
                origin_node: NodeId::new(entry.origin.clone()),
                versions: resolved
                    .others
                    .iter()
                    .filter_map(|k| self.entry(k))
                    .map(|e| e.record.clone())
                    .collect(),
                is_conflicted: true,
            });
        }
        Ok(out)
    }

    /// Re-checks every entry chain; returns the number of entries.
    pub(super) fn verify_chains(&self) -> AuditResult<usize> {
        let mut count = 0;
        for (origin, log) in &self.logs {
            let mut previous: Option<&Entry> = None;
            for (index, entry) in log.iter().enumerate() {
                let seq = index as u64 + 1;
                let hash = entry_hash(
                    origin,
                    seq,
                    &entry.clock,
                    entry.previous.as_deref(),
                    &entry.record,
                )?;
                let linked = entry.previous.as_deref() == previous.map(|p| p.hash.as_str());
                if entry.seq != seq
                    || &entry.origin != origin
                    || hash != entry.hash
                    || !linked
                    || entry.clock.get(origin) != Some(&seq)
                {
                    return Err(AuditError::TamperDetected(format!(
                        "entry {seq} of {origin} does not verify"
                    )));
                }
                previous = Some(entry);
                count += 1;
            }
        }
        Ok(count)
    }

    /// The record hashes of every entry.
    pub(super) fn record_hashes(&self) -> std::collections::HashSet<&str> {
        self.logs
            .values()
            .flatten()
            .map(|e| e.record.record_hash.as_str())
            .collect()
    }
}

/// The public vector clock of a clock.
pub(super) fn vector_clock(counts: &Counts) -> AuditResult<VectorClock> {
    serde_json::from_value(serde_json::json!({ "clocks": counts }))
        .map_err(|e| AuditError::StorageError(format!("vector clock: {e}")))
}
