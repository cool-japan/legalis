//! Constant-time arithmetic in GF(2⁸) with the AES polynomial
//! `x⁸ + x⁴ + x³ + x + 1`, without lookup tables.

/// Product in GF(2⁸): eight shift-and-reduce steps with masks instead of
/// branches, so the running time and memory accesses do not depend on the
/// operands.
pub(crate) fn mul(a: u8, b: u8) -> u8 {
    let mut a = a;
    let mut b = b;
    let mut product = 0u8;
    for _ in 0..8 {
        // mask = 0xff when the low bit of b is set.
        let mask = 0u8.wrapping_sub(b & 1);
        product ^= a & mask;
        let carry = 0u8.wrapping_sub(a >> 7);
        a = (a << 1) ^ (0x1b & carry);
        b >>= 1;
    }
    product
}

/// Inverse in GF(2⁸) as `a²⁵⁴` (square-and-multiply with a fixed sequence;
/// `inv(0) = 0`).
pub(crate) fn inv(a: u8) -> u8 {
    // 254 = 0b1111_1110: a^254 = a^2 · a^4 · … · a^128.
    let mut square = mul(a, a); // a^2
    let mut result = square;
    for _ in 0..6 {
        square = mul(square, square);
        result = mul(result, square);
    }
    result
}

/// Evaluates the polynomial with coefficients `coeffs` (constant term
/// first) at `x` by Horner's rule.
pub(crate) fn horner(coeffs: &[u8], x: u8) -> u8 {
    coeffs.iter().rev().fold(0u8, |acc, &c| mul(acc, x) ^ c)
}

/// The Lagrange basis coefficient of point `xs[i]` evaluated at `at`:
/// `∏_{j≠i} (at − x_j) / (x_i − x_j)`. Subtraction is XOR. The points must
/// be distinct (checked by the callers).
pub(crate) fn lagrange_at(xs: &[u8], i: usize, at: u8) -> u8 {
    let mut num = 1u8;
    let mut den = 1u8;
    for (j, &xj) in xs.iter().enumerate() {
        if j != i {
            num = mul(num, at ^ xj);
            den = mul(den, xs[i] ^ xj);
        }
    }
    mul(num, inv(den))
}
