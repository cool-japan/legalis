//! FROST groups (public) and key shares (secret), with trusted-dealer key
//! generation.

use std::fmt;

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use oxicrypto_sig::frost::{
    Identifier, KeyPackage, PublicKeyPackage, SecretShare, trusted_dealer_keygen,
};
use zeroize::Zeroizing;

use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::rng_bridge::operation_rng;
use crate::secret::SecretBytes;
use crate::sign::{PublicKey, PublicKeyId};

/// Format version of every FROST encoding.
pub const FROST_FORMAT_VERSION: u8 = 1;
/// Magic bytes of an encoded [`FrostGroup`]: `"LGFG"`.
pub const FROST_GROUP_MAGIC: [u8; 4] = *b"LGFG";
/// Magic bytes of an encoded [`FrostKeyShare`] (secret): `"LGFS"`.
pub const FROST_KEY_SHARE_MAGIC: [u8; 4] = *b"LGFS";
/// Most participants of a group. Identifiers stay below 256 so that the
/// byte order used by the backend to sort commitments equals the numeric
/// order of RFC 9591.
pub const MAX_FROST_PARTICIPANTS: u16 = 255;

pub(crate) const WHAT: &str = "FROST";

pub(crate) fn backend(err: oxicrypto_core::CryptoError) -> CryptoError {
    CryptoError::from_backend(WHAT, err)
}

/// Decompresses a prime-order, non-identity Edwards point given in its
/// canonical encoding (`y < p`; a non-canonical `y + p` that decompresses to
/// the same point is refused, so every point has one encoding).
pub(crate) fn decode_point(bytes: &[u8; 32]) -> Result<EdwardsPoint> {
    let point = CompressedEdwardsY(*bytes)
        .decompress()
        .ok_or_else(|| CryptoError::malformed(WHAT, "not a curve point"))?;
    if point.compress().to_bytes() != *bytes {
        return Err(CryptoError::malformed(WHAT, "non-canonical point encoding"));
    }
    if point.is_identity() || !point.is_torsion_free() {
        return Err(CryptoError::malformed(WHAT, "not a prime-order point"));
    }
    Ok(point)
}

pub(crate) fn identifier(index: u16) -> Result<Identifier> {
    Identifier::new(index).map_err(backend)
}

fn check_parameters(threshold: u16, participants: u16) -> Result<()> {
    if threshold < 2 || threshold > participants || participants > MAX_FROST_PARTICIPANTS {
        return Err(CryptoError::malformed(
            WHAT,
            "need 2 ≤ threshold ≤ participants ≤ 255",
        ));
    }
    Ok(())
}

/// The Lagrange coefficient of `x_i` at `at` over the points `xs`.
fn lagrange(xs: &[u16], i: usize, at: u16) -> Scalar {
    let mut num = Scalar::ONE;
    let mut den = Scalar::ONE;
    let xi = Scalar::from(u64::from(xs[i]));
    let a = Scalar::from(u64::from(at));
    for (j, &x) in xs.iter().enumerate() {
        if j != i {
            let xj = Scalar::from(u64::from(x));
            num *= a - xj;
            den *= xi - xj;
        }
    }
    num * den.invert()
}

/// The public description of a FROST signing group: threshold `t`, the
/// group's Ed25519 public key and the public key share `PK_i = s_i·B` of
/// each participant `1..=n`.
///
/// # Byte layout (version 1)
///
/// magic `"LGFG"`, version `0x01`, threshold (`u16`), participants `n`
/// (`u16`), group public key (32), then `n` public key shares (32 each,
/// participants `1..=n` in order). Parsing checks every point and that the
/// shares lie on one polynomial of degree `t − 1` whose value at 0 is the
/// group key. Text form: unpadded base64url.
#[derive(Clone)]
pub struct FrostGroup {
    threshold: u16,
    public_key: PublicKey,
    pub(crate) group_point: EdwardsPoint,
    pub(crate) public_shares: Vec<EdwardsPoint>,
}

impl FrostGroup {
    /// Trusted-dealer key generation with the system CSPRNG: a fresh group
    /// key split into `participants` shares, any `threshold` of which sign.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless
    /// `2 ≤ threshold ≤ participants ≤ 255`;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate(threshold: u16, participants: u16) -> Result<(Self, Vec<FrostKeyShare>)> {
        Self::generate_with(&mut SystemRandom, threshold, participants)
    }

    /// As [`FrostGroup::generate`], drawing randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`FrostGroup::generate`].
    pub fn generate_with(
        rng: &mut dyn SecureRandom,
        threshold: u16,
        participants: u16,
    ) -> Result<(Self, Vec<FrostKeyShare>)> {
        check_parameters(threshold, participants)?;
        let mut op_rng = operation_rng(rng)?;
        let (shares, package) =
            trusted_dealer_keygen(&mut op_rng, participants, threshold).map_err(backend)?;
        Self::from_dealer(threshold, shares, &package)
    }

    /// Key generation from given polynomial coefficients (tests only:
    /// RFC 9591 vectors).
    #[cfg(test)]
    pub(crate) fn from_coefficients_for_tests(
        secret: &[u8; 32],
        coefficients: &[[u8; 32]],
        participants: u16,
        threshold: u16,
    ) -> Result<(Self, Vec<FrostKeyShare>)> {
        let to_scalar = |b: &[u8; 32]| {
            Option::from(Scalar::from_canonical_bytes(*b))
                .ok_or_else(|| CryptoError::malformed(WHAT, "non-canonical scalar"))
        };
        let coeffs: Vec<Scalar> = coefficients.iter().map(to_scalar).collect::<Result<_>>()?;
        let (shares, package) = oxicrypto_sig::frost::trusted_dealer_keygen_with_coefficients(
            to_scalar(secret)?,
            &coeffs,
            participants,
            threshold,
        )
        .map_err(backend)?;
        Self::from_dealer(threshold, shares, &package)
    }

    fn from_dealer(
        threshold: u16,
        shares: Vec<SecretShare>,
        package: &PublicKeyPackage,
    ) -> Result<(Self, Vec<FrostKeyShare>)> {
        let group_point = package.group_public_key();
        let mut public_shares = Vec::with_capacity(shares.len());
        for (i, (id, pk)) in package.public_shares().iter().enumerate() {
            // The dealer assigns identifiers 1..=n in order.
            let index = u16::try_from(i + 1).map_err(|_| CryptoError::Internal {
                context: "FROST share index",
            })?;
            if *id != identifier(index)? {
                return Err(CryptoError::Internal {
                    context: "FROST dealer identifiers out of order",
                });
            }
            public_shares.push(*pk);
        }
        let group = Self::assemble(threshold, group_point, public_shares)?;
        let key_id = group.public_key.key_id();
        let mut keys = Vec::with_capacity(shares.len());
        for (i, share) in shares.into_iter().enumerate() {
            let index = u16::try_from(i + 1).map_err(|_| CryptoError::Internal {
                context: "FROST share index",
            })?;
            if share.identifier() != identifier(index)? {
                return Err(CryptoError::Internal {
                    context: "FROST dealer identifiers out of order",
                });
            }
            keys.push(FrostKeyShare {
                index,
                threshold,
                group_key_id: key_id,
                group_bytes: group.public_key_bytes(),
                package: KeyPackage::new(share, group_point),
            });
        }
        Ok((group, keys))
    }

    fn assemble(
        threshold: u16,
        group_point: EdwardsPoint,
        public_shares: Vec<EdwardsPoint>,
    ) -> Result<Self> {
        let participants = u16::try_from(public_shares.len())
            .map_err(|_| CryptoError::malformed(WHAT, "too many participants"))?;
        check_parameters(threshold, participants)?;
        // Consistency: the first t shares interpolate to the group key at 0
        // and to every further share at its index.
        let xs: Vec<u16> = (1..=threshold).collect();
        let interpolate = |at: u16| -> EdwardsPoint {
            xs.iter()
                .enumerate()
                .map(|(i, _)| public_shares[i] * lagrange(&xs, i, at))
                .sum()
        };
        if interpolate(0) != group_point {
            return Err(CryptoError::malformed(
                WHAT,
                "public key shares do not interpolate to the group key",
            ));
        }
        for at in threshold + 1..=participants {
            if interpolate(at) != public_shares[usize::from(at - 1)] {
                return Err(CryptoError::malformed(
                    WHAT,
                    "public key shares are not on one polynomial",
                ));
            }
        }
        let public_key = PublicKey::from_ed25519(group_point.compress().to_bytes())?;
        Ok(Self {
            threshold,
            public_key,
            group_point,
            public_shares,
        })
    }

    /// The group's public key: an ordinary [`crate::sign`] Ed25519 key that
    /// verifies the aggregated signatures.
    #[must_use]
    pub fn public_key(&self) -> &PublicKey {
        &self.public_key
    }

    fn public_key_bytes(&self) -> [u8; 32] {
        self.group_point.compress().to_bytes()
    }

    /// The number of participants needed to sign.
    #[must_use]
    pub fn threshold(&self) -> u16 {
        self.threshold
    }

    /// The number of participants `n` (identifiers `1..=n`).
    #[must_use]
    pub fn participants(&self) -> u16 {
        // Bounded by MAX_FROST_PARTICIPANTS on every way in.
        self.public_shares.len() as u16
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(41 + 32 * self.public_shares.len());
        out.extend_from_slice(&FROST_GROUP_MAGIC);
        out.push(FROST_FORMAT_VERSION);
        out.extend_from_slice(&self.threshold.to_be_bytes());
        out.extend_from_slice(&self.participants().to_be_bytes());
        out.extend_from_slice(&self.public_key_bytes());
        for p in &self.public_shares {
            out.extend_from_slice(p.compress().as_bytes());
        }
        out
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, invalid points,
    /// inconsistent shares or bad parameters;
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("FROST group", bytes);
        r.header(&FROST_GROUP_MAGIC, FROST_FORMAT_VERSION)?;
        let threshold = r.u16()?;
        let participants = r.u16()?;
        check_parameters(threshold, participants)?;
        let group_point = decode_point(&r.array()?)?;
        let mut shares = Vec::with_capacity(usize::from(participants));
        for _ in 0..participants {
            shares.push(decode_point(&r.array()?)?);
        }
        r.finish()?;
        Self::assemble(threshold, group_point, shares)
    }
}

impl PartialEq for FrostGroup {
    fn eq(&self, other: &Self) -> bool {
        self.to_bytes() == other.to_bytes()
    }
}

impl Eq for FrostGroup {}

impl fmt::Debug for FrostGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "FrostGroup({} of {}, {})",
            self.threshold,
            self.participants(),
            self.public_key.key_id()
        )
    }
}

base64url_text_impls!(FrostGroup, "a base64url-encoded FROST group");

/// One participant's secret signing share.
///
/// Secret: the backend zeroises the share on drop; redacted in `Debug`.
///
/// # Secret byte layout (version 1)
///
/// magic `"LGFS"`, version `0x01`, index (`u16`), threshold (`u16`), group
/// public key (32), secret share scalar (32, canonical little-endian).
pub struct FrostKeyShare {
    pub(crate) index: u16,
    threshold: u16,
    pub(crate) group_key_id: PublicKeyId,
    group_bytes: [u8; 32],
    pub(crate) package: KeyPackage,
}

impl FrostKeyShare {
    /// The participant identifier (1 to `n`).
    #[must_use]
    pub fn index(&self) -> u16 {
        self.index
    }

    /// The group threshold.
    #[must_use]
    pub fn threshold(&self) -> u16 {
        self.threshold
    }

    /// The key id of the group public key.
    #[must_use]
    pub fn group_key_id(&self) -> PublicKeyId {
        self.group_key_id
    }

    /// The secret share bytes (tests only).
    #[cfg(test)]
    pub(crate) fn secret_share_bytes_for_tests(&self) -> [u8; 32] {
        self.package.secret_share().to_bytes()
    }

    /// The secret encoding (see the type documentation).
    #[must_use]
    pub fn to_secret_bytes(&self) -> SecretBytes {
        let mut out = Zeroizing::new(Vec::with_capacity(73));
        out.extend_from_slice(&FROST_KEY_SHARE_MAGIC);
        out.push(FROST_FORMAT_VERSION);
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.threshold.to_be_bytes());
        out.extend_from_slice(&self.group_bytes);
        let secret = Zeroizing::new(self.package.secret_share().to_bytes());
        out.extend_from_slice(secret.as_slice());
        SecretBytes::from_slice(&out)
    }

    /// Parses [`FrostKeyShare::to_secret_bytes`]. Whether the share belongs
    /// to a group is checked when it signs (its public share must match the
    /// group's).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, an invalid point or
    /// scalar, or bad parameters; [`CryptoError::UnsupportedVersion`].
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("FROST key share", bytes);
        r.header(&FROST_KEY_SHARE_MAGIC, FROST_FORMAT_VERSION)?;
        let index = r.u16()?;
        let threshold = r.u16()?;
        let group_bytes: [u8; 32] = r.array()?;
        let secret = Zeroizing::new(r.array::<32>()?);
        r.finish()?;
        if index == 0 || index > MAX_FROST_PARTICIPANTS || threshold < 2 {
            return Err(CryptoError::malformed(WHAT, "bad index or threshold"));
        }
        let group_point = decode_point(&group_bytes)?;
        let share = SecretShare::from_bytes(identifier(index)?, secret.as_slice())
            .map_err(|_| CryptoError::malformed(WHAT, "secret share is not a canonical scalar"))?;
        let group_key_id = PublicKey::from_ed25519(group_bytes)?.key_id();
        Ok(Self {
            index,
            threshold,
            group_key_id,
            group_bytes,
            package: KeyPackage::new(share, group_point),
        })
    }
}

impl fmt::Debug for FrostKeyShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "FrostKeyShare(#{} of group {}, redacted)",
            self.index, self.group_key_id
        )
    }
}
