//! Phase 4 pure-`std` scientific kernels completing 100% catalog parity.
//! Zero external crates, zero `unsafe`, MSRV `rustc 1.63.0`.

use crate::sha256_hex;
use std::f64::consts::PI;
use std::fmt::Write;

const VIRIDIS: &[&str] = &["#440154", "#3b528b", "#21918c", "#5ec962", "#fde725"];

fn parse_groups(spec: &str) -> Result<Vec<Vec<f64>>, String> {
    let mut groups = Vec::new();
    for part in spec.split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let mut g = Vec::new();
        for tok in p.split(',') {
            let v: f64 = tok
                .trim()
                .parse()
                .map_err(|_| format!("bad float `{}`", tok.trim()))?;
            if !v.is_finite() {
                return Err("non-finite value in group".into());
            }
            g.push(v);
        }
        if g.is_empty() {
            return Err("empty group".into());
        }
        groups.push(g);
    }
    if groups.is_empty() || groups.len() > 64 {
        return Err("require 1..=64 groups".into());
    }
    Ok(groups)
}

/// One-way ANOVA F-statistic and degrees of freedom `(f_stat, df_between, df_within)`.
pub fn exec_stat_anova_oneway(groups_spec: &str) -> Result<(f64, usize, usize), String> {
    let groups = parse_groups(groups_spec)?;
    let k = groups.len();
    if k < 2 {
        return Err("ANOVA requires at least 2 groups".into());
    }
    let n_total: usize = groups.iter().map(|g| g.len()).sum();
    if n_total <= k {
        return Err("ANOVA requires total observations > number of groups".into());
    }
    let grand_mean = groups.iter().flat_map(|g| g.iter()).sum::<f64>() / n_total as f64;
    let mut ssb = 0.0;
    let mut ssw = 0.0;
    for g in &groups {
        let m = g.iter().sum::<f64>() / g.len() as f64;
        ssb += g.len() as f64 * (m - grand_mean) * (m - grand_mean);
        for &x in g {
            ssw += (x - m) * (x - m);
        }
    }
    let df1 = k - 1;
    let df2 = n_total - k;
    let msb = ssb / df1 as f64;
    let msw = ssw / df2 as f64;
    if !msb.is_finite() || !msw.is_finite() || msw <= 0.0 {
        return Err("zero or non-finite within-group variance".into());
    }
    let f = msb / msw;
    if !f.is_finite() {
        return Err("non-finite F-statistic".into());
    }
    Ok((f, df1, df2))
}

/// Smith-Waterman local sequence alignment score (match +2, mismatch -1, linear gap -2).
pub fn exec_bio_align_sw(a: &str, b: &str) -> Result<i64, String> {
    if a.is_empty() || b.is_empty() || a.len() > 1024 || b.len() > 1024 {
        return Err("sequences must be 1..=1024 chars".into());
    }
    let ab: Vec<u8> = a.bytes().map(|c| c.to_ascii_uppercase()).collect();
    let bb: Vec<u8> = b.bytes().map(|c| c.to_ascii_uppercase()).collect();
    if ab.iter().chain(bb.iter()).any(|c| !c.is_ascii_alphabetic()) {
        return Err("sequences must contain ASCII letters only".into());
    }
    let m = bb.len();
    let mut prev = vec![0i64; m + 1];
    let mut curr = vec![0i64; m + 1];
    let mut best = 0i64;
    for &ca in &ab {
        curr[0] = 0;
        for (j, &cb) in bb.iter().enumerate() {
            let sub = if ca == cb { 2 } else { -1 };
            let diag = prev[j] + sub;
            let up = prev[j + 1] - 2;
            let left = curr[j] - 2;
            let v = 0.max(diag).max(up).max(left);
            curr[j + 1] = v;
            if v > best {
                best = v;
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    Ok(best)
}

/// Saitou-Nei Neighbor-Joining phylogenetic tree returning Newick string.
pub fn exec_bio_phylo_nj(dist_spec: &str) -> Result<String, String> {
    let mut mat = parse_groups(dist_spec)?;
    let n = mat.len();
    if n < 3 || n > 32 {
        return Err("neighbor-joining requires 3..=32 taxa".into());
    }
    for (i, row) in mat.iter().enumerate() {
        if row.len() != n {
            return Err("distance matrix must be square".into());
        }
        if row[i].abs() > 1e-12 {
            return Err("diagonal distances must be 0".into());
        }
        for (j, &v) in row.iter().enumerate() {
            if v < 0.0 || (v - mat[j][i]).abs() > 1e-9 {
                return Err("distance matrix must be non-negative and symmetric".into());
            }
        }
    }
    let mut labels: Vec<String> = (0..n).map(|i| format!("T{}", i)).collect();
    while mat.len() > 2 {
        let m = mat.len();
        let r: Vec<f64> = mat.iter().map(|row| row.iter().sum::<f64>()).collect();
        let (mut bi, mut bj, mut best_q) = (0usize, 1usize, f64::INFINITY);
        for i in 0..m {
            for j in (i + 1)..m {
                let q = (m as f64 - 2.0) * mat[i][j] - r[i] - r[j];
                if q < best_q {
                    best_q = q;
                    bi = i;
                    bj = j;
                }
            }
        }
        let dij = mat[bi][bj];
        let li = (0.5 * dij + (r[bi] - r[bj]) / (2.0 * (m as f64 - 2.0))).max(0.0);
        let lj = (dij - li).max(0.0);
        let merged = format!("({}:{:.4},{}:{:.4})", labels[bi], li, labels[bj], lj);

        let mut keep = Vec::with_capacity(m - 2);
        for idx in 0..m {
            if idx != bi && idx != bj {
                keep.push(idx);
            }
        }
        let new_m = keep.len() + 1;
        let mut next_mat = vec![vec![0.0; new_m]; new_m];
        let mut next_labels = Vec::with_capacity(new_m);
        for (ni, &oi) in keep.iter().enumerate() {
            next_labels.push(labels[oi].clone());
            for (nj, &oj) in keep.iter().enumerate() {
                next_mat[ni][nj] = mat[oi][oj];
            }
            let d_new = (0.5 * (mat[bi][oi] + mat[bj][oi] - dij)).max(0.0);
            next_mat[ni][new_m - 1] = d_new;
            next_mat[new_m - 1][ni] = d_new;
        }
        next_labels.push(merged);
        mat = next_mat;
        labels = next_labels;
    }
    let d_last = (mat[0][1] * 0.5).max(0.0);
    Ok(format!("({}:{:.4},{}:{:.4});", labels[0], d_last, labels[1], d_last))
}

/// Welch overlapped Hann-windowed PSD estimate.
pub fn exec_sig_welch_psd(x: &[f64], fs: f64) -> Result<Vec<f64>, String> {
    if x.len() < 4 || x.len() > 4096 {
        return Err("signal len must be in 4..=4096".into());
    }
    if !fs.is_finite() || fs <= 0.0 || x.iter().any(|v| !v.is_finite()) {
        return Err("require finite signal and fs > 0".into());
    }
    let seg_len = x.len().min(64);
    let hop = (seg_len / 2).max(1);
    let win: Vec<f64> = (0..seg_len)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / (seg_len - 1) as f64).cos()))
        .collect();
    let u_norm: f64 = win.iter().map(|w| w * w).sum();
    let n_bins = seg_len / 2 + 1;
    let mut acc = vec![0.0; n_bins];
    let mut n_segs = 0usize;
    let mut start = 0usize;
    while start + seg_len <= x.len() {
        for (k, slot) in acc.iter_mut().enumerate() {
            let (mut re, mut im) = (0.0, 0.0);
            for n in 0..seg_len {
                let s = x[start + n] * win[n];
                let ang = -2.0 * PI * (k * n) as f64 / seg_len as f64;
                re += s * ang.cos();
                im += s * ang.sin();
            }
            let scale = if k == 0 || (seg_len % 2 == 0 && k == n_bins - 1) {
                1.0
            } else {
                2.0
            };
            *slot += scale * (re * re + im * im) / (fs * u_norm);
        }
        n_segs += 1;
        start += hop;
    }
    if n_segs == 0 {
        return Err("no valid Welch segments".into());
    }
    for v in &mut acc {
        *v /= n_segs as f64;
        if !v.is_finite() {
            return Err("non-finite PSD output".into());
        }
    }
    Ok(acc)
}

/// Nino 3.4 ENSO 3-month running anomaly (ONI) mean peak from monthly SST anomalies (K).
pub fn exec_clim_idx_enso(sst_anom: &[f64]) -> Result<f64, String> {
    if sst_anom.len() < 3 || sst_anom.len() > 4096 {
        return Err("ENSO index requires 3..=4096 monthly anomalies".into());
    }
    if sst_anom.iter().any(|v| !v.is_finite()) {
        return Err("non-finite SST anomaly".into());
    }
    let mut peak = 0.0f64;
    let mut has_peak = false;
    for w in sst_anom.windows(3) {
        let oni = (w[0] + w[1] + w[2]) / 3.0;
        if !has_peak || oni.abs() > peak.abs() {
            peak = oni;
            has_peak = true;
        }
    }
    if !peak.is_finite() {
        return Err("non-finite ONI result".into());
    }
    Ok(peak)
}

/// Gaussian-broadened electronic density of states (DOS) on 16-point uniform energy grid.
pub fn exec_mat_dos_smear(energies: &[f64], sigma: f64) -> Result<Vec<f64>, String> {
    if energies.is_empty() || energies.len() > 4096 {
        return Err("energies len must be in 1..=4096".into());
    }
    if !sigma.is_finite() || sigma <= 0.0 || energies.iter().any(|v| !v.is_finite()) {
        return Err("require finite energies and sigma > 0".into());
    }
    let mut emin = energies[0];
    let mut emax = energies[0];
    for &e in energies {
        if e < emin {
            emin = e;
        }
        if e > emax {
            emax = e;
        }
    }
    let lo = emin - 2.0 * sigma;
    let hi = emax + 2.0 * sigma;
    let grid_n = 16usize;
    let norm = 1.0 / (sigma * (2.0 * PI).sqrt());
    let mut dos = Vec::with_capacity(grid_n);
    for i in 0..grid_n {
        let e_grid = lo + (hi - lo) * (i as f64) / ((grid_n - 1) as f64);
        let mut sum = 0.0;
        for &e in energies {
            let z = (e_grid - e) / sigma;
            sum += (-0.5 * z * z).exp();
        }
        let val = norm * sum / energies.len() as f64;
        if !val.is_finite() {
            return Err("non-finite DOS output".into());
        }
        dos.push(val);
    }
    Ok(dos)
}

/// Deterministic viridis SVG heatmap from semicolon-delimited matrix string.
pub fn render_heatmap_svg(mat_spec: &str) -> Result<String, String> {
    let mat = parse_groups(mat_spec)?;
    let rows = mat.len();
    let cols = mat[0].len();
    if rows > 64 || cols == 0 || cols > 64 || mat.iter().any(|r| r.len() != cols) {
        return Err("heatmap requires rectangular 1..=64 x 1..=64 matrix".into());
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for r in &mat {
        for &v in r {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
    }
    let span = (hi - lo).max(1e-12);
    let cw = 544.0 / cols as f64;
    let ch = 264.0 / rows as f64;
    let mut cells = String::new();
    for (r, row) in mat.iter().enumerate() {
        for (c, &v) in row.iter().enumerate() {
            let t = ((v - lo) / span).clamp(0.0, 1.0);
            let ci = ((t * (VIRIDIS.len() - 1) as f64).round() as usize).min(VIRIDIS.len() - 1);
            let _ = write!(
                cells,
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{}\"/>",
                48.0 + c as f64 * cw,
                48.0 + r as f64 * ch,
                cw,
                ch,
                VIRIDIS[ci]
            );
        }
    }
    let sha = sha256_hex(mat_spec.as_bytes());
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 640 360\"><metadata>sha256:{}</metadata>{}</svg>",
        sha, cells
    ))
}

/// Deterministic KDE-smoothed SVG violin plot from semicolon-delimited groups string.
pub fn render_violin_svg(groups_spec: &str) -> Result<String, String> {
    let groups = parse_groups(groups_spec)?;
    if groups.iter().any(|g| g.len() < 2) {
        return Err("violin plot requires >= 2 values per group".into());
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for g in &groups {
        for &v in g {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
    }
    let span = (hi - lo).max(1.0);
    let bw = 0.25 * span;
    let step_x = 544.0 / groups.len() as f64;
    let mut polys = String::new();
    for (gi, g) in groups.iter().enumerate() {
        let cx = 48.0 + (gi as f64 + 0.5) * step_x;
        let samples = 12usize;
        let mut dens = Vec::with_capacity(samples);
        let mut max_d = 1e-12f64;
        for s in 0..samples {
            let yv = lo + span * (s as f64) / ((samples - 1) as f64);
            let d: f64 = g
                .iter()
                .map(|&x| (-0.5 * ((yv - x) / bw).powi(2)).exp())
                .sum();
            if d > max_d {
                max_d = d;
            }
            dens.push((yv, d));
        }
        let half_w = (step_x * 0.38).min(60.0);
        let mut pts = String::new();
        for &(yv, d) in &dens {
            let py = 312.0 - ((yv - lo) / span) * 264.0;
            let dx = (d / max_d) * half_w;
            let _ = write!(pts, "{:.1},{:.1} ", cx + dx, py);
        }
        for &(yv, d) in dens.iter().rev() {
            let py = 312.0 - ((yv - lo) / span) * 264.0;
            let dx = (d / max_d) * half_w;
            let _ = write!(pts, "{:.1},{:.1} ", cx - dx, py);
        }
        let color = VIRIDIS[gi % VIRIDIS.len()];
        let _ = write!(
            polys,
            "<polygon points=\"{}\" fill=\"{}\" fill-opacity=\"0.65\"/>",
            pts.trim(),
            color
        );
    }
    let sha = sha256_hex(groups_spec.as_bytes());
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 640 360\"><metadata>sha256:{}</metadata>{}</svg>",
        sha, polys
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_p4_kernels_and_guards() {
        let (f, df1, df2) = exec_stat_anova_oneway("1,2,3;10,11,12").unwrap();
        assert!(f > 100.0 && df1 == 1 && df2 == 4);
        assert!(exec_stat_anova_oneway("1,2,3").is_err());

        assert_eq!(exec_bio_align_sw("ACGTACGT", "ACGTCGT").unwrap(), 12);
        assert!(exec_bio_align_sw("", "ACGT").is_err());

        let nwk = exec_bio_phylo_nj("0,5,9;5,0,10;9,10,0").unwrap();
        assert!(nwk.starts_with('(') && nwk.ends_with(';'));
        assert!(exec_bio_phylo_nj("0,1;1,0").is_err());

        let psd = exec_sig_welch_psd(&[1.0, 0.0, -1.0, 0.0, 1.0, 0.0, -1.0, 0.0], 8.0).unwrap();
        assert!(!psd.is_empty());
        assert!(exec_sig_welch_psd(&[1.0, 2.0], 8.0).is_err());

        let oni = exec_clim_idx_enso(&[0.2, 0.5, 0.8, 1.1, 1.4]).unwrap();
        assert!((oni - 1.1).abs() < 1e-12);
        assert!(exec_clim_idx_enso(&[0.1, 0.2]).is_err());

        let dos = exec_mat_dos_smear(&[-1.0, 0.0, 1.0], 0.5).unwrap();
        assert_eq!(dos.len(), 16);
        assert!(exec_mat_dos_smear(&[0.0], 0.0).is_err());

        assert!(render_heatmap_svg("1,2;3,4").unwrap().contains("<rect"));
        assert!(render_violin_svg("1,2,3;4,5,6").unwrap().contains("<polygon"));
    }
}
