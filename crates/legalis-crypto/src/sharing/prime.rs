//! Shamir secret sharing of integers over the prime field `Z/ℓ`.

use std::fmt;

use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use super::bytes::SHARING_FORMAT_VERSION;
use super::field::FieldElement;
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Magic bytes of an encoded [`FieldShare`] (secret): `"LGHF"`.
pub const FIELD_SHARE_MAGIC: [u8; 4] = *b"LGHF";

const WHAT: &str = "field share";

/// One Shamir share of a [`FieldElement`]: the point `(x, f(x))` of a
/// random polynomial `f` of degree `k − 1` over `Z/ℓ` with `f(0)` the
/// secret.
///
/// Shares of one split are additively homomorphic
/// ([`FieldShare::add_share`]): adding share-wise gives shares of the sum.
/// Secret: zeroised on drop, redacted in `Debug`.
///
/// # Secret byte layout (version 1)
///
/// magic `"LGHF"`, version `0x01`, set id (16), threshold (1, at least 2),
/// index (1, nonzero), value (32, canonical little-endian).
#[derive(Clone)]
pub struct FieldShare {
    set_id: [u8; 16],
    threshold: u8,
    index: u8,
    value: FieldElement,
}

/// The public header (set id, threshold, index) is compared normally; the
/// secret value in constant time.
impl PartialEq for FieldShare {
    fn eq(&self, other: &Self) -> bool {
        self.set_id == other.set_id
            && self.threshold == other.threshold
            && self.index == other.index
            && bool::from(self.value.0.ct_eq(&other.value.0))
    }
}

impl Eq for FieldShare {}

impl Drop for FieldShare {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

impl FieldShare {
    /// The evaluation point `x` (1 to 255).
    #[must_use]
    pub fn index(&self) -> u8 {
        self.index
    }

    /// The number of shares needed to reconstruct.
    #[must_use]
    pub fn threshold(&self) -> u8 {
        self.threshold
    }

    /// Adds two shares with the same index and threshold: the result is a
    /// share of the sum of the two secrets. The result carries the set id
    /// of `self`; combine it only with shares produced the same way.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for different indices or thresholds.
    pub fn add_share(&self, other: &FieldShare) -> Result<FieldShare> {
        if self.index != other.index || self.threshold != other.threshold {
            return Err(CryptoError::malformed(
                WHAT,
                "only shares at the same index and threshold add",
            ));
        }
        Ok(FieldShare {
            set_id: self.set_id,
            threshold: self.threshold,
            index: self.index,
            value: self.value + other.value,
        })
    }

    /// The secret encoding (see the type documentation).
    #[must_use]
    pub fn to_secret_bytes(&self) -> SecretBytes {
        let mut out = zeroize::Zeroizing::new(Vec::with_capacity(55));
        out.extend_from_slice(&FIELD_SHARE_MAGIC);
        out.push(SHARING_FORMAT_VERSION);
        out.extend_from_slice(&self.set_id);
        out.push(self.threshold);
        out.push(self.index);
        out.extend_from_slice(&self.value.to_bytes());
        SecretBytes::from_slice(&out)
    }

    /// Parses [`FieldShare::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding (threshold below 2,
    /// index 0, non-canonical value, trailing bytes);
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&FIELD_SHARE_MAGIC, SHARING_FORMAT_VERSION)?;
        let set_id = r.array::<16>()?;
        let threshold = r.u8()?;
        let index = r.u8()?;
        let mut raw = zeroize::Zeroizing::new(r.array::<32>()?);
        r.finish()?;
        if threshold < 2 || index == 0 {
            return Err(CryptoError::malformed(WHAT, "bad threshold or index"));
        }
        let value = FieldElement::from_bytes(&raw)?;
        raw.zeroize();
        Ok(Self {
            set_id,
            threshold,
            index,
            value,
        })
    }

    /// A copy with another value (tests only).
    #[cfg(test)]
    pub(crate) fn with_value_for_tests(&self, value: FieldElement) -> Self {
        let mut s = self.clone();
        s.value = value;
        s
    }
}

impl fmt::Debug for FieldShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "FieldShare(#{} of k = {}, redacted)",
            self.index, self.threshold
        )
    }
}

/// Splits `secret` into `shares` Shamir shares over `Z/ℓ`, any
/// `threshold` of which reconstruct it, with the system CSPRNG.
///
/// # Errors
///
/// [`CryptoError::Malformed`] unless `2 ≤ threshold ≤ shares`;
/// [`CryptoError::RandomnessUnavailable`].
pub fn split_field(secret: FieldElement, threshold: u8, shares: u8) -> Result<Vec<FieldShare>> {
    split_field_with(&mut SystemRandom, secret, threshold, shares)
}

/// As [`split_field`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`split_field`].
pub fn split_field_with(
    rng: &mut dyn SecureRandom,
    secret: FieldElement,
    threshold: u8,
    shares: u8,
) -> Result<Vec<FieldShare>> {
    if threshold < 2 || threshold > shares {
        return Err(CryptoError::malformed(
            WHAT,
            "the threshold must be at least 2 and at most the number of shares",
        ));
    }
    let mut set_id = [0u8; 16];
    rng.fill_bytes(&mut set_id)?;
    let mut coeffs = Vec::with_capacity(usize::from(threshold));
    coeffs.push(secret);
    for _ in 1..threshold {
        coeffs.push(FieldElement::random(rng)?);
    }
    let out = (1..=shares)
        .map(|x| {
            let xf = FieldElement::from_u64(u64::from(x));
            let value = coeffs
                .iter()
                .rev()
                .fold(FieldElement::zero(), |acc, &c| acc * xf + c);
            FieldShare {
                set_id,
                threshold,
                index: x,
                value,
            }
        })
        .collect();
    coeffs.zeroize();
    Ok(out)
}

/// The Lagrange coefficient of `xs[i]` at `at`.
fn lagrange_at(xs: &[FieldElement], i: usize, at: FieldElement) -> Result<FieldElement> {
    let mut num = FieldElement::one();
    let mut den = FieldElement::one();
    for (j, &xj) in xs.iter().enumerate() {
        if j != i {
            num = num * (at - xj);
            den = den * (xs[i] - xj);
        }
    }
    let inv = den.invert().ok_or(CryptoError::Internal {
        context: "repeated interpolation point",
    })?;
    Ok(num * inv)
}

/// Reconstructs the secret from at least `k` shares of one split (any
/// order); shares beyond the first `k` are checked for consistency.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for fewer than `k` shares, shares of
/// different splits or a repeated index;
/// [`CryptoError::VerificationFailed`] for an inconsistent extra share.
pub fn combine_field(shares: &[FieldShare]) -> Result<FieldElement> {
    let first = shares
        .first()
        .ok_or_else(|| CryptoError::malformed(WHAT, "no shares"))?;
    let k = usize::from(first.threshold);
    let mut seen = [false; 256];
    for s in shares {
        if s.set_id != first.set_id || s.threshold != first.threshold {
            return Err(CryptoError::malformed(WHAT, "shares from different splits"));
        }
        if seen[usize::from(s.index)] {
            return Err(CryptoError::malformed(WHAT, "duplicate share index"));
        }
        seen[usize::from(s.index)] = true;
    }
    if shares.len() < k {
        return Err(CryptoError::malformed(
            WHAT,
            "fewer shares than the threshold",
        ));
    }
    let basis = &shares[..k];
    let xs: Vec<FieldElement> = basis
        .iter()
        .map(|s| FieldElement::from_u64(u64::from(s.index)))
        .collect();
    let interpolate = |at: FieldElement| -> Result<FieldElement> {
        let mut acc = FieldElement::zero();
        for (i, s) in basis.iter().enumerate() {
            acc = acc + s.value * lagrange_at(&xs, i, at)?;
        }
        Ok(acc)
    };
    let secret = interpolate(FieldElement::zero())?;
    for extra in &shares[k..] {
        if interpolate(FieldElement::from_u64(u64::from(extra.index)))? != extra.value {
            return Err(CryptoError::verification(
                "field share inconsistent with the others",
            ));
        }
    }
    Ok(secret)
}
