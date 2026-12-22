//! Records and record batches (message format v2, "magic 2"): the public
//! record types and the batch encoder and decoder.
//!
//! A batch is a 61-byte header (base offset, length, leader epoch, magic,
//! CRC-32C, attributes, offset and timestamp ranges, producer id, epoch and
//! base sequence, record count) followed by the records, compressed as a
//! whole when the attributes name a codec. Each record carries varint
//! deltas of offset and timestamp, a key, a value and headers.

use std::fmt;

use super::checksum::crc32c;
use super::compression::Compression;
use super::wire::{Reader, Writer};

/// Size of the batch header up to and including the record count.
pub(crate) const BATCH_HEADER_LEN: usize = 61;
/// Bytes before the `batchLength` field's coverage begins (base offset and
/// the length itself).
const LOG_OVERHEAD: usize = 12;
/// Offset of the CRC field; the checksum covers everything after it.
const CRC_OFFSET: usize = 17;
const ATTRIBUTES_OFFSET: usize = 21;
/// Attribute bit: timestamps are log-append times.
const ATTR_LOG_APPEND_TIME: i16 = 0x08;
/// Attribute bit: the batch belongs to a transaction.
const ATTR_TRANSACTIONAL: i16 = 0x10;
/// Attribute bit: the batch holds control records.
const ATTR_CONTROL: i16 = 0x20;
/// Smallest possible encoded record (length, attributes, two deltas, two
/// null lengths, zero headers).
const MIN_RECORD_LEN: usize = 7;

/// A record header: a UTF-8 key and an optional value.
#[derive(Clone, PartialEq, Eq)]
pub struct Header {
    key: String,
    value: Option<Vec<u8>>,
}

impl fmt::Debug for Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Header")
            .field("key", &self.key)
            .field("value_len", &self.value.as_ref().map(Vec::len))
            .finish()
    }
}

impl Header {
    /// A header with a value.
    pub fn new(key: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        Self {
            key: key.into(),
            value: Some(value.into()),
        }
    }

    /// A header whose value is null.
    pub fn null(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: None,
        }
    }

    /// The key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value (`None` when null).
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_deref()
    }
}

/// A record to produce: an optional key, an optional value (`None` is a
/// tombstone for compacted topics), headers, an optional timestamp and an
/// optional explicit partition.
///
/// ```
/// use legalis_net::kafka::Record;
///
/// let record = Record::new(b"{\"statute\":42}".to_vec())
///     .key(b"statute-42".to_vec())
///     .header("content-type", "application/json")
///     .timestamp_ms(1_700_000_000_000);
/// assert_eq!(record.key_bytes(), Some(&b"statute-42"[..]));
/// ```
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Record {
    key: Option<Vec<u8>>,
    value: Option<Vec<u8>>,
    headers: Vec<Header>,
    timestamp_ms: Option<i64>,
    partition: Option<i32>,
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("key_len", &self.key.as_ref().map(Vec::len))
            .field("value_len", &self.value.as_ref().map(Vec::len))
            .field("headers", &self.headers)
            .field("timestamp_ms", &self.timestamp_ms)
            .field("partition", &self.partition)
            .finish()
    }
}

impl Record {
    /// A record with this value and no key.
    pub fn new(value: impl Into<Vec<u8>>) -> Self {
        Self {
            value: Some(value.into()),
            ..Self::default()
        }
    }

    /// A record without a value (a tombstone, which deletes `key` from a
    /// compacted topic).
    pub fn tombstone(key: impl Into<Vec<u8>>) -> Self {
        Self {
            key: Some(key.into()),
            ..Self::default()
        }
    }

    /// Set the key. Keyed records without an explicit partition go to the
    /// partition the Java client's default partitioner picks (murmur2 of
    /// the key), so records with the same key stay in order.
    pub fn key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Add a header.
    pub fn header(mut self, key: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        self.headers.push(Header::new(key, value));
        self
    }

    /// Add a prepared header.
    pub fn with_header(mut self, header: Header) -> Self {
        self.headers.push(header);
        self
    }

    /// The create time in milliseconds since the Unix epoch (default: the
    /// producer's clock when the batch is built).
    pub fn timestamp_ms(mut self, timestamp: i64) -> Self {
        self.timestamp_ms = Some(timestamp);
        self
    }

    /// Send to this partition instead of choosing one.
    pub fn partition(mut self, partition: i32) -> Self {
        self.partition = Some(partition);
        self
    }

    /// The key.
    pub fn key_bytes(&self) -> Option<&[u8]> {
        self.key.as_deref()
    }

    /// The value.
    pub fn value_bytes(&self) -> Option<&[u8]> {
        self.value.as_deref()
    }

    /// The headers.
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    /// The explicit timestamp.
    pub fn timestamp(&self) -> Option<i64> {
        self.timestamp_ms
    }

    /// The explicit partition.
    pub fn explicit_partition(&self) -> Option<i32> {
        self.partition
    }
}

/// How a record's timestamp was set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimestampType {
    /// Set by the producer.
    CreateTime,
    /// Set by the broker when it appended the batch.
    LogAppendTime,
}

/// A record read from a partition.
#[derive(Clone, PartialEq, Eq)]
pub struct ConsumerRecord {
    pub(crate) topic: String,
    pub(crate) partition: i32,
    pub(crate) offset: i64,
    pub(crate) timestamp_ms: i64,
    pub(crate) timestamp_type: TimestampType,
    pub(crate) key: Option<Vec<u8>>,
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) headers: Vec<Header>,
}

impl fmt::Debug for ConsumerRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsumerRecord")
            .field("topic", &self.topic)
            .field("partition", &self.partition)
            .field("offset", &self.offset)
            .field("timestamp_ms", &self.timestamp_ms)
            .field("key_len", &self.key.as_ref().map(Vec::len))
            .field("value_len", &self.value.as_ref().map(Vec::len))
            .field("headers", &self.headers.len())
            .finish()
    }
}

impl ConsumerRecord {
    /// The topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The partition.
    pub fn partition(&self) -> i32 {
        self.partition
    }

    /// The record's offset in its partition.
    pub fn offset(&self) -> i64 {
        self.offset
    }

    /// The timestamp in milliseconds since the Unix epoch.
    pub fn timestamp_ms(&self) -> i64 {
        self.timestamp_ms
    }

    /// Whether the producer or the broker set the timestamp.
    pub fn timestamp_type(&self) -> TimestampType {
        self.timestamp_type
    }

    /// The key.
    pub fn key(&self) -> Option<&[u8]> {
        self.key.as_deref()
    }

    /// The value (`None` for a tombstone).
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_deref()
    }

    /// The headers, in order.
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    /// The value of the first header with this key.
    pub fn header(&self, key: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .and_then(Header::value)
    }

    /// Take the value out of the record.
    pub fn into_value(self) -> Option<Vec<u8>> {
        self.value
    }
}

/// The producer identity written into a batch: `-1 / -1 / -1` for a
/// producer that is not idempotent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProducerStamp {
    pub(crate) producer_id: i64,
    pub(crate) producer_epoch: i16,
    pub(crate) base_sequence: i32,
}

impl ProducerStamp {
    pub(crate) const NONE: Self = Self {
        producer_id: -1,
        producer_epoch: -1,
        base_sequence: -1,
    };
}

/// One encoded record's body size, for limit checks before encoding.
pub(crate) fn estimated_record_size(record: &Record) -> usize {
    let headers: usize = record
        .headers
        .iter()
        .map(|h| h.key.len() + h.value.as_ref().map_or(0, Vec::len) + 10)
        .sum();
    record.key.as_ref().map_or(0, Vec::len)
        + record.value.as_ref().map_or(0, Vec::len)
        + headers
        + 32
}

fn encode_record(
    w: &mut Writer,
    record: &Record,
    offset_delta: i32,
    timestamp_delta: i64,
) -> Result<(), String> {
    let mut body = Writer::with_capacity(estimated_record_size(record));
    body.i8(0);
    body.varlong(timestamp_delta);
    body.varint(offset_delta);
    let len = |n: usize| i32::try_from(n).map_err(|_| "a record field is too long".to_string());
    match &record.key {
        Some(k) => {
            body.varint(len(k.len())?);
            body.raw(k);
        }
        None => body.varint(-1),
    }
    match &record.value {
        Some(v) => {
            body.varint(len(v.len())?);
            body.raw(v);
        }
        None => body.varint(-1),
    }
    body.varint(len(record.headers.len())?);
    for header in &record.headers {
        body.varint(len(header.key.len())?);
        body.raw(header.key.as_bytes());
        match &header.value {
            Some(v) => {
                body.varint(len(v.len())?);
                body.raw(v);
            }
            None => body.varint(-1),
        }
    }
    w.varint(len(body.len())?);
    w.raw(body.as_slice());
    Ok(())
}

/// Encode `records` (with their resolved timestamps) as one batch with
/// base offset 0.
pub(crate) fn encode_batch(
    records: &[(&Record, i64)],
    compression: Compression,
    stamp: ProducerStamp,
) -> Result<Vec<u8>, String> {
    let Some(&(_, first_ts)) = records.first() else {
        return Err("an empty batch".to_string());
    };
    let max_ts = records.iter().map(|&(_, ts)| ts).max().unwrap_or(first_ts);
    let mut body = Writer::new();
    for (i, &(record, ts)) in records.iter().enumerate() {
        let delta = i32::try_from(i).map_err(|_| "too many records".to_string())?;
        encode_record(&mut body, record, delta, ts.wrapping_sub(first_ts))?;
    }
    let payload = compression.compress(body.as_slice())?;
    let count = i32::try_from(records.len()).map_err(|_| "too many records".to_string())?;
    let mut w = Writer::with_capacity(BATCH_HEADER_LEN + payload.len());
    w.i64(0);
    let length = i32::try_from(BATCH_HEADER_LEN - LOG_OVERHEAD + payload.len())
        .map_err(|_| "the batch is too large".to_string())?;
    w.i32(length);
    w.i32(-1); // partition leader epoch, set by the broker
    w.i8(2);
    w.u32(0); // CRC placeholder
    w.i16(compression.attribute_bits());
    w.i32(count - 1);
    w.i64(first_ts);
    w.i64(max_ts);
    w.i64(stamp.producer_id);
    w.i16(stamp.producer_epoch);
    w.i32(stamp.base_sequence);
    w.i32(count);
    w.raw(&payload);
    let crc = crc32c(&w.as_slice()[ATTRIBUTES_OFFSET..]);
    w.as_mut_slice()[CRC_OFFSET..ATTRIBUTES_OFFSET].copy_from_slice(&crc.to_be_bytes());
    Ok(w.into_inner())
}

/// A record decoded from a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedRecord {
    pub(crate) offset: i64,
    pub(crate) timestamp_ms: i64,
    pub(crate) key: Option<Vec<u8>>,
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) headers: Vec<Header>,
}

/// A decoded batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedBatch {
    pub(crate) base_offset: i64,
    pub(crate) last_offset: i64,
    pub(crate) partition_leader_epoch: i32,
    pub(crate) compression: Compression,
    pub(crate) timestamp_type: TimestampType,
    pub(crate) is_transactional: bool,
    pub(crate) is_control: bool,
    pub(crate) producer_id: i64,
    pub(crate) producer_epoch: i16,
    pub(crate) base_sequence: i32,
    pub(crate) records: Vec<DecodedRecord>,
}

impl DecodedBatch {
    /// For a control batch: whether its marker commits (`Some(true)`) or
    /// aborts (`Some(false)`) a transaction.
    pub(crate) fn control_commit(&self) -> Option<bool> {
        if !self.is_control {
            return None;
        }
        let key = self.records.first()?.key.as_ref()?;
        let mut r = Reader::new(key);
        let _version = r.i16().ok()?;
        match r.i16().ok()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// A batch that failed to decode, with its base offset when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BatchError {
    pub(crate) offset: i64,
    pub(crate) reason: String,
    /// The batch uses message format v0 / v1 or an unknown codec: not
    /// corrupt, but not supported.
    pub(crate) unsupported: bool,
}

impl BatchError {
    fn corrupt(offset: i64, reason: impl Into<String>) -> Self {
        Self {
            offset,
            reason: reason.into(),
            unsupported: false,
        }
    }
}

/// Limits applied while decoding the records of a fetch response.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DecodeLimits {
    /// Most bytes one batch may decompress to.
    pub(crate) max_batch_bytes: usize,
    /// Most records one batch may hold.
    pub(crate) max_records: usize,
}

/// Decode every complete batch in `data` (a partition's `records` field).
/// A truncated batch at the end (the broker cuts responses at the size
/// limit) is ignored; a truncated batch that is the only one is reported
/// by returning no batches and `Some(needed_bytes)`.
pub(crate) fn decode_batches(
    data: &[u8],
    limits: DecodeLimits,
) -> Result<(Vec<DecodedBatch>, Option<usize>), BatchError> {
    let mut batches = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        if rest.len() < LOG_OVERHEAD {
            return Ok((batches, None));
        }
        let base_offset = i64::from_be_bytes([
            rest[0], rest[1], rest[2], rest[3], rest[4], rest[5], rest[6], rest[7],
        ]);
        let length = i32::from_be_bytes([rest[8], rest[9], rest[10], rest[11]]);
        let Ok(length) = usize::try_from(length) else {
            return Err(BatchError::corrupt(base_offset, "negative batch length"));
        };
        let total = LOG_OVERHEAD.saturating_add(length);
        if total > rest.len() {
            // Partial batch at the end of the response.
            let needed = if batches.is_empty() {
                Some(total)
            } else {
                None
            };
            return Ok((batches, needed));
        }
        batches.push(decode_batch(&rest[..total], limits)?);
        rest = &rest[total..];
    }
    Ok((batches, None))
}

/// Decode one complete batch.
pub(crate) fn decode_batch(data: &[u8], limits: DecodeLimits) -> Result<DecodedBatch, BatchError> {
    let mut r = Reader::new(data);
    let field = |e: String| BatchError::corrupt(-1, e);
    let base_offset = r.i64().map_err(field)?;
    let corrupt = |reason: String| BatchError::corrupt(base_offset, reason);
    let _length = r.i32().map_err(corrupt)?;
    let partition_leader_epoch = r.i32().map_err(corrupt)?;
    let magic = r.i8().map_err(corrupt)?;
    if magic != 2 {
        return Err(BatchError {
            offset: base_offset,
            reason: format!("message format v{magic} (only v2 record batches are read)"),
            unsupported: true,
        });
    }
    if data.len() < BATCH_HEADER_LEN {
        return Err(corrupt("batch shorter than its header".to_string()));
    }
    let crc = r.u32().map_err(corrupt)?;
    let computed = crc32c(&data[ATTRIBUTES_OFFSET..]);
    if crc != computed {
        return Err(corrupt(format!(
            "CRC-32C mismatch (stored {crc:08x}, computed {computed:08x})"
        )));
    }
    let attributes = r.i16().map_err(corrupt)?;
    let last_offset_delta = r.i32().map_err(corrupt)?;
    let base_timestamp = r.i64().map_err(corrupt)?;
    let max_timestamp = r.i64().map_err(corrupt)?;
    let producer_id = r.i64().map_err(corrupt)?;
    let producer_epoch = r.i16().map_err(corrupt)?;
    let base_sequence = r.i32().map_err(corrupt)?;
    let count = r.i32().map_err(corrupt)?;
    let compression = Compression::from_attributes(attributes).map_err(|e| BatchError {
        offset: base_offset,
        reason: format!("unknown {e}"),
        unsupported: true,
    })?;
    let count = usize::try_from(count).map_err(|_| corrupt("negative record count".into()))?;
    if count > limits.max_records {
        return Err(corrupt(format!(
            "{count} records exceed the limit of {}",
            limits.max_records
        )));
    }
    if last_offset_delta < 0 {
        return Err(corrupt("negative last offset delta".to_string()));
    }
    let payload = r.take(r.remaining()).map_err(corrupt)?;
    let body = compression
        .decompress(payload, limits.max_batch_bytes)
        .map_err(corrupt)?;
    if count.saturating_mul(MIN_RECORD_LEN) > body.len() {
        return Err(corrupt(format!(
            "{count} records cannot fit in {} bytes",
            body.len()
        )));
    }
    let log_append = attributes & ATTR_LOG_APPEND_TIME != 0;
    let mut records = Vec::with_capacity(count);
    let mut br = Reader::new(&body);
    for _ in 0..count {
        let mut record = decode_record(&mut br, base_offset, base_timestamp).map_err(corrupt)?;
        if log_append {
            record.timestamp_ms = max_timestamp;
        }
        records.push(record);
    }
    br.finish("the records of a batch").map_err(corrupt)?;
    Ok(DecodedBatch {
        base_offset,
        last_offset: base_offset.saturating_add(i64::from(last_offset_delta)),
        partition_leader_epoch,
        compression,
        timestamp_type: if log_append {
            TimestampType::LogAppendTime
        } else {
            TimestampType::CreateTime
        },
        is_transactional: attributes & ATTR_TRANSACTIONAL != 0,
        is_control: attributes & ATTR_CONTROL != 0,
        producer_id,
        producer_epoch,
        base_sequence,
        records,
    })
}

fn varint_len(r: &mut Reader<'_>) -> Result<Option<usize>, String> {
    let len = r.varint()?;
    if len < -1 {
        return Err(format!("invalid length {len}"));
    }
    Ok(usize::try_from(len).ok())
}

fn decode_record(
    r: &mut Reader<'_>,
    base_offset: i64,
    base_timestamp: i64,
) -> Result<DecodedRecord, String> {
    let length = varint_len(r)?.ok_or("null record length")?;
    let body = r.take(length)?;
    let mut r = Reader::new(body);
    let _attributes = r.i8()?;
    let timestamp_delta = r.varlong()?;
    let offset_delta = r.varint()?;
    let key = varint_len(&mut r)?
        .map(|n| r.take(n).map(<[u8]>::to_vec))
        .transpose()?;
    let value = varint_len(&mut r)?
        .map(|n| r.take(n).map(<[u8]>::to_vec))
        .transpose()?;
    let header_count = varint_len(&mut r)?.ok_or("null header count")?;
    if header_count.saturating_mul(2) > r.remaining() {
        return Err(format!("{header_count} headers cannot fit in the record"));
    }
    let mut headers = Vec::with_capacity(header_count);
    for _ in 0..header_count {
        let key_len = varint_len(&mut r)?.ok_or("null header key")?;
        let key = String::from_utf8(r.take(key_len)?.to_vec())
            .map_err(|_| "a header key is not UTF-8".to_string())?;
        let value = varint_len(&mut r)?
            .map(|n| r.take(n).map(<[u8]>::to_vec))
            .transpose()?;
        headers.push(Header { key, value });
    }
    r.finish("a record")?;
    Ok(DecodedRecord {
        offset: base_offset.saturating_add(i64::from(offset_delta)),
        timestamp_ms: base_timestamp.saturating_add(timestamp_delta),
        key,
        value,
        headers,
    })
}

/// Overwrite the base offset of an encoded batch (what a broker does when
/// it appends; the CRC does not cover the base offset).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn set_base_offset(batch: &mut [u8], offset: i64) {
    if batch.len() >= 8 {
        batch[..8].copy_from_slice(&offset.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: DecodeLimits = DecodeLimits {
        max_batch_bytes: 1 << 20,
        max_records: 10_000,
    };

    #[test]
    fn batches_round_trip_with_every_codec() -> Result<(), String> {
        let a = Record::new(b"first".to_vec())
            .key(b"k1".to_vec())
            .header("h", "v");
        let b = Record::tombstone(b"k2".to_vec()).with_header(Header::null("n"));
        for codec in [
            Compression::None,
            Compression::Gzip,
            Compression::Snappy,
            Compression::Lz4,
            Compression::Zstd,
        ] {
            let stamp = ProducerStamp {
                producer_id: 7,
                producer_epoch: 1,
                base_sequence: 40,
            };
            let mut bytes = encode_batch(&[(&a, 1_000), (&b, 990)], codec, stamp)?;
            set_base_offset(&mut bytes, 100);
            let batch = decode_batch(&bytes, LIMITS).map_err(|e| e.reason)?;
            assert_eq!(batch.base_offset, 100);
            assert_eq!(batch.last_offset, 101);
            assert_eq!(batch.compression, codec);
            assert_eq!(batch.producer_id, 7);
            assert_eq!(batch.base_sequence, 40);
            assert_eq!(batch.records.len(), 2);
            assert_eq!(batch.records[0].value.as_deref(), Some(&b"first"[..]));
            assert_eq!(batch.records[0].headers[0].value(), Some(&b"v"[..]));
            assert_eq!(batch.records[1].offset, 101);
            assert_eq!(batch.records[1].timestamp_ms, 990);
            assert_eq!(batch.records[1].value, None);
            assert_eq!(batch.records[1].headers[0].value(), None);
        }
        Ok(())
    }

    #[test]
    fn a_flipped_bit_fails_the_crc() -> Result<(), String> {
        let r = Record::new(b"x".to_vec());
        let mut bytes = encode_batch(&[(&r, 1)], Compression::None, ProducerStamp::NONE)?;
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let err = decode_batch(&bytes, LIMITS).err().ok_or("accepted")?;
        assert!(err.reason.contains("CRC"), "{}", err.reason);
        Ok(())
    }

    #[test]
    fn a_truncated_last_batch_is_ignored() -> Result<(), String> {
        let r = Record::new(b"x".to_vec());
        let one = encode_batch(&[(&r, 1)], Compression::None, ProducerStamp::NONE)?;
        let mut two = one.clone();
        two.extend_from_slice(&one[..one.len() - 3]);
        let (batches, needed) = decode_batches(&two, LIMITS).map_err(|e| e.reason)?;
        assert_eq!((batches.len(), needed), (1, None));
        let (batches, needed) = decode_batches(&one[..20], LIMITS).map_err(|e| e.reason)?;
        assert_eq!((batches.len(), needed), (0, Some(one.len())));
        Ok(())
    }

    /// Batches written by the Apache Kafka 4.3.1 console producer, copied
    /// from the broker's log segment (`kafka-dump-log` reported each one
    /// `isvalid: true`), so the decoder is tested against bytes this crate
    /// did not write.
    #[test]
    fn decodes_batches_written_by_the_java_client() -> Result<(), String> {
        let plain = include_str!("../../tests/kafka_fixtures/console_producer_batch.hex");
        let bytes = hex::decode(plain.trim()).map_err(|e| e.to_string())?;
        let batch = decode_batch(&bytes, LIMITS).map_err(|e| e.reason)?;
        assert_eq!(batch.records.len(), 2);
        assert_eq!(batch.producer_id, 0);
        assert_eq!(batch.records[0].value.as_deref(), Some(&b"hello"[..]));
        assert_eq!(batch.records[1].value.as_deref(), Some(&b"world"[..]));
        assert_eq!(batch.records[0].timestamp_ms, 1_797_912_030_352);
        assert_eq!(batch.records[1].timestamp_ms, 1_797_912_030_359);
        for (codec, hex_text) in [
            (
                Compression::Gzip,
                include_str!("../../tests/kafka_fixtures/console_producer_gzip.hex"),
            ),
            (
                Compression::Snappy,
                include_str!("../../tests/kafka_fixtures/console_producer_snappy.hex"),
            ),
            (
                Compression::Lz4,
                include_str!("../../tests/kafka_fixtures/console_producer_lz4.hex"),
            ),
            (
                Compression::Zstd,
                include_str!("../../tests/kafka_fixtures/console_producer_zstd.hex"),
            ),
        ] {
            let bytes = hex::decode(hex_text.trim()).map_err(|e| e.to_string())?;
            let (batches, _) = decode_batches(&bytes, LIMITS).map_err(|e| e.reason)?;
            let records: Vec<_> = batches.iter().flat_map(|b| b.records.iter()).collect();
            assert!(batches.iter().all(|b| b.compression == codec), "{codec:?}");
            assert_eq!(records.len(), 50, "{codec:?}");
            for (i, record) in records.iter().enumerate() {
                let expected = format!(
                    "record-{}-{}-the-quick-brown-fox-jumps-over-the-lazy-dog",
                    i + 1,
                    codec.name()
                );
                assert_eq!(record.value.as_deref(), Some(expected.as_bytes()));
                assert_eq!(record.offset, i as i64);
            }
        }
        Ok(())
    }
}
