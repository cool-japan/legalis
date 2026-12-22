//! Additive secret sharing over `Z/ℓ`, Beaver triples and the trusted
//! dealer that issues them.

use std::fmt;

use zeroize::Zeroize;

use super::field::FieldElement;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};

const WHAT: &str = "additive sharing";

/// Most parties of an additive sharing or an MPC session.
pub const MAX_PARTIES: u8 = 64;

fn check_parties(parties: u8) -> Result<()> {
    if !(2..=MAX_PARTIES).contains(&parties) {
        return Err(CryptoError::malformed(
            WHAT,
            "between 2 and MAX_PARTIES parties are required",
        ));
    }
    Ok(())
}

/// Splits `secret` into `parties` additive shares (`n − 1` uniformly
/// random elements and the difference), with the system CSPRNG. All `n`
/// shares are needed to reconstruct; any `n − 1` are uniformly random and
/// independent of the secret.
///
/// # Errors
///
/// [`CryptoError::Malformed`] unless `2 ≤ parties ≤ MAX_PARTIES`;
/// [`CryptoError::RandomnessUnavailable`].
pub fn split_additive(secret: FieldElement, parties: u8) -> Result<Vec<FieldElement>> {
    split_additive_with(&mut SystemRandom, secret, parties)
}

/// As [`split_additive`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`split_additive`].
pub fn split_additive_with(
    rng: &mut dyn SecureRandom,
    secret: FieldElement,
    parties: u8,
) -> Result<Vec<FieldElement>> {
    check_parties(parties)?;
    let mut out = Vec::with_capacity(usize::from(parties));
    let mut sum = FieldElement::zero();
    for _ in 1..parties {
        let r = FieldElement::random(rng)?;
        sum = sum + r;
        out.push(r);
    }
    out.push(secret - sum);
    Ok(out)
}

/// The sum of all additive shares.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an empty slice.
pub fn combine_additive(shares: &[FieldElement]) -> Result<FieldElement> {
    if shares.is_empty() {
        return Err(CryptoError::malformed(WHAT, "no shares"));
    }
    Ok(shares.iter().fold(FieldElement::zero(), |acc, &s| acc + s))
}

/// One party's share of a Beaver triple `(a, b, c = a·b)`.
///
/// Not `Clone`: a triple share is consumed by the one multiplication it
/// serves ([`super::MpcSession::mul`]), because reusing a triple for two
/// multiplications reveals the difference of the masked inputs.
/// Zeroised on drop, redacted in `Debug`.
pub struct BeaverTripleShare {
    party: u8,
    pub(crate) a: FieldElement,
    pub(crate) b: FieldElement,
    pub(crate) c: FieldElement,
}

impl BeaverTripleShare {
    /// The party this share belongs to (0-based).
    #[must_use]
    pub fn party(&self) -> u8 {
        self.party
    }

    /// Opens a whole triple (tests only).
    #[cfg(test)]
    pub(crate) fn open_for_tests(
        shares: Vec<BeaverTripleShare>,
    ) -> (FieldElement, FieldElement, FieldElement) {
        shares.iter().fold(
            (
                FieldElement::zero(),
                FieldElement::zero(),
                FieldElement::zero(),
            ),
            |(a, b, c), s| (a + s.a, b + s.b, c + s.c),
        )
    }
}

impl Drop for BeaverTripleShare {
    fn drop(&mut self) {
        self.a.zeroize();
        self.b.zeroize();
        self.c.zeroize();
    }
}

impl fmt::Debug for BeaverTripleShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BeaverTripleShare(party {}, redacted)", self.party)
    }
}

/// The trusted dealer of the preprocessing model: it generates correlated
/// randomness (Beaver triples, random bits, bounded random masks) and hands
/// each party only its own additive share.
///
/// The dealer sees every value it generates, so it must be trusted not to
/// collude with any party and not to deviate. In a deployment it never
/// sees the parties' inputs; the in-process [`super::MpcSession`] also
/// draws the simulated parties' input-sharing randomness from the dealer's
/// generator, which is acceptable only because every party runs in the
/// same process.
pub struct TrustedDealer {
    parties: u8,
    rng: Box<dyn SecureRandom>,
    triples_issued: u64,
}

impl TrustedDealer {
    /// A dealer for `parties` parties using the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless `2 ≤ parties ≤ MAX_PARTIES`.
    pub fn new(parties: u8) -> Result<Self> {
        Self::with_rng(parties, Box::new(SystemRandom))
    }

    /// A dealer drawing its randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`TrustedDealer::new`].
    pub fn with_rng(parties: u8, rng: Box<dyn SecureRandom>) -> Result<Self> {
        check_parties(parties)?;
        Ok(Self {
            parties,
            rng,
            triples_issued: 0,
        })
    }

    /// The number of parties.
    #[must_use]
    pub fn parties(&self) -> u8 {
        self.parties
    }

    /// Number of triples issued so far.
    #[must_use]
    pub fn triples_issued(&self) -> u64 {
        self.triples_issued
    }

    pub(crate) fn rng(&mut self) -> &mut dyn SecureRandom {
        self.rng.as_mut()
    }

    fn share(&mut self, value: FieldElement) -> Result<Vec<FieldElement>> {
        split_additive_with(self.rng.as_mut(), value, self.parties)
    }

    /// A fresh Beaver triple, one share per party (index = party).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn triple(&mut self) -> Result<Vec<BeaverTripleShare>> {
        let mut a = FieldElement::random(self.rng.as_mut())?;
        let mut b = FieldElement::random(self.rng.as_mut())?;
        let mut c = a * b;
        let sa = self.share(a)?;
        let sb = self.share(b)?;
        let sc = self.share(c)?;
        a.zeroize();
        b.zeroize();
        c.zeroize();
        self.triples_issued += 1;
        Ok(sa
            .into_iter()
            .zip(sb)
            .zip(sc)
            .enumerate()
            .map(|(i, ((a, b), c))| BeaverTripleShare {
                // i < parties ≤ MAX_PARTIES.
                party: i as u8,
                a,
                b,
                c,
            })
            .collect())
    }

    /// Shares of a uniformly random bit.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn random_bit(&mut self) -> Result<Vec<FieldElement>> {
        let mut byte = [0u8; 1];
        self.rng.fill_bytes(&mut byte)?;
        self.share(FieldElement::from_u64(u64::from(byte[0] & 1)))
    }

    /// Shares of a uniformly random integer in `[0, 2^bits)`, `bits ≤ 128`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for more than 128 bits;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn random_bounded(&mut self, bits: u32) -> Result<Vec<FieldElement>> {
        if bits > 128 {
            return Err(CryptoError::malformed(WHAT, "at most 128 random bits"));
        }
        let mut raw = [0u8; 16];
        self.rng.fill_bytes(&mut raw)?;
        let v = u128::from_le_bytes(raw);
        let v = if bits == 128 {
            v
        } else {
            v & ((1u128 << bits) - 1)
        };
        self.share(FieldElement::from_u128(v))
    }
}

impl fmt::Debug for TrustedDealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "TrustedDealer({} parties, {} triples issued)",
            self.parties, self.triples_issued
        )
    }
}
