//! Paillier key pairs: generation, CRT decryption with a fault check, and
//! versioned encodings.

use std::fmt;

use num_bigint::BigUint;

use super::prime::{SecretUint, generate_prime, is_probable_prime};
use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;
use crate::sign::PublicKeyId;

/// Format version of every Paillier encoding.
pub const PAILLIER_FORMAT_VERSION: u8 = 1;
/// Magic bytes of an encoded [`PaillierPublicKey`]: `"LGPP"`.
pub const PUBLIC_KEY_MAGIC: [u8; 4] = *b"LGPP";
/// Magic bytes of an encoded [`PaillierSecretKey`] (secret): `"LGPS"`.
pub const SECRET_KEY_MAGIC: [u8; 4] = *b"LGPS";
/// Smallest modulus accepted, in bits.
pub const MIN_MODULUS_BITS: u32 = 2048;
/// Modulus size of [`PaillierSecretKey::generate`], in bits (about
/// 128-bit classical security).
pub const DEFAULT_MODULUS_BITS: u32 = 3072;
/// Largest modulus accepted, in bits.
pub const MAX_MODULUS_BITS: u32 = 8192;

/// Miller-Rabin rounds when a secret key is parsed.
const PARSE_ROUNDS: usize = 24;
/// The factors must differ in more than their low `bits/2 - 100` bits
/// (FIPS 186-5, A.1.3, applied to Paillier's RSA modulus).
const FACTOR_DISTANCE_SLACK: u64 = 100;
const MAX_KEY_ATTEMPTS: usize = 64;

/// A Paillier public key: the modulus `n = p·q`, with generator
/// `g = n + 1`.
///
/// # Byte layout (version 1)
///
/// magic `"LGPP"`, version `0x01`, `u32` big-endian length and the minimal
/// big-endian bytes of `n` (no leading zero). `n` must be odd, between
/// [`MIN_MODULUS_BITS`] and [`MAX_MODULUS_BITS`] bits, and free of small
/// factors; that it has exactly two large prime factors cannot be checked
/// from `n` alone (trust the key's origin). Text form: unpadded base64url.
///
/// [`PaillierPublicKey::key_id`] is the [`PublicKeyId`] of this encoding;
/// every ciphertext carries it.
#[derive(Clone)]
pub struct PaillierPublicKey {
    pub(crate) n: BigUint,
    pub(crate) n2: BigUint,
    /// `⌊n / 2⌋`: plaintexts above it decode as negative.
    pub(crate) half_n: BigUint,
    pub(crate) key_id: PublicKeyId,
    encoded: Vec<u8>,
}

impl PaillierPublicKey {
    fn from_modulus(n: BigUint) -> Result<Self> {
        let n2 = &n * &n;
        let half_n = &n >> 1u8;
        let nb = n.to_bytes_be();
        let mut encoded = Vec::with_capacity(9 + nb.len());
        encoded.extend_from_slice(&PUBLIC_KEY_MAGIC);
        encoded.push(PAILLIER_FORMAT_VERSION);
        put_bytes_u32(&mut encoded, &nb)?;
        let key_id = PublicKeyId::of_encoding(&encoded)?;
        Ok(Self {
            n,
            n2,
            half_n,
            key_id,
            encoded,
        })
    }

    /// The modulus `n` (crate-internal; not part of the public API).
    #[cfg(test)]
    pub(crate) fn modulus(&self) -> BigUint {
        self.n.clone()
    }

    /// Size of the modulus in bits.
    #[must_use]
    pub fn modulus_bits(&self) -> u32 {
        // Bounded by MAX_MODULUS_BITS when parsed or generated.
        u32::try_from(self.n.bits()).unwrap_or(u32::MAX)
    }

    /// The minimal big-endian bytes of the modulus `n`.
    #[must_use]
    pub fn modulus_bytes(&self) -> Vec<u8> {
        self.n.to_bytes_be()
    }

    /// The key id carried by every ciphertext under this key.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.key_id
    }

    /// Length in bytes of the `c` field of an encoded ciphertext (the byte
    /// length of `n²`).
    #[must_use]
    pub fn ciphertext_len(&self) -> usize {
        self.n2.bits().div_ceil(8) as usize
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.encoded.clone()
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, an even modulus or one
    /// with a small factor; [`CryptoError::Unsupported`] for a modulus size
    /// outside the accepted range; [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("Paillier public key", bytes);
        r.header(&PUBLIC_KEY_MAGIC, PAILLIER_FORMAT_VERSION)?;
        let nb = r.bytes_u32((MAX_MODULUS_BITS as usize).div_ceil(8) + 1)?;
        r.finish()?;
        if nb.first().is_none_or(|&b| b == 0) {
            return Err(CryptoError::malformed(
                "Paillier public key",
                "modulus is not minimally encoded",
            ));
        }
        let n = BigUint::from_bytes_be(nb);
        check_modulus_size(n.bits())?;
        if !n.bit(0) {
            return Err(CryptoError::malformed(
                "Paillier public key",
                "even modulus",
            ));
        }
        if super::prime::has_small_factor(&n) {
            return Err(CryptoError::malformed(
                "Paillier public key",
                "modulus has a small factor",
            ));
        }
        Self::from_modulus(n)
    }
}

impl PartialEq for PaillierPublicKey {
    fn eq(&self, other: &Self) -> bool {
        self.n == other.n
    }
}

impl Eq for PaillierPublicKey {}

impl fmt::Debug for PaillierPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PaillierPublicKey({} bits, {})",
            self.n.bits(),
            self.key_id
        )
    }
}

base64url_text_impls!(PaillierPublicKey, "a base64url-encoded Paillier public key");

fn check_modulus_size(bits: u64) -> Result<()> {
    if bits < u64::from(MIN_MODULUS_BITS) {
        return Err(CryptoError::unsupported(format!(
            "Paillier modulus below {MIN_MODULUS_BITS} bits"
        )));
    }
    if bits > u64::from(MAX_MODULUS_BITS) {
        return Err(CryptoError::unsupported(format!(
            "Paillier modulus above {MAX_MODULUS_BITS} bits"
        )));
    }
    Ok(())
}

/// A Paillier secret key: the primes `p > q` and the precomputed values of
/// CRT decryption.
///
/// Zeroised on drop (see the module's security model for the limits of
/// zeroisation with `num-bigint`), redacted in `Debug`.
///
/// # Secret byte layout (version 1)
///
/// magic `"LGPS"`, version `0x01`, then `p` and `q` (`p > q`), each as a
/// `u32` big-endian length and minimal big-endian bytes. Parsing checks
/// both are probable primes of equal size, far enough apart, with a
/// product of an accepted size.
pub struct PaillierSecretKey {
    public: PaillierPublicKey,
    p: SecretUint,
    q: SecretUint,
    p2: SecretUint,
    q2: SecretUint,
    /// `L_p(g^(p-1) mod p²)⁻¹ mod p`.
    hp: SecretUint,
    /// `L_q(g^(q-1) mod q²)⁻¹ mod q`.
    hq: SecretUint,
    /// `q⁻¹ mod p` for recombination.
    q_inv_p: SecretUint,
    /// `n⁻¹ mod φ(n)`: recovers the randomness `r` for the fault check.
    n_inv_phi: SecretUint,
}

/// `L_x(u) = (u - 1) / x`.
fn l_function(u: &BigUint, x: &BigUint) -> Result<BigUint> {
    if u.bits() == 0 {
        return Err(CryptoError::Internal {
            context: "Paillier L function of zero",
        });
    }
    Ok((u - 1u8) / x)
}

fn inverse(a: &BigUint, m: &BigUint, what: &'static str) -> Result<BigUint> {
    if m.bits() == 0 {
        return Err(CryptoError::Internal { context: what });
    }
    a.modinv(m).ok_or(CryptoError::Internal { context: what })
}

impl PaillierSecretKey {
    /// Generates a key with a [`DEFAULT_MODULUS_BITS`] modulus from the
    /// system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate() -> Result<Self> {
        Self::generate_with(&mut SystemRandom, DEFAULT_MODULUS_BITS)
    }

    /// Generates a key with a modulus of exactly `modulus_bits` bits, from
    /// `rng`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an odd size or one outside
    /// [`MIN_MODULUS_BITS`]..=[`MAX_MODULUS_BITS`];
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate_with(rng: &mut dyn SecureRandom, modulus_bits: u32) -> Result<Self> {
        check_modulus_size(u64::from(modulus_bits))?;
        Self::generate_inner(rng, modulus_bits)
    }

    /// Key generation without the size floor (tests only, for speed).
    #[cfg(test)]
    pub(crate) fn generate_unchecked_for_tests(
        rng: &mut dyn SecureRandom,
        modulus_bits: u32,
    ) -> Result<Self> {
        Self::generate_inner(rng, modulus_bits)
    }

    fn generate_inner(rng: &mut dyn SecureRandom, modulus_bits: u32) -> Result<Self> {
        if !modulus_bits.is_multiple_of(2) {
            return Err(CryptoError::unsupported(
                "Paillier modulus of an odd number of bits",
            ));
        }
        let half = u64::from(modulus_bits / 2);
        for _ in 0..MAX_KEY_ATTEMPTS {
            let a = generate_prime(rng, half)?;
            let b = generate_prime(rng, half)?;
            if let Ok(key) = Self::from_primes(a, b)
                && key.public.n.bits() == u64::from(modulus_bits)
            {
                return Ok(key);
            }
        }
        Err(CryptoError::Internal {
            context: "Paillier key generation did not converge",
        })
    }

    /// Builds a key from two primes (in either order) without size checks
    /// (tests only: published small examples).
    #[cfg(test)]
    pub(crate) fn from_primes_for_tests(a: &BigUint, b: &BigUint) -> Result<Self> {
        Self::from_primes(a.clone(), b.clone())
    }

    /// Builds a key from two distinct primes, checking the structural
    /// conditions (distance, `gcd(n, φ(n)) = 1`) but not primality.
    fn from_primes(a: BigUint, b: BigUint) -> Result<Self> {
        let (p, q) = if a > b { (a, b) } else { (b, a) };
        if p == q {
            return Err(CryptoError::malformed("Paillier secret key", "p = q"));
        }
        let half = p.bits();
        if half >= 2 * FACTOR_DISTANCE_SLACK && (&p - &q).bits() <= half - FACTOR_DISTANCE_SLACK {
            return Err(CryptoError::malformed(
                "Paillier secret key",
                "the factors are too close",
            ));
        }
        let n = &p * &q;
        let phi = (&p - 1u8) * (&q - 1u8);
        // gcd(n, φ) = 1 ⇔ n is invertible mod φ.
        let n_inv_phi = n
            .modinv(&phi)
            .ok_or_else(|| CryptoError::malformed("Paillier secret key", "gcd(n, φ(n)) ≠ 1"))?;
        let public = PaillierPublicKey::from_modulus(n)?;
        let g = &public.n + 1u8;
        let p2 = &p * &p;
        let q2 = &q * &q;
        let hp = inverse(
            &l_function(&g.modpow(&(&p - 1u8), &p2), &p)?,
            &p,
            "Paillier h_p",
        )?;
        let hq = inverse(
            &l_function(&g.modpow(&(&q - 1u8), &q2), &q)?,
            &q,
            "Paillier h_q",
        )?;
        let q_inv_p = inverse(&q, &p, "Paillier q⁻¹ mod p")?;
        let mut phi = phi;
        super::prime::wipe(&mut phi);
        Ok(Self {
            public,
            p: SecretUint::new(p),
            q: SecretUint::new(q),
            p2: SecretUint::new(p2),
            q2: SecretUint::new(q2),
            hp: SecretUint::new(hp),
            hq: SecretUint::new(hq),
            q_inv_p: SecretUint::new(q_inv_p),
            n_inv_phi: SecretUint::new(n_inv_phi),
        })
    }

    /// The public key.
    #[must_use]
    pub fn public_key(&self) -> &PaillierPublicKey {
        &self.public
    }

    /// Decrypts a valid ciphertext `c ∈ Z*_{n²}` to `m ∈ [0, n)` by CRT, then
    /// re-encrypts with the recovered randomness and compares (a fault in
    /// the CRT computation must never release a wrong plaintext).
    pub(crate) fn decrypt_residue(&self, c: &BigUint) -> Result<BigUint> {
        let p = self.p.get();
        let q = self.q.get();
        let mp = (l_function(&c.modpow(&(p - 1u8), self.p2.get()), p)? * self.hp.get()) % p;
        let mq = (l_function(&c.modpow(&(q - 1u8), self.q2.get()), q)? * self.hq.get()) % q;
        // m = mq + q·((mp - mq)·q⁻¹ mod p)
        let mq_mod_p = &mq % p;
        let diff = if mp >= mq_mod_p {
            &mp - &mq_mod_p
        } else {
            &mp + p - &mq_mod_p
        };
        let m = &mq + q * ((diff * self.q_inv_p.get()) % p);
        // Fault check: c mod n = rⁿ mod n, so r = (c mod n)^(n⁻¹ mod φ).
        let n = &self.public.n;
        let n2 = &self.public.n2;
        let r = (c % n).modpow(self.n_inv_phi.get(), n);
        let expected = ((&m * n + 1u8) % n2 * r.modpow(n, n2)) % n2;
        if &expected != c || &m >= n {
            return Err(CryptoError::Internal {
                context: "Paillier decryption fault check failed",
            });
        }
        Ok(m)
    }

    /// Raw decryption of a residue (tests only).
    #[cfg(test)]
    pub(crate) fn decrypt_raw_for_tests(&self, c: &BigUint) -> Result<BigUint> {
        self.decrypt_residue(c)
    }

    /// The larger prime factor (tests only).
    #[cfg(test)]
    pub(crate) fn prime_p_for_tests(&self) -> BigUint {
        self.p.get().clone()
    }

    /// A copy whose CRT constant `h_p` is corrupted (tests only).
    #[cfg(test)]
    pub(crate) fn with_corrupted_crt_for_tests(&self) -> Self {
        let p = self.p.get();
        Self {
            public: self.public.clone(),
            p: self.p.clone(),
            q: self.q.clone(),
            p2: self.p2.clone(),
            q2: self.q2.clone(),
            hp: SecretUint::new((self.hp.get() + 1u8) % p),
            hq: self.hq.clone(),
            q_inv_p: self.q_inv_p.clone(),
            n_inv_phi: self.n_inv_phi.clone(),
        }
    }

    /// Textbook λ = lcm(p-1, q-1) and μ = L(g^λ mod n²)⁻¹ mod n for an
    /// arbitrary generator `g` (tests only: published examples use
    /// `g ≠ n + 1`).
    #[cfg(test)]
    pub(crate) fn textbook_lambda_mu_for_tests(&self, g: &BigUint) -> Result<(BigUint, BigUint)> {
        let a = self.p.get() - 1u8;
        let b = self.q.get() - 1u8;
        let (mut x, mut y) = (a.clone(), b.clone());
        while y.bits() != 0 {
            let t = &x % &y;
            x = y;
            y = t;
        }
        let lambda = a * b / x;
        let n = &self.public.n;
        let mu = inverse(
            &l_function(&g.modpow(&lambda, &self.public.n2), n)?,
            n,
            "textbook μ",
        )?;
        Ok((lambda, mu))
    }

    /// Textbook decryption with generator `g` (tests only).
    #[cfg(test)]
    pub(crate) fn textbook_decrypt_for_tests(&self, g: &BigUint, c: &BigUint) -> Result<BigUint> {
        let (lambda, mu) = self.textbook_lambda_mu_for_tests(g)?;
        let n = &self.public.n;
        Ok(l_function(&c.modpow(&lambda, &self.public.n2), n)? * mu % n)
    }

    /// The secret encoding (see the type documentation). Whoever holds it
    /// can decrypt.
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] if a factor does not fit its length
    /// prefix (not reachable for keys of an accepted size).
    pub fn to_secret_bytes(&self) -> Result<SecretBytes> {
        let mut out = zeroize::Zeroizing::new(Vec::new());
        out.extend_from_slice(&SECRET_KEY_MAGIC);
        out.push(PAILLIER_FORMAT_VERSION);
        let pb = zeroize::Zeroizing::new(self.p.get().to_bytes_be());
        let qb = zeroize::Zeroizing::new(self.q.get().to_bytes_be());
        put_bytes_u32(&mut out, &pb)?;
        put_bytes_u32(&mut out, &qb)?;
        Ok(SecretBytes::from_slice(&out))
    }

    /// Parses [`PaillierSecretKey::to_secret_bytes`], checking primality of
    /// both factors with the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, composite or unequal
    /// factors, `p ≤ q`, or factors too close; [`CryptoError::Unsupported`]
    /// for a modulus size outside the accepted range;
    /// [`CryptoError::UnsupportedVersion`];
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "Paillier secret key";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SECRET_KEY_MAGIC, PAILLIER_FORMAT_VERSION)?;
        let max = (MAX_MODULUS_BITS as usize).div_ceil(16) + 1;
        let pb = r.bytes_u32(max)?;
        let qb = r.bytes_u32(max)?;
        r.finish()?;
        if pb.first().is_none_or(|&b| b == 0) || qb.first().is_none_or(|&b| b == 0) {
            return Err(CryptoError::malformed(WHAT, "factor not minimally encoded"));
        }
        let p = SecretUint::new(BigUint::from_bytes_be(pb));
        let q = SecretUint::new(BigUint::from_bytes_be(qb));
        if p.get() <= q.get() {
            return Err(CryptoError::malformed(
                WHAT,
                "factors must be stored as p > q",
            ));
        }
        if p.get().bits() != q.get().bits() {
            return Err(CryptoError::malformed(WHAT, "factors of unequal size"));
        }
        check_modulus_size(p.get().bits() + q.get().bits())?;
        let mut rng = SystemRandom;
        for f in [&p, &q] {
            if !is_probable_prime(f.get(), PARSE_ROUNDS, &mut rng)? {
                return Err(CryptoError::malformed(WHAT, "a factor is not prime"));
            }
        }
        Self::from_primes(p.get().clone(), q.get().clone())
    }
}

impl Clone for PaillierSecretKey {
    fn clone(&self) -> Self {
        Self {
            public: self.public.clone(),
            p: self.p.clone(),
            q: self.q.clone(),
            p2: self.p2.clone(),
            q2: self.q2.clone(),
            hp: self.hp.clone(),
            hq: self.hq.clone(),
            q_inv_p: self.q_inv_p.clone(),
            n_inv_phi: self.n_inv_phi.clone(),
        }
    }
}

impl fmt::Debug for PaillierSecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PaillierSecretKey({} bits, {}, redacted)",
            self.public.n.bits(),
            self.public.key_id
        )
    }
}
