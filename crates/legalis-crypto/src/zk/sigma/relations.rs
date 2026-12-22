//! The linear relations behind every atomic statement.
//!
//! With `G` the value base and `H` the blinding base, and `C = v*G + r*H` a
//! commitment:
//!
//! | Statement | Relation proven | Witness |
//! |---|---|---|
//! | the prover knows an opening of `C` | `C = x*G + r*H` | `x, r` |
//! | `C` opens to the public value `v` | `C - v*G = r*H` | `r` |
//! | `C1` and `C2` hide the same value | `C1 - C2 = d*H` | `d = r1 - r2` |
//! | `C` does not open to the public value `v` | `G = t*D + s*H` with `D = C - v*G` | `t = 1/(x - v)`, `s = -t*r` |
//!
//! The last one deserves a word. `D = (x - v)*G + r*H`. If `x != v`, then
//! `t = 1/(x - v)` exists and `t*D - (t*r)*H = G`. Conversely, whoever
//! knows `t, s` with `G = t*D + s*H` has `t != 0` (otherwise `G = s*H`, a
//! discrete-logarithm relation between the generators), hence knows the
//! opening `(1/t, -s/t)` of `D`, whose value `1/t` is not zero.

use curve25519_dalek::ristretto::RistrettoPoint;
use curve25519_dalek::scalar::Scalar;
use subtle::ConstantTimeEq;

use super::engine::{Equation, Relation};
use crate::error::Result;
use crate::zk::group::{Element, generators};

/// The value base `G` with its encoding.
pub(crate) fn g() -> Result<Element> {
    let gens = generators()?;
    Ok(Element {
        point: gens.g,
        bytes: gens.g_bytes,
    })
}

/// The blinding base `H` with its encoding.
pub(crate) fn h() -> Result<Element> {
    let gens = generators()?;
    Ok(Element {
        point: gens.h,
        bytes: gens.h_bytes,
    })
}

/// `commitment = x*G + r*H`; witness `[x, r]`.
pub(crate) fn opening(commitment: &Element) -> Result<Relation> {
    Ok(Relation {
        witnesses: 2,
        equations: vec![Equation {
            target: *commitment,
            terms: vec![(0, g()?), (1, h()?)],
        }],
    })
}

/// `target = d*H`; witness `[d]`. Proves that `target` commits to zero,
/// which is how "opens to `v`" (`target = C - v*G`) and "same value"
/// (`target = C1 - C2`) are expressed.
pub(crate) fn blinding_only(target: RistrettoPoint) -> Result<Relation> {
    Ok(Relation {
        witnesses: 1,
        equations: vec![Equation {
            target: Element::new(target),
            terms: vec![(0, h()?)],
        }],
    })
}

/// `G = t*difference + s*H`; witness `[t, s]`. Proves that `difference`
/// commits to a value other than zero.
pub(crate) fn nonzero(difference: RistrettoPoint) -> Result<Relation> {
    Ok(Relation {
        witnesses: 2,
        equations: vec![Equation {
            target: g()?,
            terms: vec![(0, Element::new(difference)), (1, h()?)],
        }],
    })
}

/// The witness of [`nonzero`] for a commitment to `value` under
/// `blinding`; `None` when the value is zero (there is no witness).
pub(crate) fn nonzero_witness(value: &Scalar, blinding: &Scalar) -> Option<Vec<Scalar>> {
    if bool::from(value.ct_eq(&Scalar::ZERO)) {
        return None;
    }
    let t = value.invert();
    Some(vec![t, -(t * blinding)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zk::group::pedersen_commit;

    #[test]
    fn witnesses_satisfy_their_relations() {
        let (x, r) = (Scalar::from(41u64), Scalar::from(1_000_003u64));
        let c = pedersen_commit(&x, &r).unwrap();
        let (g, h) = (g().unwrap().point, h().unwrap().point);

        let relation = opening(&Element::new(c)).unwrap();
        assert_eq!(relation.equations[0].target.point, g * x + h * r);

        let v = Scalar::from(41u64);
        let relation = blinding_only(c - g * v).unwrap();
        assert_eq!(relation.equations[0].target.point, h * r);

        // Not equal to 40: D = C - 40 G commits to 1.
        let d = c - g * Scalar::from(40u64);
        let witness = nonzero_witness(&(x - Scalar::from(40u64)), &r).unwrap();
        assert_eq!(d * witness[0] + h * witness[1], g);
        // A larger gap.
        let d = c - g * Scalar::from(7u64);
        let witness = nonzero_witness(&(x - Scalar::from(7u64)), &r).unwrap();
        assert_eq!(d * witness[0] + h * witness[1], g);
        assert!(nonzero_witness(&Scalar::ZERO, &r).is_none());
    }
}
