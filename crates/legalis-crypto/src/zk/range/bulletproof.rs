//! The aggregated Bulletproofs range proof (Bunz, Bootle, Boneh, Poelstra,
//! Wuille, Maxwell 2018, sections 4.1 to 4.3), written for this crate's
//! transcript and generators.
//!
//! # Statement
//!
//! For `m` commitments `V_j = v_j * G + gamma_j * H`, every `v_j` is an
//! integer in `[0, 2^n)`. `n` is 8, 16, 32 or 64; `m` is 1 to 64 and is
//! padded to the next power of two `m'` with commitments to zero under a
//! zero blinding factor (the identity element), which contribute nothing to
//! any equation. `N = n * m'`.
//!
//! # Protocol
//!
//! ```text
//! a_L = the N bits of the values, a_R = a_L - 1
//! A  = alpha * H + <a_L, G_vec> + <a_R, H_vec>
//! S  = rho * H + <s_L, G_vec> + <s_R, H_vec>          s_L, s_R random
//! y, z = challenges
//! l(X) = (a_L - z) + s_L * X
//! r(X) = y^i * (a_R + z + s_R * X) + z^(2+j) * 2^k      (i = j * n + k)
//! t(X) = <l(X), r(X)> = t0 + t1 * X + t2 * X^2
//! T1 = t1 * G + tau1 * H,  T2 = t2 * G + tau2 * H
//! x  = challenge
//! t_x = t(x),  tau_x = tau2 * x^2 + tau1 * x + sum_j z^(2+j) * gamma_j
//! mu = alpha + rho * x
//! w  = challenge
//! inner-product argument for l(x), r(x) on (G_vec, y^-i * H_vec, w * Q)
//! ```
//!
//! The verifier checks two equations:
//!
//! ```text
//! (1)  t_x * G + tau_x * H
//!        = sum_j z^(2+j) * V_j + delta(y, z) * G + x * T1 + x^2 * T2
//!      delta(y, z) = (z - z^2) * sum_i y^i - sum_j z^(3+j) * (2^n - 1)
//!
//! (2)  A + x * S - mu * H + w * (t_x - a * b) * Q
//!        + sum_i (-z - a * s_i) * G_i
//!        + sum_i (z + y^-i * (z^(2+j) * 2^k - b / s_i)) * H_i
//!        + sum_k u_k^2 * L_k + sum_k u_k^-2 * R_k  =  0
//! ```
//!
//! (1) says that the constant term of `t(X)` is what it must be when the
//! digits are bits and sum to the committed values; (2) says that `t_x`
//! really is the inner product of the vectors committed in `A` and `S`.
//! The two are checked separately: the verifier uses no randomness of its
//! own.
//!
//! # Transcript
//!
//! Continues the caller's transcript with `range-bits`, `range-values`,
//! `range-padded`, one `range-commitment` per value, `range-a`, `range-s`,
//! challenges `range-y`, `range-z`, then `range-t1`, `range-t2`, challenge
//! `range-x`, then `range-t`, `range-tau`, `range-mu`, challenge `range-w`,
//! then the inner-product argument.
//!
//! # Side channels
//!
//! Everything that touches the bits of a value or a blinding factor is
//! computed without secret-dependent branches or indices (`A` by
//! conditional selection, `S`, `T1`, `T2` by constant-time multi-scalar
//! multiplication). The inner-product argument works on blinded vectors and
//! is variable-time.

use curve25519_dalek::ristretto::RistrettoPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::{Identity, IsIdentity, MultiscalarMul, VartimeMultiscalarMul};
use subtle::{Choice, ConditionallySelectable};
use zeroize::Zeroizing;

use super::inner_product::{self, InnerProductProof, inner_product, is_zero};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::zk::group::{ELEMENT_LEN, Element, generators, scalar_from_bytes, vector_generators};
use crate::zk::transcript::{ProverRng, ZkTranscript};

/// Largest number of values one proof covers.
pub(crate) const MAX_VALUES: usize = 64;
/// Fewest and most halving rounds (8 bits * 1 value, 64 bits * 64 values).
const MIN_ROUNDS: usize = 3;
const MAX_ROUNDS: usize = 12;

const WHAT: &str = "zk range proof";

/// The messages of a range proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RangeProofBody {
    a: Element,
    s: Element,
    t1: Element,
    t2: Element,
    t_x: Scalar,
    tau_x: Scalar,
    mu: Scalar,
    ipp: InnerProductProof,
}

impl RangeProofBody {
    /// Appends the encoding: `A`, `S`, `T1`, `T2`, `t_x`, `tau_x`, `mu`
    /// (32 bytes each), the number of rounds (1 byte), `L` and `R` of
    /// every round, `a`, `b`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        for element in [&self.a, &self.s, &self.t1, &self.t2] {
            out.extend_from_slice(element.as_bytes());
        }
        for scalar in [&self.t_x, &self.tau_x, &self.mu] {
            out.extend_from_slice(scalar.as_bytes());
        }
        // At most MAX_ROUNDS (12) by construction and by the parser.
        out.push(self.ipp.l.len() as u8);
        for (l, r) in self.ipp.l.iter().zip(&self.ipp.r) {
            out.extend_from_slice(l.as_bytes());
            out.extend_from_slice(r.as_bytes());
        }
        out.extend_from_slice(self.ipp.a.as_bytes());
        out.extend_from_slice(self.ipp.b.as_bytes());
    }

    /// The encoded length for `rounds` halving rounds.
    pub(crate) fn encoded_len(rounds: usize) -> usize {
        ELEMENT_LEN * (9 + 2 * rounds) + 1
    }

    /// Number of halving rounds of the inner-product argument.
    pub(crate) fn rounds(&self) -> usize {
        self.ipp.l.len()
    }

    /// Reads the encoding; every point must be a canonical group element
    /// and every scalar canonical.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let point = |r: &mut Reader<'_>| Element::from_bytes(WHAT, r.take(ELEMENT_LEN)?);
        let a = point(r)?;
        let s = point(r)?;
        let t1 = point(r)?;
        let t2 = point(r)?;
        let t_x = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        let tau_x = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        let mu = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        let rounds = usize::from(r.u8()?);
        if !(MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds) {
            return Err(CryptoError::malformed(
                WHAT,
                format!("{rounds} rounds, expected {MIN_ROUNDS}..={MAX_ROUNDS}"),
            ));
        }
        let mut l = Vec::with_capacity(rounds);
        let mut rr = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            l.push(point(r)?);
            rr.push(point(r)?);
        }
        let final_a = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        let final_b = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        Ok(Self {
            a,
            s,
            t1,
            t2,
            t_x,
            tau_x,
            mu,
            ipp: InnerProductProof {
                l,
                r: rr,
                a: final_a,
                b: final_b,
            },
        })
    }
}

/// The dimensions of one proof.
struct Shape {
    bits: usize,
    values: usize,
    padded: usize,
    size: usize,
}

impl Shape {
    fn new(bits: usize, values: usize) -> Result<Self> {
        if !matches!(bits, 8 | 16 | 32 | 64) {
            return Err(CryptoError::Internal {
                context: "range proof width",
            });
        }
        if values == 0 {
            return Err(CryptoError::malformed(
                WHAT,
                "a range proof covers at least one value",
            ));
        }
        if values > MAX_VALUES {
            return Err(CryptoError::limit(format!(
                "a range proof over {values} values exceeds the limit of {MAX_VALUES}"
            )));
        }
        let padded = values.next_power_of_two();
        Ok(Self {
            bits,
            values,
            padded,
            size: bits * padded,
        })
    }

    /// Number of halving rounds of the inner-product argument.
    fn rounds(&self) -> usize {
        self.size.trailing_zeros() as usize
    }

    /// `2^bits - 1` as a scalar.
    fn all_ones(&self) -> Scalar {
        if self.bits == 64 {
            Scalar::from(u64::MAX)
        } else {
            Scalar::from((1u64 << self.bits) - 1)
        }
    }

    /// Absorbs the statement.
    fn absorb(&self, transcript: &mut ZkTranscript, commitments: &[Element]) {
        transcript.append_u64("range-bits", self.bits as u64);
        transcript.append_u64("range-values", self.values as u64);
        transcript.append_u64("range-padded", self.padded as u64);
        for commitment in commitments {
            transcript.append_point("range-commitment", &commitment.bytes);
        }
    }
}

/// Absorbs the statement of a range proof over `commitments` into
/// `transcript` exactly as [`prove`] and [`verify`] do. Used to key the
/// prover's nonce generator on a copy of the transcript.
pub(crate) fn absorb_statement(
    transcript: &mut ZkTranscript,
    bits: usize,
    commitments: &[Element],
) -> Result<()> {
    Shape::new(bits, commitments.len())?.absorb(transcript, commitments);
    Ok(())
}

/// `delta(y, z) = (z - z^2) * sum_i y^i - sum_j z^(3+j) * (2^n - 1)`: the
/// part of the constant term of `t(X)` that does not depend on the values.
fn delta(shape: &Shape, y: &Scalar, z: &Scalar) -> Scalar {
    let zz = z * z;
    let mut y_sum = Scalar::ZERO;
    let mut y_power = Scalar::ONE;
    for _ in 0..shape.size {
        y_sum += y_power;
        y_power *= y;
    }
    let mut z_cubes = Scalar::ZERO;
    let mut z_power = zz * z;
    for _ in 0..shape.padded {
        z_cubes += z_power;
        z_power *= z;
    }
    (z - zz) * y_sum - z_cubes * shape.all_ones()
}

/// Number of halving rounds a proof for `values` values of `bits` bits has.
pub(crate) fn rounds_for(bits: usize, values: usize) -> Result<usize> {
    Ok(Shape::new(bits, values)?.rounds())
}

/// A zero challenge would make the prover's messages reveal its vectors
/// (and inversions undefined); it happens with probability 2^-252.
fn prover_challenge(transcript: &mut ZkTranscript, label: &'static str) -> Result<Scalar> {
    let challenge = transcript.challenge_scalar(label)?;
    if is_zero(&challenge) {
        return Err(CryptoError::Internal {
            context: "zero challenge in a range proof",
        });
    }
    Ok(challenge)
}

/// The same for the verifier, where it is a failed verification.
fn verifier_challenge(transcript: &mut ZkTranscript, label: &'static str) -> Result<Scalar> {
    let challenge = transcript.challenge_scalar(label)?;
    if is_zero(&challenge) {
        return Err(CryptoError::verification("zero-knowledge proof"));
    }
    Ok(challenge)
}

/// Proves that `values[j] < 2^bits` for the commitments `commitments[j] =
/// values[j] * G + blindings[j] * H`.
///
/// This is the protocol only: it neither checks that the commitments open
/// to the values nor that a value fits in `bits` bits (the bits above are
/// ignored). The callers do both; a proof made from inputs that fail
/// either check does not verify.
pub(crate) fn prove(
    transcript: &mut ZkTranscript,
    prng: &mut ProverRng,
    bits: usize,
    commitments: &[Element],
    values: &[u64],
    blindings: &[Scalar],
) -> Result<RangeProofBody> {
    let shape = Shape::new(bits, commitments.len())?;
    if values.len() != shape.values || blindings.len() != shape.values {
        return Err(CryptoError::Internal {
            context: "range proof input lengths",
        });
    }
    shape.absorb(transcript, commitments);
    let gens = generators()?;
    let (g_vec, h_vec) = vector_generators(shape.size)?;

    let alpha = Zeroizing::new(prng.scalar()?);
    let mut a_l = Zeroizing::new(Vec::with_capacity(shape.size));
    let mut a_r = Zeroizing::new(Vec::with_capacity(shape.size));
    let mut a_point = gens.h * *alpha;
    for j in 0..shape.padded {
        let value = values.get(j).copied().unwrap_or(0);
        for k in 0..bits {
            let i = j * bits + k;
            let bit = Choice::from(((value >> k) & 1) as u8);
            let digit = Scalar::conditional_select(&Scalar::ZERO, &Scalar::ONE, bit);
            a_l.push(digit);
            a_r.push(digit - Scalar::ONE);
            // a_L[i] * G_i + a_R[i] * H_i is G_i for a one, -H_i for a zero.
            a_point += RistrettoPoint::conditional_select(&-h_vec[i], &g_vec[i], bit);
        }
    }
    prove_vectors(
        transcript, prng, &shape, a_point, &alpha, &a_l, &a_r, blindings, g_vec, h_vec, None,
    )
}

/// The protocol on digits chosen freely: a prover that does not care
/// whether `a_L` holds bits or whether `a_R = a_L - 1`. Exists so that the
/// tests can show that the verifier does care.
///
/// With `committed` the prover goes one step further: it announces the
/// `t_x` that equation (1) expects for those committed values instead of
/// the inner product of its vectors, so that equation (1) holds for any
/// commitment and everything rests on equation (2).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn prove_with_digits(
    transcript: &mut ZkTranscript,
    prng: &mut ProverRng,
    bits: usize,
    commitments: &[Element],
    a_l: Vec<Scalar>,
    a_r: Vec<Scalar>,
    blindings: &[Scalar],
    committed: Option<&[Scalar]>,
) -> Result<RangeProofBody> {
    let shape = Shape::new(bits, commitments.len())?;
    assert_eq!(a_l.len(), shape.size);
    assert_eq!(a_r.len(), shape.size);
    shape.absorb(transcript, commitments);
    let gens = generators()?;
    let (g_vec, h_vec) = vector_generators(shape.size)?;
    let alpha = prng.scalar()?;
    let a_point = RistrettoPoint::multiscalar_mul(
        std::iter::once(&alpha).chain(a_l.iter()).chain(a_r.iter()),
        std::iter::once(&gens.h)
            .chain(g_vec.iter())
            .chain(h_vec.iter()),
    );
    prove_vectors(
        transcript, prng, &shape, a_point, &alpha, &a_l, &a_r, blindings, g_vec, h_vec, committed,
    )
}

/// Everything after `A`. `forced` is `None` except for the cheating prover
/// of the tests (see [`prove_with_digits`]).
#[allow(clippy::too_many_arguments)]
fn prove_vectors(
    transcript: &mut ZkTranscript,
    prng: &mut ProverRng,
    shape: &Shape,
    a_point: RistrettoPoint,
    alpha: &Scalar,
    a_l: &[Scalar],
    a_r: &[Scalar],
    blindings: &[Scalar],
    g_vec: Vec<RistrettoPoint>,
    h_vec: Vec<RistrettoPoint>,
    forced: Option<&[Scalar]>,
) -> Result<RangeProofBody> {
    let gens = generators()?;
    let size = shape.size;

    let s_l = prng.scalars(size)?;
    let s_r = prng.scalars(size)?;
    let rho = Zeroizing::new(prng.scalar()?);
    let s_point = RistrettoPoint::multiscalar_mul(
        std::iter::once(&*rho).chain(s_l.iter()).chain(s_r.iter()),
        std::iter::once(&gens.h)
            .chain(g_vec.iter())
            .chain(h_vec.iter()),
    );
    let a_element = Element::new(a_point);
    let s_element = Element::new(s_point);
    transcript.append_point("range-a", &a_element.bytes);
    transcript.append_point("range-s", &s_element.bytes);
    let y = prover_challenge(transcript, "range-y")?;
    let z = prover_challenge(transcript, "range-z")?;

    // l(X) = l0 + l1 * X with l1 = s_L; r(X) = r0 + r1 * X.
    let mut l0 = Zeroizing::new(Vec::with_capacity(size));
    let mut r0 = Zeroizing::new(Vec::with_capacity(size));
    let mut r1 = Zeroizing::new(Vec::with_capacity(size));
    let mut y_power = Scalar::ONE;
    let mut z_power = z * z;
    for j in 0..shape.padded {
        let mut two_power = Scalar::ONE;
        for k in 0..shape.bits {
            let i = j * shape.bits + k;
            l0.push(a_l[i] - z);
            r0.push(y_power * (a_r[i] + z) + z_power * two_power);
            r1.push(y_power * s_r[i]);
            y_power *= y;
            two_power += two_power;
        }
        z_power *= z;
    }
    let t0 = Zeroizing::new(match forced {
        None => inner_product(&l0, &r0),
        // What equation (1) expects for these values, whatever the digits
        // say: sum_j z^(2+j) * v_j + delta(y, z).
        Some(values) => {
            let mut expected = delta(shape, &y, &z);
            let mut z_power = z * z;
            for value in values {
                expected += z_power * value;
                z_power *= z;
            }
            expected
        }
    });
    let t1 = Zeroizing::new(inner_product(&l0, &r1) + inner_product(&s_l, &r0));
    let t2 = Zeroizing::new(inner_product(&s_l, &r1));
    let tau1 = Zeroizing::new(prng.scalar()?);
    let tau2 = Zeroizing::new(prng.scalar()?);
    let t1_element = Element::new(RistrettoPoint::multiscalar_mul(
        [&*t1, &*tau1],
        [&gens.g, &gens.h],
    ));
    let t2_element = Element::new(RistrettoPoint::multiscalar_mul(
        [&*t2, &*tau2],
        [&gens.g, &gens.h],
    ));
    transcript.append_point("range-t1", &t1_element.bytes);
    transcript.append_point("range-t2", &t2_element.bytes);
    let x = prover_challenge(transcript, "range-x")?;

    let t_x = *t0 + x * (*t1 + x * *t2);
    let mut tau_x = x * (*tau1 + x * *tau2);
    let mut z_power = z * z;
    for blinding in blindings {
        tau_x += z_power * blinding;
        z_power *= z;
    }
    let mu = alpha + x * *rho;
    transcript.append_scalar("range-t", &t_x);
    transcript.append_scalar("range-tau", &tau_x);
    transcript.append_scalar("range-mu", &mu);
    let w = prover_challenge(transcript, "range-w")?;
    let q = gens.q * w;

    // From here on the vectors are blinded by s_L, s_R and may be handled
    // in variable time.
    let l: Vec<Scalar> = l0.iter().zip(s_l.iter()).map(|(a, b)| a + x * b).collect();
    let r: Vec<Scalar> = r0.iter().zip(r1.iter()).map(|(a, b)| a + x * b).collect();
    let y_inverse = y.invert();
    let mut h_factors = Vec::with_capacity(size);
    let mut power = Scalar::ONE;
    for _ in 0..size {
        h_factors.push(power);
        power *= y_inverse;
    }
    let ipp = inner_product::prove(transcript, &q, &h_factors, g_vec, h_vec, l, r)?;
    Ok(RangeProofBody {
        a: a_element,
        s: s_element,
        t1: t1_element,
        t2: t2_element,
        t_x,
        tau_x,
        mu,
        ipp,
    })
}

/// Verifies a range proof for `commitments`.
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`], whatever the reason.
pub(crate) fn verify(
    transcript: &mut ZkTranscript,
    bits: usize,
    commitments: &[Element],
    proof: &RangeProofBody,
) -> Result<()> {
    let failed = || CryptoError::verification("zero-knowledge proof");
    let shape = Shape::new(bits, commitments.len())?;
    if proof.rounds() != shape.rounds() {
        return Err(failed());
    }
    let size = shape.size;
    shape.absorb(transcript, commitments);
    transcript.append_point("range-a", &proof.a.bytes);
    transcript.append_point("range-s", &proof.s.bytes);
    let y = verifier_challenge(transcript, "range-y")?;
    let z = verifier_challenge(transcript, "range-z")?;
    transcript.append_point("range-t1", &proof.t1.bytes);
    transcript.append_point("range-t2", &proof.t2.bytes);
    let x = verifier_challenge(transcript, "range-x")?;
    transcript.append_scalar("range-t", &proof.t_x);
    transcript.append_scalar("range-tau", &proof.tau_x);
    transcript.append_scalar("range-mu", &proof.mu);
    let w = verifier_challenge(transcript, "range-w")?;
    let vs = inner_product::verification_scalars(transcript, size, &proof.ipp)?;

    let gens = generators()?;
    let zz = z * z;

    // Equation (1).
    let delta = delta(&shape, &y, &z);
    let mut scalars = vec![proof.t_x - delta, proof.tau_x, -x, -(x * x)];
    let mut points = vec![gens.g, gens.h, proof.t1.point, proof.t2.point];
    let mut z_power = zz;
    for commitment in commitments {
        scalars.push(-z_power);
        points.push(commitment.point);
        z_power *= z;
    }
    let first = RistrettoPoint::vartime_multiscalar_mul(scalars.iter(), points.iter());
    if !first.is_identity() {
        return Err(failed());
    }

    // Equation (2).
    let (g_vec, h_vec) = vector_generators(size)?;
    let (a, b) = (proof.ipp.a, proof.ipp.b);
    let y_inverse = y.invert();
    let rounds = shape.rounds();
    let mut scalars = Vec::with_capacity(2 * size + 2 * rounds + 4);
    let mut points = Vec::with_capacity(2 * size + 2 * rounds + 4);
    scalars.push(Scalar::ONE);
    points.push(proof.a.point);
    scalars.push(x);
    points.push(proof.s.point);
    scalars.push(-proof.mu);
    points.push(gens.h);
    scalars.push(w * (proof.t_x - a * b));
    points.push(gens.q);
    for i in 0..size {
        scalars.push(-z - a * vs.s[i]);
    }
    points.extend_from_slice(&g_vec);
    let mut y_inverse_power = Scalar::ONE;
    let mut z_power = zz;
    for j in 0..shape.padded {
        let mut two_power = Scalar::ONE;
        for k in 0..bits {
            let i = j * bits + k;
            scalars.push(z + y_inverse_power * (z_power * two_power - b * vs.s[size - 1 - i]));
            y_inverse_power *= y_inverse;
            two_power += two_power;
        }
        z_power *= z;
    }
    points.extend_from_slice(&h_vec);
    for k in 0..rounds {
        scalars.push(vs.u_squared[k]);
        points.push(proof.ipp.l[k].point);
        scalars.push(vs.u_inverse_squared[k]);
        points.push(proof.ipp.r[k].point);
    }
    let second = RistrettoPoint::vartime_multiscalar_mul(scalars.iter(), points.iter());
    if second != RistrettoPoint::identity() {
        return Err(failed());
    }
    Ok(())
}
