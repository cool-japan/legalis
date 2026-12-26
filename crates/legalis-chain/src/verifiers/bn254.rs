//! The curve BN254 (alt_bn128) and its points in the files of snarkjs.

use num_bigint::BigUint;
use serde_json::Value;

/// A value, or why there is none.
type Read<T> = Result<T, String>;

/// The field of the coordinates.
pub(super) const P: &str =
    "21888242871839275222246405745257275088696311157297823662689037894645226208583";
/// The order of the groups: proofs are about numbers below it.
pub(super) const R: &str =
    "21888242871839275222246405745257275088548364400416034343698204186575808495617";
/// The constant of the curve of G2: `3 / (9 + u)`.
const TWIST: [&str; 2] = [
    "19485874751759354771024239261021720505790618469301721065564631296452457478373",
    "266929791119991161246907387137283842545076965332900288569378510910307636690",
];
pub(super) fn constant(digits: &str) -> BigUint {
    BigUint::parse_bytes(digits.as_bytes(), 10).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct G1 {
    pub(super) x: BigUint,
    pub(super) y: BigUint,
}

/// Coordinates `c0 + c1 u`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct G2 {
    pub(super) x: [BigUint; 2],
    pub(super) y: [BigUint; 2],
}

/// A number below `p`, written in decimal digits.
pub(super) fn coordinate(value: Option<&Value>, name: &str, p: &BigUint) -> Read<BigUint> {
    let digits = value
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty() && d.len() <= 78 && d.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| format!("{name} has a coordinate that is not a decimal text"))?;
    let number = constant(digits);
    if number >= *p {
        return Err(format!("{name} has a coordinate outside the field"));
    }
    Ok(number)
}

/// `None` for the point at infinity, which snarkjs writes with `z = 0`.
pub(super) fn g1(value: &Value, name: &str, p: &BigUint) -> Read<Option<G1>> {
    let [x, y, z] = [0, 1, 2].map(|i| coordinate(value.get(i), name, p));
    let (x, y, z) = (x?, y?, z?);
    if z == BigUint::default() {
        return Ok(None);
    }
    if z != BigUint::from(1_u8) {
        return Err(format!("{name} is not in affine form"));
    }
    if &y * &y % p != (&x * &x % p * &x + 3_u8) % p {
        return Err(format!("{name} is not on the curve"));
    }
    Ok(Some(G1 { x, y }))
}

pub(super) fn g2(value: &Value, name: &str, p: &BigUint) -> Read<Option<G2>> {
    let pair = |i: usize| -> Read<[BigUint; 2]> {
        let part = value.get(i);
        Ok([
            coordinate(part.and_then(|v| v.get(0)), name, p)?,
            coordinate(part.and_then(|v| v.get(1)), name, p)?,
        ])
    };
    let (x, y, z) = (pair(0)?, pair(1)?, pair(2)?);
    let zero = BigUint::default();
    if z == [zero.clone(), zero.clone()] {
        return Ok(None);
    }
    if z != [BigUint::from(1_u8), zero] {
        return Err(format!("{name} is not in affine form"));
    }
    let times = |a: &[BigUint; 2], b: &[BigUint; 2]| {
        // u * u = -1
        let real = (&a[0] * &b[0] + p * p - &a[1] * &b[1]) % p;
        let imaginary = (&a[0] * &b[1] + &a[1] * &b[0]) % p;
        [real, imaginary]
    };
    let cube = times(&times(&x, &x), &x);
    let right = [
        (&cube[0] + constant(TWIST[0])) % p,
        (&cube[1] + constant(TWIST[1])) % p,
    ];
    if times(&y, &y) != right {
        return Err(format!("{name} is not on the curve"));
    }
    Ok(Some(G2 { x, y }))
}
