//! Certified upper bounds on spectral norms and on the Lipschitz constant of
//! a [`DenseNetwork`].
//!
//! The Lipschitz constant (Euclidean norm on inputs and outputs) of a
//! composition is at most the product of the constants of its parts; for a
//! dense layer `act(W·x + b)` that is `‖W‖₂ · L(act)` (Szegedy et al.,
//! "Intriguing properties of neural networks", ICLR 2014, §4.3). The
//! spectral norm `‖W‖₂` (largest singular value) is bounded from above by
//! the smallest of three bounds that all hold exactly:
//!
//! 1. the Frobenius norm `‖W‖_F`;
//! 2. `sqrt(‖W‖₁ ‖W‖∞)` (Golub and Van Loan, "Matrix Computations", 4th
//!    ed., §2.3.3);
//! 3. for matrices whose smaller dimension is at most
//!    [`MAX_EIGEN_DIMENSION`]: the Gram matrix `G = W Wᵀ` (or `Wᵀ W`) is
//!    diagonalised approximately by the cyclic Jacobi method (ibid.,
//!    Algorithm 8.5.3), giving `Q`; then `λ_max(G) <= λ_max(B) / (1 - e)`
//!    with `B = Qᵀ G Q` and `e = ‖QᵀQ - I‖_F` (because `σ_min(Q)² >= 1 -
//!    e`), and `λ_max(B)` is bounded by Gershgorin's theorem.
//!
//! Every floating-point step is widened by the a-priori error bound `γ_n`
//! of Higham ("Accuracy and Stability of Numerical Algorithms", §3.1), so
//! the results are upper bounds of the exact quantities, not estimates. The
//! bounds are computed for `W / max|w|` and scaled back rounding upwards,
//! so neither tiny nor huge weights lose their squares; a bound is 0 only
//! for a zero matrix. A
//! power iteration is deliberately not used: it converges from below and
//! its estimate is no bound.

use super::network::{DenseNetwork, Layer, gamma};

/// The largest Gram-matrix dimension for which the Jacobi bound (3) is
/// computed; above it only the bounds (1) and (2) are used.
pub const MAX_EIGEN_DIMENSION: usize = 256;

const MAX_JACOBI_SWEEPS: usize = 60;

/// A certified upper bound on the spectral norm of the `rows × cols` matrix
/// stored row-major in `weights` (see the module documentation). Returns
/// `None` when the lengths do not match or a value is not finite.
#[must_use]
pub fn spectral_norm_upper_bound(weights: &[f64], rows: usize, cols: usize) -> Option<f64> {
    if rows.checked_mul(cols)? != weights.len() || weights.iter().any(|w| !w.is_finite()) {
        return None;
    }
    if weights.is_empty() {
        return Some(0.0);
    }
    // The squares of tiny weights underflow and those of huge ones overflow,
    // so the bounds are taken of W / s, whose largest entry is 1.
    let s = weights.iter().fold(0.0f64, |m, w| m.max(w.abs()));
    if s == 0.0 {
        return Some(0.0);
    }
    let scaled: Vec<f64> = weights.iter().map(|w| w / s).collect();
    let bound = scaled_norm_upper_bound(&scaled, rows, cols);
    // The entries of W / s are rounded: ‖W/s - fl(W/s)‖₂ <= ε‖W/s‖_F <=
    // ε√n‖W/s‖₂ (entries that underflow are far below the slack of the
    // widened bound, which is at least 1).
    Some(up(bound * (1.0 + gamma(weights.len() + 4)) * s))
}

/// The next larger number: an upper bound of an exact value whose rounded
/// value is `v`, also in the subnormal range.
fn up(v: f64) -> f64 {
    v.next_up()
}

/// [`spectral_norm_upper_bound`] of a matrix whose largest entry is 1 in
/// magnitude.
fn scaled_norm_upper_bound(weights: &[f64], rows: usize, cols: usize) -> f64 {
    let widen = |v: f64, n: usize| v * (1.0 + gamma(n + 4));
    let n = weights.len();
    let frobenius = widen(weights.iter().map(|w| w * w).sum::<f64>().sqrt(), n);
    let mut col_sums = vec![0.0; cols];
    let mut row_max: f64 = 0.0;
    for r in 0..rows {
        let row = &weights[r * cols..(r + 1) * cols];
        let mut s = 0.0;
        for (c, w) in row.iter().enumerate() {
            s += w.abs();
            col_sums[c] += w.abs();
        }
        row_max = row_max.max(s);
    }
    let col_max = col_sums.iter().copied().fold(0.0, f64::max);
    let holder = widen((col_max * row_max).sqrt(), rows + cols);
    let mut best = frobenius.min(holder);
    if rows.min(cols) <= MAX_EIGEN_DIMENSION
        && let Some(jacobi) = jacobi_bound(weights, rows, cols)
    {
        best = best.min(jacobi);
    }
    best
}

/// A dense symmetric matrix.
struct Sym {
    n: usize,
    a: Vec<f64>,
}

impl Sym {
    fn at(&self, i: usize, j: usize) -> f64 {
        self.a[i * self.n + j]
    }
}

/// Bound (3) of the module documentation.
fn jacobi_bound(weights: &[f64], rows: usize, cols: usize) -> Option<f64> {
    // G = W Wᵀ (k = rows) or Wᵀ W (k = cols), whichever is smaller; m is
    // the length of the dot products.
    let (k, m) = if rows <= cols {
        (rows, cols)
    } else {
        (cols, rows)
    };
    let entry = |i: usize, t: usize| -> f64 {
        if rows <= cols {
            weights[i * cols + t]
        } else {
            weights[t * cols + i]
        }
    };
    let mut g = vec![0.0; k * k];
    // Elementwise bound on |Ĝ - G|: γ_m (|W||W|ᵀ).
    let mut g_err = vec![0.0; k * k];
    let gm = gamma(m + 1);
    for i in 0..k {
        for j in i..k {
            let mut s = 0.0;
            let mut s_abs = 0.0;
            for t in 0..m {
                let p = entry(i, t) * entry(j, t);
                s += p;
                s_abs += p.abs();
            }
            g[i * k + j] = s;
            g[j * k + i] = s;
            g_err[i * k + j] = gm * s_abs;
            g_err[j * k + i] = gm * s_abs;
        }
    }
    let g = Sym { n: k, a: g };
    let q = jacobi_eigenvectors(&g);

    // e = ‖QᵀQ - I‖_F, plus the rounding of computing it.
    let gk = gamma(k + 2);
    let mut e2 = 0.0;
    let mut abs_frob2 = 0.0;
    for i in 0..k {
        for j in 0..k {
            let mut s = 0.0;
            let mut s_abs = 0.0;
            for t in 0..k {
                s += q[t * k + i] * q[t * k + j];
                s_abs += (q[t * k + i] * q[t * k + j]).abs();
            }
            let d = s - if i == j { 1.0 } else { 0.0 };
            e2 += d * d;
            abs_frob2 += s_abs * s_abs;
        }
    }
    let e = e2.sqrt() * (1.0 + gamma(k * k + 2)) + gk * abs_frob2.sqrt();
    if e.is_nan() || e >= 0.5 {
        return None;
    }

    // B = Qᵀ Ĝ Q with an elementwise error bound, then Gershgorin.
    // tmp = Ĝ Q, tmp_abs = |Ĝ||Q|, tmp_err = E1 |Q|.
    let mut tmp = vec![0.0; k * k];
    let mut tmp_abs = vec![0.0; k * k];
    let mut tmp_err = vec![0.0; k * k];
    for i in 0..k {
        for j in 0..k {
            let (mut s, mut sa, mut se) = (0.0, 0.0, 0.0);
            for t in 0..k {
                s += g.at(i, t) * q[t * k + j];
                sa += (g.at(i, t) * q[t * k + j]).abs();
                se += g_err[i * k + t] * q[t * k + j].abs();
            }
            tmp[i * k + j] = s;
            tmp_abs[i * k + j] = sa;
            tmp_err[i * k + j] = se;
        }
    }
    let g2k = gamma(2 * k + 4);
    let mut lambda_bound: f64 = 0.0;
    for i in 0..k {
        let mut row_bound = 0.0;
        for j in 0..k {
            let (mut s, mut sa, mut se) = (0.0, 0.0, 0.0);
            for t in 0..k {
                s += q[t * k + i] * tmp[t * k + j];
                sa += q[t * k + i].abs() * tmp_abs[t * k + j];
                se += q[t * k + i].abs() * tmp_err[t * k + j];
            }
            let err = g2k * sa + se * (1.0 + g2k);
            row_bound += if i == j { s } else { s.abs() };
            row_bound += err;
        }
        lambda_bound = lambda_bound.max(row_bound * (1.0 + gamma(k + 2)));
    }
    let lambda_g = lambda_bound.max(0.0) / (1.0 - e);
    Some(lambda_g.sqrt() * (1.0 + 8.0 * f64::EPSILON))
}

/// The eigenvector matrix `Q` (row-major, column `j` = eigenvector `j`) of
/// the cyclic Jacobi method (Golub and Van Loan, Algorithms 8.5.1 and
/// 8.5.3).
fn jacobi_eigenvectors(g: &Sym) -> Vec<f64> {
    let n = g.n;
    let mut a = g.a.clone();
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    let frob: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    if frob == 0.0 {
        return v;
    }
    for _ in 0..MAX_JACOBI_SWEEPS {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |j| *j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i * n + j] * a[i * n + j])
            .sum::<f64>()
            .sqrt();
        if off <= f64::EPSILON * frob {
            break;
        }
        for p in 0..n {
            for q in (p + 1)..n {
                let apq = a[p * n + q];
                if apq == 0.0 {
                    continue;
                }
                let tau = (a[q * n + q] - a[p * n + p]) / (2.0 * apq);
                let t = if tau >= 0.0 {
                    1.0 / (tau + tau.hypot(1.0))
                } else {
                    -1.0 / (-tau + tau.hypot(1.0))
                };
                let c = 1.0 / t.hypot(1.0);
                let s = t * c;
                for r in 0..n {
                    let arp = a[r * n + p];
                    let arq = a[r * n + q];
                    a[r * n + p] = c * arp - s * arq;
                    a[r * n + q] = s * arp + c * arq;
                }
                for r in 0..n {
                    let apr = a[p * n + r];
                    let aqr = a[q * n + r];
                    a[p * n + r] = c * apr - s * aqr;
                    a[q * n + r] = s * apr + c * aqr;
                }
                for r in 0..n {
                    let vrp = v[r * n + p];
                    let vrq = v[r * n + q];
                    v[r * n + p] = c * vrp - s * vrq;
                    v[r * n + q] = s * vrp + c * vrq;
                }
            }
        }
    }
    v
}

/// A certified upper bound on the Lipschitz constant (Euclidean norms) of
/// `network`: the product over the layers of the spectral-norm bound of
/// each weight matrix and the Lipschitz constant of each activation.
#[must_use]
pub fn lipschitz_upper_bound(network: &DenseNetwork) -> f64 {
    let mut factors = Vec::new();
    for layer in network.layers() {
        if let Layer::Dense {
            rows,
            cols,
            weights,
            ..
        } = layer
        {
            // Validated networks always have matching lengths.
            factors.push(spectral_norm_upper_bound(weights, *rows, *cols).unwrap_or(f64::INFINITY));
        }
        factors.push(layer.activation().lipschitz_constant());
    }
    product_upper_bound(&factors)
}

/// An upper bound on the product of non-negative factors. The running
/// product is kept as `m·2^e` with `m` in `[1, 2)`, so partial products
/// neither overflow nor underflow; it is 0 only when a factor is 0.
fn product_upper_bound(factors: &[f64]) -> f64 {
    if factors.contains(&0.0) {
        return 0.0;
    }
    if factors.iter().any(|f| !f.is_finite()) {
        return f64::INFINITY;
    }
    let (mut m, mut e) = (1.0f64, 0i64);
    for &f in factors {
        let (fm, fe) = split(f);
        let (pm, pe) = split(up(m * fm));
        m = pm;
        e = e.saturating_add(fe).saturating_add(pe);
    }
    // Two steps, because 2^e itself may be out of range. The first is exact
    // for every e that does not underflow to the smallest number.
    let e = e.clamp(-1200, 1100) as i32;
    let half = e / 2;
    let value = m * 2f64.powi(half) * 2f64.powi(e - half);
    if value.is_infinite() || e >= -1000 {
        value
    } else {
        up(value)
    }
}

/// `v = m·2^e` exactly with `m` in `[1, 2)`, for positive finite `v`.
fn split(v: f64) -> (f64, i64) {
    const TWO_64: f64 = 18_446_744_073_709_551_616.0;
    let (v, shift) = if v < f64::MIN_POSITIVE {
        (v * TWO_64, -64)
    } else {
        (v, 0)
    };
    let bits = v.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let mantissa = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    (mantissa, exponent + shift)
}
