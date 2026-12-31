//! Phase 2 extended scientific tool catalog (48 tools -> 60 total with `sci_tools::CATALOG`)
//! and 6 safe 0-dep numerical kernels. Zero `unsafe`, MSRV `rustc 1.63.0`, zero external crates.

use crate::sci_tools::{ToolManifest, ToolTier};

const fn tm(
    id: &'static str,
    domain: &'static str,
    tier: ToolTier,
    ai_sig: &'static str,
    in_units: &'static str,
    out_unit: &'static str,
    neg_scope: &'static [&'static str],
    summary: &'static str,
) -> ToolManifest {
    ToolManifest {
        id,
        domain,
        tier,
        ai_sig,
        in_units,
        out_unit,
        neg_scope,
        summary,
    }
}

static EXT_CATALOG: [ToolManifest; 53] = [
    tm("stat.welch.ttest", "stats", ToolTier::Native, "welch ttest df mean", "x[],y[]", "t_df", &["paired"], "Welch t-test"),
    tm("stat.anova.oneway", "stats", ToolTier::Wasm, "anova fstat group", "g[][]", "f_p", &["manova"], "One-way ANOVA"),
    tm("stat.chi2.gof", "stats", ToolTier::Wasm, "chi2 goodness fit", "obs[],exp[]", "chi2", &["fisher"], "Chi-squared test"),
    tm("stat.corr.spearman", "stats", ToolTier::Native, "spearman rank corr", "x[],y[]", "rho", &["pearson"], "Spearman rho"),
    tm("stat.boot.ci", "stats", ToolTier::Sidecar, "bootstrap ci quantile", "x[],n", "ci2", &["bayes"], "Bootstrap CI"),
    tm("stat.mcmc.nuts", "stats", ToolTier::Sidecar, "mcmc nuts posterior", "model", "trace", &["ols"], "NUTS sampler"),
    tm("phys.gas.ideal", "physics", ToolTier::Native, "ideal gas pressure pv nrt", "mol,K,m3", "Pa", &["vdw"], "Ideal gas law"),
    tm("phys.em.coulomb", "physics", ToolTier::Native, "coulomb force charge", "C,C,m", "N", &["qed"], "Coulomb force"),
    tm("phys.thermo.carnot", "physics", ToolTier::Native, "carnot efficiency", "K,K", "frac", &["otto"], "Carnot efficiency"),
    tm("phys.optics.snell", "physics", ToolTier::Native, "snell refraction angle", "n,n,deg", "deg", &["wave"], "Snell law"),
    tm("phys.fem.poisson", "physics", ToolTier::Sidecar, "fem poisson pde", "mesh", "field", &["ode"], "2D Poisson FEM"),
    tm("phys.quantum.tdse", "physics", ToolTier::Sidecar, "schrodinger tdse", "psi0,V", "psi", &["classical"], "TDSE solver"),
    tm("chem.mass.molar", "chem", ToolTier::Native, "molar mass formula iupac", "str", "g/mol", &["isotope"], "IUPAC molar mass"),
    tm("chem.ph.buffer", "chem", ToolTier::Native, "henderson hasselbalch ph", "pKa,M,M", "pH", &["strong"], "Buffer pH"),
    tm("chem.arrhenius.k", "chem", ToolTier::Native, "arrhenius rate Ea", "A,J/mol,K", "1/s", &["enzyme"], "Arrhenius rate"),
    tm("chem.nernst.emf", "chem", ToolTier::Native, "nernst redox cell", "V,n,Q", "V", &["dft"], "Nernst potential"),
    tm("chem.rdkit.desc", "chem", ToolTier::Sidecar, "smiles logp mw", "smiles", "desc", &["image"], "RDKit descriptors"),
    tm("chem.dft.sp", "chem", ToolTier::Sidecar, "dft energy homo lumo", "xyz", "Ha", &["md"], "DFT single point"),
    tm("bio.seq.gc", "bio", ToolTier::Native, "dna rna gc content", "seq", "frac", &["protein"], "GC content"),
    tm("bio.seq.tm", "bio", ToolTier::Native, "primer melting temp", "seq", "C", &["fold"], "Oligo Tm"),
    tm("bio.kin.mm", "bio", ToolTier::Native, "michaelis menten vmax km", "S,Vm,Km", "rate", &["hill"], "MM kinetics"),
    tm("bio.align.sw", "bio", ToolTier::Wasm, "smith waterman align", "seq,seq", "score", &["blast"], "Local alignment"),
    tm("bio.fold.rna", "bio", ToolTier::Sidecar, "rna secondary mfe", "seq", "dot", &["dna"], "RNA MFE fold"),
    tm("bio.phylo.nj", "bio", ToolTier::Wasm, "neighbor joining tree", "dist[][]", "nwk", &["ml"], "NJ phylogeny"),
    tm("sig.fft.power", "signal", ToolTier::Native, "fft dft power spectrum", "x[]", "pow[]", &["wavelet"], "DFT power spectrum"),
    tm("sig.win.hann", "signal", ToolTier::Native, "hann window taper", "x[]", "x[]", &["kaiser"], "Hann window"),
    tm("sig.filt.fir", "signal", ToolTier::Wasm, "fir lowpass filter", "x[],h[]", "y[]", &["iir"], "FIR convolution"),
    tm("sig.snr.db", "signal", ToolTier::Native, "snr db signal noise", "sig,noi", "dB", &["thd"], "SNR in dB"),
    tm("sig.welch.psd", "signal", ToolTier::Wasm, "welch psd periodogram", "x[],fs", "psd[]", &["cepstrum"], "Welch PSD"),
    tm("sig.stft.spec", "signal", ToolTier::Sidecar, "stft spectrogram", "x[],win", "mat", &["fft"], "STFT spectrogram"),
    tm("clim.rad.planck", "climate", ToolTier::Native, "planck blackbody radiance", "m,K", "W/m2", &["rayleigh"], "Planck radiance"),
    tm("clim.albedo.eq", "climate", ToolTier::Native, "equilibrium temp albedo", "W/m2,a", "K", &["gcm"], "Planetary eq temp"),
    tm("clim.sat.clausius", "climate", ToolTier::Native, "clausius clapeyron vapor", "K", "Pa", &["ice"], "Sat vapor pressure"),
    tm("clim.idx.enso", "climate", ToolTier::Wasm, "enso nino34 anomaly", "sst[]", "K", &["nao"], "Nino3.4 index"),
    tm("clim.netcdf.slice", "climate", ToolTier::Sidecar, "netcdf grid subset", "nc,box", "grid", &["csv"], "NetCDF slice"),
    tm("clim.co2.forcing", "climate", ToolTier::Native, "co2 radiative forcing", "ppm,ppm", "W/m2", &["ch4"], "CO2 RF estimate"),
    tm("mat.xrd.bragg", "materials", ToolTier::Native, "bragg d spacing xrd", "nm,deg,n", "nm", &["rietveld"], "Bragg d-spacing"),
    tm("mat.mech.young", "materials", ToolTier::Native, "stress strain young modulus", "Pa,1", "Pa", &["plastic"], "Hooke Young mod"),
    tm("mat.diff.fick", "materials", ToolTier::Native, "fick diffusion length", "m2/s,s", "m", &["drift"], "Diffusion length"),
    tm("mat.hall.petch", "materials", ToolTier::Native, "hall petch grain yield", "Pa,k,m", "Pa", &["creep"], "Hall-Petch yield"),
    tm("mat.dos.smear", "materials", ToolTier::Wasm, "electronic dos gaussian", "e[],s", "dos[]", &["band"], "Gaussian DOS"),
    tm("mat.md.lammps", "materials", ToolTier::Sidecar, "lammps md trajectory", "in", "dump", &["dft"], "LAMMPS MD run"),
    tm("viz.svg.scatter", "viz", ToolTier::Native, "svg scatter plot", "x[],y[]", "svg", &["3d"], "SVG scatter plot"),
    tm("viz.svg.hist", "viz", ToolTier::Native, "svg histogram bins", "x[],bins", "svg", &["kde"], "SVG histogram"),
    tm("viz.svg.heatmap", "viz", ToolTier::Wasm, "svg heatmap matrix", "mat", "svg", &["geo"], "SVG heatmap"),
    tm("viz.svg.violin", "viz", ToolTier::Wasm, "svg violin density", "g[][]", "svg", &["pie"], "SVG violin plot"),
    tm("viz.geo.choropleth", "viz", ToolTier::Sidecar, "map choropleth geojson", "geo,val", "svg", &["scatter"], "Geo choropleth"),
    tm("viz.mol.render", "viz", ToolTier::Sidecar, "molecule 3d pdb render", "pdb", "png", &["2d"], "3D mol render"),
    tm("math.lin.solve", "math", ToolTier::Native, "linear system solve matrix Ax=b gaussian", "A[][],b[]", "x[]", &["nonlinear"], "Dense linear solver"),
    tm("math.lin.eig_sym", "math", ToolTier::Native, "symmetric matrix eigenvalues jacobi spectrum", "A[][]", "eig[]", &["nonsymmetric"], "Symmetric eigenvalues"),
    tm("math.iv.krawczyk", "math", ToolTier::Native, "interval krawczyk root enclosure certification", "xlo,xhi,flo,fhi,jlo,jhi", "cert", &["heuristic"], "1D Krawczyk verifier"),
    tm("math.ode.hopf_l1", "math", ToolTier::Native, "hopf bautin first lyapunov coefficient l1", "w0,g20,g11,g21", "l1", &["saddle"], "Hopf l1 classifier"),
    tm("doc.preprint", "doc", ToolTier::Native, "arxiv preprint latex markdown paper witness certificate", "witness_path,format", "text", &["unverified"], "Generate tamper-evident arXiv-ready LaTeX/Markdown preprint from verified witness"),
];

pub fn ext_catalog() -> &'static [ToolManifest] {
    &EXT_CATALOG
}

fn mean_var(xs: &[f64]) -> Result<(f64, f64), String> {
    if xs.len() < 2 {
        return Err("need len >= 2".into());
    }
    if xs.iter().any(|v| !v.is_finite()) {
        return Err("non-finite input".into());
    }
    let n = xs.len() as f64;
    let m = xs.iter().sum::<f64>() / n;
    if !m.is_finite() {
        return Err("mean overflow".into());
    }
    let v = xs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0);
    if !v.is_finite() {
        return Err("variance overflow".into());
    }
    Ok((m, v))
}

pub fn exec_stat_ttest(a: &[f64], b: &[f64]) -> Result<(f64, f64), String> {
    let (ma, va) = mean_var(a)?;
    let (mb, vb) = mean_var(b)?;
    let (na, nb) = (a.len() as f64, b.len() as f64);
    let (sa, sb) = (va / na, vb / nb);
    let se2 = sa + sb;
    if !(se2 > 0.0 && se2.is_finite()) {
        return Err("zero or non-finite variance".into());
    }
    let denom = sa * sa / (na - 1.0) + sb * sb / (nb - 1.0);
    if !denom.is_finite() || denom <= 0.0 {
        return Err("underflow in Welch-Satterthwaite denominator".into());
    }
    let t = (ma - mb) / se2.sqrt();
    let df = se2 * se2 / denom;
    if !t.is_finite() || !df.is_finite() {
        return Err("non-finite Welch t-test output".into());
    }
    Ok((t, df))
}

pub fn exec_sig_fft_power(signal: &[f64]) -> Result<Vec<f64>, String> {
    let n = signal.len();
    if n == 0 || n > 4096 {
        return Err("signal len must be 1..=4096".into());
    }
    if signal.iter().any(|v| !v.is_finite()) {
        return Err("non-finite signal".into());
    }
    let nf = n as f64;
    let two_pi_n = -2.0 * std::f64::consts::PI / nf;
    let mut out = Vec::with_capacity(n / 2 + 1);
    for k in 0..=(n / 2) {
        let (mut re, mut im) = (0.0, 0.0);
        for (t, &x) in signal.iter().enumerate() {
            let ang = two_pi_n * (k * t) as f64;
            re += x * ang.cos();
            im += x * ang.sin();
        }
        out.push((re * re + im * im) / nf);
    }
    Ok(out)
}

pub fn exec_bio_gc_content(seq: &str) -> Result<(f64, usize), String> {
    if seq.is_empty() {
        return Err("empty sequence".into());
    }
    let mut gc = 0usize;
    let mut has_t = false;
    let mut has_u = false;
    for b in seq.bytes() {
        match b.to_ascii_uppercase() {
            b'G' | b'C' => gc += 1,
            b'A' => {}
            b'T' => has_t = true,
            b'U' => has_u = true,
            _ => return Err(format!("invalid base: {}", b as char)),
        }
    }
    if has_t && has_u {
        return Err("mixed DNA (T) and RNA (U) bases".into());
    }
    Ok((gc as f64 / seq.len() as f64, seq.len()))
}

fn elem_mass(sym: &str) -> Option<f64> {
    match sym {
        "H" => Some(1.008),
        "He" => Some(4.0026),
        "Li" => Some(6.94),
        "C" => Some(12.011),
        "N" => Some(14.007),
        "O" => Some(15.999),
        "F" => Some(18.998),
        "Ne" => Some(20.180),
        "Na" => Some(22.990),
        "Mg" => Some(24.305),
        "Al" => Some(26.982),
        "Si" => Some(28.085),
        "P" => Some(30.974),
        "S" => Some(32.06),
        "Cl" => Some(35.45),
        "Ar" => Some(39.948),
        "K" => Some(39.098),
        "Ca" => Some(40.078),
        "Fe" => Some(55.845),
        "Cu" => Some(63.546),
        "Zn" => Some(65.38),
        "Br" => Some(79.904),
        "Ag" => Some(107.868),
        "I" => Some(126.904),
        "Au" => Some(196.967),
        _ => None,
    }
}

fn parse_count(bs: &[u8], i: &mut usize) -> Result<f64, String> {
    let start = *i;
    while *i < bs.len() && bs[*i].is_ascii_digit() {
        *i += 1;
    }
    if *i == start {
        return Ok(1.0);
    }
    let s = std::str::from_utf8(&bs[start..*i]).map_err(|_| "utf8")?;
    let c: usize = s.parse().map_err(|_| "bad count".to_string())?;
    if c == 0 {
        return Err("zero stoichiometry".into());
    }
    Ok(c as f64)
}

fn parse_group(bs: &[u8], i: &mut usize, stop_paren: bool, depth: usize) -> Result<f64, String> {
    if depth > 32 { return Err("parenthesis nesting exceeds limit (32)".into()); }
    let mut sum = 0.0;
    while *i < bs.len() {
        let b = bs[*i];
        if b == b')' {
            if !stop_paren {
                return Err("unmatched ')'".into());
            }
            *i += 1;
            return Ok(sum * parse_count(bs, i)?);
        } else if b == b'(' {
            *i += 1;
            sum += parse_group(bs, i, true, depth + 1)?;
        } else if b.is_ascii_uppercase() {
            let start = *i;
            *i += 1;
            if *i < bs.len() && bs[*i].is_ascii_lowercase() {
                *i += 1;
            }
            let sym = std::str::from_utf8(&bs[start..*i]).map_err(|_| "utf8")?;
            let m = elem_mass(sym).ok_or_else(|| format!("unknown element: {}", sym))?;
            sum += m * parse_count(bs, i)?;
        } else {
            return Err(format!("invalid char: {}", b as char));
        }
    }
    if stop_paren {
        return Err("unclosed '('".into());
    }
    Ok(sum)
}

pub fn exec_chem_molar_mass(formula: &str) -> Result<f64, String> {
    if formula.is_empty() {
        return Err("empty formula".into());
    }
    let mut i = 0;
    parse_group(formula.as_bytes(), &mut i, false, 0)
}

pub fn exec_phys_ideal_gas(n_mol: f64, temp_k: f64, vol_m3: f64) -> Result<f64, String> {
    if !n_mol.is_finite()
        || !temp_k.is_finite()
        || !vol_m3.is_finite()
        || n_mol < 0.0
        || temp_k <= 0.0
        || vol_m3 <= 0.0
    {
        return Err("require finite n>=0, T>0, V>0".into());
    }
    let p = n_mol * 8.314462618 * temp_k / vol_m3;
    if !p.is_finite() { return Err("ideal gas pressure overflow".into()); }
    Ok(p)
}

pub fn exec_mat_bragg_d(lambda_nm: f64, theta_deg: f64, order: u32) -> Result<f64, String> {
    if order < 1
        || !lambda_nm.is_finite()
        || lambda_nm <= 0.0
        || !theta_deg.is_finite()
        || theta_deg <= 0.0
        || theta_deg >= 90.0
    {
        return Err("require order>=1, lambda>0, 0<theta<90".into());
    }
    let d = order as f64 * lambda_nm / (2.0 * theta_deg.to_radians().sin());
    if !d.is_finite() { return Err("Bragg d-spacing overflow".into()); }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_len_48() {
        assert_eq!(ext_catalog().len(), 53);
    }

    #[test]
    fn kernels_ok_and_guards() {
        let (t, df) = exec_stat_ttest(&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]).unwrap();
        assert!((t + 3.6742346).abs() < 1e-5 && (df - 4.0).abs() < 1e-5);
        assert!(exec_stat_ttest(&[1.0], &[2.0, 3.0]).is_err());

        let p = exec_sig_fft_power(&[1.0, 0.0, -1.0, 0.0]).unwrap();
        assert_eq!(p.len(), 3);
        assert!((p[1] - 1.0).abs() < 1e-9);
        assert!(exec_sig_fft_power(&[]).is_err());

        assert_eq!(exec_bio_gc_content("ACGU").unwrap(), (0.5, 4));
        assert!(exec_bio_gc_content("AXG").is_err());

        assert!((exec_chem_molar_mass("H2O").unwrap() - 18.015).abs() < 1e-3);
        assert!((exec_chem_molar_mass("Ca(OH)2").unwrap() - 74.092).abs() < 1e-3);
        assert!((exec_chem_molar_mass("Ne").unwrap() - 20.180).abs() < 1e-3);
        assert!(exec_chem_molar_mass("Ca(OH").is_err());

        assert!((exec_phys_ideal_gas(1.0, 273.15, 0.022414).unwrap() - 101325.0).abs() < 5.0);
        assert!(exec_phys_ideal_gas(1.0, 0.0, 1.0).is_err());

        assert!((exec_mat_bragg_d(0.154, 30.0, 1).unwrap() - 0.154).abs() < 1e-6);
        assert!(exec_mat_bragg_d(0.154, 90.0, 1).is_err());
    }
}
