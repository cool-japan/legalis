//! Session configuration: client identities, the ring of the sum, the
//! threshold and the roster of long-term signature keys.

use std::collections::BTreeMap;
use std::fmt;

use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::hash::Transcript;
use crate::kem::KemAlgorithm;
use crate::rand::{SecureRandom, SystemRandom};
use crate::sign::PublicKey;

/// Format version of every encoding of [`crate::secagg`].
pub const SECAGG_FORMAT_VERSION: u8 = 1;
/// Magic bytes of an encoded [`SessionConfig`]: `"LGXP"`.
pub const SESSION_CONFIG_MAGIC: [u8; 4] = *b"LGXP";
/// Fewest clients of a session.
pub const MIN_CLIENTS: usize = 3;
/// Most clients of a session (the Shamir sharing of [`crate::sharing`]
/// evaluates at the points 1..=255, and a client's id is its point).
pub const MAX_CLIENTS: usize = 255;
/// Longest input vector.
pub const MAX_VECTOR_LEN: usize = 1 << 22;

pub(crate) const SESSION_DOMAIN: &str = "legalis-crypto/secagg/session/v1";
const MAX_PUBLIC_KEY_LEN: usize = 1 << 14;

/// A client's identity in a session: 1 to 255. It is also the client's
/// Shamir evaluation point.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(u16);

impl ClientId {
    /// The client `id`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] outside `1..=255`.
    pub fn new(id: u16) -> Result<Self> {
        if id == 0 || usize::from(id) > MAX_CLIENTS {
            return Err(CryptoError::malformed(
                "secure-aggregation client id",
                format!("must be 1..={MAX_CLIENTS}, found {id}"),
            ));
        }
        Ok(Self(id))
    }

    /// The numeric id.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    pub(crate) fn point(self) -> u8 {
        u8::try_from(self.0).unwrap_or(u8::MAX)
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self> {
        Self::new(r.u16()?)
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "client {}", self.0)
    }
}

impl fmt::Debug for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClientId({})", self.0)
    }
}

/// The ring in which the vectors are summed: integers modulo `2^bits` or
/// modulo a prime.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Modulus {
    /// Modulo `2^bits`, `bits` in 1..=64.
    PowerOfTwo {
        /// The number of bits.
        bits: u8,
    },
    /// Modulo a prime `p ≥ 3` below 2⁶⁴.
    Prime {
        /// The prime.
        p: u64,
    },
}

impl Modulus {
    /// Modulo `2^bits`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless `1 ≤ bits ≤ 64`.
    pub fn power_of_two(bits: u8) -> Result<Self> {
        if bits == 0 || bits > 64 {
            return Err(CryptoError::malformed(
                "secure-aggregation modulus",
                "bits must be 1..=64",
            ));
        }
        Ok(Self::PowerOfTwo { bits })
    }

    /// Modulo the prime `p` (checked with a deterministic Miller–Rabin
    /// test, exact for every 64-bit integer).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `p < 3` or `p` is composite.
    pub fn prime(p: u64) -> Result<Self> {
        if p < 3 || !is_prime(p) {
            return Err(CryptoError::malformed(
                "secure-aggregation modulus",
                "must be a prime of at least 3",
            ));
        }
        Ok(Self::Prime { p })
    }

    /// The modulus as an integer (`2^64` fits in a `u128`).
    #[must_use]
    pub fn size(&self) -> u128 {
        match *self {
            Self::PowerOfTwo { bits } => 1u128 << bits,
            Self::Prime { p } => u128::from(p),
        }
    }

    pub(crate) fn check(&self, value: u64) -> Result<()> {
        if u128::from(value) < self.size() {
            Ok(())
        } else {
            Err(CryptoError::malformed(
                "secure-aggregation vector",
                "an element is not reduced modulo the modulus",
            ))
        }
    }

    pub(crate) fn add(&self, a: u64, b: u64) -> u64 {
        let s = (u128::from(a) + u128::from(b)) % self.size();
        u64::try_from(s).unwrap_or(0)
    }

    pub(crate) fn sub(&self, a: u64, b: u64) -> u64 {
        let m = self.size();
        let s = (u128::from(a) + m - u128::from(b) % m) % m;
        u64::try_from(s).unwrap_or(0)
    }

    /// One uniform element from a 64-bit word source: the low `bits` bits
    /// of a word; for a prime, rejection of words at or above the largest
    /// multiple of `p` below 2⁶⁴, then reduction.
    pub(crate) fn sample(&self, next_u64: &mut dyn FnMut() -> u64) -> u64 {
        match *self {
            Self::PowerOfTwo { bits } => {
                let w = next_u64();
                if bits == 64 {
                    w
                } else {
                    w & ((1u64 << bits) - 1)
                }
            }
            Self::Prime { p } => {
                let limit = (1u128 << 64) / u128::from(p) * u128::from(p);
                loop {
                    let w = next_u64();
                    if u128::from(w) < limit {
                        return w % p;
                    }
                }
            }
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        match *self {
            Self::PowerOfTwo { bits } => {
                out.push(1);
                out.extend_from_slice(&u64::from(bits).to_be_bytes());
            }
            Self::Prime { p } => {
                out.push(2);
                out.extend_from_slice(&p.to_be_bytes());
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let kind = r.u8()?;
        let value = r.u64()?;
        match kind {
            1 => Self::power_of_two(
                u8::try_from(value)
                    .map_err(|_| CryptoError::malformed("secure-aggregation modulus", "bits"))?,
            ),
            2 => Self::prime(value),
            _ => Err(CryptoError::malformed(
                "secure-aggregation modulus",
                "unknown kind",
            )),
        }
    }
}

fn mul_mod(a: u64, b: u64, m: u64) -> u64 {
    u64::try_from(u128::from(a) * u128::from(b) % u128::from(m)).unwrap_or(0)
}

fn pow_mod(mut base: u64, mut exp: u64, m: u64) -> u64 {
    let mut acc = 1 % m;
    base %= m;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = mul_mod(acc, base, m);
        }
        base = mul_mod(base, base, m);
        exp >>= 1;
    }
    acc
}

/// Deterministic Miller–Rabin: the first twelve primes as bases decide
/// primality for every n < 3.3·10²⁴ (Sorenson and Webster 2015).
pub(crate) fn is_prime(n: u64) -> bool {
    const BASES: [u64; 12] = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37];
    if n < 2 {
        return false;
    }
    for p in BASES {
        if n.is_multiple_of(p) {
            return n == p;
        }
    }
    let mut d = n - 1;
    let mut s = 0;
    while d.is_multiple_of(2) {
        d /= 2;
        s += 1;
    }
    'bases: for a in BASES {
        let mut x = pow_mod(a, d, n);
        if x == 1 || x == n - 1 {
            continue;
        }
        for _ in 1..s {
            x = mul_mod(x, x, n);
            if x == n - 1 {
                continue 'bases;
            }
        }
        return false;
    }
    true
}

/// The public parameters of one aggregation: a fresh random session id,
/// the threshold `t`, the vector length, the [`Modulus`], the KEM
/// algorithm of the ephemeral keys, and the roster mapping every client id
/// to its long-term signature key.
///
/// Every message of the session is bound to [`SessionConfig::digest`], so
/// a message from another session, or from the same clients under other
/// parameters, is rejected. The configuration must reach every client
/// authentically (it is the root of trust: a server that hands clients a
/// roster of its own keys controls all of them).
///
/// # Example
///
/// ```
/// use legalis_crypto::secagg::{ClientId, Modulus, SessionConfig};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
///
/// let keys: Vec<SigningKey> = (0..5)
///     .map(|_| SigningKey::generate(SignatureAlgorithm::Ed25519))
///     .collect::<Result<_, _>>()?;
/// let mut builder = SessionConfig::builder(Modulus::power_of_two(32)?, 4);
/// for (i, k) in keys.iter().enumerate() {
///     builder = builder.client(ClientId::new(u16::try_from(i + 1).unwrap_or(1))?, k.public_key().clone());
/// }
/// let config = builder.build()?;
/// assert_eq!(config.threshold(), 4); // floor(2n/3) + 1
/// assert_eq!(SessionConfig::from_bytes(&config.to_bytes())?, config);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SessionConfig {
    session_id: [u8; 32],
    threshold: u16,
    vector_len: u32,
    modulus: Modulus,
    kem: KemAlgorithm,
    roster: BTreeMap<ClientId, PublicKey>,
    encoded: Vec<u8>,
    digest: [u8; 32],
}

impl fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionConfig")
            .field("session_id", &crate::encoding::hex_encode(&self.session_id))
            .field("threshold", &self.threshold)
            .field("vector_len", &self.vector_len)
            .field("modulus", &self.modulus)
            .field("kem", &self.kem)
            .field("clients", &self.roster.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Builder of a [`SessionConfig`].
#[derive(Debug, Clone)]
pub struct SessionConfigBuilder {
    session_id: Option<[u8; 32]>,
    threshold: Option<u16>,
    vector_len: usize,
    modulus: Modulus,
    kem: KemAlgorithm,
    roster: Vec<(ClientId, PublicKey)>,
}

impl SessionConfig {
    /// Starts a configuration for vectors of `vector_len` elements summed
    /// modulo `modulus`. The KEM defaults to the hybrid
    /// X25519 + ML-KEM-768; the threshold to `⌊2n/3⌋ + 1`; the session id
    /// to 32 fresh random bytes.
    #[must_use]
    pub fn builder(modulus: Modulus, vector_len: usize) -> SessionConfigBuilder {
        SessionConfigBuilder {
            session_id: None,
            threshold: None,
            vector_len,
            modulus,
            kem: KemAlgorithm::default(),
            roster: Vec::new(),
        }
    }

    /// The session id.
    #[must_use]
    pub const fn session_id(&self) -> &[u8; 32] {
        &self.session_id
    }

    /// The threshold `t`: at least `t` clients must survive every round,
    /// and `t` shares open a secret.
    #[must_use]
    pub const fn threshold(&self) -> usize {
        self.threshold as usize
    }

    /// The vector length.
    #[must_use]
    pub const fn vector_len(&self) -> usize {
        self.vector_len as usize
    }

    /// The ring of the sum.
    #[must_use]
    pub const fn modulus(&self) -> Modulus {
        self.modulus
    }

    /// The KEM algorithm of the per-session keys.
    #[must_use]
    pub const fn kem(&self) -> KemAlgorithm {
        self.kem
    }

    /// The number of clients in the roster.
    #[must_use]
    pub fn clients(&self) -> usize {
        self.roster.len()
    }

    /// The client ids, ascending.
    pub fn client_ids(&self) -> impl Iterator<Item = ClientId> + '_ {
        self.roster.keys().copied()
    }

    /// The long-term signature key of `id`.
    #[must_use]
    pub fn client_key(&self, id: ClientId) -> Option<&PublicKey> {
        self.roster.get(&id)
    }

    pub(crate) fn require_key(&self, id: ClientId) -> Result<&PublicKey> {
        self.roster.get(&id).ok_or_else(|| {
            CryptoError::malformed(
                "secure-aggregation message",
                format!("{id} is not in the roster"),
            )
        })
    }

    /// The SHA-256 transcript digest (domain
    /// `legalis-crypto/secagg/session/v1`) of [`SessionConfig::to_bytes`],
    /// to which every message of the session is bound.
    #[must_use]
    pub const fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub(crate) fn largest_id(&self) -> u8 {
        self.roster.keys().next_back().map_or(0, |id| id.point())
    }

    fn body(
        session_id: &[u8; 32],
        threshold: u16,
        vector_len: u32,
        modulus: Modulus,
        kem: KemAlgorithm,
        roster: &BTreeMap<ClientId, PublicKey>,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        out.extend_from_slice(&SESSION_CONFIG_MAGIC);
        out.push(SECAGG_FORMAT_VERSION);
        out.extend_from_slice(session_id);
        out.extend_from_slice(&threshold.to_be_bytes());
        out.extend_from_slice(&vector_len.to_be_bytes());
        modulus.encode(&mut out);
        out.push(kem.id());
        let count = u16::try_from(roster.len()).map_err(|_| CryptoError::limit("roster"))?;
        out.extend_from_slice(&count.to_be_bytes());
        for (id, key) in roster {
            out.extend_from_slice(&id.get().to_be_bytes());
            put_bytes_u32(&mut out, &key.to_bytes())?;
        }
        Ok(out)
    }

    /// The encoding: magic `"LGXP"`, version, session id (32), threshold
    /// (`u16`), vector length (`u32`), modulus (kind `0x01` power of two /
    /// `0x02` prime, then `u64`), KEM algorithm id, `u16` client count,
    /// then per client in ascending id order: `u16` id, `u32` length and
    /// encoded public key. Integers big-endian.
    ///
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.encoded.clone()
    }

    /// Parses [`SessionConfig::to_bytes`], with every check of
    /// [`SessionConfigBuilder::build`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`], [`CryptoError::UnsupportedVersion`],
    /// [`CryptoError::UnsupportedAlgorithm`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("secure-aggregation session config", bytes);
        r.header(&SESSION_CONFIG_MAGIC, SECAGG_FORMAT_VERSION)?;
        let session_id = r.array::<32>()?;
        let threshold = r.u16()?;
        let vector_len = r.u32()?;
        let modulus = Modulus::read(&mut r)?;
        let kem = KemAlgorithm::from_id(r.u8()?)?;
        let count = usize::from(r.u16()?);
        if count > MAX_CLIENTS {
            return Err(CryptoError::malformed(
                "secure-aggregation session config",
                "too many clients",
            ));
        }
        let mut builder = SessionConfig::builder(
            modulus,
            usize::try_from(vector_len).map_err(|_| CryptoError::limit("vector length"))?,
        )
        .session_id(session_id)
        .threshold(usize::from(threshold))
        .kem(kem);
        let mut previous = None;
        for _ in 0..count {
            let id = ClientId::read(&mut r)?;
            if previous.is_some_and(|p| p >= id) {
                return Err(CryptoError::malformed(
                    "secure-aggregation session config",
                    "clients must be in strictly ascending id order",
                ));
            }
            previous = Some(id);
            let key = PublicKey::from_bytes(r.bytes_u32(MAX_PUBLIC_KEY_LEN)?)?;
            builder = builder.client(id, key);
        }
        r.finish()?;
        builder.build()
    }
}

base64url_text_impls!(
    SessionConfig,
    "a base64url secure-aggregation session config"
);

impl SessionConfigBuilder {
    /// Sets the session id (it must be fresh for every aggregation; the
    /// default is random).
    #[must_use]
    pub fn session_id(mut self, id: [u8; 32]) -> Self {
        self.session_id = Some(id);
        self
    }

    /// Sets the threshold `t`. It must satisfy `⌊n/2⌋ + 1 ≤ t ≤ n`; see
    /// the security model for what `t` buys against an active server.
    #[must_use]
    pub fn threshold(mut self, t: usize) -> Self {
        self.threshold = Some(u16::try_from(t).unwrap_or(u16::MAX));
        self
    }

    /// Sets the KEM algorithm of the per-session keys.
    #[must_use]
    pub fn kem(mut self, kem: KemAlgorithm) -> Self {
        self.kem = kem;
        self
    }

    /// Adds a client and its long-term signature key.
    #[must_use]
    pub fn client(mut self, id: ClientId, key: PublicKey) -> Self {
        self.roster.push((id, key));
        self
    }

    /// Builds the configuration, drawing a random session id when none was
    /// set.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for fewer than [`MIN_CLIENTS`] clients,
    /// a repeated client id or signature key, a threshold outside
    /// `⌊n/2⌋ + 1 ..= n`, or an empty vector;
    /// [`CryptoError::LimitExceeded`] above [`MAX_VECTOR_LEN`];
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn build(self) -> Result<SessionConfig> {
        self.build_with(&mut SystemRandom)
    }

    /// As [`Self::build`], drawing the session id from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`Self::build`].
    pub fn build_with(self, rng: &mut dyn SecureRandom) -> Result<SessionConfig> {
        const WHAT: &str = "secure-aggregation session config";
        let n = self.roster.len();
        if !(MIN_CLIENTS..=MAX_CLIENTS).contains(&n) {
            return Err(CryptoError::malformed(
                WHAT,
                format!("{MIN_CLIENTS} to {MAX_CLIENTS} clients are required, found {n}"),
            ));
        }
        if self.vector_len == 0 {
            return Err(CryptoError::malformed(WHAT, "empty vectors"));
        }
        if self.vector_len > MAX_VECTOR_LEN {
            return Err(CryptoError::limit("secure-aggregation vector length"));
        }
        let mut roster = BTreeMap::new();
        let mut key_ids = std::collections::BTreeSet::new();
        for (id, key) in self.roster {
            if !key_ids.insert(key.key_id()) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "a signature key appears twice",
                ));
            }
            if roster.insert(id, key).is_some() {
                return Err(CryptoError::malformed(WHAT, format!("{id} appears twice")));
            }
        }
        let threshold = usize::from(
            self.threshold
                .unwrap_or_else(|| u16::try_from(2 * n / 3 + 1).unwrap_or(u16::MAX)),
        );
        if threshold < n / 2 + 1 || threshold > n {
            return Err(CryptoError::malformed(
                WHAT,
                format!(
                    "the threshold must be between {} and {n}, found {threshold}",
                    n / 2 + 1
                ),
            ));
        }
        let session_id = match self.session_id {
            Some(id) => id,
            None => {
                let mut id = [0u8; 32];
                rng.fill_bytes(&mut id)?;
                id
            }
        };
        let threshold = u16::try_from(threshold).map_err(|_| CryptoError::limit("threshold"))?;
        let vector_len =
            u32::try_from(self.vector_len).map_err(|_| CryptoError::limit("vector length"))?;
        let body = SessionConfig::body(
            &session_id,
            threshold,
            vector_len,
            self.modulus,
            self.kem,
            &roster,
        )?;
        let mut t = Transcript::new(SESSION_DOMAIN)?;
        t.append("config", &body);
        let digest = t.finalize_sha256()?.into_bytes();
        Ok(SessionConfig {
            session_id,
            threshold,
            vector_len,
            modulus: self.modulus,
            kem: self.kem,
            roster,
            encoded: body,
            digest,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primality_is_exact_on_known_values() {
        let primes = [3u64, 5, 65_537, 2_147_483_647, 18_446_744_073_709_551_557];
        let composites = [
            1u64,
            4,
            561,
            3_215_031_751,
            18_446_744_073_709_551_615,
            3_825_123_056_546_413_051,
        ];
        for p in primes {
            assert!(is_prime(p), "{p}");
        }
        for c in composites {
            assert!(!is_prime(c), "{c}");
        }
        let small: Vec<u64> = (0..60).filter(|&n| is_prime(n)).collect();
        assert_eq!(
            small,
            [
                2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59
            ]
        );
    }

    #[test]
    fn modular_arithmetic() {
        let m = Modulus::power_of_two(8).unwrap();
        assert_eq!(m.add(200, 100), 44);
        assert_eq!(m.sub(5, 10), 251);
        let p = Modulus::prime(65_537).unwrap();
        assert_eq!(p.sub(1, 2), 65_536);
        assert_eq!(p.add(65_536, 2), 1);
        let full = Modulus::power_of_two(64).unwrap();
        assert_eq!(full.add(u64::MAX, 2), 1);
        assert_eq!(full.size(), 1u128 << 64);
        assert!(Modulus::prime(65_535).is_err());
        assert!(Modulus::power_of_two(65).is_err());
        // 2^64 = 1 (mod 65537), so the accepted words are 0..2^64-1 and
        // only u64::MAX is rejected; u64::MAX - 1 reduces to p - 1.
        let mut words = [u64::MAX, 12].into_iter();
        assert_eq!(p.sample(&mut || words.next().unwrap_or(0)), 12);
        let mut words = [u64::MAX - 1].into_iter();
        assert_eq!(p.sample(&mut || words.next().unwrap_or(0)), 65_536);
    }
}
