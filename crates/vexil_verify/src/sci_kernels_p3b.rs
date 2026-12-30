//! Phase 3B pure-`std` numerical kernels for `signal`, `climate`, and `materials`.
//! Zero external crates, zero `unsafe`, MSRV `rustc 1.63.0`.

use std::f64::consts::PI;

const H_PLANCK: f64 = 6.626_070_15e-34;
const C_LIGHT: f64 = 2.997_924_58e8;
const K_BOLTZ: f64 = 1.380_649e-23;
const SIGMA_SB: f64 = 5.670_374_419e-8;

fn check_finite_slice(xs: &[f64], label: &str) -> Result<(), String> {
    if xs.iter().any(|v| !v.is_finite()) {
        return Err(format!("non-finite value in {}", label));
    }
    Ok(())
}

fn check_finite_out(v: f64, label: &str) -> Result<f64, String> {
    if !v.is_finite() {
        return Err(format!("non-finite output in {}", label));
    }
    Ok(v)
}

pub fn exec_sig_hann(x: &[f64]) -> Result<Vec<f64>, String> {
    let n = x.len();
    if n == 0 || n > 4096 {
        return Err("hann len must be in 1..=4096".into());
    }
    check_finite_slice(x, "signal")?;
    if n == 1 {
        return Ok(vec![x[0]]);
    }
    let denom = (n - 1) as f64;
    let mut out = Vec::with_capacity(n);
    for (i, &val) in x.iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * PI * (i as f64) / denom).cos());
        out.push(check_finite_out(val * w, "hann")?);
    }
    Ok(out)
}

pub fn exec_sig_snr_db(sig: &[f64], noise: &[f64]) -> Result<f64, String> {
    if sig.is_empty() || sig.len() != noise.len() {
        return Err("signal and noise must be non-empty and same length".into());
    }
    check_finite_slice(sig, "signal")?;
    check_finite_slice(noise, "noise")?;
    let n = sig.len() as f64;
    let p_sig = sig.iter().map(|v| v * v).sum::<f64>() / n;
    let p_noise = noise.iter().map(|v| v * v).sum::<f64>() / n;
    if !p_sig.is_finite() || !p_noise.is_finite() || p_sig <= 0.0 || p_noise <= 0.0 {
        return Err("signal and noise power must be finite and > 0".into());
    }
    check_finite_out(10.0 * (p_sig.log10() - p_noise.log10()), "snr_db")
}

pub fn exec_sig_fir(x: &[f64], h: &[f64]) -> Result<Vec<f64>, String> {
    if x.is_empty() || x.len() > 4096 {
        return Err("x len must be in 1..=4096".into());
    }
    if h.is_empty() || h.len() > 256 {
        return Err("h len must be in 1..=256".into());
    }
    check_finite_slice(x, "x")?;
    check_finite_slice(h, "h")?;
    let mut y = Vec::with_capacity(x.len());
    for n in 0..x.len() {
        let mut acc = 0.0;
        let max_k = h.len().min(n + 1);
        for (k, &hk) in h.iter().enumerate().take(max_k) {
            acc += hk * x[n - k];
        }
        y.push(check_finite_out(acc, "fir")?);
    }
    Ok(y)
}

pub fn exec_clim_planck(lambda_m: f64, temp_k: f64) -> Result<f64, String> {
    if !lambda_m.is_finite() || !temp_k.is_finite() || lambda_m <= 0.0 || temp_k <= 0.0 {
        return Err("require finite lambda_m > 0 and temp_k > 0".into());
    }
    let exponent = H_PLANCK * C_LIGHT / (lambda_m * K_BOLTZ * temp_k);
    if !exponent.is_finite() || exponent > 709.0 {
        return Err("planck exponent overflow".into());
    }
    let denom = exponent.exp_m1();
    if !denom.is_finite() || denom <= 0.0 {
        return Err("planck denominator underflow/overflow".into());
    }
    let num = 2.0 * H_PLANCK * C_LIGHT * C_LIGHT / lambda_m.powi(5);
    check_finite_out(num / denom, "planck")
}

pub fn exec_clim_albedo_eq(s0_wm2: f64, albedo: f64) -> Result<f64, String> {
    if !s0_wm2.is_finite() || !albedo.is_finite() || s0_wm2 <= 0.0 || albedo < 0.0 || albedo >= 1.0
    {
        return Err("require finite s0_wm2 > 0 and 0 <= albedo < 1".into());
    }
    let base = s0_wm2 * (1.0 - albedo) / (4.0 * SIGMA_SB);
    if !base.is_finite() || base <= 0.0 {
        return Err("albedo_eq overflow".into());
    }
    check_finite_out(base.powf(0.25), "albedo_eq")
}

pub fn exec_clim_clausius(temp_k: f64) -> Result<f64, String> {
    if !temp_k.is_finite() || temp_k < 200.0 || temp_k > 373.15 {
        return Err("require finite temp_k in 200..=373.15 K".into());
    }
    let tc = temp_k - 273.15;
    let p_pa = 610.94 * (17.625 * tc / (tc + 243.04)).exp();
    check_finite_out(p_pa, "clausius")
}

pub fn exec_clim_co2_forcing(c_ppm: f64, c0_ppm: f64) -> Result<f64, String> {
    if !c_ppm.is_finite() || !c0_ppm.is_finite() || c_ppm <= 0.0 || c0_ppm <= 0.0 {
        return Err("require finite c_ppm > 0 and c0_ppm > 0".into());
    }
    check_finite_out(5.35 * (c_ppm.ln() - c0_ppm.ln()), "co2_forcing")
}

pub fn exec_mat_young(stress_pa: f64, strain: f64) -> Result<f64, String> {
    if !stress_pa.is_finite() || !strain.is_finite() || stress_pa < 0.0 || strain <= 0.0 {
        return Err("require finite stress_pa >= 0 and strain > 0".into());
    }
    check_finite_out(stress_pa / strain, "young")
}

pub fn exec_mat_fick(d_m2_s: f64, time_s: f64) -> Result<f64, String> {
    if !d_m2_s.is_finite() || !time_s.is_finite() || d_m2_s <= 0.0 || time_s < 0.0 {
        return Err("require finite d_m2_s > 0 and time_s >= 0".into());
    }
    let prod = d_m2_s * time_s;
    if !prod.is_finite() {
        return Err("fick product overflow".into());
    }
    check_finite_out(2.0 * prod.sqrt(), "fick")
}

pub fn exec_mat_hall_petch(sigma0_pa: f64, k_y: f64, d_m: f64) -> Result<f64, String> {
    if !sigma0_pa.is_finite()
        || !k_y.is_finite()
        || !d_m.is_finite()
        || sigma0_pa < 0.0
        || k_y < 0.0
        || d_m <= 0.0
    {
        return Err("require finite sigma0_pa >= 0, k_y >= 0, d_m > 0".into());
    }
    check_finite_out(sigma0_pa + k_y / d_m.sqrt(), "hall_petch")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_kernels_and_guards() {
        assert_eq!(exec_sig_hann(&[3.5]).unwrap(), vec![3.5]);
        let h = exec_sig_hann(&[1.0, 2.0, 1.0]).unwrap();
        assert!(h[0].abs() < 1e-12 && (h[1] - 2.0).abs() < 1e-12 && h[2].abs() < 1e-12);
        assert!(exec_sig_hann(&[]).is_err());

        let snr = exec_sig_snr_db(&[10.0, 10.0], &[1.0, 1.0]).unwrap();
        assert!((snr - 20.0).abs() < 1e-12);
        assert!(exec_sig_snr_db(&[1.0], &[0.0]).is_err());
        assert!(exec_sig_snr_db(&[1.0], &[1.0, 1.0]).is_err());

        let y = exec_sig_fir(&[1.0, 2.0, 3.0], &[0.5, 0.5]).unwrap();
        assert!((y[0] - 0.5).abs() < 1e-12 && (y[1] - 1.5).abs() < 1e-12 && (y[2] - 2.5).abs() < 1e-12);
        assert!(exec_sig_fir(&[], &[1.0]).is_err());
        assert!(exec_sig_fir(&[1.0], &[]).is_err());
    }

    #[test]
    fn climate_kernels_and_guards() {
        let b = exec_clim_planck(500e-9, 5778.0).unwrap();
        assert!(b > 2.5e13 && b < 2.8e13);
        assert!(exec_clim_planck(1e-12, 1.0).is_err());
        assert!(exec_clim_planck(0.0, 300.0).is_err());

        let teq = exec_clim_albedo_eq(1361.0, 0.30).unwrap();
        assert!((teq - 254.6).abs() < 0.5);
        assert!(exec_clim_albedo_eq(1361.0, 1.0).is_err());

        let es = exec_clim_clausius(273.15).unwrap();
        assert!((es - 610.94).abs() < 1e-9);
        assert!(exec_clim_clausius(199.0).is_err());
        assert!(exec_clim_clausius(400.0).is_err());

        let rf = exec_clim_co2_forcing(560.0, 280.0).unwrap();
        assert!((rf - 5.35 * 2.0f64.ln()).abs() < 1e-12);
        assert!(exec_clim_co2_forcing(0.0, 280.0).is_err());
    }

    #[test]
    fn materials_kernels_and_guards() {
        assert!((exec_mat_young(200e6, 0.001).unwrap() - 200e9).abs() < 1e-3);
        assert!(exec_mat_young(100.0, 0.0).is_err());

        assert!((exec_mat_fick(1e-4, 100.0).unwrap() - 0.2).abs() < 1e-12);
        assert!(exec_mat_fick(0.0, 10.0).is_err());

        assert!((exec_mat_hall_petch(100e6, 0.5e6, 0.25).unwrap() - 101e6).abs() < 1e-6);
        assert!(exec_mat_hall_petch(100e6, 0.5e6, 0.0).is_err());
    }
}
