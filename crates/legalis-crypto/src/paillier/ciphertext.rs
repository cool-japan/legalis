//! Ciphertexts, the homomorphic operations and plaintext decoding.

use std::fmt;

use num_bigint::{BigInt, BigUint, Sign};

use super::keys::{PAILLIER_FORMAT_VERSION, PaillierPublicKey, PaillierSecretKey};
use super::prime::random_below;
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::sign::PublicKeyId;

/// Magic bytes of an encoded [`Ciphertext`]: `"LGPC"`.
pub const CIPHERTEXT_MAGIC: [u8; 4] = *b"LGPC";
/// Largest number of decimal places of a fixed-point amount.
pub const MAX_SCALE: u8 = 38;

const WHAT: &str = "Paillier ciphertext";

/// A Paillier ciphertext with its public bookkeeping: the id of the key it
/// was made under, the fixed-point scale of its plaintext, and a **public
/// bound** `B` on the absolute value of its plaintext.
///
/// The bound is set from the plaintext *type* at encryption (`2⁶³` for an
/// `i64`, `2¹²⁷` for an `i128` or a fixed-point amount — never from the
/// value, which would leak its size) and updated by every operation
/// (`B₁ + B₂` for a sum, `B + |k|` for adding `k`, `B·|k|` for
/// multiplying by `k`). Decryption refuses a ciphertext whose bound reaches
/// `n / 2`, where the signed decoding could have wrapped the modulus, and a
/// plaintext above its bound.
///
/// # Byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGPC"`, version `0x01` | 5 |
/// | key id ([`PaillierPublicKey::key_id`]) | 32 |
/// | scale (decimal places, 0 for integers) | 1 |
/// | `u16` length and minimal big-endian bound (empty for 0) | 2 + b |
/// | `c`, big-endian, fixed length [`PaillierPublicKey::ciphertext_len`] | ⌈bits(n²)/8⌉ |
///
/// Parsing ([`Ciphertext::from_bytes`]) takes the public key and checks the
/// key id, `0 < c < n²`, `gcd(c, n) = 1` and `B < n`.
#[derive(Clone, PartialEq, Eq)]
pub struct Ciphertext {
    key_id: PublicKeyId,
    scale: u8,
    bound: BigUint,
    c: BigUint,
    /// Byte length of the `c` field (that of `n²`).
    c_width: usize,
}

impl Ciphertext {
    /// The id of the key the ciphertext was made under.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.key_id
    }

    /// Decimal places of the plaintext (0 for integers).
    #[must_use]
    pub fn scale(&self) -> u8 {
        self.scale
    }

    /// The public bound on `|plaintext|`, as minimal big-endian bytes.
    #[must_use]
    pub fn bound_bytes(&self) -> Vec<u8> {
        if self.bound.bits() == 0 {
            Vec::new()
        } else {
            self.bound.to_bytes_be()
        }
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let bound = self.bound_bytes();
        let cb = self.c.to_bytes_be();
        // c < n² was checked on every way in; `width` is its byte length.
        let width = self.width();
        let mut out = Vec::with_capacity(40 + bound.len() + width);
        out.extend_from_slice(&CIPHERTEXT_MAGIC);
        out.push(PAILLIER_FORMAT_VERSION);
        out.extend_from_slice(self.key_id.as_bytes());
        out.push(self.scale);
        out.extend_from_slice(&(bound.len() as u16).to_be_bytes());
        out.extend_from_slice(&bound);
        out.extend(std::iter::repeat_n(0u8, width.saturating_sub(cb.len())));
        out.extend_from_slice(&cb);
        out
    }

    fn width(&self) -> usize {
        self.c_width
    }

    /// Parses the encoded form of a ciphertext under `key`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, a ciphertext made
    /// under another key, `c` outside `Z*_{n²}`, a bound of `n` or more, or
    /// a scale above [`MAX_SCALE`]; [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(key: &PaillierPublicKey, bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&CIPHERTEXT_MAGIC, PAILLIER_FORMAT_VERSION)?;
        let key_id = PublicKeyId::from_bytes(r.array()?);
        if key_id != key.key_id {
            return Err(CryptoError::malformed(WHAT, "made under another key"));
        }
        let scale = r.u8()?;
        if scale > MAX_SCALE {
            return Err(CryptoError::malformed(WHAT, "scale too large"));
        }
        let bound_len = usize::from(r.u16()?);
        let bound_bytes = r.take(bound_len)?;
        if bound_bytes.first() == Some(&0) {
            return Err(CryptoError::malformed(WHAT, "bound not minimally encoded"));
        }
        let bound = BigUint::from_bytes_be(bound_bytes);
        if bound >= key.n {
            return Err(CryptoError::malformed(WHAT, "bound not below n"));
        }
        let c = BigUint::from_bytes_be(r.take(key.ciphertext_len())?);
        r.finish()?;
        check_residue(key, &c)?;
        Ok(Self {
            key_id,
            scale,
            bound,
            c,
            c_width: key.ciphertext_len(),
        })
    }

    /// The residue `c` (tests only).
    #[cfg(test)]
    pub(crate) fn value_for_tests(&self) -> &BigUint {
        &self.c
    }

    /// A copy with another bound (tests only).
    #[cfg(test)]
    pub(crate) fn with_bound_for_tests(&self, bound: &BigUint) -> Self {
        Self {
            bound: bound.clone(),
            ..self.clone()
        }
    }
}

impl fmt::Debug for Ciphertext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Ciphertext(key {}, scale {}, bound {} bits)",
            self.key_id,
            self.scale,
            self.bound.bits()
        )
    }
}

/// `0 < c < n²` and `gcd(c, n) = 1`.
fn check_residue(key: &PaillierPublicKey, c: &BigUint) -> Result<()> {
    if c.bits() == 0 || c >= &key.n2 {
        return Err(CryptoError::malformed(WHAT, "c outside [1, n²)"));
    }
    let c_mod_n = c % &key.n;
    if c_mod_n.bits() == 0 || c_mod_n.modinv(&key.n).is_none() {
        return Err(CryptoError::malformed(WHAT, "c not coprime to n"));
    }
    Ok(())
}

/// A decrypted value: an integer (scale 0) or a fixed-point amount with
/// `scale` decimal places (the integer counts units of `10^-scale`).
#[derive(Clone, PartialEq, Eq)]
pub struct Plaintext {
    value: BigInt,
    scale: u8,
}

impl Plaintext {
    /// Decimal places (0 for integers).
    #[must_use]
    pub fn scale(&self) -> u8 {
        self.scale
    }

    /// The value as an `i64` (in units of `10^-scale`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when it does not fit.
    pub fn to_i64(&self) -> Result<i64> {
        i64::try_from(&self.value).map_err(|_| CryptoError::limit("plaintext does not fit an i64"))
    }

    /// The value as an `i128` (in units of `10^-scale`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when it does not fit.
    pub fn to_i128(&self) -> Result<i128> {
        i128::try_from(&self.value)
            .map_err(|_| CryptoError::limit("plaintext does not fit an i128"))
    }

    /// The exact decimal text, with `scale` digits after the point
    /// (`"-0.05"`, `"370.35"`, `"-700"`).
    #[must_use]
    pub fn to_decimal_string(&self) -> String {
        let digits = self.value.magnitude().to_str_radix(10);
        let negative = self.value.sign() == Sign::Minus;
        let scale = usize::from(self.scale);
        let mut out = String::with_capacity(digits.len() + scale + 3);
        if negative {
            out.push('-');
        }
        if scale == 0 {
            out.push_str(&digits);
        } else if digits.len() > scale {
            let (int, frac) = digits.split_at(digits.len() - scale);
            out.push_str(int);
            out.push('.');
            out.push_str(frac);
        } else {
            out.push_str("0.");
            out.extend(std::iter::repeat_n('0', scale - digits.len()));
            out.push_str(&digits);
        }
        out
    }
}

impl fmt::Display for Plaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_decimal_string())
    }
}

/// Redacted: a plaintext is a decrypted secret (an aggregated salary, a
/// count), so `{:?}` in a log line or an error context does not show it.
/// The value is available only through calls a caller makes on purpose:
/// `Display`, [`Plaintext::to_decimal_string`], [`Plaintext::to_i64`] and
/// [`Plaintext::to_i128`].
impl fmt::Debug for Plaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Plaintext(scale = {}, redacted)", self.scale)
    }
}

fn magnitude_i128(k: i128) -> BigUint {
    BigUint::from(k.unsigned_abs())
}

impl PaillierPublicKey {
    /// `v mod n` for a signed `v` with `|v| < n`.
    fn encode_signed(&self, v: &BigInt) -> BigUint {
        let mag = v.magnitude() % &self.n;
        if v.sign() == Sign::Minus && mag.bits() != 0 {
            &self.n - mag
        } else {
            mag
        }
    }

    /// A random unit `r ∈ Z*_n`.
    fn random_unit(&self, rng: &mut dyn SecureRandom) -> Result<BigUint> {
        for _ in 0..128 {
            let r = random_below(rng, &self.n)?;
            if r.bits() != 0 && r.modinv(&self.n).is_some() {
                return Ok(r);
            }
        }
        Err(CryptoError::Internal {
            context: "no unit found mod n: the random generator is not working",
        })
    }

    /// `(1 + m·n) · rⁿ mod n²`.
    fn encrypt_residue(&self, m: &BigUint, r: &BigUint) -> BigUint {
        let gm = (m * &self.n + 1u8) % &self.n2;
        (gm * r.modpow(&self.n, &self.n2)) % &self.n2
    }

    /// Raw encryption with a chosen `r` (tests only: known answers).
    #[cfg(test)]
    pub(crate) fn encrypt_raw_for_tests(&self, m: &BigUint, r: &BigUint) -> Result<BigUint> {
        if m >= &self.n || r.modinv(&self.n).is_none() {
            return Err(CryptoError::malformed(WHAT, "bad raw input"));
        }
        Ok(self.encrypt_residue(m, r))
    }

    fn encrypt_signed(
        &self,
        rng: &mut dyn SecureRandom,
        v: &BigInt,
        bound: BigUint,
        scale: u8,
    ) -> Result<Ciphertext> {
        if scale > MAX_SCALE {
            return Err(CryptoError::malformed(WHAT, "scale too large"));
        }
        if bound >= self.n {
            return Err(CryptoError::limit(
                "plaintext type does not fit this modulus",
            ));
        }
        let m = self.encode_signed(v);
        let r = self.random_unit(rng)?;
        let c = self.encrypt_residue(&m, &r);
        let mut r = r;
        super::prime::wipe(&mut r);
        Ok(self.wrap(scale, bound, c))
    }

    fn wrap(&self, scale: u8, bound: BigUint, c: BigUint) -> Ciphertext {
        Ciphertext {
            key_id: self.key_id,
            scale,
            bound,
            c,
            c_width: self.ciphertext_len(),
        }
    }

    /// Encrypts an `i64` (bound `2⁶³`) with the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn encrypt_i64(&self, v: i64) -> Result<Ciphertext> {
        self.encrypt_i64_with(&mut SystemRandom, v)
    }

    /// As [`PaillierPublicKey::encrypt_i64`], drawing `r` from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::encrypt_i64`].
    pub fn encrypt_i64_with(&self, rng: &mut dyn SecureRandom, v: i64) -> Result<Ciphertext> {
        self.encrypt_signed(rng, &BigInt::from(v), BigUint::from(1u8) << 63u8, 0)
    }

    /// Encrypts an `i128` (bound `2¹²⁷`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn encrypt_i128(&self, v: i128) -> Result<Ciphertext> {
        self.encrypt_i128_with(&mut SystemRandom, v)
    }

    /// As [`PaillierPublicKey::encrypt_i128`], drawing `r` from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::encrypt_i128`].
    pub fn encrypt_i128_with(&self, rng: &mut dyn SecureRandom, v: i128) -> Result<Ciphertext> {
        self.encrypt_signed(rng, &BigInt::from(v), BigUint::from(1u8) << 127u8, 0)
    }

    /// Encrypts the fixed-point amount `units · 10^-scale` (bound `2¹²⁷`
    /// units). `encrypt_fixed(12_345, 2)` is `123.45`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a scale above [`MAX_SCALE`];
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn encrypt_fixed(&self, units: i128, scale: u8) -> Result<Ciphertext> {
        self.encrypt_fixed_with(&mut SystemRandom, units, scale)
    }

    /// As [`PaillierPublicKey::encrypt_fixed`], drawing `r` from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::encrypt_fixed`].
    pub fn encrypt_fixed_with(
        &self,
        rng: &mut dyn SecureRandom,
        units: i128,
        scale: u8,
    ) -> Result<Ciphertext> {
        self.encrypt_signed(
            rng,
            &BigInt::from(units),
            BigUint::from(1u8) << 127u8,
            scale,
        )
    }

    fn check_own(&self, c: &Ciphertext) -> Result<()> {
        if c.key_id != self.key_id {
            return Err(CryptoError::malformed(WHAT, "made under another key"));
        }
        Ok(())
    }

    fn checked_bound(&self, bound: BigUint) -> Result<BigUint> {
        if bound >= self.n {
            Err(CryptoError::limit(
                "Paillier plaintext bound would reach n: the result could not be decrypted",
            ))
        } else {
            Ok(bound)
        }
    }

    /// `Enc(a + b)`: the product of the ciphertexts. Both must have the same
    /// scale.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a ciphertext under another key or
    /// mismatched scales; [`CryptoError::LimitExceeded`] when the bound
    /// would reach `n`.
    pub fn add(&self, a: &Ciphertext, b: &Ciphertext) -> Result<Ciphertext> {
        self.check_own(a)?;
        self.check_own(b)?;
        if a.scale != b.scale {
            return Err(CryptoError::malformed(
                WHAT,
                "cannot add amounts of different scales",
            ));
        }
        let bound = self.checked_bound(&a.bound + &b.bound)?;
        Ok(self.wrap(a.scale, bound, (&a.c * &b.c) % &self.n2))
    }

    /// `Enc(a + k)` for a public `k` (in units of the ciphertext's scale).
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::add`].
    pub fn add_i128(&self, a: &Ciphertext, k: i128) -> Result<Ciphertext> {
        self.check_own(a)?;
        let bound = self.checked_bound(&a.bound + magnitude_i128(k))?;
        let km = self.encode_signed(&BigInt::from(k));
        let gk = (km * &self.n + 1u8) % &self.n2;
        Ok(self.wrap(a.scale, bound, (&a.c * gk) % &self.n2))
    }

    /// `Enc(k · a)` for a public integer `k` (the scale is kept).
    ///
    /// The result is not re-randomised: when `k` and the input are known,
    /// so is the output. Call [`PaillierPublicKey::rerandomize`] before
    /// publishing a result whose provenance must be hidden.
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::add`].
    pub fn mul_i128(&self, a: &Ciphertext, k: i128) -> Result<Ciphertext> {
        self.check_own(a)?;
        let bound = self.checked_bound(&a.bound * magnitude_i128(k))?;
        let e = self.encode_signed(&BigInt::from(k));
        Ok(self.wrap(a.scale, bound, a.c.modpow(&e, &self.n2)))
    }

    /// A fresh-looking encryption of the same plaintext: `c · rⁿ mod n²`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a ciphertext under another key;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn rerandomize(&self, a: &Ciphertext) -> Result<Ciphertext> {
        self.rerandomize_with(&mut SystemRandom, a)
    }

    /// As [`PaillierPublicKey::rerandomize`], drawing `r` from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`PaillierPublicKey::rerandomize`].
    pub fn rerandomize_with(
        &self,
        rng: &mut dyn SecureRandom,
        a: &Ciphertext,
    ) -> Result<Ciphertext> {
        self.check_own(a)?;
        let r = self.random_unit(rng)?;
        let c = (&a.c * r.modpow(&self.n, &self.n2)) % &self.n2;
        let mut r = r;
        super::prime::wipe(&mut r);
        Ok(self.wrap(a.scale, a.bound.clone(), c))
    }
}

impl PaillierSecretKey {
    /// Decrypts `c` and decodes the signed plaintext.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a ciphertext under another key;
    /// [`CryptoError::LimitExceeded`] when the ciphertext's bound reaches
    /// `n / 2` (the value may have wrapped the modulus);
    /// [`CryptoError::VerificationFailed`] when the decrypted value exceeds
    /// the ciphertext's bound (a tampered bound or ciphertext);
    /// [`CryptoError::Internal`] when the fault check fails.
    pub fn decrypt(&self, c: &Ciphertext) -> Result<Plaintext> {
        let pk = self.public_key();
        pk.check_own(c)?;
        if c.bound >= pk.half_n {
            return Err(CryptoError::limit(
                "Paillier plaintext bound reaches n/2: the result may have wrapped the modulus",
            ));
        }
        check_residue(pk, &c.c)?;
        let m = self.decrypt_residue(&c.c)?;
        let value = if m > pk.half_n {
            BigInt::from_biguint(Sign::Minus, &pk.n - &m)
        } else {
            BigInt::from(m)
        };
        if value.magnitude() > &c.bound {
            return Err(CryptoError::verification(
                "Paillier plaintext outside the ciphertext's bound",
            ));
        }
        Ok(Plaintext {
            value,
            scale: c.scale,
        })
    }
}
