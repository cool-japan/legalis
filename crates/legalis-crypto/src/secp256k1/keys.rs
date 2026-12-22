//! secp256k1 keys and recoverable ECDSA signatures.

use k256::ecdsa::signature::hazmat::PrehashVerifier;
use k256::ecdsa::{RecoveryId, Signature, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

use super::eip712::TypedData;
use super::ethereum::{EthereumAddress, eip191_personal_digest};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Length of a compressed SEC1 public key.
pub const SECP256K1_COMPRESSED_LEN: usize = 33;
/// Length of an uncompressed SEC1 public key.
pub const SECP256K1_UNCOMPRESSED_LEN: usize = 65;

/// A secp256k1 ECDSA signature with its public-key recovery id.
///
/// Always low-S (`s ≤ n/2`, BIP 62 / EIP-2): signing normalises `s` and
/// adjusts the recovery id, and parsing rejects high-S values, so each
/// (key, message) pair has exactly one accepted encoding.
///
/// Byte forms: [`RecoverableSignature::to_bytes`] is `r ‖ s ‖ recid`
/// (recid 0 to 3); [`RecoverableSignature::to_ethereum_bytes`] is
/// `r ‖ s ‖ v` with `v = 27 + recid` (the `eth_sign` / `personal_sign`
/// form). Legacy (pre-typed) transactions signed under EIP-155 carry
/// `v = recid + 35 + 2·chain_id` instead: see
/// [`RecoverableSignature::eip155_v`] and
/// [`RecoverableSignature::from_eip155`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RecoverableSignature {
    rs: [u8; 64],
    recovery_id: u8,
}

fn parse_rs(rs: &[u8; 64]) -> Result<Signature> {
    let sig = Signature::from_slice(rs).map_err(|_| {
        CryptoError::malformed("secp256k1 signature", "r or s is zero or not below n")
    })?;
    if sig.normalize_s() != sig {
        return Err(CryptoError::malformed(
            "secp256k1 signature",
            "high-S signature (s > n/2)",
        ));
    }
    Ok(sig)
}

impl RecoverableSignature {
    /// Parses `r ‖ s ‖ recid` with recid 0 to 3.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a zero or out-of-range scalar, high
    /// S, or a recovery id above 3.
    pub fn from_bytes(bytes: &[u8; 65]) -> Result<Self> {
        let mut rs = [0u8; 64];
        rs.copy_from_slice(&bytes[..64]);
        parse_rs(&rs)?;
        if bytes[64] > 3 {
            return Err(CryptoError::malformed(
                "secp256k1 signature",
                "recovery id must be 0 to 3",
            ));
        }
        Ok(Self {
            rs,
            recovery_id: bytes[64],
        })
    }

    /// Parses `r ‖ s ‖ v` with `v` 27 or 28 (Ethereum message signatures).
    ///
    /// # Errors
    ///
    /// As [`RecoverableSignature::from_bytes`], and for any other `v`.
    pub fn from_ethereum_bytes(bytes: &[u8; 65]) -> Result<Self> {
        let mut copy = *bytes;
        copy[64] = match bytes[64] {
            27 => 0,
            28 => 1,
            _ => {
                return Err(CryptoError::malformed(
                    "Ethereum signature",
                    "v must be 27 or 28",
                ));
            }
        };
        Self::from_bytes(&copy)
    }

    /// The EIP-155 `v` of a legacy transaction signed for `chain_id`:
    /// `recid + 35 + 2·chain_id` (EIP-155, "Specification").
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for chain id 0;
    /// [`CryptoError::LimitExceeded`] when `v` does not fit in a `u64`;
    /// [`CryptoError::Unsupported`] for recovery ids 2 and 3 (an `R.x`
    /// above the group order, probability about 2⁻¹²⁷), which EIP-155 `v`
    /// cannot express.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_crypto::secp256k1::{RecoverableSignature, Secp256k1SigningKey};
    ///
    /// let key = Secp256k1SigningKey::from_bytes(&[0x46; 32])?;
    /// let sig = key.sign_prehash(&[7; 32])?;
    /// let v = sig.eip155_v(1)?; // 37 or 38 on Ethereum mainnet
    /// assert!(v == 37 || v == 38);
    /// assert_eq!(RecoverableSignature::eip155_chain_id(v), Some(1));
    /// assert_eq!(RecoverableSignature::from_eip155(&sig.r(), &sig.s(), v, 1)?, sig);
    /// # Ok::<(), legalis_crypto::CryptoError>(())
    /// ```
    pub fn eip155_v(&self, chain_id: u64) -> Result<u64> {
        if chain_id == 0 {
            return Err(CryptoError::malformed(
                "EIP-155 chain id",
                "chain id 0 is not an EIP-155 chain",
            ));
        }
        if self.recovery_id > 1 {
            return Err(CryptoError::unsupported(
                "EIP-155 v for a recovery id above 1",
            ));
        }
        chain_id
            .checked_mul(2)
            .and_then(|c| c.checked_add(35))
            .and_then(|c| c.checked_add(u64::from(self.recovery_id)))
            .ok_or_else(|| CryptoError::limit("EIP-155 v does not fit in 64 bits"))
    }

    /// The chain id an EIP-155 `v` encodes, or `None` for a `v` below 35
    /// (legacy 27 / 28 and invalid values).
    #[must_use]
    pub fn eip155_chain_id(v: u64) -> Option<u64> {
        v.checked_sub(35).map(|x| x / 2).filter(|&c| c > 0)
    }

    /// Parses the `(v, r, s)` of a legacy transaction signed under EIP-155
    /// for `chain_id`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `v` is not `35 + 2·chain_id` or
    /// `36 + 2·chain_id` (including the pre-EIP-155 values 27 and 28 and a
    /// `v` for another chain), for a zero or out-of-range scalar, and for
    /// high S.
    pub fn from_eip155(r: &[u8; 32], s: &[u8; 32], v: u64, chain_id: u64) -> Result<Self> {
        let base = chain_id
            .checked_mul(2)
            .and_then(|c| c.checked_add(35))
            .filter(|_| chain_id > 0)
            .ok_or_else(|| CryptoError::malformed("EIP-155 signature", "invalid chain id"))?;
        let recovery_id = match v.checked_sub(base) {
            Some(0) => 0u8,
            Some(1) => 1u8,
            _ => {
                return Err(CryptoError::malformed(
                    "EIP-155 signature",
                    "v does not encode this chain id",
                ));
            }
        };
        let mut bytes = [0u8; 65];
        bytes[..32].copy_from_slice(r);
        bytes[32..64].copy_from_slice(s);
        bytes[64] = recovery_id;
        Self::from_bytes(&bytes)
    }

    /// Recovers the Ethereum address that signed EIP-712 typed data.
    ///
    /// # Errors
    ///
    /// As [`TypedData::signing_digest`] and
    /// [`RecoverableSignature::recover_prehash`].
    pub fn recover_typed_data_signer(&self, data: &TypedData) -> Result<EthereumAddress> {
        Ok(self
            .recover_prehash(&data.signing_digest()?)?
            .ethereum_address())
    }

    /// `r ‖ s ‖ recid`.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 65] {
        let mut out = [0u8; 65];
        out[..64].copy_from_slice(&self.rs);
        out[64] = self.recovery_id;
        out
    }

    /// `r ‖ s ‖ v` with `v = 27 + recid`.
    #[must_use]
    pub fn to_ethereum_bytes(&self) -> [u8; 65] {
        let mut out = self.to_bytes();
        out[64] += 27;
        out
    }

    /// `r` (32 bytes big-endian).
    #[must_use]
    pub fn r(&self) -> [u8; 32] {
        let mut r = [0u8; 32];
        r.copy_from_slice(&self.rs[..32]);
        r
    }

    /// `s` (32 bytes big-endian, low-S).
    #[must_use]
    pub fn s(&self) -> [u8; 32] {
        let mut s = [0u8; 32];
        s.copy_from_slice(&self.rs[32..]);
        s
    }

    /// The recovery id (0 to 3; bit 0 = parity of `R.y`, bit 1 = `R.x ≥ n`).
    #[must_use]
    pub fn recovery_id(&self) -> u8 {
        self.recovery_id
    }

    /// Recovers the public key that produced this signature over the
    /// 32-byte `prehash`.
    ///
    /// Recovery alone authenticates nothing: compare the result (or its
    /// address) with an expected key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when no key can be recovered.
    pub fn recover_prehash(&self, prehash: &[u8; 32]) -> Result<Secp256k1PublicKey> {
        let sig = parse_rs(&self.rs)?;
        let recid = RecoveryId::from_byte(self.recovery_id)
            .ok_or_else(|| CryptoError::malformed("secp256k1 signature", "recovery id"))?;
        let key = VerifyingKey::recover_from_prehash(prehash, &sig, recid)
            .map_err(|_| CryptoError::verification("secp256k1 public-key recovery"))?;
        // Defence in depth: the recovered key must verify the signature.
        key.verify_prehash(prehash, &sig)
            .map_err(|_| CryptoError::verification("secp256k1 public-key recovery"))?;
        Ok(Secp256k1PublicKey { inner: key })
    }

    /// Recovers the Ethereum address that signed `message` with
    /// `personal_sign` (EIP-191 version `0x45`).
    ///
    /// # Errors
    ///
    /// As [`RecoverableSignature::recover_prehash`].
    pub fn recover_eip191_signer(&self, message: &[u8]) -> Result<EthereumAddress> {
        Ok(self
            .recover_prehash(&eip191_personal_digest(message))?
            .ethereum_address())
    }
}

/// A secp256k1 public key.
///
/// # Example
///
/// ```
/// use legalis_crypto::secp256k1::Secp256k1PublicKey;
///
/// // The generator point G (private key 1), compressed.
/// let g = legalis_crypto::encoding::hex_decode(
///     "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let pk = Secp256k1PublicKey::from_sec1(&g)?;
/// assert_eq!(pk.ethereum_address().to_string(), "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Secp256k1PublicKey {
    inner: VerifyingKey,
}

impl Secp256k1PublicKey {
    /// Parses a SEC1 point, compressed (33 bytes) or uncompressed (65).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for any other length, the identity, or a
    /// point not on the curve.
    pub fn from_sec1(bytes: &[u8]) -> Result<Self> {
        if !matches!(
            bytes.len(),
            SECP256K1_COMPRESSED_LEN | SECP256K1_UNCOMPRESSED_LEN
        ) {
            return Err(CryptoError::malformed(
                "secp256k1 public key",
                "SEC1 point must be 33 or 65 bytes",
            ));
        }
        VerifyingKey::from_sec1_bytes(bytes)
            .map(|inner| Self { inner })
            .map_err(|_| CryptoError::malformed("secp256k1 public key", "not a curve point"))
    }

    /// The 33-byte compressed SEC1 encoding.
    #[must_use]
    pub fn to_compressed(&self) -> [u8; 33] {
        let mut out = [0u8; 33];
        out.copy_from_slice(self.inner.to_sec1_point(true).as_bytes());
        out
    }

    /// The 65-byte uncompressed SEC1 encoding (`04 ‖ x ‖ y`).
    #[must_use]
    pub fn to_uncompressed(&self) -> [u8; 65] {
        let mut out = [0u8; 65];
        out.copy_from_slice(self.inner.to_sec1_point(false).as_bytes());
        out
    }

    /// The Ethereum address: the last 20 bytes of
    /// `keccak256(x ‖ y)`.
    #[must_use]
    pub fn ethereum_address(&self) -> EthereumAddress {
        EthereumAddress::from_uncompressed_point(&self.to_uncompressed())
    }

    /// Verifies a signature over a 32-byte `prehash`. High-S signatures
    /// are rejected; the recovery id is not consulted.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the signature is invalid.
    pub fn verify_prehash(
        &self,
        prehash: &[u8; 32],
        signature: &RecoverableSignature,
    ) -> Result<()> {
        let sig = parse_rs(&signature.rs)?;
        self.inner
            .verify_prehash(prehash, &sig)
            .map_err(|_| CryptoError::verification("secp256k1 signature"))
    }
}

/// A secp256k1 private key for ECDSA with RFC 6979 deterministic nonces.
///
/// The key material is zeroed on drop; `Debug` shows only the address.
///
/// # Example
///
/// ```
/// use legalis_crypto::secp256k1::{Secp256k1SigningKey, RecoverableSignature};
///
/// let key = Secp256k1SigningKey::generate()?;
/// let sig = key.sign_eip191(b"I agree to the terms")?;
/// assert_eq!(sig.recover_eip191_signer(b"I agree to the terms")?, key.ethereum_address());
/// let wire = sig.to_ethereum_bytes();
/// assert!(wire[64] == 27 || wire[64] == 28);
/// assert_eq!(RecoverableSignature::from_ethereum_bytes(&wire)?, sig);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct Secp256k1SigningKey {
    inner: SigningKey,
}

impl Secp256k1SigningKey {
    /// A new random key from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] when the OS source fails.
    pub fn generate() -> Result<Self> {
        Self::generate_with(&mut SystemRandom)
    }

    /// A new key from `rng` (rejection sampling: candidates of zero or not
    /// below `n` are redrawn).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] when `rng` fails or keeps
    /// producing invalid candidates.
    pub fn generate_with(rng: &mut dyn SecureRandom) -> Result<Self> {
        for _ in 0..64 {
            let mut candidate = Zeroizing::new([0u8; 32]);
            rng.fill_bytes(candidate.as_mut())?;
            if let Ok(key) = Self::from_bytes(&candidate) {
                return Ok(key);
            }
        }
        Err(CryptoError::RandomnessUnavailable)
    }

    /// A key from its 32-byte big-endian scalar.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for zero or a value not below `n`.
    pub fn from_bytes(scalar: &[u8; 32]) -> Result<Self> {
        SigningKey::from_slice(scalar)
            .map(|inner| Self { inner })
            .map_err(|_| CryptoError::malformed("secp256k1 private key", "zero or not below n"))
    }

    /// Exports the 32-byte scalar.
    #[must_use]
    pub fn export_secret(&self) -> SecretBytes {
        SecretBytes::from_slice(self.inner.to_bytes().as_slice())
    }

    /// The public key.
    #[must_use]
    pub fn public_key(&self) -> Secp256k1PublicKey {
        Secp256k1PublicKey {
            inner: *self.inner.verifying_key(),
        }
    }

    /// The Ethereum address of the public key.
    #[must_use]
    pub fn ethereum_address(&self) -> EthereumAddress {
        self.public_key().ethereum_address()
    }

    /// Signs a 32-byte `prehash` (RFC 6979 nonce, low-S, recovery id).
    ///
    /// `prehash` must be the output of a cryptographic hash of the message
    /// (SHA-256 for Bitcoin, Keccak-256 for Ethereum); signing attacker-
    /// chosen 32-byte values that are not hashes is unsafe.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the produced signature fails its own
    /// verification (a backend fault).
    pub fn sign_prehash(&self, prehash: &[u8; 32]) -> Result<RecoverableSignature> {
        let (sig, recid) = self.inner.sign_prehash_recoverable(prehash);
        let sig = sig.normalize_s();
        let mut rs = [0u8; 64];
        rs.copy_from_slice(sig.to_bytes().as_slice());
        let out = RecoverableSignature {
            rs,
            recovery_id: recid.to_byte(),
        };
        // The recovery id must recover this key (catches a parity mismatch
        // after normalisation).
        match out.recover_prehash(prehash) {
            Ok(pk) if pk == self.public_key() => Ok(out),
            _ => Err(CryptoError::Internal {
                context: "secp256k1 signature self-check",
            }),
        }
    }

    /// Signs `message` as `personal_sign` does (EIP-191 version `0x45`).
    ///
    /// # Errors
    ///
    /// As [`Secp256k1SigningKey::sign_prehash`].
    pub fn sign_eip191(&self, message: &[u8]) -> Result<RecoverableSignature> {
        self.sign_prehash(&eip191_personal_digest(message))
    }

    /// Signs EIP-712 typed data (`eth_signTypedData`): the signature over
    /// [`TypedData::signing_digest`].
    ///
    /// # Errors
    ///
    /// As [`TypedData::signing_digest`] and
    /// [`Secp256k1SigningKey::sign_prehash`].
    pub fn sign_typed_data(&self, data: &TypedData) -> Result<RecoverableSignature> {
        self.sign_prehash(&data.signing_digest()?)
    }
}

impl std::fmt::Debug for Secp256k1SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secp256k1SigningKey({})", self.ethereum_address())
    }
}
