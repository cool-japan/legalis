//! The form in which a diff lies in a bucket.
//!
//! | bytes | content |
//! |---|---|
//! | 0..4 | `LGDO` |
//! | 4 | format version, 1 |
//! | 5 | flags: bit 0 compressed (Zstandard), bit 1 encrypted; others 0 |
//! | 6.. | the diff as JSON, compressed, then sealed, as the flags say |
//!
//! A sealed payload is a [`legalis_crypto::aead::Envelope`] whose associated
//! data is the context [`crate::crypto_contexts::CLOUD_OBJECT`], a zero byte,
//! the six header bytes and the object key. Neither the flags nor the key can
//! be changed without the key material.

use crate::crypto_contexts::CLOUD_OBJECT;
use crate::service_error::ServiceError;
use crate::{DiffError, DiffResult, StatuteDiff};
use legalis_crypto::aead::{Envelope, KeyRing};

const MAGIC: [u8; 4] = *b"LGDO";
const VERSION: u8 = 1;
const HEADER: usize = 6;
const COMPRESSED: u8 = 1;
const ENCRYPTED: u8 = 2;
const LEVEL: i32 = 3;

/// Largest diff, in bytes of JSON, that is stored or read back (48 MiB). An
/// object of that size stays below the 64 MiB that the storage client reads.
pub const MAX_DIFF_BYTES: usize = 48 * 1024 * 1024;

fn missing_keys() -> DiffError {
    ServiceError::not_configured("encryption keys for stored diffs (CloudStorage::with_keys)")
        .into()
}

fn damaged(what: impl std::fmt::Display) -> DiffError {
    DiffError::SerializationError(format!("stored object: {what}"))
}

fn associated_data(header: &[u8; HEADER], key: &str) -> Vec<u8> {
    let mut data = CLOUD_OBJECT.as_bytes().to_vec();
    data.push(0);
    data.extend_from_slice(header);
    data.extend_from_slice(key.as_bytes());
    data
}

/// How objects are written and which are accepted.
#[derive(Clone, Copy)]
pub(super) struct Codec<'a> {
    pub(super) compress: bool,
    pub(super) encrypt: bool,
    pub(super) keys: Option<&'a KeyRing>,
}

impl Codec<'_> {
    /// Fails when the configuration asks for encryption and there is no key to
    /// encrypt with.
    pub(super) fn check(&self) -> DiffResult<()> {
        let has_key = self
            .keys
            .is_some_and(|keys| keys.primary_key_id().is_some());
        if self.encrypt && !has_key {
            return Err(missing_keys());
        }
        Ok(())
    }

    /// The object for a diff and the length of its JSON.
    pub(super) fn encode(&self, key: &str, diff: &StatuteDiff) -> DiffResult<(Vec<u8>, usize)> {
        let json = serde_json::to_vec(diff).map_err(damaged)?;
        let size = json.len();
        if size > MAX_DIFF_BYTES {
            return Err(ServiceError::invalid(format!(
                "the diff has {size} bytes, at most {MAX_DIFF_BYTES} are stored"
            ))
            .into());
        }
        let mut flags = 0;
        let mut payload = json;
        if self.compress {
            flags |= COMPRESSED;
            payload = oxiarc_zstd::compress_with_level(&payload, LEVEL).map_err(damaged)?;
        }
        if self.encrypt {
            flags |= ENCRYPTED;
        }
        let header = [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], VERSION, flags];
        if self.encrypt {
            payload = self
                .keys
                .ok_or_else(missing_keys)?
                .encrypt(&payload, &associated_data(&header, key))?
                .to_bytes();
        }
        let mut object = header.to_vec();
        object.append(&mut payload);
        Ok((object, size))
    }

    /// The diff in an object and the length of its JSON.
    pub(super) fn decode(&self, key: &str, object: &[u8]) -> DiffResult<(StatuteDiff, usize)> {
        let (header, payload) = object
            .split_first_chunk::<HEADER>()
            .ok_or_else(|| damaged("too short"))?;
        let [m0, m1, m2, m3, version, flags] = *header;
        if [m0, m1, m2, m3] != MAGIC {
            return Err(damaged("it was not written by legalis-diff"));
        }
        if version != VERSION || flags & !(COMPRESSED | ENCRYPTED) != 0 {
            return Err(damaged(format!(
                "format version {version} with flags {flags} is not known to this release"
            )));
        }
        let opened;
        let payload = if flags & ENCRYPTED != 0 {
            let envelope = Envelope::from_bytes(payload)?;
            opened = self
                .keys
                .ok_or_else(missing_keys)?
                .decrypt(&envelope, &associated_data(header, key))?;
            &opened
        } else if self.encrypt {
            return Err(DiffError::AuthenticationFailed(
                "the stored object is not encrypted although the configuration requires it; \
                 anyone who can write to the bucket could have put it there"
                    .to_string(),
            ));
        } else {
            payload
        };
        let inflated;
        let json = if flags & COMPRESSED != 0 {
            inflated = oxiarc_zstd::decompress_multi_frame_with_limit(payload, MAX_DIFF_BYTES)
                .map_err(damaged)?;
            &inflated
        } else {
            payload
        };
        let diff = serde_json::from_slice(json).map_err(damaged)?;
        Ok((diff, json.len()))
    }
}
