//! Encoding of signed integers and fixed-point reals into the ring of a
//! session so that the sum of all clients' inputs cannot wrap.

use super::config::{Modulus, SessionConfig};
use crate::dp::Resolution;
use crate::error::{CryptoError, Result};

/// Signed integers in `[−bound, bound]`, encoded as residues (`v mod m`).
/// Construction checks that the sum of `clients` such values, which lies
/// in `[−clients·bound, clients·bound]`, has a unique representative:
/// `2·clients·bound + 1 ≤ m`. Values outside the bound and sums outside
/// the range are errors, never wrapped.
///
/// # Example
///
/// ```
/// use legalis_crypto::secagg::{Modulus, SignedEncoding};
///
/// let enc = SignedEncoding::new(Modulus::power_of_two(32)?, 1_000_000, 100)?;
/// let r = enc.encode(&[-5, 7])?;
/// assert_eq!(enc.decode(&r)?, vec![-5, 7]);
/// assert!(enc.encode(&[1_000_001]).unwrap_err().is_limit_exceeded());
/// assert!(SignedEncoding::new(Modulus::power_of_two(16)?, 1_000, 100).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedEncoding {
    modulus: Modulus,
    bound: u64,
    clients: u16,
}

impl SignedEncoding {
    /// Values in `[−bound, bound]`, summed over at most `clients` clients.
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when `2·clients·bound + 1` exceeds
    /// the modulus; [`CryptoError::Malformed`] for zero clients.
    pub fn new(modulus: Modulus, bound: u64, clients: u16) -> Result<Self> {
        if clients == 0 {
            return Err(CryptoError::malformed("signed encoding", "zero clients"));
        }
        let span = 2u128 * u128::from(clients) * u128::from(bound) + 1;
        if span > modulus.size() {
            return Err(CryptoError::limit(format!(
                "signed encoding: {clients} values of magnitude up to {bound} can overflow the modulus"
            )));
        }
        Ok(Self {
            modulus,
            bound,
            clients,
        })
    }

    /// The encoding for every client of `config`.
    ///
    /// # Errors
    ///
    /// As for [`Self::new`].
    pub fn for_session(config: &SessionConfig, bound: u64) -> Result<Self> {
        Self::new(
            config.modulus(),
            bound,
            u16::try_from(config.clients()).map_err(|_| CryptoError::limit("clients"))?,
        )
    }

    /// The per-value bound.
    #[must_use]
    pub const fn bound(&self) -> u64 {
        self.bound
    }

    /// The residues of `values`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] for a value outside the bound.
    pub fn encode(&self, values: &[i64]) -> Result<Vec<u64>> {
        values
            .iter()
            .map(|&v| {
                if v.unsigned_abs() > self.bound {
                    return Err(CryptoError::limit(
                        "signed encoding: value outside the declared bound",
                    ));
                }
                let m = self.modulus.size();
                let r = (i128::from(v).rem_euclid(
                    i128::try_from(m).map_err(|_| CryptoError::Internal { context: "modulus" })?,
                )) as u128;
                u64::try_from(r).map_err(|_| CryptoError::Internal { context: "residue" })
            })
            .collect()
    }

    /// The signed values of aggregated residues.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a residue that is not reduced or
    /// whose value lies outside `[−clients·bound, clients·bound]` (which
    /// a sum of valid inputs cannot produce).
    pub fn decode(&self, residues: &[u64]) -> Result<Vec<i64>> {
        let m = i128::try_from(self.modulus.size())
            .map_err(|_| CryptoError::Internal { context: "modulus" })?;
        let limit = i128::from(self.clients) * i128::from(self.bound);
        residues
            .iter()
            .map(|&r| {
                self.modulus.check(r)?;
                let r = i128::from(r);
                let v = if r > m / 2 { r - m } else { r };
                if v.abs() > limit {
                    return Err(CryptoError::malformed(
                        "signed encoding",
                        "aggregate outside the range of valid sums",
                    ));
                }
                i64::try_from(v).map_err(|_| CryptoError::limit("aggregate above i64"))
            })
            .collect()
    }
}

/// Real values through a decimal [`Resolution`] and a
/// [`SignedEncoding`]: `bound` is in units of the resolution.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::Resolution;
/// use legalis_crypto::secagg::{FixedPointEncoding, Modulus, SignedEncoding};
///
/// let enc = FixedPointEncoding::new(
///     Resolution::new(4)?,
///     SignedEncoding::new(Modulus::power_of_two(64)?, 10_000_000, 255)?, // |x| <= 1000
/// );
/// let r = enc.encode(&[0.25, -1.5])?;
/// assert_eq!(enc.decode(&r)?, vec![0.25, -1.5]);
/// assert!(enc.encode(&[1000.0001]).is_err()); // overflow of the declared range
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedPointEncoding {
    resolution: Resolution,
    signed: SignedEncoding,
}

impl FixedPointEncoding {
    /// Combines a resolution and a signed encoding.
    #[must_use]
    pub const fn new(resolution: Resolution, signed: SignedEncoding) -> Self {
        Self { resolution, signed }
    }

    /// The residues of `values`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for NaN or an infinity;
    /// [`CryptoError::LimitExceeded`] for a value outside the bound.
    pub fn encode(&self, values: &[f64]) -> Result<Vec<u64>> {
        self.signed.encode(&self.resolution.encode_all(values)?)
    }

    /// The real values of aggregated residues.
    ///
    /// # Errors
    ///
    /// As for [`SignedEncoding::decode`].
    pub fn decode(&self, residues: &[u64]) -> Result<Vec<f64>> {
        Ok(self.resolution.decode_all(&self.signed.decode(residues)?))
    }
}
