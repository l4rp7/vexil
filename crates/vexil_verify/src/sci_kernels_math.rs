//! Native `[R]`-tier general mathematical kernels (`math.*`):
//! linear algebra (`math.lin.solve`, `math.lin.eig_sym`),
//! interval Krawczyk root certification (`math.iv.krawczyk`),
//! and Hopf/Bautin first Lyapunov coefficient (`math.ode.hopf_l1`).
//!
//! 100% safe `std`-only Rust (zero `unsafe`), MSRV `rustc 1.63.0`, zero external crates.

/// Solve dense linear system `A x = b` via Gaussian elimination with partial pivoting.
/// Rejects empty, non-square, non-finite, or numerically singular (`|pivot| < 1e-14`) matrices.
pub fn exec_math_lin_solve(a: &[Vec<f64>], b: &[f64]) -> Result<Vec<f64>, String> {
    let n = a.len();
    if n == 0 || b.len() != n {
        return Err("math.lin.solve requires non-empty square matrix A and matching vector b".into());
    }
    if n > 64 {
        return Err("math.lin.solve max dimension is 64".into());
    }
    for (i, row) in a.iter().enumerate() {
        if row.len() != n {
            return Err(format!("row {} has length {}, expected {}", i, row.len(), n));
        }
        if !row.iter().all(|v| v.is_finite()) {
            return Err("matrix A contains non-finite values".into());
        }
    }
    if !b.iter().all(|v| v.is_finite()) {
        return Err("vector b contains non-finite values".into());
    }

    let mut aug: Vec<Vec<f64>> = a
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut r = row.clone();
            r.push(b[i]);
            r
        })
        .collect();

    for col in 0..n {
        let mut piv = col;
        let mut best = aug[col][col].abs();
        for row in (col + 1)..n {
            let v = aug[row][col].abs();
            if v > best {
                best = v;
                piv = row;
            }
        }
        if best < 1e-14 {
            return Err(format!("matrix A is singular or ill-conditioned at column {} (pivot {:.3e})", col, best));
        }
        if piv != col {
            aug.swap(col, piv);
        }
        let diag = aug[col][col];
        for row in (col + 1)..n {
            let factor = aug[row][col] / diag;
            aug[row][col] = 0.0;
            for k in (col + 1)..=n {
                aug[row][k] -= factor * aug[col][k];
            }
        }
    }

    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = aug[i][n];
        for j in (i + 1)..n {
            s -= aug[i][j] * x[j];
        }
        let xi = s / aug[i][i];
        if !xi.is_finite() {
            return Err("non-finite solution in back-substitution".into());
        }
        x[i] = xi;
    }
    Ok(x)
}

/// Compute all eigenvalues of a real symmetric matrix `A` via classical Jacobi rotations.
/// Returns eigenvalues sorted in ascending order.
pub fn exec_math_lin_eig_sym(a: &[Vec<f64>]) -> Result<Vec<f64>, String> {
    let n = a.len();
    if n == 0 || n > 64 {
        return Err("math.lin.eig_sym requires 1 <= n <= 64".into());
    }
    for i in 0..n {
        if a[i].len() != n {
            return Err(format!("row {} has length {}, expected {}", i, a[i].len(), n));
        }
        for j in 0..n {
            if !a[i][j].is_finite() {
                return Err("matrix A contains non-finite values".into());
            }
            if (a[i][j] - a[j][i]).abs() > 1e-9 {
                return Err(format!(
                    "matrix A is not symmetric at ({},{}): {} vs {}",
                    i, j, a[i][j], a[j][i]
                ));
            }
        }
    }

    let mut m: Vec<Vec<f64>> = a.to_vec();
    let max_sweeps = 100 * n * n;
    for _ in 0..max_sweeps {
        let mut p = 0usize;
        let mut q = 0usize;
        let mut max_off = 0.0f64;
        for i in 0..n {
            for j in (i + 1)..n {
                let v = m[i][j].abs();
                if v > max_off {
                    max_off = v;
                    p = i;
                    q = j;
                }
            }
        }
        if max_off < 1e-13 {
            break;
        }
        let app = m[p][p];
        let aqq = m[q][q];
        let apq = m[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        m[p][p] = app - t * apq;
        m[q][q] = aqq + t * apq;
        m[p][q] = 0.0;
        m[q][p] = 0.0;

        for k in 0..n {
            if k != p && k != q {
                let mkp = m[k][p];
                let mkq = m[k][q];
                m[k][p] = c * mkp - s * mkq;
                m[p][k] = m[k][p];
                m[k][q] = s * mkp + c * mkq;
                m[q][k] = m[k][q];
            }
        }
    }

    let mut eigs: Vec<f64> = (0..n).map(|i| m[i][i]).collect();
    eigs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Ok(eigs)
}

#[derive(Debug, Clone, PartialEq)]
pub struct KrawczykResult {
    pub certified: bool,
    pub k_lo: f64,
    pub k_hi: f64,
    pub contraction: f64,
}

fn iv_mul(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let ps = [a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1];
    let lo = ps.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = ps.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // Conservative 2-ULP outward padding for IEEE-754 safety in portable std Rust
    let pad_lo = lo.abs() * 4.45e-16 + 1e-300;
    let pad_hi = hi.abs() * 4.45e-16 + 1e-300;
    (lo - pad_lo, hi + pad_hi)
}

/// 1D Interval Krawczyk operator certification for `f(x) = 0` on `X = [x_lo, x_hi]`,
/// given midpoint value enclosure `f(m) in [fx_lo, fx_hi]` and derivative enclosure `f'(X) in [j_lo, j_hi]`.
/// Certifies existence and uniqueness of a root in `X` iff `K(X) strictly subset int(X)`.
pub fn exec_math_iv_krawczyk(
    x_lo: f64,
    x_hi: f64,
    fx_lo: f64,
    fx_hi: f64,
    j_lo: f64,
    j_hi: f64,
) -> Result<KrawczykResult, String> {
    if ![x_lo, x_hi, fx_lo, fx_hi, j_lo, j_hi].iter().all(|v| v.is_finite()) {
        return Err("all Krawczyk interval bounds must be finite".into());
    }
    if x_lo >= x_hi {
        return Err("require strict box x_lo < x_hi".into());
    }
    if fx_lo > fx_hi || j_lo > j_hi {
        return Err("invalid interval: lower bound exceeds upper bound".into());
    }
    let j_mid = 0.5 * (j_lo + j_hi);
    if j_mid.abs() < 1e-15 {
        return Err("derivative midpoint is zero; Krawczyk preconditioner undefined".into());
    }
    let m = 0.5 * (x_lo + x_hi);
    let r = 0.5 * (x_hi - x_lo);
    let c = 1.0 / j_mid;

    let cf = iv_mul((c, c), (fx_lo, fx_hi));
    let cj = iv_mul((c, c), (j_lo, j_hi));
    let one_minus_cj = (1.0 - cj.1, 1.0 - cj.0);
    let contraction = one_minus_cj.0.abs().max(one_minus_cj.1.abs());
    let rem = iv_mul(one_minus_cj, (-r, r));

    let k_lo = m - cf.1 + rem.0;
    let k_hi = m - cf.0 + rem.1;
    let certified = k_lo > x_lo && k_hi < x_hi && contraction < 1.0;
    Ok(KrawczykResult {
        certified,
        k_lo,
        k_hi,
        contraction,
    })
}

/// First Lyapunov coefficient `l1` for a Hopf/Bautin bifurcation using Kuznetsov's formula:
/// `l1 = (1 / (2 * omega0)) * Re((i / omega0) * g20 * g11 + g21)`.
/// Each `g_pq` is passed as `[re, im]`.
pub fn exec_math_ode_hopf_l1(
    omega0: f64,
    g20: &[f64],
    g11: &[f64],
    g21: &[f64],
) -> Result<(f64, &'static str), String> {
    if !omega0.is_finite() || omega0 <= 0.0 {
        return Err("omega0 must be finite and > 0".into());
    }
    if g20.len() != 2 || g11.len() != 2 || g21.len() != 2 {
        return Err("g20, g11, g21 must each be 2-element [re, im] complex vectors".into());
    }
    if !g20.iter().chain(g11.iter()).chain(g21.iter()).all(|v| v.is_finite()) {
        return Err("complex coefficients must be finite".into());
    }
    // g20 * g11 = (a + bi)(c + di) = (ac - bd) + (ad + bc)i
    let prod_im = g20[0] * g11[1] + g20[1] * g11[0];
    // Re((i / omega0) * (re + im*i)) = -im / omega0
    let term_re = -prod_im / omega0 + g21[0];
    let l1 = term_re / (2.0 * omega0);
    if !l1.is_finite() {
        return Err("non-finite l1 overflow".into());
    }
    let kind = if l1.abs() < 1e-12 {
        "bautin_degenerate"
    } else if l1 < 0.0 {
        "supercritical"
    } else {
        "subcritical"
    };
    Ok((l1, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lin_solve_and_singular() {
        let a = vec![vec![2.0, 1.0], vec![1.0, 3.0]];
        let b = vec![5.0, 10.0];
        let x = exec_math_lin_solve(&a, &b).unwrap();
        assert!((x[0] - 1.0).abs() < 1e-12);
        assert!((x[1] - 3.0).abs() < 1e-12);
        let sing = vec![vec![1.0, 2.0], vec![2.0, 4.0]];
        assert!(exec_math_lin_solve(&sing, &b).is_err());
    }

    #[test]
    fn test_eig_sym() {
        let a = vec![vec![2.0, 1.0], vec![1.0, 2.0]];
        let e = exec_math_lin_eig_sym(&a).unwrap();
        assert!((e[0] - 1.0).abs() < 1e-10);
        assert!((e[1] - 3.0).abs() < 1e-10);
        let nonsym = vec![vec![1.0, 2.0], vec![0.0, 1.0]];
        assert!(exec_math_lin_eig_sym(&nonsym).is_err());
    }

    #[test]
    fn test_krawczyk_sqrt2() {
        // f(x) = x^2 - 2 on [1.41, 1.42], m = 1.415, f(m) = 0.002225, f'(X) = [2.82, 2.84]
        let r = exec_math_iv_krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84).unwrap();
        assert!(r.certified);
        assert!(r.k_lo > 1.41 && r.k_hi < 1.42);
        assert!(r.contraction < 0.01);
    }

    #[test]
    fn test_hopf_l1() {
        let (l1, kind) = exec_math_ode_hopf_l1(1.0, &[1.0, 0.0], &[0.0, 1.0], &[-1.0, 0.0]).unwrap();
        assert!((l1 - (-1.0)).abs() < 1e-12);
        assert_eq!(kind, "supercritical");
    }
}
