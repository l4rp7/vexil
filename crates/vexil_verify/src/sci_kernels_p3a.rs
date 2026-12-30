//! Phase 3A scientific kernels (pure `std`, zero `unsafe`, MSRV `rustc 1.63.0`).

const R_GAS: f64 = 8.314462618;
const F_CONST: f64 = 96485.33212;
const T_STD_K: f64 = 298.15;
const K_E: f64 = 8.9875517923e9;

fn fin(v: f64) -> Result<f64, String> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err("non-finite result".into())
    }
}

fn avg_ranks(vals: &[f64]) -> Vec<f64> {
    let n = vals.len();
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&a, &b| vals[a].total_cmp(&vals[b]));
    let mut ranks = vec![0.0; n];
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && vals[idx[j]] == vals[idx[i]] {
            j += 1;
        }
        let r = 0.5 * ((i + 1) + j) as f64;
        for &slot in &idx[i..j] {
            ranks[slot] = r;
        }
        i = j;
    }
    ranks
}

pub fn exec_stat_spearman(x: &[f64], y: &[f64]) -> Result<f64, String> {
    if x.len() != y.len() || x.len() < 2 {
        return Err("require matching lengths >= 2".into());
    }
    if x.iter().chain(y.iter()).any(|v| !v.is_finite()) {
        return Err("non-finite input".into());
    }
    let rx = avg_ranks(x);
    let ry = avg_ranks(y);
    let n = x.len() as f64;
    let mx = rx.iter().sum::<f64>() / n;
    let my = ry.iter().sum::<f64>() / n;
    let (mut num, mut vx, mut vy) = (0.0, 0.0, 0.0);
    for i in 0..x.len() {
        let (dx, dy) = (rx[i] - mx, ry[i] - my);
        num += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    let denom = (vx * vy).sqrt();
    if !(denom > 0.0 && denom.is_finite()) {
        return Err("zero variance in ranks".into());
    }
    fin(num / denom)
}

pub fn exec_stat_chi2_gof(obs: &[f64], exp: &[f64]) -> Result<f64, String> {
    if obs.len() != exp.len() || obs.len() < 2 {
        return Err("require matching lengths >= 2".into());
    }
    let mut sum = 0.0;
    for (&o, &e) in obs.iter().zip(exp.iter()) {
        if !o.is_finite() || !e.is_finite() || o < 0.0 || e <= 0.0 {
            return Err("require finite obs>=0 and exp>0".into());
        }
        let d = o - e;
        sum += (d * d) / e;
    }
    fin(sum)
}

pub fn exec_phys_coulomb(q1_c: f64, q2_c: f64, r_m: f64) -> Result<f64, String> {
    if !q1_c.is_finite() || !q2_c.is_finite() || !r_m.is_finite() || r_m <= 0.0 {
        return Err("require finite q1, q2 and r>0".into());
    }
    fin((K_E * (q1_c / r_m)) * (q2_c / r_m))
}

pub fn exec_phys_carnot(t_hot_k: f64, t_cold_k: f64) -> Result<f64, String> {
    if !t_hot_k.is_finite() || !t_cold_k.is_finite() || t_cold_k <= 0.0 || t_cold_k > t_hot_k {
        return Err("require finite 0 < t_cold <= t_hot".into());
    }
    fin(1.0 - t_cold_k / t_hot_k)
}

pub fn exec_phys_snell(n1: f64, n2: f64, theta1_deg: f64) -> Result<f64, String> {
    if !n1.is_finite()
        || !n2.is_finite()
        || !theta1_deg.is_finite()
        || n1 <= 0.0
        || n2 <= 0.0
        || theta1_deg < 0.0
        || theta1_deg >= 90.0
    {
        return Err("require finite n1>0, n2>0, 0<=theta1<90".into());
    }
    let sin_t2 = (n1 / n2) * theta1_deg.to_radians().sin();
    if !sin_t2.is_finite() || sin_t2 > 1.0 {
        return Err("total internal reflection".into());
    }
    fin(sin_t2.asin().to_degrees())
}

pub fn exec_chem_ph_buffer(pka: f64, base_m: f64, acid_m: f64) -> Result<f64, String> {
    if !pka.is_finite()
        || !base_m.is_finite()
        || !acid_m.is_finite()
        || base_m <= 0.0
        || acid_m <= 0.0
    {
        return Err("require finite pKa, base>0, acid>0".into());
    }
    fin(pka + (base_m / acid_m).log10())
}

pub fn exec_chem_arrhenius(a_pre: f64, ea_j_mol: f64, temp_k: f64) -> Result<f64, String> {
    if !a_pre.is_finite()
        || !ea_j_mol.is_finite()
        || !temp_k.is_finite()
        || a_pre <= 0.0
        || ea_j_mol < 0.0
        || temp_k <= 0.0
    {
        return Err("require finite A>0, Ea>=0, T>0".into());
    }
    fin(a_pre * (-ea_j_mol / (R_GAS * temp_k)).exp())
}

pub fn exec_chem_nernst(e0_v: f64, n_elec: f64, q_rxn: f64) -> Result<f64, String> {
    if !e0_v.is_finite()
        || !n_elec.is_finite()
        || !q_rxn.is_finite()
        || n_elec < 1.0
        || n_elec > 1000.0
        || n_elec.fract() != 0.0
        || q_rxn <= 0.0
    {
        return Err("require finite e0, integer n>=1, Q>0".into());
    }
    fin(e0_v - (R_GAS * T_STD_K / (n_elec * F_CONST)) * q_rxn.ln())
}

pub fn exec_bio_oligo_tm(seq: &str) -> Result<f64, String> {
    if seq.len() < 4 {
        return Err("require DNA len >= 4".into());
    }
    let (mut at, mut gc) = (0usize, 0usize);
    for b in seq.bytes() {
        match b.to_ascii_uppercase() {
            b'A' | b'T' => at += 1,
            b'G' | b'C' => gc += 1,
            _ => return Err("strict DNA ACGT only".into()),
        }
    }
    let tm = if seq.len() < 14 {
        2.0 * at as f64 + 4.0 * gc as f64
    } else {
        64.9 + 41.0 * (gc as f64 - 16.4) / seq.len() as f64
    };
    fin(tm)
}

pub fn exec_bio_mm_kinetics(s_conc: f64, vmax: f64, km: f64) -> Result<f64, String> {
    if !s_conc.is_finite()
        || !vmax.is_finite()
        || !km.is_finite()
        || s_conc < 0.0
        || vmax <= 0.0
        || km <= 0.0
    {
        return Err("require finite S>=0, Vmax>0, Km>0".into());
    }
    if s_conc > km {
        fin(vmax / (1.0 + km / s_conc))
    } else {
        fin(vmax * s_conc / (km + s_conc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_p3a_kernels_and_guards() {
        assert!((exec_stat_spearman(&[1.0, 2.0, 2.0, 3.0], &[10.0, 20.0, 20.0, 30.0]).unwrap() - 1.0).abs() < 1e-12);
        assert!(exec_stat_spearman(&[1.0, 1.0], &[1.0, 2.0]).is_err());

        assert!((exec_stat_chi2_gof(&[10.0, 20.0], &[10.0, 20.0]).unwrap()).abs() < 1e-12);
        assert!(exec_stat_chi2_gof(&[-1.0, 5.0], &[2.0, 5.0]).is_err());

        assert!((exec_phys_coulomb(1e-6, 1e-6, 1.0).unwrap() - 8.9875517923e-3).abs() < 1e-12);
        assert!(exec_phys_coulomb(1.0, 1.0, 0.0).is_err());

        assert!((exec_phys_carnot(600.0, 300.0).unwrap() - 0.5).abs() < 1e-12);
        assert!(exec_phys_carnot(300.0, 400.0).is_err());

        assert!((exec_phys_snell(1.0, 1.5, 30.0).unwrap() - 19.4712206).abs() < 1e-5);
        assert!(exec_phys_snell(1.5, 1.0, 60.0).is_err());

        assert!((exec_chem_ph_buffer(4.76, 1.0, 1.0).unwrap() - 4.76).abs() < 1e-12);
        assert!(exec_chem_ph_buffer(4.76, 0.0, 1.0).is_err());

        assert!((exec_chem_arrhenius(10.0, 0.0, 300.0).unwrap() - 10.0).abs() < 1e-12);
        assert!(exec_chem_arrhenius(10.0, 100.0, 0.0).is_err());

        assert!((exec_chem_nernst(1.1, 2.0, 1.0).unwrap() - 1.1).abs() < 1e-12);
        assert!(exec_chem_nernst(1.1, 1.5, 1.0).is_err());

        assert!((exec_bio_oligo_tm("ATGC").unwrap() - 12.0).abs() < 1e-12);
        assert!(
            (exec_bio_oligo_tm("ATGCATGCATGCAT").unwrap() - (64.9 + 41.0 * (6.0 - 16.4) / 14.0))
                .abs()
                < 1e-9
        );
        assert!(exec_bio_oligo_tm("AUGC").is_err());

        assert!((exec_bio_mm_kinetics(5.0, 10.0, 5.0).unwrap() - 5.0).abs() < 1e-12);
        assert!(exec_bio_mm_kinetics(1.0, 10.0, 0.0).is_err());
    }
}
