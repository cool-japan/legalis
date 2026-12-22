//! An in-process n-party harness for additive-sharing MPC with Beaver
//! multiplication and comparison by bit decomposition.

use std::collections::BTreeMap;
use std::fmt;

use zeroize::Zeroize;

use super::additive::{BeaverTripleShare, TrustedDealer, split_additive_with};
use super::field::FieldElement;
use crate::error::{CryptoError, Result};

const WHAT: &str = "MPC session";

/// Bit length of the values [`MpcSession::less_than`] compares.
pub const COMPARISON_BITS: u32 = 64;
/// Statistical security parameter of the comparison mask: the opened
/// masked value is within statistical distance `2^-(κ-1)` of uniform.
pub const COMPARISON_STATISTICAL_BITS: u32 = 128;

/// A handle to a value secret-shared among the parties of one
/// [`MpcSession`]. It holds no share; each party keeps its own share of
/// the value under this handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SharedValue {
    session: u64,
    id: u32,
}

/// One party's private state: its additive share of every value.
struct Party {
    shares: BTreeMap<u32, FieldElement>,
}

impl Drop for Party {
    fn drop(&mut self) {
        for v in self.shares.values_mut() {
            v.zeroize();
        }
    }
}

/// A simulated n-party computation in one process, in the **semi-honest
/// model with a trusted dealer**.
///
/// Each simulated party holds only its own additive shares; every value a
/// party learns from another goes through an explicit opening (each party
/// broadcasts its share of a value, and the shares are summed). The only
/// values opened are those the protocols open by design: the
/// Beaver-masked differences `x − a`, `y − b` of each multiplication, the
/// statistically masked value of each comparison, and what the caller opens
/// with [`MpcSession::open`].
///
/// * Linear operations ([`add`](MpcSession::add), [`sub`](MpcSession::sub),
///   [`add_public`](MpcSession::add_public),
///   [`mul_public`](MpcSession::mul_public), [`sum`](MpcSession::sum)) are
///   local.
/// * [`mul`](MpcSession::mul) consumes one fresh Beaver triple from the
///   dealer.
/// * [`less_than`](MpcSession::less_than) compares values in
///   `[0, 2^64)` by the Catrina–de Hoogh bit-decomposition method: mask
///   `z = x − y + 2⁶⁴` with dealer-provided random bits and a 128-bit
///   random high part, open, compare the public low bits with the shared
///   random bits (`BitLT`, 2 multiplications per bit), and derive the top
///   bit of `z` linearly. It costs up to 128 triples.
///
/// It is a correctness and protocol harness: messages are function calls,
/// not network traffic, and a real deployment needs authenticated channels
/// between the parties and an independent dealer.
///
/// # Example
///
/// ```
/// use legalis_crypto::sharing::MpcSession;
///
/// let mut mpc = MpcSession::new(3)?;
/// let salary_a = mpc.input_u64(0, 52_000)?;
/// let salary_b = mpc.input_u64(1, 61_000)?;
/// let salary_c = mpc.input_u64(2, 58_500)?;
///
/// let total = mpc.sum(&[salary_a, salary_b, salary_c])?;
/// assert_eq!(mpc.open(total)?.to_u128()?, 171_500);
///
/// let a_below_b = mpc.less_than(salary_a, salary_b)?;
/// assert_eq!(mpc.open(a_below_b)?.to_u128()?, 1);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct MpcSession {
    id: u64,
    dealer: TrustedDealer,
    parties: Vec<Party>,
    next: u32,
    triples_used: u64,
}

impl MpcSession {
    /// A session of `parties` parties with a dealer on the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless `2 ≤ parties ≤ MAX_PARTIES`;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn new(parties: u8) -> Result<Self> {
        Self::with_dealer(TrustedDealer::new(parties)?)
    }

    /// A session with the given dealer (which fixes the number of parties).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn with_dealer(mut dealer: TrustedDealer) -> Result<Self> {
        let mut id = [0u8; 8];
        dealer.rng().fill_bytes(&mut id)?;
        let parties = (0..dealer.parties())
            .map(|_| Party {
                shares: BTreeMap::new(),
            })
            .collect();
        Ok(Self {
            id: u64::from_be_bytes(id),
            dealer,
            parties,
            next: 0,
            triples_used: 0,
        })
    }

    /// The number of parties.
    #[must_use]
    pub fn parties(&self) -> u8 {
        self.dealer.parties()
    }

    /// Number of Beaver triples consumed so far.
    #[must_use]
    pub fn triples_used(&self) -> u64 {
        self.triples_used
    }

    fn fresh(&mut self) -> Result<SharedValue> {
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| CryptoError::limit("MPC session values"))?;
        Ok(SharedValue {
            session: self.id,
            id,
        })
    }

    fn check(&self, v: SharedValue) -> Result<()> {
        if v.session != self.id || !self.parties.iter().all(|p| p.shares.contains_key(&v.id)) {
            return Err(CryptoError::malformed(
                WHAT,
                "value handle not from this session",
            ));
        }
        Ok(())
    }

    fn share_of(&self, party: usize, v: SharedValue) -> Result<FieldElement> {
        self.parties
            .get(party)
            .and_then(|p| p.shares.get(&v.id))
            .copied()
            .ok_or_else(|| CryptoError::malformed(WHAT, "value handle not from this session"))
    }

    /// Stores `shares[i]` at party `i` under a new handle.
    fn store(&mut self, shares: Vec<FieldElement>) -> Result<SharedValue> {
        if shares.len() != self.parties.len() {
            return Err(CryptoError::Internal {
                context: "MPC share count",
            });
        }
        let h = self.fresh()?;
        for (p, s) in self.parties.iter_mut().zip(shares) {
            p.shares.insert(h.id, s);
        }
        Ok(h)
    }

    /// A party's share (tests only).
    #[cfg(test)]
    pub(crate) fn party_share_for_tests(
        &self,
        party: usize,
        v: SharedValue,
    ) -> Result<FieldElement> {
        self.share_of(party, v)
    }

    /// Party `owner` secret-shares its private input `value`: it draws `n − 1`
    /// random shares, keeps the difference and sends one share to each
    /// other party.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an unknown party;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn input(&mut self, owner: u8, value: FieldElement) -> Result<SharedValue> {
        if owner >= self.parties() {
            return Err(CryptoError::malformed(WHAT, "no such party"));
        }
        // The owner's randomness is simulated by the session generator.
        let parties = self.parties();
        let shares = split_additive_with(self.dealer.rng(), value, parties)?;
        self.store(shares)
    }

    /// [`MpcSession::input`] of an unsigned 64-bit integer (the range that
    /// [`MpcSession::less_than`] compares).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::input`].
    pub fn input_u64(&mut self, owner: u8, value: u64) -> Result<SharedValue> {
        self.input(owner, FieldElement::from_u64(value))
    }

    /// Each party applies `f` to its own shares.
    fn local(
        &mut self,
        inputs: &[SharedValue],
        f: impl Fn(usize, &[FieldElement]) -> FieldElement,
    ) -> Result<SharedValue> {
        for &v in inputs {
            self.check(v)?;
        }
        let mut out = Vec::with_capacity(self.parties.len());
        for p in 0..self.parties.len() {
            let mine: Vec<FieldElement> = inputs
                .iter()
                .map(|&v| self.share_of(p, v))
                .collect::<Result<_>>()?;
            out.push(f(p, &mine));
        }
        self.store(out)
    }

    /// `a + b` (local).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a handle of another session.
    pub fn add(&mut self, a: SharedValue, b: SharedValue) -> Result<SharedValue> {
        self.local(&[a, b], |_, s| s[0] + s[1])
    }

    /// `a − b` (local).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::add`].
    pub fn sub(&mut self, a: SharedValue, b: SharedValue) -> Result<SharedValue> {
        self.local(&[a, b], |_, s| s[0] - s[1])
    }

    /// `a + k` for a public `k` (party 0 adds it).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::add`].
    pub fn add_public(&mut self, a: SharedValue, k: FieldElement) -> Result<SharedValue> {
        self.local(&[a], |p, s| if p == 0 { s[0] + k } else { s[0] })
    }

    /// `k · a` for a public `k` (local).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::add`].
    pub fn mul_public(&mut self, a: SharedValue, k: FieldElement) -> Result<SharedValue> {
        self.local(&[a], |_, s| s[0] * k)
    }

    /// The sum of several values (local).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an empty slice or a foreign handle.
    pub fn sum(&mut self, values: &[SharedValue]) -> Result<SharedValue> {
        if values.is_empty() {
            return Err(CryptoError::malformed(WHAT, "empty sum"));
        }
        self.local(values, |_, s| {
            s.iter().fold(FieldElement::zero(), |acc, &x| acc + x)
        })
    }

    /// Every party broadcasts its share of each value; the shares are
    /// summed. Returns the opened values.
    fn open_many(&self, values: &[SharedValue]) -> Result<Vec<FieldElement>> {
        values
            .iter()
            .map(|&v| {
                self.check(v)?;
                (0..self.parties.len()).try_fold(FieldElement::zero(), |acc, p| {
                    Ok(acc + self.share_of(p, v)?)
                })
            })
            .collect()
    }

    /// Opens a value to every party.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a handle of another session.
    pub fn open(&self, v: SharedValue) -> Result<FieldElement> {
        self.open_many(&[v])?.pop().ok_or(CryptoError::Internal {
            context: "MPC open",
        })
    }

    /// `a · b` with one Beaver triple: the parties open `d = a − t.a` and
    /// `e = b − t.b`, then party `i` holds
    /// `t.c_i + d·t.b_i + e·t.a_i (+ d·e for party 0)`.
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::add`]; [`CryptoError::RandomnessUnavailable`].
    pub fn mul(&mut self, a: SharedValue, b: SharedValue) -> Result<SharedValue> {
        self.check(a)?;
        self.check(b)?;
        let triple = self.dealer.triple()?;
        self.triples_used += 1;
        self.mul_with(a, b, triple)
    }

    fn mul_with(
        &mut self,
        a: SharedValue,
        b: SharedValue,
        triple: Vec<BeaverTripleShare>,
    ) -> Result<SharedValue> {
        // Round 1: each party masks its shares with its triple share.
        let mut d_shares = Vec::with_capacity(triple.len());
        let mut e_shares = Vec::with_capacity(triple.len());
        for (p, t) in triple.iter().enumerate() {
            if usize::from(t.party()) != p {
                return Err(CryptoError::Internal {
                    context: "triple share order",
                });
            }
            d_shares.push(self.share_of(p, a)? - t.a);
            e_shares.push(self.share_of(p, b)? - t.b);
        }
        // Broadcast and open d and e.
        let d = d_shares
            .iter()
            .fold(FieldElement::zero(), |acc, &x| acc + x);
        let e = e_shares
            .iter()
            .fold(FieldElement::zero(), |acc, &x| acc + x);
        // Round 2: local recombination; the triple is consumed here.
        let out: Vec<FieldElement> = triple
            .into_iter()
            .enumerate()
            .map(|(p, t)| {
                let z = t.c + d * t.b + e * t.a;
                if p == 0 { z + d * e } else { z }
            })
            .collect();
        self.store(out)
    }

    /// The product of several values (one triple per multiplication).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::mul`]; [`CryptoError::Malformed`] for an empty
    /// slice.
    pub fn product(&mut self, values: &[SharedValue]) -> Result<SharedValue> {
        let (&first, rest) = values
            .split_first()
            .ok_or_else(|| CryptoError::malformed(WHAT, "empty product"))?;
        self.check(first)?;
        rest.iter().try_fold(first, |acc, &v| self.mul(acc, v))
    }

    fn constant(&mut self, k: FieldElement) -> Result<SharedValue> {
        let n = self.parties.len();
        let shares = (0..n)
            .map(|p| if p == 0 { k } else { FieldElement::zero() })
            .collect();
        self.store(shares)
    }

    /// `[x < y]` (1 or 0, shared) for `x, y ∈ [0, 2⁶⁴)`.
    ///
    /// The inputs must lie in `[0, 2⁶⁴)` — values from
    /// [`MpcSession::input_u64`] do; results of arithmetic may not, and for
    /// them the output is meaningless (the harness cannot check secret
    /// values).
    ///
    /// # Errors
    ///
    /// As for [`MpcSession::mul`].
    pub fn less_than(&mut self, x: SharedValue, y: SharedValue) -> Result<SharedValue> {
        let ge = self.greater_or_equal(x, y)?;
        let neg = self.mul_public(ge, -FieldElement::one())?;
        self.add_public(neg, FieldElement::one())
    }

    /// `[a ≥ b]` = bit 64 of `z = a − b + 2⁶⁴ ∈ [1, 2⁶⁵)`.
    fn greater_or_equal(&mut self, a: SharedValue, b: SharedValue) -> Result<SharedValue> {
        let k = COMPARISON_BITS;
        let diff = self.sub(a, b)?;
        let z = self.add_public(diff, FieldElement::pow2(k))?;
        // Dealer randomness: bits r_0..r_{k-1} and a high part of κ bits.
        let mut bit_handles = Vec::with_capacity(k as usize);
        for _ in 0..k {
            let shares = self.dealer.random_bit()?;
            bit_handles.push(self.store(shares)?);
        }
        let high_shares = self.dealer.random_bounded(COMPARISON_STATISTICAL_BITS)?;
        let high = self.store(high_shares)?;
        // r' = Σ r_i 2^i, r = r_hi·2^k + r'.
        let mut low = self.constant(FieldElement::zero())?;
        for (i, &h) in bit_handles.iter().enumerate() {
            let term = self.mul_public(h, FieldElement::pow2(i as u32))?;
            low = self.add(low, term)?;
        }
        let high_scaled = self.mul_public(high, FieldElement::pow2(k))?;
        let r = self.add(high_scaled, low)?;
        // Open c = z + r (< 2^(k+1) + 2^(k+κ) < ℓ: no wrap-around).
        let masked = self.add(z, r)?;
        let c = self.open(masked)?;
        let c_bytes = c.to_bytes();
        let mut low_bytes = [0u8; 8];
        low_bytes.copy_from_slice(&c_bytes[..8]);
        let c_low = u64::from_le_bytes(low_bytes); // c mod 2^64
        // u = [c_low < r'].
        let u = self.bit_less_than(c_low, &bit_handles)?;
        // z mod 2^k = c_low − r' + u·2^k.
        let u_scaled = self.mul_public(u, FieldElement::pow2(k))?;
        let neg_low = self.mul_public(low, -FieldElement::one())?;
        let tmp = self.add(neg_low, u_scaled)?;
        let z_mod = self.add_public(tmp, FieldElement::from_u64(c_low))?;
        // bit_k(z) = (z − z mod 2^k) / 2^k.
        let top = self.sub(z, z_mod)?;
        let inv = FieldElement::pow2(k)
            .invert()
            .ok_or(CryptoError::Internal {
                context: "2^k not invertible",
            })?;
        self.mul_public(top, inv)
    }

    /// `[a < b]` for a public `a` and `b = Σ b_i 2^i` given by shared bits
    /// (least significant first): scanning from the top bit,
    /// `result = Σ_i (∏_{j>i} [a_j = b_j]) · [a_i < b_i]`.
    fn bit_less_than(&mut self, a: u64, bits: &[SharedValue]) -> Result<SharedValue> {
        let mut result: Option<SharedValue> = None;
        // None stands for the public prefix value 1.
        let mut prefix_eq: Option<SharedValue> = None;
        for (i, &b) in bits.iter().enumerate().rev() {
            let a_i = (a >> i) & 1 == 1;
            // [a_i < b_i] = (1 − a_i)·b_i; [a_i = b_i] = a_i ? b_i : 1 − b_i.
            if !a_i {
                let term = match prefix_eq {
                    None => b,
                    Some(p) => self.mul(p, b)?,
                };
                result = Some(match result {
                    None => term,
                    Some(r) => self.add(r, term)?,
                });
            }
            let eq_i = if a_i {
                b
            } else {
                let neg = self.mul_public(b, -FieldElement::one())?;
                self.add_public(neg, FieldElement::one())?
            };
            if i > 0 {
                prefix_eq = Some(match prefix_eq {
                    None => eq_i,
                    Some(p) => self.mul(p, eq_i)?,
                });
            }
        }
        match result {
            Some(r) => Ok(r),
            None => self.constant(FieldElement::zero()),
        }
    }
}

impl fmt::Debug for MpcSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MpcSession({} parties, {} values, {} triples used)",
            self.parties.len(),
            self.next,
            self.triples_used
        )
    }
}
