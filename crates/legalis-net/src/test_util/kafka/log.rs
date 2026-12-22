//! The mock broker's partition logs and idempotent-producer state.

use std::collections::BTreeMap;

use crate::kafka::ErrorCode;
use crate::kafka::record::{DecodeLimits, DecodedBatch, decode_batches, set_base_offset};

/// Limits for batches the mock accepts.
pub(super) const LIMITS: DecodeLimits = DecodeLimits {
    max_batch_bytes: 64 * 1024 * 1024,
    max_records: 1_000_000,
};

/// One appended batch.
#[derive(Debug, Clone)]
pub(super) struct StoredBatch {
    pub(super) last_offset: i64,
    pub(super) bytes: Vec<u8>,
    /// (offset, timestamp) of every record, for ListOffsets.
    pub(super) timestamps: Vec<(i64, i64)>,
}

/// What a producer appended recently (the last five batches, as a broker
/// keeps for duplicate detection).
#[derive(Debug, Clone, Default)]
struct ProducerEntry {
    epoch: i16,
    /// (first sequence, last sequence, base offset).
    recent: Vec<(i32, i32, i64)>,
}

/// One partition.
#[derive(Debug, Default)]
pub(super) struct PartitionLog {
    pub(super) batches: Vec<StoredBatch>,
    pub(super) next_offset: i64,
    producers: BTreeMap<i64, ProducerEntry>,
}

/// The outcome of an append.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Appended {
    /// Appended at this base offset.
    New(i64),
    /// A retry of a batch appended before at this base offset.
    Duplicate(i64),
}

impl PartitionLog {
    /// Validate and append the batches of one produce request partition.
    pub(super) fn append(&mut self, records: &[u8]) -> Result<Appended, (ErrorCode, String)> {
        let (batches, truncated) =
            decode_batches(records, LIMITS).map_err(|e| (ErrorCode::CORRUPT_MESSAGE, e.reason))?;
        if truncated.is_some() {
            return Err((ErrorCode::CORRUPT_MESSAGE, "a truncated batch".to_string()));
        }
        let mut offsets = Vec::new();
        let mut rest = records;
        let mut first = None;
        for batch in &batches {
            let len = batch_length(rest).ok_or((
                ErrorCode::CORRUPT_MESSAGE,
                "a malformed batch length".to_string(),
            ))?;
            let (bytes, tail) = rest.split_at(len);
            rest = tail;
            match self.check_sequence(batch)? {
                Some(duplicate) => return Ok(Appended::Duplicate(duplicate)),
                None => offsets.push((batch, bytes)),
            }
        }
        for (batch, bytes) in offsets {
            let base = self.next_offset;
            let count = i64::try_from(batch.records.len()).unwrap_or(0);
            let span = (batch.last_offset - batch.base_offset).max(count - 1);
            let mut stored = bytes.to_vec();
            set_base_offset(&mut stored, base);
            let timestamps = batch
                .records
                .iter()
                .map(|r| (base + (r.offset - batch.base_offset), r.timestamp_ms))
                .collect();
            self.batches.push(StoredBatch {
                last_offset: base + span,
                bytes: stored,
                timestamps,
            });
            self.next_offset = base + span + 1;
            if batch.producer_id >= 0 {
                let entry = self.producers.entry(batch.producer_id).or_default();
                entry.epoch = batch.producer_epoch;
                entry
                    .recent
                    .push((batch.base_sequence, batch.base_sequence + span as i32, base));
                if entry.recent.len() > 5 {
                    entry.recent.remove(0);
                }
            }
            first.get_or_insert(base);
        }
        Ok(Appended::New(first.unwrap_or(self.next_offset)))
    }

    /// Kafka's idempotence checks: `Some(offset)` for a duplicate of a
    /// recent batch.
    fn check_sequence(&self, batch: &DecodedBatch) -> Result<Option<i64>, (ErrorCode, String)> {
        if batch.producer_id < 0 {
            return Ok(None);
        }
        let Some(entry) = self.producers.get(&batch.producer_id) else {
            if batch.base_sequence != 0 {
                return Err((
                    ErrorCode::OUT_OF_ORDER_SEQUENCE_NUMBER,
                    format!("a new producer started at sequence {}", batch.base_sequence),
                ));
            }
            return Ok(None);
        };
        if batch.producer_epoch < entry.epoch {
            return Err((
                ErrorCode::INVALID_PRODUCER_EPOCH,
                "an old epoch".to_string(),
            ));
        }
        if batch.producer_epoch > entry.epoch {
            if batch.base_sequence != 0 {
                return Err((
                    ErrorCode::OUT_OF_ORDER_SEQUENCE_NUMBER,
                    "a new epoch must start at sequence 0".to_string(),
                ));
            }
            return Ok(None);
        }
        if let Some(&(_, _, offset)) = entry
            .recent
            .iter()
            .find(|(first, _, _)| *first == batch.base_sequence)
        {
            return Ok(Some(offset));
        }
        let expected = entry.recent.last().map_or(0, |(_, last, _)| last + 1);
        if batch.base_sequence != expected {
            return Err((
                ErrorCode::OUT_OF_ORDER_SEQUENCE_NUMBER,
                format!(
                    "sequence {} where {expected} was expected",
                    batch.base_sequence
                ),
            ));
        }
        Ok(None)
    }

    /// Batches holding offsets at or after `offset`, up to `max_bytes` (at
    /// least one batch).
    pub(super) fn read(&self, offset: i64, max_bytes: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for batch in self.batches.iter().filter(|b| b.last_offset >= offset) {
            if !out.is_empty() && out.len() + batch.bytes.len() > max_bytes {
                break;
            }
            out.extend_from_slice(&batch.bytes);
        }
        out
    }

    /// The first offset whose timestamp is at least `timestamp`.
    pub(super) fn offset_for_time(&self, timestamp: i64) -> Option<(i64, i64)> {
        self.batches
            .iter()
            .flat_map(|b| b.timestamps.iter())
            .find(|(_, ts)| *ts >= timestamp)
            .copied()
    }
}

/// The length of the first batch in `data`.
fn batch_length(data: &[u8]) -> Option<usize> {
    let len = data.get(8..12)?;
    let len = i32::from_be_bytes([len[0], len[1], len[2], len[3]]);
    let total = usize::try_from(len).ok()?.checked_add(12)?;
    (total <= data.len()).then_some(total)
}
