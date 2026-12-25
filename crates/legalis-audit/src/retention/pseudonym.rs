//! Keyed pseudonyms (GDPR Article 4(5)).
//!
//! A pseudonym of a value is `PSEUDO_v2_<key id>_<tag>_<check>`:
//!
//! - `tag`: the first 128 bits (hex) of HMAC-SHA256 over
//!   [`PSEUDONYM_DOMAIN`]` || 0x00 || value`. Equal values get equal tags
//!   under one key, so records stay linkable; without the key nobody can
//!   test a guess, which an unkeyed hash of a name or a tax number would
//!   allow.
//! - `check`: the first 64 bits (hex) of HMAC-SHA256 over
//!   [`PSEUDONYM_CHECK_DOMAIN`]` || 0x00 || <key id>_<tag>`. It lets the
//!   holder of the key recognise its own pseudonyms, so that a second
//!   minimisation run leaves them alone.
//!
//! The key is the "additional information" of Article 4(5): keep it apart
//! from the records. Destroying every copy of it ends the possibility of
//! attributing the pseudonyms by recomputing them. The pseudonyms
//! `PSEUDO_<16 hex digits>` written by 0.1.6 were an unkeyed 64-bit checksum
//! that can be reversed by guessing; treat such data as personal data.

use crate::contexts::{PSEUDONYM_CHECK_DOMAIN, PSEUDONYM_DOMAIN};
use crate::{AuditError, AuditResult};
use legalis_crypto::encoding::hex_encode;
use legalis_crypto::mac::hmac_sha256;
use legalis_crypto::secret::SecretBytes;

/// What a field becomes when pseudonymisation is asked for without a key.
pub const NO_PSEUDONYM_KEY: &str = "***REDACTED (no pseudonym key)***";

/// Shortest accepted key in bytes.
pub const MIN_PSEUDONYM_KEY_BYTES: usize = 32;

const PREFIX: &str = "PSEUDO_v2_";
const TAG_BYTES: usize = 16;
const CHECK_BYTES: usize = 8;

/// Makes and recognises pseudonyms under a secret key.
#[derive(Debug, Clone)]
pub struct Pseudonymizer {
    key_id: String,
    key: SecretBytes,
    retired: Vec<(String, SecretBytes)>,
}

fn check_key(key_id: &str, key: &[u8]) -> AuditResult<(String, SecretBytes)> {
    let valid_id = (1..=32).contains(&key_id.len())
        && key_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid_id {
        return Err(AuditError::InvalidRecord(
            "a pseudonym key id has 1 to 32 characters of a-z, 0-9 and '-'".into(),
        ));
    }
    if key.len() < MIN_PSEUDONYM_KEY_BYTES {
        return Err(AuditError::not_configured(format!(
            "pseudonym key of at least {MIN_PSEUDONYM_KEY_BYTES} bytes (got {})",
            key.len()
        )));
    }
    Ok((key_id.to_string(), SecretBytes::from_slice(key)))
}

/// The first `bytes` bytes of the MAC in hex. It fails only for an empty
/// key, which [`check_key`] excludes.
fn mac(key: &SecretBytes, domain: &str, message: &str, bytes: usize) -> AuditResult<String> {
    let input = [domain.as_bytes(), &[0], message.as_bytes()].concat();
    let digest = hmac_sha256(key.expose(), &input)?;
    Ok(hex_encode(&digest.as_bytes()[..bytes]))
}

impl Pseudonymizer {
    /// A pseudonymizer with `key` (random, at least
    /// [`MIN_PSEUDONYM_KEY_BYTES`] bytes) called `key_id` in its pseudonyms.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a key id outside `a-z0-9-` or longer
    /// than 32 characters; a not-configured error for a key that is too
    /// short.
    pub fn new(key_id: &str, key: &[u8]) -> AuditResult<Self> {
        let (key_id, key) = check_key(key_id, key)?;
        Ok(Self {
            key_id,
            key,
            retired: Vec::new(),
        })
    }

    /// Also recognises pseudonyms made with an earlier key, so that they are
    /// not pseudonymised again after a key change.
    ///
    /// # Errors
    ///
    /// As [`Pseudonymizer::new`].
    pub fn with_retired_key(mut self, key_id: &str, key: &[u8]) -> AuditResult<Self> {
        self.retired.push(check_key(key_id, key)?);
        Ok(self)
    }

    /// The pseudonym of `value`, or `value` itself when it already is a
    /// pseudonym ([`Pseudonymizer::is_pseudonym`]).
    #[must_use]
    pub fn pseudonym(&self, value: &str) -> String {
        if self.is_pseudonym(value) {
            return value.to_string();
        }
        self.compute(value).unwrap_or_else(|e| {
            tracing::error!(error = %e, "no pseudonym could be computed; the value is redacted");
            NO_PSEUDONYM_KEY.to_string()
        })
    }

    fn compute(&self, value: &str) -> AuditResult<String> {
        let tag = mac(&self.key, PSEUDONYM_DOMAIN, value, TAG_BYTES)?;
        let body = format!("{}_{tag}", self.key_id);
        let check = mac(&self.key, PSEUDONYM_CHECK_DOMAIN, &body, CHECK_BYTES)?;
        Ok(format!("{PREFIX}{body}_{check}"))
    }

    /// Whether `text` is a pseudonym made with the current or a retired key.
    #[must_use]
    pub fn is_pseudonym(&self, text: &str) -> bool {
        let Some((body, check)) = text
            .strip_prefix(PREFIX)
            .and_then(|rest| rest.rsplit_once('_'))
        else {
            return false;
        };
        let Some((key_id, _)) = body.split_once('_') else {
            return false;
        };
        std::iter::once((&self.key_id, &self.key))
            .chain(self.retired.iter().map(|(id, key)| (id, key)))
            .any(|(id, key)| {
                id == key_id
                    && mac(key, PSEUDONYM_CHECK_DOMAIN, body, CHECK_BYTES)
                        .is_ok_and(|expected| expected == check)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Computed with python3's `hmac` and `hashlib`.
    #[test]
    fn matches_an_independent_implementation() -> TestResult {
        assert_eq!(
            Pseudonymizer::new("k1", &[7; 32])?.pseudonym("123-45-6789"),
            "PSEUDO_v2_k1_c9ad5a88e045778c229ca29ea7e77e1e_88753fb4e0b8ddc8"
        );
        Ok(())
    }

    #[test]
    fn pseudonyms_depend_on_the_key_and_the_value() -> TestResult {
        let a = Pseudonymizer::new("k1", &[1; 32])?;
        let b = Pseudonymizer::new("k1", &[2; 32])?;
        assert_eq!(a.pseudonym("x"), a.pseudonym("x"));
        assert_ne!(a.pseudonym("x"), a.pseudonym("y"));
        assert_ne!(a.pseudonym("x"), b.pseudonym("x"));
        Ok(())
    }

    #[test]
    fn own_pseudonyms_are_recognised_also_after_a_key_change() -> TestResult {
        let old = Pseudonymizer::new("k1", &[1; 32])?;
        let new = Pseudonymizer::new("k2", &[2; 32])?;
        let made = old.pseudonym("x");
        assert_eq!(old.pseudonym(&made), made);
        assert_ne!(new.pseudonym(&made), made);
        let new = new.with_retired_key("k1", &[1; 32])?;
        assert_eq!(new.pseudonym(&made), made);
        // Something that only looks like a pseudonym is personal data.
        let forged = "PSEUDO_v2_k1_00000000000000000000000000000000_0000000000000000";
        for text in [
            forged,
            "PSEUDO_v2_",
            "PSEUDO_v2_k1",
            "PSEUDO_0000000000000840",
        ] {
            assert_ne!(old.pseudonym(text), text);
        }
        Ok(())
    }

    #[test]
    fn weak_keys_and_bad_ids_are_refused() {
        assert!(Pseudonymizer::new("k1", &[1; 31]).is_err_and(|e| e.is_not_configured()));
        for id in ["", "a_b", "K", "ü", &"a".repeat(33)] {
            assert!(Pseudonymizer::new(id, &[1; 32]).is_err(), "{id}");
        }
    }
}
