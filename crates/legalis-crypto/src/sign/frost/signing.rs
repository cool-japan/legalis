//! The two FROST signing rounds and aggregation.

use std::collections::BTreeSet;
use std::fmt;

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use oxicrypto_sig::frost::{
    SignatureShare, SigningCommitments, SigningNonces, aggregate, commit, verify_signature,
    verify_signature_share,
};

use super::keys::{
    FROST_FORMAT_VERSION, FrostGroup, FrostKeyShare, WHAT, backend, decode_point, identifier,
};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::rng_bridge::operation_rng;
use crate::sign::tbs::to_be_signed;
use crate::sign::{PublicKeyId, Signature, SignatureAlgorithm};

/// Magic bytes of an encoded [`FrostCommitment`]: `"LGFC"`.
pub const FROST_COMMITMENT_MAGIC: [u8; 4] = *b"LGFC";
/// Magic bytes of an encoded [`FrostSignatureShare`]: `"LGFZ"`.
pub const FROST_SIGNATURE_SHARE_MAGIC: [u8; 4] = *b"LGFZ";

/// A participant's public round-one commitment `(D_i, E_i)`.
///
/// # Byte layout (version 1)
///
/// magic `"LGFC"`, version `0x01`, index (`u16`), hiding commitment (32),
/// binding commitment (32); both prime-order, non-identity points.
#[derive(Clone)]
pub struct FrostCommitment {
    index: u16,
    hiding: [u8; 32],
    binding: [u8; 32],
    inner: SigningCommitments,
}

impl FrostCommitment {
    /// Builds a commitment from its parts (for example received from a
    /// participant).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for index 0 or an invalid point.
    pub fn from_parts(index: u16, hiding: [u8; 32], binding: [u8; 32]) -> Result<Self> {
        decode_point(&hiding)?;
        decode_point(&binding)?;
        let inner = SigningCommitments::from_bytes(identifier(index)?, &hiding, &binding)
            .map_err(backend)?;
        Ok(Self {
            index,
            hiding,
            binding,
            inner,
        })
    }

    fn from_inner(index: u16, inner: SigningCommitments) -> Result<Self> {
        Ok(Self {
            index,
            hiding: inner.hiding_bytes().map_err(backend)?,
            binding: inner.binding_bytes().map_err(backend)?,
            inner,
        })
    }

    /// The participant identifier.
    #[must_use]
    pub fn index(&self) -> u16 {
        self.index
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(71);
        out.extend_from_slice(&FROST_COMMITMENT_MAGIC);
        out.push(FROST_FORMAT_VERSION);
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.hiding);
        out.extend_from_slice(&self.binding);
        out
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding or invalid points;
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("FROST commitment", bytes);
        r.header(&FROST_COMMITMENT_MAGIC, FROST_FORMAT_VERSION)?;
        let index = r.u16()?;
        let hiding = r.array()?;
        let binding = r.array()?;
        r.finish()?;
        Self::from_parts(index, hiding, binding)
    }
}

impl PartialEq for FrostCommitment {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.hiding == other.hiding && self.binding == other.binding
    }
}

impl Eq for FrostCommitment {}

impl fmt::Debug for FrostCommitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FrostCommitment(#{})", self.index)
    }
}

/// A participant's round-two signature share `z_i`.
///
/// # Byte layout (version 1)
///
/// magic `"LGFZ"`, version `0x01`, index (`u16`), `z_i` (32, canonical
/// little-endian scalar).
#[derive(Clone, PartialEq, Eq)]
pub struct FrostSignatureShare {
    index: u16,
    value: [u8; 32],
}

impl FrostSignatureShare {
    /// Builds a share from its parts.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for index 0 or a non-canonical scalar.
    pub fn from_parts(index: u16, value: [u8; 32]) -> Result<Self> {
        identifier(index)?;
        if Option::<Scalar>::from(Scalar::from_canonical_bytes(value)).is_none() {
            return Err(CryptoError::malformed(WHAT, "non-canonical share"));
        }
        Ok(Self { index, value })
    }

    /// The participant identifier.
    #[must_use]
    pub fn index(&self) -> u16 {
        self.index
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(39);
        out.extend_from_slice(&FROST_SIGNATURE_SHARE_MAGIC);
        out.push(FROST_FORMAT_VERSION);
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.value);
        out
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding;
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("FROST signature share", bytes);
        r.header(&FROST_SIGNATURE_SHARE_MAGIC, FROST_FORMAT_VERSION)?;
        let index = r.u16()?;
        let value = r.array()?;
        r.finish()?;
        Self::from_parts(index, value)
    }

    fn to_backend(&self) -> Result<SignatureShare> {
        SignatureShare::from_bytes(identifier(self.index)?, &self.value).map_err(backend)
    }
}

impl fmt::Debug for FrostSignatureShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FrostSignatureShare(#{})", self.index)
    }
}

/// A participant's secret round-one nonces, bound to the commitment that
/// was published for them.
///
/// Neither `Clone` nor `Copy`, never encoded: it exists only in memory, and
/// [`FrostNonces::sign`] consumes it, so one pair of nonces signs at most
/// once (nonce reuse across two messages would reveal the key share).
/// Zeroised on drop by the backend; redacted in `Debug`.
pub struct FrostNonces {
    index: u16,
    group_key_id: PublicKeyId,
    commitment: FrostCommitment,
    nonces: SigningNonces,
}

impl fmt::Debug for FrostNonces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FrostNonces(#{}, redacted)", self.index)
    }
}

impl FrostKeyShare {
    /// Round one: fresh nonces (kept secret) and their commitment (sent to
    /// the coordinator), with the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn commit(&self) -> Result<(FrostNonces, FrostCommitment)> {
        self.commit_with(&mut SystemRandom)
    }

    /// As [`FrostKeyShare::commit`], drawing randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`FrostKeyShare::commit`].
    pub fn commit_with(
        &self,
        rng: &mut dyn SecureRandom,
    ) -> Result<(FrostNonces, FrostCommitment)> {
        let mut op_rng = operation_rng(rng)?;
        let secret = self.package.secret_share().value();
        let nonces = commit(&mut op_rng, identifier(self.index)?, &secret).map_err(backend)?;
        let commitment = FrostCommitment::from_inner(self.index, nonces.commitments())?;
        Ok((
            FrostNonces {
                index: self.index,
                group_key_id: self.group_key_id,
                commitment: commitment.clone(),
                nonces,
            },
            commitment,
        ))
    }
}

/// What the coordinator fixes before round two: the group, the context and
/// message, and the commitments of the participating signers (at least `t`
/// distinct members, sorted by identifier).
///
/// What is signed is the [`crate::sign`] transcript for an Ed25519
/// signature by the group key over `context` and `message`, so the result
/// is an ordinary [`Signature`] of the group's [`crate::sign::PublicKey`].
/// Every participant builds the same package from the same inputs (it has
/// no encoding of its own).
#[derive(Clone)]
pub struct FrostSigningPackage {
    group_key_id: PublicKeyId,
    context: String,
    message: Vec<u8>,
    tbs: Vec<u8>,
    commitments: Vec<FrostCommitment>,
    public_shares: Vec<EdwardsPoint>,
}

impl FrostSigningPackage {
    /// Builds the package.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for fewer than `t` commitments, an
    /// identifier outside the group, a repeated participant, or an invalid
    /// context.
    pub fn new(
        group: &FrostGroup,
        context: &str,
        message: &[u8],
        commitments: Vec<FrostCommitment>,
    ) -> Result<Self> {
        let mut commitments = commitments;
        commitments.sort_by_key(FrostCommitment::index);
        let mut seen = BTreeSet::new();
        for c in &commitments {
            if c.index == 0 || c.index > group.participants() {
                return Err(CryptoError::malformed(WHAT, "participant not in the group"));
            }
            if !seen.insert(c.index) {
                return Err(CryptoError::malformed(WHAT, "participant listed twice"));
            }
        }
        if commitments.len() < usize::from(group.threshold()) {
            return Err(CryptoError::malformed(
                WHAT,
                "fewer signers than the threshold",
            ));
        }
        let key_id = group.public_key().key_id();
        let tbs = to_be_signed(SignatureAlgorithm::Ed25519, &key_id, context, message)?;
        let public_shares = commitments
            .iter()
            .map(|c| group.public_shares[usize::from(c.index - 1)])
            .collect();
        Ok(Self {
            group_key_id: key_id,
            context: context.to_owned(),
            message: message.to_vec(),
            tbs,
            commitments,
            public_shares,
        })
    }

    /// The identifiers of the signers, ascending.
    pub fn signers(&self) -> impl Iterator<Item = u16> + '_ {
        self.commitments.iter().map(FrostCommitment::index)
    }

    fn backend_commitments(&self) -> Vec<SigningCommitments> {
        self.commitments.iter().map(|c| c.inner).collect()
    }

    /// Aggregates the signers' shares into the group signature: checks that
    /// there is exactly one share per signer, verifies every share against
    /// its signer's public share (a bad share is reported, never
    /// aggregated), aggregates, and verifies the result both under the
    /// FROST equation and as an ordinary Ed25519 signature.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a missing, extra or repeated share or
    /// a package of another group; [`CryptoError::VerificationFailed`] for
    /// an invalid share or result.
    pub fn aggregate(
        &self,
        group: &FrostGroup,
        shares: &[FrostSignatureShare],
    ) -> Result<Signature> {
        if group.public_key().key_id() != self.group_key_id {
            return Err(CryptoError::malformed(WHAT, "package for another group"));
        }
        let raw = aggregate_raw(group, &self.commitments, &self.tbs, shares)?;
        let sig = Signature::new(SignatureAlgorithm::Ed25519, self.group_key_id, raw.to_vec())?;
        group
            .public_key()
            .verify(&self.context, &self.message, &sig)?;
        Ok(sig)
    }
}

impl fmt::Debug for FrostSigningPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "FrostSigningPackage({}, {} signers, group {})",
            self.context,
            self.commitments.len(),
            self.group_key_id
        )
    }
}

impl FrostNonces {
    /// Round two: this participant's signature share for `package`,
    /// consuming the nonces.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the key share is not this
    /// participant's or not of the package's group, when the key share does
    /// not match the group's public share, or when the package does not
    /// carry exactly the commitment made with these nonces;
    /// [`CryptoError::Internal`] if the share fails its own verification.
    pub fn sign(
        self,
        key: &FrostKeyShare,
        package: &FrostSigningPackage,
    ) -> Result<FrostSignatureShare> {
        if key.index != self.index || key.group_key_id != self.group_key_id {
            return Err(CryptoError::malformed(WHAT, "nonces of another key share"));
        }
        if key.group_key_id != package.group_key_id {
            return Err(CryptoError::malformed(WHAT, "package for another group"));
        }
        let pos = package
            .commitments
            .iter()
            .position(|c| c.index == self.index)
            .ok_or_else(|| CryptoError::malformed(WHAT, "signer not in the package"))?;
        if package.commitments[pos] != self.commitment {
            return Err(CryptoError::malformed(
                WHAT,
                "the package lists another commitment for these nonces",
            ));
        }
        if key.package.public_share() != package.public_shares[pos] {
            return Err(CryptoError::malformed(
                WHAT,
                "key share does not match the group's public share",
            ));
        }
        let list = package.backend_commitments();
        let share = oxicrypto_sig::frost::sign(&key.package, &self.nonces, &package.tbs, &list)
            .map_err(backend)?;
        verify_signature_share(
            &package.public_shares[pos],
            &self.commitment.inner,
            &share,
            &list,
            &key.package.group_public_key(),
            &package.tbs,
        )
        .map_err(|_| CryptoError::Internal {
            context: "FROST signature share failed its own check",
        })?;
        FrostSignatureShare::from_parts(self.index, share.to_bytes())
    }
}

/// Coverage check, per-share verification, aggregation and final
/// verification over the raw message `msg` (the transcript in production;
/// the RFC 9591 message in the known-answer test).
pub(crate) fn aggregate_raw(
    group: &FrostGroup,
    commitments: &[FrostCommitment],
    msg: &[u8],
    shares: &[FrostSignatureShare],
) -> Result<[u8; 64]> {
    if shares.len() != commitments.len() {
        return Err(CryptoError::malformed(
            WHAT,
            "need exactly one share per signer",
        ));
    }
    let mut sorted: Vec<&FrostCommitment> = commitments.iter().collect();
    sorted.sort_by_key(|c| c.index);
    let list: Vec<SigningCommitments> = sorted.iter().map(|c| c.inner).collect();
    let mut backend_shares = Vec::with_capacity(shares.len());
    let mut seen = BTreeSet::new();
    for share in shares {
        if !seen.insert(share.index) {
            return Err(CryptoError::malformed(WHAT, "share listed twice"));
        }
        let c = sorted
            .iter()
            .find(|c| c.index == share.index)
            .ok_or_else(|| CryptoError::malformed(WHAT, "share of a non-signer"))?;
        let public = group
            .public_shares
            .get(usize::from(share.index).wrapping_sub(1))
            .ok_or_else(|| CryptoError::malformed(WHAT, "participant not in the group"))?;
        let s = share.to_backend()?;
        verify_signature_share(public, &c.inner, &s, &list, &group.group_point, msg)
            .map_err(|_| CryptoError::verification("FROST signature share"))?;
        backend_shares.push(s);
    }
    let signature = aggregate(&list, msg, &group.group_point, &backend_shares).map_err(backend)?;
    verify_signature(&signature, msg, &group.group_point)
        .map_err(|_| CryptoError::verification("FROST aggregate signature"))?;
    signature.to_bytes().map_err(backend)
}
