//! Shamir secret sharing of byte strings over GF(2⁸), plain and
//! authenticated.

use std::fmt;

use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::gf256;
use crate::codec::Reader;
use crate::commit::Commitment;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Format version of every encoding of the [`crate::sharing`] module.
pub const SHARING_FORMAT_VERSION: u8 = 1;
/// Magic bytes of an encoded byte-string [`Share`] (secret): `"LGHB"`.
pub const SHARE_MAGIC: [u8; 4] = *b"LGHB";
/// Longest secret that can be shared, in bytes.
pub const MAX_SECRET_LEN: usize = 1 << 20;

const WHAT: &str = "secret share";
const KIND_PLAIN: u8 = 0;
const KIND_AUTHENTICATED: u8 = 1;
const SALT_LEN: usize = 32;

/// One share of a byte string split with [`split`] or
/// [`split_authenticated`].
///
/// A share is secret material (any `k` of them give the secret): zeroised
/// on drop, redacted in `Debug`.
///
/// # Secret byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGHB"`, version `0x01` | 5 |
/// | kind: `0x00` plain, `0x01` authenticated | 1 |
/// | set id (random, the same for all shares of one split) | 16 |
/// | threshold `k` (2..=255) | 1 |
/// | index `x` (1..=255) | 1 |
/// | commitment (authenticated only) | 32 |
/// | `u32` length and share data | 4 + len |
///
/// For an authenticated share the data is a share of `salt ‖ secret`.
#[derive(Clone)]
pub struct Share {
    set_id: [u8; 16],
    threshold: u8,
    index: u8,
    commitment: Option<Commitment>,
    data: Zeroizing<Vec<u8>>,
}

/// The public header (set id, threshold, index, commitment) is compared
/// normally; the secret share data in constant time for its length (the
/// length itself is public: it is the length of the secret).
impl PartialEq for Share {
    fn eq(&self, other: &Self) -> bool {
        self.set_id == other.set_id
            && self.threshold == other.threshold
            && self.index == other.index
            && self.commitment == other.commitment
            && bool::from(self.data.as_slice().ct_eq(other.data.as_slice()))
    }
}

impl Eq for Share {}

impl Share {
    /// The share's evaluation point `x` (1 to 255).
    #[must_use]
    pub fn index(&self) -> u8 {
        self.index
    }

    /// The number of shares needed to reconstruct.
    #[must_use]
    pub fn threshold(&self) -> u8 {
        self.threshold
    }

    /// The random identifier common to all shares of one split.
    #[must_use]
    pub fn set_id(&self) -> [u8; 16] {
        self.set_id
    }

    /// `true` for a share made by [`split_authenticated`].
    #[must_use]
    pub fn is_authenticated(&self) -> bool {
        self.commitment.is_some()
    }

    /// The commitment to the secret carried by an authenticated share.
    /// Public: a dealer may publish it so that holders can pin it with
    /// [`combine_verified`].
    #[must_use]
    pub fn commitment(&self) -> Option<Commitment> {
        self.commitment
    }

    /// The secret encoding (see the type documentation).
    #[must_use]
    pub fn to_secret_bytes(&self) -> SecretBytes {
        let mut out = Zeroizing::new(Vec::with_capacity(60 + self.data.len()));
        out.extend_from_slice(&SHARE_MAGIC);
        out.push(SHARING_FORMAT_VERSION);
        out.push(if self.commitment.is_some() {
            KIND_AUTHENTICATED
        } else {
            KIND_PLAIN
        });
        out.extend_from_slice(&self.set_id);
        out.push(self.threshold);
        out.push(self.index);
        if let Some(c) = &self.commitment {
            out.extend_from_slice(c.as_bytes());
        }
        // Data length is bounded by MAX_SECRET_LEN + 32.
        out.extend_from_slice(&(self.data.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.data);
        SecretBytes::from_slice(&out)
    }

    /// Parses [`Share::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding (unknown kind,
    /// threshold below 2, index 0, trailing bytes);
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SHARE_MAGIC, SHARING_FORMAT_VERSION)?;
        let kind = r.u8()?;
        if kind != KIND_PLAIN && kind != KIND_AUTHENTICATED {
            return Err(CryptoError::malformed(WHAT, "unknown share kind"));
        }
        let set_id = r.array::<16>()?;
        let threshold = r.u8()?;
        let index = r.u8()?;
        if threshold < 2 {
            return Err(CryptoError::malformed(WHAT, "threshold below 2"));
        }
        if index == 0 {
            return Err(CryptoError::malformed(WHAT, "index 0"));
        }
        let commitment = if kind == KIND_AUTHENTICATED {
            Some(Commitment::from_bytes(r.array()?))
        } else {
            None
        };
        let data = Zeroizing::new(r.bytes_u32(MAX_SECRET_LEN + SALT_LEN)?.to_vec());
        if commitment.is_some() && data.len() < SALT_LEN {
            return Err(CryptoError::malformed(
                WHAT,
                "authenticated share too short",
            ));
        }
        r.finish()?;
        Ok(Self {
            set_id,
            threshold,
            index,
            commitment,
            data,
        })
    }

    /// A copy with one data byte flipped (tests only).
    #[cfg(test)]
    pub(crate) fn with_corrupted_byte_for_tests(&self, at: usize) -> Self {
        let mut s = self.clone();
        let i = at % s.data.len().max(1);
        if let Some(b) = s.data.get_mut(i) {
            *b ^= 0x01;
        }
        s
    }

    /// The share data (tests only).
    #[cfg(test)]
    pub(crate) fn data_for_tests(&self) -> &[u8] {
        &self.data
    }
}

impl fmt::Debug for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Share(#{} of k = {}, {}, redacted)",
            self.index,
            self.threshold,
            if self.is_authenticated() {
                "authenticated"
            } else {
                "plain"
            }
        )
    }
}

fn check_parameters(len: usize, threshold: u8, shares: u8) -> Result<()> {
    if len > MAX_SECRET_LEN {
        return Err(CryptoError::limit("secret longer than 1 MiB"));
    }
    if threshold < 2 || threshold > shares {
        return Err(CryptoError::malformed(
            WHAT,
            "the threshold must be at least 2 and at most the number of shares",
        ));
    }
    Ok(())
}

/// Splits `data` into `shares` shares with threshold `k`: share `x` holds,
/// for every byte `s`, `f(x)` where `f` is a fresh random polynomial of
/// degree `k − 1` with `f(0) = s`.
fn split_raw(
    rng: &mut dyn SecureRandom,
    data: &[u8],
    threshold: u8,
    shares: u8,
    commitment: Option<Commitment>,
) -> Result<Vec<Share>> {
    let mut set_id = [0u8; 16];
    rng.fill_bytes(&mut set_id)?;
    let mut outputs: Vec<Zeroizing<Vec<u8>>> = (0..shares)
        .map(|_| Zeroizing::new(Vec::with_capacity(data.len())))
        .collect();
    let mut coeffs = Zeroizing::new(vec![0u8; usize::from(threshold)]);
    for &byte in data {
        coeffs[0] = byte;
        rng.fill_bytes(&mut coeffs[1..])?;
        for (i, out) in outputs.iter_mut().enumerate() {
            // i < shares ≤ 255, so the index fits and is never 0.
            out.push(gf256::horner(&coeffs, (i + 1) as u8));
        }
    }
    Ok(outputs
        .into_iter()
        .enumerate()
        .map(|(i, data)| Share {
            set_id,
            threshold,
            index: (i + 1) as u8,
            commitment,
            data,
        })
        .collect())
}

/// Splits `secret` into `shares` shares, any `threshold` of which
/// reconstruct it, with randomness from the system CSPRNG.
///
/// # Errors
///
/// [`CryptoError::Malformed`] unless `2 ≤ threshold ≤ shares`;
/// [`CryptoError::LimitExceeded`] for a secret over [`MAX_SECRET_LEN`];
/// [`CryptoError::RandomnessUnavailable`].
pub fn split(secret: &[u8], threshold: u8, shares: u8) -> Result<Vec<Share>> {
    split_with(&mut SystemRandom, secret, threshold, shares)
}

/// As [`split`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`split`].
pub fn split_with(
    rng: &mut dyn SecureRandom,
    secret: &[u8],
    threshold: u8,
    shares: u8,
) -> Result<Vec<Share>> {
    check_parameters(secret.len(), threshold, shares)?;
    split_raw(rng, secret, threshold, shares, None)
}

/// Splits `secret` like [`split`], and binds it to a salted hash
/// commitment ([`crate::commit`], under `context`) carried by every share;
/// the 32-byte salt is shared together with the secret. Reconstruction
/// with [`combine_authenticated`] recomputes the commitment, so a corrupted
/// share is detected instead of yielding a wrong secret.
///
/// # Errors
///
/// As for [`split`]; [`CryptoError::Malformed`] for an invalid context.
pub fn split_authenticated(
    context: &str,
    secret: &[u8],
    threshold: u8,
    shares: u8,
) -> Result<Vec<Share>> {
    split_authenticated_with(&mut SystemRandom, context, secret, threshold, shares)
}

/// As [`split_authenticated`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`split_authenticated`].
pub fn split_authenticated_with(
    rng: &mut dyn SecureRandom,
    context: &str,
    secret: &[u8],
    threshold: u8,
    shares: u8,
) -> Result<Vec<Share>> {
    check_parameters(secret.len(), threshold, shares)?;
    let mut salt = Zeroizing::new([0u8; SALT_LEN]);
    rng.fill_bytes(salt.as_mut_slice())?;
    let commitment =
        Commitment::from_bytes(crate::commit::commitment_digest(context, &salt, secret)?);
    let mut inner = Zeroizing::new(Vec::with_capacity(SALT_LEN + secret.len()));
    inner.extend_from_slice(salt.as_slice());
    inner.extend_from_slice(secret);
    split_raw(rng, &inner, threshold, shares, Some(commitment))
}

/// Interpolates at 0 from the first `k` shares and checks that every
/// further share lies on the same polynomials.
fn reconstruct(shares: &[Share]) -> Result<Zeroizing<Vec<u8>>> {
    let first = shares
        .first()
        .ok_or_else(|| CryptoError::malformed(WHAT, "no shares"))?;
    let k = usize::from(first.threshold);
    let mut seen = [false; 256];
    for s in shares {
        if s.set_id != first.set_id
            || s.threshold != first.threshold
            || s.commitment != first.commitment
            || s.data.len() != first.data.len()
        {
            return Err(CryptoError::malformed(WHAT, "shares from different splits"));
        }
        if s.index == 0 || seen[usize::from(s.index)] {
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
    let xs: Vec<u8> = basis.iter().map(|s| s.index).collect();
    let at_zero: Vec<u8> = (0..k).map(|i| gf256::lagrange_at(&xs, i, 0)).collect();
    let mut out = Zeroizing::new(Vec::with_capacity(first.data.len()));
    for pos in 0..first.data.len() {
        let mut acc = 0u8;
        for (i, s) in basis.iter().enumerate() {
            acc ^= gf256::mul(s.data[pos], at_zero[i]);
        }
        out.push(acc);
    }
    for extra in &shares[k..] {
        let weights: Vec<u8> = (0..k)
            .map(|i| gf256::lagrange_at(&xs, i, extra.index))
            .collect();
        let mut diff = 0u8;
        for pos in 0..first.data.len() {
            let mut acc = 0u8;
            for (i, s) in basis.iter().enumerate() {
                acc ^= gf256::mul(s.data[pos], weights[i]);
            }
            diff |= acc ^ extra.data[pos];
        }
        if diff != 0 {
            return Err(CryptoError::verification(
                "secret share inconsistent with the others",
            ));
        }
    }
    Ok(out)
}

/// Reconstructs a secret from plain shares (at least `k` of one split, in
/// any order). Shares beyond the first `k` are checked for consistency.
///
/// With exactly `k` plain shares a corrupted share cannot be detected: the
/// result is a wrong secret. Use [`split_authenticated`] when shares may be
/// corrupted.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for fewer than `k` shares, shares of
/// different splits, a repeated index, or authenticated shares (which must
/// go through [`combine_authenticated`]);
/// [`CryptoError::VerificationFailed`] for an inconsistent extra share.
pub fn combine(shares: &[Share]) -> Result<SecretBytes> {
    if shares.iter().any(Share::is_authenticated) {
        return Err(CryptoError::malformed(
            WHAT,
            "authenticated shares must be combined with combine_authenticated",
        ));
    }
    let out = reconstruct(shares)?;
    Ok(SecretBytes::from_slice(&out))
}

/// Reconstructs a secret from authenticated shares and checks it against
/// the commitment they carry.
///
/// # Errors
///
/// As for [`combine`] (plain shares are [`CryptoError::Malformed`] here);
/// [`CryptoError::VerificationFailed`] when the reconstructed secret does
/// not open the commitment under `context` (a corrupted share, or another
/// context).
pub fn combine_authenticated(context: &str, shares: &[Share]) -> Result<SecretBytes> {
    let commitment = shares
        .first()
        .and_then(Share::commitment)
        .ok_or_else(|| CryptoError::malformed(WHAT, "not authenticated shares"))?;
    combine_verified(context, shares, &commitment)
}

/// As [`combine_authenticated`], and the shares' commitment must equal
/// `expected` (for example published by the dealer), so that a holder who
/// replaced every share's commitment is detected too.
///
/// # Errors
///
/// As for [`combine_authenticated`]; [`CryptoError::VerificationFailed`]
/// when the commitment differs from `expected`.
pub fn combine_verified(
    context: &str,
    shares: &[Share],
    expected: &Commitment,
) -> Result<SecretBytes> {
    let commitment = shares
        .first()
        .and_then(Share::commitment)
        .ok_or_else(|| CryptoError::malformed(WHAT, "not authenticated shares"))?;
    let inner = reconstruct(shares)?;
    if inner.len() < SALT_LEN {
        return Err(CryptoError::malformed(
            WHAT,
            "authenticated share too short",
        ));
    }
    let (salt, secret) = inner.split_at(SALT_LEN);
    let mut salt_arr = Zeroizing::new([0u8; SALT_LEN]);
    salt_arr.copy_from_slice(salt);
    let digest = crate::commit::commitment_digest(context, &salt_arr, secret)?;
    let ok = digest.ct_eq(commitment.as_bytes()) & commitment.as_bytes().ct_eq(expected.as_bytes());
    if bool::from(ok) {
        Ok(SecretBytes::from_slice(secret))
    } else {
        Err(CryptoError::verification(
            "reconstructed secret does not match its commitment",
        ))
    }
}
