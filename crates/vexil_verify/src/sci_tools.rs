//! Phase 1 native `[N]` scientific tool catalog, keyword/domain discovery, and 0-dep numerical kernels.
//! Pure `std`, MSRV `rustc 1.63.0`, zero external crates.

use std::cmp::Ordering;
use std::ptr;
use std::sync::Once;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolTier {
    Native,
    Wasm,
    Sidecar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolManifest {
    pub id: &'static str,
    pub domain: &'static str,
    pub tier: ToolTier,
    pub ai_sig: &'static str,
    pub in_units: &'static str,
    pub out_unit: &'static str,
    pub neg_scope: Vec<&'static str>,
    pub summary: &'static str,
}

macro_rules! tool {
    ($id:expr, $dom:expr, $sig:expr, $in_u:expr, $out_u:expr, [$($neg:expr),*], $sum:expr) => {
        ToolManifest {
            id: $id,
            domain: $dom,
            tier: ToolTier::Native,
            ai_sig: $sig,
            in_units: $in_u,
            out_unit: $out_u,
            neg_scope: vec![$($neg),*],
            summary: $sum,
        }
    };
}

pub fn catalog() -> Vec<ToolManifest> {
    vec![
        tool!("stat.desc.summary", "stats", "mean std min max summary descriptive", "scalar[]", "tuple4", ["regression"], "Sample descriptive stats"),
        tool!("stat.test.ttest", "stats", "ttest pval hypothesis mean diff", "scalar[],scalar[]", "t_p", ["anova"], "Two-sample Student t-test"),
        tool!("stat.test.fdr_bh", "stats", "fdr bh benjamini hochberg pval qval", "pval[]", "qval[]", ["bonferroni"], "BH FDR adjusted q-values"),
        tool!("stat.ols.fit", "stats", "ols linear regression slope intercept r2", "x[],y[]", "fit", ["logistic"], "Ordinary least squares fit"),
        tool!("phys.unit.convert", "physics", "unit si convert m km cm s ms k c j ev", "val,unit,unit", "val", ["currency"], "SI and affine K<->C conversion"),
        tool!("phys.ode.rk4_harmonic", "physics", "ode rk4 harmonic oscillator energy drift", "x0,v0,omega,dt,steps", "x,v,dE", ["stiff"], "RK4 harmonic oscillator"),
        tool!("chem.balance.check", "chem", "chem stoichiometry balance equation atoms", "lhs[],rhs[]", "bool", ["kinetics"], "Atom-count balance check"),
        tool!("sig.fft.power", "signal", "fft spectral power frequency psd", "signal[]", "power[]", ["wavelet"], "Power spectrum estimate"),
        tool!("viz.plot.scatter_ci", "viz", "plot scatter confidence interval ci", "x[],y[],ci[]", "svg", ["3d"], "Scatter plot with CI"),
        tool!("viz.plot.line_band", "viz", "plot line error band series", "x[],y[],band[]", "svg", ["pie"], "Line plot with shaded band"),
        tool!("viz.plot.hist_ecdf", "viz", "plot histogram ecdf distribution", "scalar[]", "svg", ["map"], "Histogram and ECDF overlay"),
        tool!("viz.check.prepixel", "viz", "viz check prepixel layout overlap clip", "svg", "report", ["ocr"], "Pre-pixel layout lint"),
    ]
}

fn static_catalog() -> &'static [ToolManifest] {
    static INIT: Once = Once::new();
    static mut PTR: *const Vec<ToolManifest> = ptr::null();
    INIT.call_once(|| {
        let raw = Box::into_raw(Box::new(catalog()));
        unsafe {
            PTR = raw;
        }
    });
    unsafe { (*PTR).as_slice() }
}

pub fn find_tools(query: &str, k: usize) -> Vec<&'static ToolManifest> {
    if k == 0 {
        return Vec::new();
    }
    let tokens: Vec<String> = query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let cat = static_catalog();
    if tokens.is_empty() {
        return cat.iter().take(k).collect();
    }
    let mut scored: Vec<(i32, &'static ToolManifest)> = cat
        .iter()
        .filter_map(|m| {
            let id_l = m.id.to_ascii_lowercase();
            let sum_l = m.summary.to_ascii_lowercase();
            let mut s = 0i32;
            for t in &tokens {
                if id_l.contains(t.as_str()) {
                    s += 5;
                }
                if m.domain.contains(t.as_str()) {
                    s += 3;
                }
                if m.ai_sig.split_whitespace().any(|w| w == t.as_str()) {
                    s += 4;
                }
                if sum_l.contains(t.as_str()) {
                    s += 1;
                }
                if m.neg_scope.iter().any(|n| n.eq_ignore_ascii_case(t)) {
                    s -= 4;
                }
            }
            if s > 0 {
                Some((s, m))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(b.1.id)));
    scored.into_iter().take(k).map(|(_, m)| m).collect()
}

pub fn exec_stat_desc(data: &[f64]) -> (f64, f64, f64, f64) {
    if data.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let (mut min_v, mut max_v, mut sum) = (data[0], data[0], 0.0);
    for &x in data {
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
        sum += x;
    }
    let mean = sum / data.len() as f64;
    let std = if data.len() > 1 {
        let var = data
            .iter()
            .map(|x| (x - mean) * (x - mean))
            .sum::<f64>()
            / (data.len() - 1) as f64;
        var.sqrt()
    } else {
        0.0
    };
    (mean, std, min_v, max_v)
}

pub fn exec_stat_fdr_bh(pvals: &[f64]) -> Vec<f64> {
    let m = pvals.len();
    if m == 0 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| pvals[a].partial_cmp(&pvals[b]).unwrap_or(Ordering::Equal));
    let mut q = vec![0.0f64; m];
    let mut run_min = 1.0f64;
    for rank_rev in (0..m).rev() {
        let raw = pvals[order[rank_rev]] * (m as f64) / ((rank_rev + 1) as f64);
        if raw < run_min {
            run_min = raw;
        }
        q[order[rank_rev]] = run_min.clamp(0.0, 1.0);
    }
    q
}

pub fn exec_stat_ols(x: &[f64], y: &[f64]) -> Result<(f64, f64, f64), String> {
    if x.len() != y.len() || x.len() < 2 {
        return Err("need matching slices with len >= 2".into());
    }
    let n = x.len() as f64;
    let mx = x.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let dx = xi - mx;
        let dy = yi - my;
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    if sxx.abs() <= f64::EPSILON {
        return Err("zero variance in x".into());
    }
    let slope = sxy / sxx;
    let intercept = my - slope * mx;
    let r2 = if syy <= f64::EPSILON {
        1.0
    } else {
        (sxy * sxy) / (sxx * syy)
    };
    Ok((slope, intercept, r2))
}

pub fn exec_phys_unit_convert(val: f64, from: &str, to: &str) -> Result<f64, String> {
    const EV_J: f64 = 1.602_176_634e-19;
    let scale = |u: &str| match u {
        "m" => Some((0u8, 1.0)),
        "km" => Some((0, 1000.0)),
        "cm" => Some((0, 0.01)),
        "s" => Some((1, 1.0)),
        "ms" => Some((1, 0.001)),
        "J" => Some((2, 1.0)),
        "eV" => Some((2, EV_J)),
        _ => None,
    };
    if let (Some((df, sf)), Some((dt, st))) = (scale(from), scale(to)) {
        return if df == dt {
            Ok(val * sf / st)
        } else {
            Err("incompatible units".into())
        };
    }
    match (from, to) {
        ("K", "K") | ("C", "C") => Ok(val),
        ("K", "C") => Ok(val - 273.15),
        ("C", "K") => Ok(val + 273.15),
        _ => Err("unsupported unit pair".into()),
    }
}

pub fn exec_chem_balance(lhs: &[i128], rhs: &[i128]) -> bool {
    lhs.len() == rhs.len() && lhs.iter().zip(rhs.iter()).all(|(a, b)| a == b)
}

pub fn exec_ode_rk4_harmonic(
    x0: f64,
    v0: f64,
    omega: f64,
    dt: f64,
    steps: usize,
) -> (f64, f64, f64) {
    let w2 = omega * omega;
    let e0 = 0.5 * (v0 * v0 + w2 * x0 * x0);
    let (mut x, mut v) = (x0, v0);
    for _ in 0..steps {
        let (k1x, k1v) = (v, -w2 * x);
        let (k2x, k2v) = (v + 0.5 * dt * k1v, -w2 * (x + 0.5 * dt * k1x));
        let (k3x, k3v) = (v + 0.5 * dt * k2v, -w2 * (x + 0.5 * dt * k2x));
        let (k4x, k4v) = (v + dt * k3v, -w2 * (x + dt * k3x));
        x += (dt / 6.0) * (k1x + 2.0 * k2x + 2.0 * k3x + k4x);
        v += (dt / 6.0) * (k1v + 2.0 * k2v + 2.0 * k3v + k4v);
    }
    let ef = 0.5 * (v * v + w2 * x * x);
    (x, v, (ef - e0).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_tools_ranks_and_caps() {
        assert_eq!(catalog().len(), 12);
        let top = find_tools("bh fdr pval", 2);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].id, "stat.test.fdr_bh");
        assert_eq!(find_tools("prepixel layout", 1)[0].id, "viz.check.prepixel");
    }

    #[test]
    fn stats_ols_and_fdr_bh_exact() {
        let (m, s, lo, hi) = exec_stat_desc(&[2.0, 4.0, 6.0]);
        assert!((m - 4.0).abs() < 1e-12 && (s - 2.0).abs() < 1e-12 && lo == 2.0 && hi == 6.0);
        let (sl, ic, r2) = exec_stat_ols(&[0.0, 1.0, 2.0, 3.0], &[3.0, 5.0, 7.0, 9.0]).unwrap();
        assert!((sl - 2.0).abs() < 1e-12 && (ic - 3.0).abs() < 1e-12 && (r2 - 1.0).abs() < 1e-12);
        assert!(exec_stat_ols(&[1.0], &[1.0]).is_err());
        let q = exec_stat_fdr_bh(&[0.01, 0.04, 0.03, 0.20]);
        assert!((q[0] - 0.04).abs() < 1e-12 && (q[1] - 0.16 / 3.0).abs() < 1e-12);
        assert!((q[2] - 0.16 / 3.0).abs() < 1e-12 && (q[3] - 0.20).abs() < 1e-12);
    }

    #[test]
    fn units_chem_and_rk4() {
        assert!((exec_phys_unit_convert(1.5, "km", "m").unwrap() - 1500.0).abs() < 1e-9);
        assert!((exec_phys_unit_convert(250.0, "cm", "m").unwrap() - 2.5).abs() < 1e-12);
        assert!((exec_phys_unit_convert(2.0, "s", "ms").unwrap() - 2000.0).abs() < 1e-9);
        assert!((exec_phys_unit_convert(0.0, "C", "K").unwrap() - 273.15).abs() < 1e-12);
        assert!((exec_phys_unit_convert(300.0, "K", "C").unwrap() - 26.85).abs() < 1e-12);
        let j = exec_phys_unit_convert(1.0, "eV", "J").unwrap();
        assert!((exec_phys_unit_convert(j, "J", "eV").unwrap() - 1.0).abs() < 1e-12);
        assert!(exec_phys_unit_convert(1.0, "m", "s").is_err());
        assert!(exec_chem_balance(&[4, 2], &[4, 2]));
        assert!(!exec_chem_balance(&[4, 2], &[4, 1]));
        let (x, _v, drift) = exec_ode_rk4_harmonic(1.0, 0.0, 1.0, 0.01, 628);
        assert!((x - 1.0).abs() < 1e-2 && drift < 1e-7);
    }
}
