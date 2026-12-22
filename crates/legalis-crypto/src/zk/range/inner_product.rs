//! The inner-product argument of Bulletproofs (Bunz, Bootle, Boneh,
//! Poelstra, Wuille, Maxwell 2018, Protocol 2).
//!
//! # Statement
//!
//! For public generators `G_0..G_{n-1}`, `H'_0..H'_{n-1}`, `Q` and a public
//! point `P`, the prover knows vectors `a`, `b` with
//!
//! ```text
//! P = <a, G> + <b, H'> + <a, b> * Q
//! ```
//!
//! `n` is a power of two. In the range proof `H'_i = y^-i * H_i`; the
//! factors `y^-i` are passed separately and folded into the first round so
//! that the vector `H'` is never materialised.
//!
//! # Protocol
//!
//! Each round halves the vectors. With `L`/`R` the left and right halves:
//!
//! ```text
//! L = <a_L, G_R> + <b_R, H'_L> + <a_L, b_R> * Q
//! R = <a_R, G_L> + <b_L, H'_R> + <a_R, b_L> * Q
//! u = challenge(L, R)
//! a  <- u * a_L + u^-1 * a_R        b  <- u^-1 * b_L + u * b_R
//! G  <- u^-1 * G_L + u * G_R        H' <- u * H'_L + u^-1 * H'_R
//! ```
//!
//! which keeps the invariant `P + u^2 * L + u^-2 * R = <a, G> + <b, H'> +
//! <a, b> * Q` for the folded vectors. After `log2(n)` rounds the vectors
//! have length one and the prover sends the two scalars `a`, `b`.
//!
//! The verifier never folds generators. With `s_i` the product over the
//! rounds `k` of `u_k` (if bit `log2(n) - 1 - k` of `i` is set) or
//! `u_k^-1` (if not), the final generators are `<s, G>` and `<1/s, H'>`,
//! and the whole check is one multi-scalar multiplication, assembled by
//! the caller ([`super::bulletproof`]).
//!
//! # Transcript
//!
//! `ipa-size` (n), then per round `ipa-l`, `ipa-r` and the challenge
//! `ipa-u`, and finally `ipa-a`, `ipa-b`.
//!
//! # Secrecy
//!
//! The argument is not zero-knowledge and does not need to be: the vectors
//! it is run on in the range proof are already blinded (the protocol
//! without this argument would send them in the clear). Its computations
//! are therefore variable-time.

use curve25519_dalek::ristretto::RistrettoPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::VartimeMultiscalarMul;
use subtle::ConstantTimeEq;

use crate::error::{CryptoError, Result};
use crate::zk::group::Element;
use crate::zk::transcript::ZkTranscript;

/// The messages of the argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InnerProductProof {
    /// `L` of every round.
    pub(crate) l: Vec<Element>,
    /// `R` of every round.
    pub(crate) r: Vec<Element>,
    /// The final `a`.
    pub(crate) a: Scalar,
    /// The final `b`.
    pub(crate) b: Scalar,
}

/// `<a, b>`.
pub(crate) fn inner_product(a: &[Scalar], b: &[Scalar]) -> Scalar {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// `true` for the zero scalar.
pub(crate) fn is_zero(scalar: &Scalar) -> bool {
    bool::from(scalar.ct_eq(&Scalar::ZERO))
}

/// Runs the prover on `P = <a, G> + <b, h_factors * H> + <a, b> * Q`.
///
/// All five vectors have the same power-of-two length.
pub(crate) fn prove(
    transcript: &mut ZkTranscript,
    q: &RistrettoPoint,
    h_factors: &[Scalar],
    mut g: Vec<RistrettoPoint>,
    mut h: Vec<RistrettoPoint>,
    mut a: Vec<Scalar>,
    mut b: Vec<Scalar>,
) -> Result<InnerProductProof> {
    let mut n = g.len();
    if n == 0
        || !n.is_power_of_two()
        || h.len() != n
        || a.len() != n
        || b.len() != n
        || h_factors.len() != n
    {
        return Err(CryptoError::Internal {
            context: "inner-product argument vector lengths",
        });
    }
    transcript.append_u64("ipa-size", n as u64);
    let rounds = n.trailing_zeros() as usize;
    let mut l_points = Vec::with_capacity(rounds);
    let mut r_points = Vec::with_capacity(rounds);
    // The factors apply to the original H only: after the first fold they
    // are part of the folded generators.
    let mut factors: Option<&[Scalar]> = Some(h_factors);

    while n > 1 {
        n /= 2;
        let (a_l, a_r) = a.split_at(n);
        let (b_l, b_r) = b.split_at(n);
        let (g_l, g_r) = g.split_at(n);
        let (h_l, h_r) = h.split_at(n);
        let c_l = inner_product(a_l, b_r);
        let c_r = inner_product(a_r, b_l);

        // b_R pairs with H_L (and its factors), b_L with H_R.
        let scaled = |values: &[Scalar], offset: usize| -> Vec<Scalar> {
            match factors {
                Some(f) => values
                    .iter()
                    .zip(&f[offset..offset + n])
                    .map(|(v, f)| v * f)
                    .collect(),
                None => values.to_vec(),
            }
        };
        let b_r_on_h_l = scaled(b_r, 0);
        let b_l_on_h_r = scaled(b_l, n);

        let l_point = RistrettoPoint::vartime_multiscalar_mul(
            a_l.iter()
                .chain(b_r_on_h_l.iter())
                .chain(std::iter::once(&c_l)),
            g_r.iter().chain(h_l.iter()).chain(std::iter::once(q)),
        );
        let r_point = RistrettoPoint::vartime_multiscalar_mul(
            a_r.iter()
                .chain(b_l_on_h_r.iter())
                .chain(std::iter::once(&c_r)),
            g_l.iter().chain(h_r.iter()).chain(std::iter::once(q)),
        );
        let l_element = Element::new(l_point);
        let r_element = Element::new(r_point);
        transcript.append_point("ipa-l", &l_element.bytes);
        transcript.append_point("ipa-r", &r_element.bytes);
        let u = transcript.challenge_scalar("ipa-u")?;
        if is_zero(&u) {
            return Err(CryptoError::Internal {
                context: "zero challenge in the inner-product argument",
            });
        }
        let u_inv = u.invert();

        let mut next_a = Vec::with_capacity(n);
        let mut next_b = Vec::with_capacity(n);
        let mut next_g = Vec::with_capacity(n);
        let mut next_h = Vec::with_capacity(n);
        for i in 0..n {
            next_a.push(u * a_l[i] + u_inv * a_r[i]);
            next_b.push(u_inv * b_l[i] + u * b_r[i]);
            next_g.push(RistrettoPoint::vartime_multiscalar_mul(
                [u_inv, u],
                [g_l[i], g_r[i]],
            ));
            let (left, right) = match factors {
                Some(f) => (u * f[i], u_inv * f[n + i]),
                None => (u, u_inv),
            };
            next_h.push(RistrettoPoint::vartime_multiscalar_mul(
                [left, right],
                [h_l[i], h_r[i]],
            ));
        }
        a = next_a;
        b = next_b;
        g = next_g;
        h = next_h;
        factors = None;
        l_points.push(l_element);
        r_points.push(r_element);
    }

    let (final_a, final_b) = (a[0], b[0]);
    transcript.append_scalar("ipa-a", &final_a);
    transcript.append_scalar("ipa-b", &final_b);
    Ok(InnerProductProof {
        l: l_points,
        r: r_points,
        a: final_a,
        b: final_b,
    })
}

/// What the verifier derives from the transcript.
pub(crate) struct VerificationScalars {
    /// `u_k^2`, the coefficient of `L_k`.
    pub(crate) u_squared: Vec<Scalar>,
    /// `u_k^-2`, the coefficient of `R_k`.
    pub(crate) u_inverse_squared: Vec<Scalar>,
    /// `s_i`; `1 / s_i` is `s[n - 1 - i]`.
    pub(crate) s: Vec<Scalar>,
}

/// Replays the transcript of a proof over vectors of length `n`.
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not have
/// `log2(n)` rounds.
pub(crate) fn verification_scalars(
    transcript: &mut ZkTranscript,
    n: usize,
    proof: &InnerProductProof,
) -> Result<VerificationScalars> {
    let failed = || CryptoError::verification("zero-knowledge proof");
    if n == 0 || !n.is_power_of_two() {
        return Err(CryptoError::Internal {
            context: "inner-product argument vector lengths",
        });
    }
    let rounds = n.trailing_zeros() as usize;
    if proof.l.len() != rounds || proof.r.len() != rounds {
        return Err(failed());
    }
    transcript.append_u64("ipa-size", n as u64);
    let mut challenges = Vec::with_capacity(rounds);
    for (l, r) in proof.l.iter().zip(&proof.r) {
        transcript.append_point("ipa-l", &l.bytes);
        transcript.append_point("ipa-r", &r.bytes);
        let u = transcript.challenge_scalar("ipa-u")?;
        // Probability 2^-252; refusing keeps the inversions below defined.
        if is_zero(&u) {
            return Err(failed());
        }
        challenges.push(u);
    }
    transcript.append_scalar("ipa-a", &proof.a);
    transcript.append_scalar("ipa-b", &proof.b);

    let mut inverses = challenges.clone();
    // No challenge is zero, so the batch inversion is defined.
    let all_inverted = if inverses.is_empty() {
        Scalar::ONE
    } else {
        Scalar::invert_batch_alloc(&mut inverses)
    };
    let u_squared: Vec<Scalar> = challenges.iter().map(|u| u * u).collect();
    let u_inverse_squared: Vec<Scalar> = inverses.iter().map(|u| u * u).collect();

    // s_0 is the product of all inverses; setting bit k of the index
    // multiplies by the square of the challenge of round (rounds - 1 - k).
    let mut s = Vec::with_capacity(n);
    s.push(all_inverted);
    for i in 1..n {
        let top_bit = (usize::BITS - 1 - i.leading_zeros()) as usize;
        let below = i - (1 << top_bit);
        let factor = u_squared[rounds - 1 - top_bit];
        s.push(s[below] * factor);
    }
    Ok(VerificationScalars {
        u_squared,
        u_inverse_squared,
        s,
    })
}

#[cfg(test)]
mod tests {
    use curve25519_dalek::traits::Identity;

    use super::*;
    use crate::rand::DeterministicRng;
    use crate::zk::group::{generators, random_scalar, vector_generators};

    const FAMILY: &str = "legalis-crypto/zk/test/v1";

    struct Instance {
        g: Vec<RistrettoPoint>,
        h: Vec<RistrettoPoint>,
        factors: Vec<Scalar>,
        q: RistrettoPoint,
        a: Vec<Scalar>,
        b: Vec<Scalar>,
        p: RistrettoPoint,
    }

    fn instance(n: usize, seed: u8) -> Instance {
        let mut rng = DeterministicRng::from_seed([seed; 32]);
        let (g, h) = vector_generators(n).unwrap();
        let q = generators().unwrap().q * random_scalar(&mut rng).unwrap();
        let y_inv = random_scalar(&mut rng).unwrap();
        let mut factors = Vec::with_capacity(n);
        let mut power = Scalar::ONE;
        for _ in 0..n {
            factors.push(power);
            power *= y_inv;
        }
        let a: Vec<Scalar> = (0..n).map(|_| random_scalar(&mut rng).unwrap()).collect();
        let b: Vec<Scalar> = (0..n).map(|_| random_scalar(&mut rng).unwrap()).collect();
        let mut p = q * inner_product(&a, &b);
        for i in 0..n {
            p += g[i] * a[i] + h[i] * (b[i] * factors[i]);
        }
        Instance {
            g,
            h,
            factors,
            q,
            a,
            b,
            p,
        }
    }

    fn transcript() -> ZkTranscript {
        ZkTranscript::new(FAMILY, "inner-product").unwrap()
    }

    /// The single-multiplication check, as the range proof assembles it.
    fn fast_check(instance: &Instance, proof: &InnerProductProof) -> bool {
        let n = instance.g.len();
        let Ok(vs) = verification_scalars(&mut transcript(), n, proof) else {
            return false;
        };
        let mut expected = instance.q * (proof.a * proof.b);
        for i in 0..n {
            expected += instance.g[i] * (proof.a * vs.s[i]);
            expected += instance.h[i] * (proof.b * vs.s[n - 1 - i] * instance.factors[i]);
        }
        let mut left = instance.p;
        for k in 0..proof.l.len() {
            left += proof.l[k].point * vs.u_squared[k];
            left += proof.r[k].point * vs.u_inverse_squared[k];
        }
        left == expected
    }

    /// The textbook verifier: fold the generators round by round.
    fn naive_check(instance: &Instance, proof: &InnerProductProof) -> bool {
        let mut t = transcript();
        let mut n = instance.g.len();
        t.append_u64("ipa-size", n as u64);
        let mut g = instance.g.clone();
        let mut h: Vec<RistrettoPoint> = instance
            .h
            .iter()
            .zip(&instance.factors)
            .map(|(h, f)| h * f)
            .collect();
        let mut p = instance.p;
        for (l, r) in proof.l.iter().zip(&proof.r) {
            if n < 2 {
                return false;
            }
            n /= 2;
            t.append_point("ipa-l", &l.bytes);
            t.append_point("ipa-r", &r.bytes);
            let u = t.challenge_scalar("ipa-u").unwrap();
            let u_inv = u.invert();
            p += l.point * (u * u) + r.point * (u_inv * u_inv);
            g = (0..n).map(|i| g[i] * u_inv + g[n + i] * u).collect();
            h = (0..n).map(|i| h[i] * u + h[n + i] * u_inv).collect();
        }
        n == 1 && p == g[0] * proof.a + h[0] * proof.b + instance.q * (proof.a * proof.b)
    }

    #[test]
    fn the_argument_is_complete_for_every_size() {
        for (seed, n) in [1usize, 2, 4, 8, 16, 32].into_iter().enumerate() {
            let inst = instance(n, seed as u8);
            let proof = prove(
                &mut transcript(),
                &inst.q,
                &inst.factors,
                inst.g.clone(),
                inst.h.clone(),
                inst.a.clone(),
                inst.b.clone(),
            )
            .unwrap();
            assert_eq!(proof.l.len(), n.trailing_zeros() as usize);
            assert!(fast_check(&inst, &proof), "fast check, n = {n}");
            assert!(naive_check(&inst, &proof), "naive check, n = {n}");
        }
    }

    #[test]
    fn the_fast_and_the_naive_verifier_agree_on_broken_proofs() {
        let inst = instance(8, 9);
        let proof = prove(
            &mut transcript(),
            &inst.q,
            &inst.factors,
            inst.g.clone(),
            inst.h.clone(),
            inst.a.clone(),
            inst.b.clone(),
        )
        .unwrap();
        let mut variants = Vec::new();
        let mut v = proof.clone();
        v.a += Scalar::ONE;
        variants.push(v);
        let mut v = proof.clone();
        v.b += Scalar::ONE;
        variants.push(v);
        for k in 0..3 {
            let mut v = proof.clone();
            v.l[k] = Element::new(v.l[k].point + inst.q);
            variants.push(v);
            let mut v = proof.clone();
            v.r[k] = Element::new(RistrettoPoint::identity());
            variants.push(v);
            let mut v = proof.clone();
            std::mem::swap(&mut v.l[k], &mut v.r[k]);
            variants.push(v);
        }
        let mut v = proof.clone();
        v.l.swap(0, 1);
        variants.push(v);
        let mut v = proof.clone();
        v.l.pop();
        v.r.pop();
        variants.push(v);
        for (i, variant) in variants.iter().enumerate() {
            assert!(!fast_check(&inst, variant), "variant {i}");
            assert!(!naive_check(&inst, variant), "variant {i}");
        }
        // A proof for another P (one vector entry changed).
        let mut other = instance(8, 9);
        other.p += other.g[3];
        assert!(!fast_check(&other, &proof));
        assert!(!naive_check(&other, &proof));
        // A wrong witness.
        let mut wrong = inst.a.clone();
        wrong[5] += Scalar::ONE;
        let lie = prove(
            &mut transcript(),
            &inst.q,
            &inst.factors,
            inst.g.clone(),
            inst.h.clone(),
            wrong,
            inst.b.clone(),
        )
        .unwrap();
        assert!(!fast_check(&inst, &lie));
        assert!(!naive_check(&inst, &lie));
    }

    #[test]
    fn vector_lengths_are_checked() {
        let inst = instance(4, 1);
        let run = |g: Vec<RistrettoPoint>, a: Vec<Scalar>, f: &[Scalar]| {
            prove(
                &mut transcript(),
                &inst.q,
                f,
                g,
                inst.h.clone(),
                a,
                inst.b.clone(),
            )
        };
        assert!(run(inst.g[..3].to_vec(), inst.a.clone(), &inst.factors).is_err());
        assert!(run(inst.g.clone(), inst.a[..2].to_vec(), &inst.factors).is_err());
        assert!(run(inst.g.clone(), inst.a.clone(), &inst.factors[..2]).is_err());
        assert!(run(Vec::new(), Vec::new(), &[]).is_err());
        let proof = run(inst.g.clone(), inst.a.clone(), &inst.factors).unwrap();
        assert!(verification_scalars(&mut transcript(), 8, &proof).is_err());
        assert!(verification_scalars(&mut transcript(), 3, &proof).is_err());
    }

    #[test]
    fn s_is_the_product_of_challenges_selected_by_the_index_bits() {
        let inst = instance(8, 4);
        let proof = prove(
            &mut transcript(),
            &inst.q,
            &inst.factors,
            inst.g.clone(),
            inst.h.clone(),
            inst.a.clone(),
            inst.b.clone(),
        )
        .unwrap();
        let vs = verification_scalars(&mut transcript(), 8, &proof).unwrap();
        // Recompute the challenges and the products by the definition.
        let mut t = transcript();
        t.append_u64("ipa-size", 8);
        let mut u = Vec::new();
        for k in 0..3 {
            t.append_point("ipa-l", &proof.l[k].bytes);
            t.append_point("ipa-r", &proof.r[k].bytes);
            u.push(t.challenge_scalar("ipa-u").unwrap());
        }
        for i in 0..8usize {
            let mut expected = Scalar::ONE;
            for (k, challenge) in u.iter().enumerate() {
                if (i >> (2 - k)) & 1 == 1 {
                    expected *= challenge;
                } else {
                    expected *= challenge.invert();
                }
            }
            assert_eq!(vs.s[i], expected, "s[{i}]");
            assert_eq!(vs.s[7 - i], expected.invert());
        }
    }
}
