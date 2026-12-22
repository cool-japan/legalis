//! Salted hash commitments.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroizing;

use crate::codec::Reader;
use crate::encoding::{hex_decode_array, hex_encode, is_lower_hex};
use crate::error::{CryptoError, Result};
use crate::hash::{Transcript, validate_domain};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Transcript domain of a salted hash commitment.
pub const HASH_COMMITMENT_DOMAIN: &str = "legalis-crypto/commit/hash/v1";
/// Format version of every encoding of the [`crate::commit`] module.
pub const COMMIT_FORMAT_VERSION: u8 = 1;
/// Magic bytes of an encoded [`Opening`] (secret): `"LGCO"`.
pub const OPENING_MAGIC: [u8; 4] = *b"LGCO";
/// Longest committed value, in bytes.
pub const MAX_COMMITTED_VALUE_LEN: usize = 16 * 1024 * 1024;
/// Length of the random salt.
pub const SALT_LEN: usize = 32;

/// A commitment to a byte string: 32 bytes that bind the committer to one
/// value without revealing it.
///
/// `commitment = SHA-256 transcript under "legalis-crypto/commit/hash/v1"`
/// with the fields `context` (the caller's domain tag), `salt` (32 random
/// bytes) and `value`. Text form: 64 lowercase hex digits.
///
/// # Example
///
/// ```
/// use legalis_crypto::commit::{commit, Commitment};
///
/// let (commitment, opening) = commit("legalis/tender/bid/v1", b"EUR 1,200,000")?;
/// let published = commitment.to_string(); // safe to publish
/// // Later, the opening is revealed and checked.
/// let c: Commitment = published.parse()?;
/// c.verify("legalis/tender/bid/v1", &opening)?;
/// assert_eq!(opening.value(), b"EUR 1,200,000");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Commitment([u8; 32]);

/// The secret that opens a [`Commitment`]: the salt and the value.
///
/// Zeroised on drop and redacted in `Debug`. Byte layout of
/// [`Opening::to_secret_bytes`] (version 1): magic `"LGCO"`, version
/// `0x01`, 32-byte salt, `u32` big-endian length and the value.
pub struct Opening {
    salt: Zeroizing<[u8; SALT_LEN]>,
    value: Zeroizing<Vec<u8>>,
}

/// The digest of the commitment transcript.
pub(crate) fn commitment_digest(
    context: &str,
    salt: &[u8; SALT_LEN],
    value: &[u8],
) -> Result<[u8; 32]> {
    validate_domain(context)?;
    let mut t = Transcript::new(HASH_COMMITMENT_DOMAIN)?;
    t.append("context", context.as_bytes())
        .append("salt", salt)
        .append("value", value);
    Ok(t.finalize_sha256()?.into_bytes())
}

/// Commits to `value` for the purpose named by `context` (a domain tag such
/// as `legalis/tender/bid/v1`), with a fresh salt from the system CSPRNG.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an invalid context;
/// [`CryptoError::LimitExceeded`] for a value over
/// [`MAX_COMMITTED_VALUE_LEN`]; [`CryptoError::RandomnessUnavailable`].
pub fn commit(context: &str, value: &[u8]) -> Result<(Commitment, Opening)> {
    commit_with(&mut SystemRandom, context, value)
}

/// As [`commit`], drawing the salt from `rng`.
///
/// # Errors
///
/// As for [`commit`].
pub fn commit_with(
    rng: &mut dyn SecureRandom,
    context: &str,
    value: &[u8],
) -> Result<(Commitment, Opening)> {
    if value.len() > MAX_COMMITTED_VALUE_LEN {
        return Err(CryptoError::limit("committed value longer than 16 MiB"));
    }
    validate_domain(context)?;
    let mut salt = Zeroizing::new([0u8; SALT_LEN]);
    rng.fill_bytes(salt.as_mut_slice())?;
    let digest = commitment_digest(context, &salt, value)?;
    Ok((
        Commitment(digest),
        Opening {
            salt,
            value: Zeroizing::new(value.to_vec()),
        },
    ))
}

impl Commitment {
    /// Wraps 32 commitment bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 commitment bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Checks that `opening` opens this commitment under `context`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when it does not (wrong value,
    /// salt or context); [`CryptoError::Malformed`] for an invalid context.
    pub fn verify(&self, context: &str, opening: &Opening) -> Result<()> {
        let digest = commitment_digest(context, &opening.salt, &opening.value)?;
        if bool::from(subtle::ConstantTimeEq::ct_eq(&digest[..], &self.0[..])) {
            Ok(())
        } else {
            Err(CryptoError::verification("hash commitment opening"))
        }
    }
}

impl fmt::Display for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex_encode(&self.0))
    }
}

impl fmt::Debug for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Commitment({self})")
    }
}

impl FromStr for Commitment {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        if !is_lower_hex(s) {
            return Err(CryptoError::malformed(
                "hash commitment",
                "must be 64 lowercase hex digits",
            ));
        }
        Ok(Self(hex_decode_array::<32>(s)?))
    }
}

impl Serialize for Commitment {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Commitment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Commitment;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("64 lowercase hex digits")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Commitment, E> {
                v.parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_str(V)
    }
}

impl Opening {
    /// The committed value.
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// The secret encoding (see the type documentation). Whoever holds it
    /// can open the commitment.
    #[must_use]
    pub fn to_secret_bytes(&self) -> SecretBytes {
        let mut out = Vec::with_capacity(9 + SALT_LEN + self.value.len());
        out.extend_from_slice(&OPENING_MAGIC);
        out.push(COMMIT_FORMAT_VERSION);
        out.extend_from_slice(self.salt.as_slice());
        // A value is at most 16 MiB (checked on every way in), so the
        // length always fits the u32 prefix.
        let len = u32::try_from(self.value.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&self.value);
        SecretBytes::from_vec(out)
    }

    /// Parses [`Opening::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] / [`CryptoError::UnsupportedVersion`] for
    /// a bad encoding.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("commitment opening", bytes);
        r.header(&OPENING_MAGIC, COMMIT_FORMAT_VERSION)?;
        let salt = Zeroizing::new(r.array::<SALT_LEN>()?);
        let value = Zeroizing::new(r.bytes_u32(MAX_COMMITTED_VALUE_LEN)?.to_vec());
        r.finish()?;
        Ok(Self { salt, value })
    }
}

impl Clone for Opening {
    fn clone(&self) -> Self {
        Self {
            salt: self.salt.clone(),
            value: self.value.clone(),
        }
    }
}

impl fmt::Debug for Opening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Opening({} bytes, redacted)", self.value.len())
    }
}
