//! Phase 1 native `[N]` scientific tool catalog, keyword/domain discovery, and 0-dep numerical kernels.
//! 100% safe `std`-only Rust (zero `unsafe`), MSRV `rustc 1.63.0`, zero external crates.

use std::cmp::Ordering;

pub const MAX_RK4_STEPS: usize = 1_000_000;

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
    pub neg_scope: &'static [&'static str],
    pub summary: &'static str,
}

static CATALOG: [ToolManifest; 12] = [
    ToolManifest {
        id: "stat.desc.summary",
        domain: "stats",
        tier: ToolTier::Native,
        ai_sig: "mean std min max summary descriptive",
        in_units: "scalar[]",
        out_unit: "tuple4",
        neg_scope: &["regression"],
        summary: "Sample descriptive stats",
    },
    ToolManifest {
        id: "stat.test.ttest",
        domain: "stats",
        tier: ToolTier::Native,
        ai_sig: "ttest pval hypothesis mean diff",
        in_units: "scalar[],scalar[]",
        out_unit: "t_p",
        neg_scope: &["anova"],
        summary: "Two-sample Student t-test",
    },
    ToolManifest {
        id: "stat.test.fdr_bh",
        domain: "stats",
        tier: ToolTier::Native,
        ai_sig: "fdr bh benjamini hochberg pval qval",
        in_units: "pval[]",
        out_unit: "qval[]",
        neg_scope: &["bonferroni"],
        summary: "BH FDR adjusted q-values",
    },
    ToolManifest {
        id: "stat.ols.fit",
        domain: "stats",
        tier: ToolTier::Native,
        ai_sig: "ols linear regression slope intercept r2",
        in_units: "x[],y[]",
        out_unit: "fit",
        neg_scope: &["logistic"],
        summary: "Ordinary least squares fit",
    },
    ToolManifest {
        id: "phys.unit.convert",
        domain: "physics",
        tier: ToolTier::Native,
        ai_sig: "unit si convert m km cm s ms k c j ev",
        in_units: "val,unit,unit",
        out_unit: "val",
        neg_scope: &["currency"],
        summary: "SI and affine K<->C conversion",
    },
    ToolManifest {
        id: "phys.ode.rk4_harmonic",
        domain: "physics",
        tier: ToolTier::Native,
        ai_sig: "ode rk4 harmonic oscillator energy drift",
        in_units: "x0,v0,omega,dt,steps",
        out_unit: "x,v,dE",
        neg_scope: &["stiff"],
        summary: "RK4 harmonic oscillator",
    },
    ToolManifest {
        id: "chem.balance.check",
        domain: "chem",
        tier: ToolTier::Native,
        ai_sig: "chem stoichiometry balance equation atoms",
        in_units: "lhs[],rhs[]",
        out_unit: "bool",
        neg_scope: &["kinetics"],
        summary: "Atom-count balance check",
    },
    ToolManifest {
        id: "sig.fft.power",
        domain: "signal",
        tier: ToolTier::Native,
        ai_sig: "fft spectral power frequency psd",
        in_units: "signal[]",
        out_unit: "power[]",
        neg_scope: &["wavelet"],
        summary: "Power spectrum estimate",
    },
    ToolManifest {
        id: "viz.plot.scatter_ci",
        domain: "viz",
        tier: ToolTier::Native,
        ai_sig: "plot scatter confidence interval ci",
        in_units: "x[],y[]",
        out_unit: "svg",
        neg_scope: &["3d"],
        summary: "Scatter plot with CI",
    },
    ToolManifest {
        id: "viz.plot.line_band",
        domain: "viz",
        tier: ToolTier::Native,
        ai_sig: "plot line error band series",
        in_units: "x[],y[],band[]",
        out_unit: "svg",
        neg_scope: &["pie"],
        summary: "Line plot with shaded band",
    },
    ToolManifest {
        id: "viz.plot.hist_ecdf",
        domain: "viz",
        tier: ToolTier::Native,
        ai_sig: "plot histogram ecdf distribution",
        in_units: "scalar[]",
        out_unit: "svg",
        neg_scope: &["map"],
        summary: "Histogram and ECDF overlay",
    },
    ToolManifest {
        id: "viz.check.prepixel",
        domain: "viz",
        tier: ToolTier::Native,
        ai_sig: "viz check prepixel layout bar zero cmap",
        in_units: "ymin,ymax,cmap",
        out_unit: "manifest",
        neg_scope: &["ocr"],
        summary: "Pre-pixel layout and distortion lint",
    },
];

pub fn catalog() -> &'static [ToolManifest] {
    &CATALOG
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
    if tokens.is_empty() {
        return CATALOG.iter().take(k).collect();
    }
    let mut scored: Vec<(i32, &'static ToolManifest)> = CATALOG
        .iter()
        .chain(crate::sci_tools_ext::ext_catalog().iter())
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

pub fn exec_stat_desc(data: &[f64]) -> Result<(f64, f64, f64, f64), String> {
    if data.is_empty() {
        return Err("empty slice".into());
    }
    if data.iter().any(|x| !x.is_finite()) {
        return Err("non-finite value in data".into());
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
    Ok((mean, std, min_v, max_v))
}

pub fn exec_stat_fdr_bh(pvals: &[f64]) -> Result<Vec<f64>, String> {
    let m = pvals.len();
    if m == 0 {
        return Ok(Vec::new());
    }
    if pvals.iter().any(|p| !p.is_finite() || *p < 0.0 || *p > 1.0) {
        return Err("p-values must be finite and in [0, 1]".into());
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
    Ok(q)
}

pub fn exec_stat_ols(x: &[f64], y: &[f64]) -> Result<(f64, f64, f64), String> {
    if x.len() != y.len() || x.len() < 2 {
        return Err("need matching slices with len >= 2".into());
    }
    if x.iter().any(|v| !v.is_finite()) || y.iter().any(|v| !v.is_finite()) {
        return Err("non-finite value in OLS input".into());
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
    if !(sxx > f64::EPSILON) {
        return Err("zero variance in x".into());
    }
    let slope = sxy / sxx;
    let intercept = my - slope * mx;
    let r2 = if !(syy > f64::EPSILON) {
        1.0
    } else {
        ((sxy * sxy) / (sxx * syy)).clamp(0.0, 1.0)
    };
    Ok((slope, intercept, r2))
}

pub fn exec_phys_unit_convert(val: f64, from: &str, to: &str) -> Result<f64, String> {
    if !val.is_finite() {
        return Err("non-finite scalar input".into());
    }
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
        ("K", "K") => {
            if val < 0.0 { return Err("temperature below absolute zero (0 K)".into()); }
            Ok(val)
        }
        ("C", "C") => {
            if val < -273.15 { return Err("temperature below absolute zero (-273.15 C)".into()); }
            Ok(val)
        }
        ("K", "C") => {
            if val < 0.0 { return Err("temperature below absolute zero (0 K)".into()); }
            Ok(val - 273.15)
        }
        ("C", "K") => {
            if val < -273.15 { return Err("temperature below absolute zero (-273.15 C)".into()); }
            Ok(val + 273.15)
        }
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
) -> Result<(f64, f64, f64), String> {
    if !x0.is_finite() || !v0.is_finite() || !omega.is_finite() || !dt.is_finite() || dt <= 0.0 {
        return Err("RK4 parameters must be finite with dt > 0".into());
    }
    if steps > MAX_RK4_STEPS {
        return Err(format!("RK4 steps exceed cap {}", MAX_RK4_STEPS));
    }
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
    Ok((x, v, (ef - e0).abs()))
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
    fn stats_ols_and_fdr_bh_exact_and_safe() {
        let (m, s, lo, hi) = exec_stat_desc(&[2.0, 4.0, 6.0]).unwrap();
        assert!((m - 4.0).abs() < 1e-12 && (s - 2.0).abs() < 1e-12 && lo == 2.0 && hi == 6.0);
        assert!(exec_stat_desc(&[f64::NAN]).is_err());

        let (sl, ic, r2) = exec_stat_ols(&[0.0, 1.0, 2.0, 3.0], &[3.0, 5.0, 7.0, 9.0]).unwrap();
        assert!((sl - 2.0).abs() < 1e-12 && (ic - 3.0).abs() < 1e-12 && (r2 - 1.0).abs() < 1e-12);
        assert!(exec_stat_ols(&[1.0], &[1.0]).is_err());
        assert!(exec_stat_ols(&[0.0, f64::NAN], &[1.0, 2.0]).is_err());

        let q = exec_stat_fdr_bh(&[0.01, 0.04, 0.03, 0.20]).unwrap();
        assert!((q[0] - 0.04).abs() < 1e-12 && (q[1] - 0.16 / 3.0).abs() < 1e-12);
        assert!((q[2] - 0.16 / 3.0).abs() < 1e-12 && (q[3] - 0.20).abs() < 1e-12);
        assert!(exec_stat_fdr_bh(&[-0.1, 0.5]).is_err());
        assert!(exec_stat_fdr_bh(&[f64::NAN]).is_err());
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
        assert!(exec_phys_unit_convert(f64::INFINITY, "m", "km").is_err());
        assert!(exec_chem_balance(&[4, 2], &[4, 2]));
        assert!(!exec_chem_balance(&[4, 2], &[4, 1]));
        let (x, _v, drift) = exec_ode_rk4_harmonic(1.0, 0.0, 1.0, 0.01, 628).unwrap();
        assert!((x - 1.0).abs() < 1e-2 && drift < 1e-7);
        assert!(exec_ode_rk4_harmonic(1.0, 0.0, 1.0, 0.01, MAX_RK4_STEPS + 1).is_err());
    }
}
