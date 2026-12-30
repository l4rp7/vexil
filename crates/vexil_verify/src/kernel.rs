//! Vexil-Science v3.1 — Tiny Independent Proof-Checking Kernel (De Bruijn Criterion).
//!
//! Zero external crates, zero search, zero trust in compilers or eigensolvers.
//! Independently verifies `vexil.proof_witness.v1` witnesses using ONLY:
//!   - checked `i128` integer arithmetic (exact conservation laws),
//!   - outward-rounded IEEE-754 bit-twiddle arithmetic (`next_up_f64` / `next_down_f64`),
//!   - Gershgorin + Cholesky residual bounds (proving P > 0 and A^T P + P A < 0),
//!   - pure-Rust FIPS 180-4 SHA-256 (`sha256_hex`) and span-stripped AST hashing.

use crate::{ast_canonical_hash, next_down_f64, next_up_f64, sha256_hex};
use vexil_ast::Module;

pub const KERNEL_VERSION: &str = "vexil-kernel-1.1";

#[derive(Debug, Clone)]
pub struct CheckedStep {
    pub id: String,
    pub rule: String,
    pub summary: String,
    pub lean_conservation: Option<(String, Vec<i128>, Vec<i128>)>,
    pub lean_sylvester: Option<(String, Vec<Vec<i128>>)>,
}

#[derive(Debug, Clone)]
pub struct KernelReport {
    pub kernel_version: &'static str,
    pub witness_sha256: String,
    pub module_sha256: String,
    pub title: String,
    pub axioms: Vec<String>,
    pub steps: Vec<CheckedStep>,
}

// --- Outward-rounded IEEE-754 interval primitives (no FMA, no libc rounding mode reliance) ---

#[inline]
fn add_up(a: f64, b: f64) -> f64 {
    let s = a + b;
    if !s.is_finite() { f64::INFINITY } else { next_up_f64(s) }
}
#[inline]
fn add_dn(a: f64, b: f64) -> f64 {
    let s = a + b;
    if !s.is_finite() { f64::NEG_INFINITY } else { next_down_f64(s) }
}
#[inline]
fn sub_up(a: f64, b: f64) -> f64 { add_up(a, -b) }
#[inline]
fn sub_dn(a: f64, b: f64) -> f64 { add_dn(a, -b) }
#[inline]
fn mul_up(a: f64, b: f64) -> f64 {
    let p = a * b;
    if !p.is_finite() { f64::INFINITY } else { next_up_f64(p) }
}
#[inline]
fn mul_dn(a: f64, b: f64) -> f64 {
    let p = a * b;
    if !p.is_finite() { f64::NEG_INFINITY } else { next_down_f64(p) }
}
#[inline]
fn div_up(a: f64, b: f64) -> f64 {
    if b == 0.0 { return f64::INFINITY; }
    let q = a / b;
    if !q.is_finite() { f64::INFINITY } else { next_up_f64(q) }
}
#[inline]
fn div_dn(a: f64, b: f64) -> f64 {
    if b == 0.0 { return f64::NEG_INFINITY; }
    let q = a / b;
    if !q.is_finite() { f64::NEG_INFINITY } else { next_down_f64(q) }
}
#[inline]
fn sqrt_up(x: f64) -> f64 {
    if x < 0.0 || !x.is_finite() { return f64::INFINITY; }
    if x == 0.0 { return 0.0; }
    next_up_f64(x.sqrt())
}
#[inline]
fn sqrt_dn(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() { return 0.0; }
    let s = next_down_f64(x.sqrt());
    if s < 0.0 { 0.0 } else { s }
}

// --- Minimal strict JSON parser (zero external crates, fails closed on syntax/trailing junk) ---

#[derive(Debug, Clone)]
enum JVal {
    Str(String),
    Num(f64),
    Arr(Vec<JVal>),
    Obj(Vec<(String, JVal)>),
}

struct JParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JParser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.i >= self.b.len() || self.b[self.i] != b'"' {
            return Err("expected JSON string".into());
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Ok(out);
            }
            if c == b'\\' {
                if self.i >= self.b.len() { return Err("unterminated escape".into()); }
                let e = self.b[self.i];
                self.i += 1;
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => return Err("unsupported JSON escape".into()),
                }
            } else {
                out.push(c as char);
            }
        }
        Err("unterminated JSON string".into())
    }
    fn parse_num(&mut self) -> Result<f64, String> {
        self.skip_ws();
        let start = self.i;
        while self.i < self.b.len() && matches!(self.b[self.i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "invalid utf8 num")?;
        let v: f64 = s.parse().map_err(|_| format!("invalid JSON number `{}`", s))?;
        if !v.is_finite() {
            return Err("non-finite JSON number rejected".into());
        }
        Ok(v)
    }
    fn parse_val(&mut self) -> Result<JVal, String> {
        self.skip_ws();
        if self.i >= self.b.len() { return Err("unexpected EOF".into()); }
        match self.b[self.i] {
            b'"' => Ok(JVal::Str(self.parse_str()?)),
            b'[' => {
                self.i += 1;
                let mut arr = Vec::new();
                self.skip_ws();
                if self.i < self.b.len() && self.b[self.i] == b']' { self.i += 1; return Ok(JVal::Arr(arr)); }
                loop {
                    arr.push(self.parse_val()?);
                    self.skip_ws();
                    if self.i < self.b.len() && self.b[self.i] == b',' { self.i += 1; continue; }
                    if self.i < self.b.len() && self.b[self.i] == b']' { self.i += 1; break; }
                    return Err("expected `,` or `]` in array".into());
                }
                Ok(JVal::Arr(arr))
            }
            b'{' => {
                self.i += 1;
                let mut kvs = Vec::new();
                self.skip_ws();
                if self.i < self.b.len() && self.b[self.i] == b'}' { self.i += 1; return Ok(JVal::Obj(kvs)); }
                loop {
                    let k = self.parse_str()?;
                    self.skip_ws();
                    if self.i >= self.b.len() || self.b[self.i] != b':' { return Err("expected `:`".into()); }
                    self.i += 1;
                    let v = self.parse_val()?;
                    if kvs.iter().any(|(ek, _)| ek == &k) {
                        return Err(format!("duplicate JSON key `{}` rejected", k));
                    }
                    kvs.push((k, v));
                    self.skip_ws();
                    if self.i < self.b.len() && self.b[self.i] == b',' { self.i += 1; continue; }
                    if self.i < self.b.len() && self.b[self.i] == b'}' { self.i += 1; break; }
                    return Err("expected `,` or `}` in object".into());
                }
                Ok(JVal::Obj(kvs))
            }
            b'-' | b'0'..=b'9' => Ok(JVal::Num(self.parse_num()?)),
            _ => Err(format!("unexpected JSON token at byte {}", self.i)),
        }
    }
}

fn j_get<'a>(obj: &'a [(String, JVal)], key: &str) -> Result<&'a JVal, String> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v).ok_or_else(|| format!("missing field `{}`", key))
}
fn j_str(v: &JVal) -> Result<&str, String> {
    if let JVal::Str(s) = v { Ok(s.as_str()) } else { Err("expected string".into()) }
}
fn j_idx(v: &JVal) -> Result<usize, String> {
    let raw = j_num(v)?;
    if raw < 0.0 || raw > 1_000_000.0 {
        return Err(format!("invalid negative/out-of-range DAG index {}", raw));
    }
    let idx = raw as usize;
    if (idx as f64) != raw {
        return Err(format!("non-integer DAG index {}", raw));
    }
    Ok(idx)
}
fn j_num(v: &JVal) -> Result<f64, String> {
    if let JVal::Num(x) = v {
        if x.is_finite() { Ok(*x) } else { Err("non-finite number".into()) }
    } else {
        Err("expected number".into())
    }
}
fn j_arr(v: &JVal) -> Result<&[JVal], String> {
    if let JVal::Arr(a) = v { Ok(a.as_slice()) } else { Err("expected array".into()) }
}
fn j_obj(v: &JVal) -> Result<&[(String, JVal)], String> {
    if let JVal::Obj(o) = v { Ok(o.as_slice()) } else { Err("expected object".into()) }
}
fn j_mat(v: &JVal, n: usize) -> Result<Vec<Vec<f64>>, String> {
    let rows = j_arr(v)?;
    if rows.len() != n { return Err(format!("matrix row count {} != {}", rows.len(), n)); }
    let mut out = Vec::with_capacity(n);
    for r in rows {
        let cols = j_arr(r)?;
        if cols.len() != n { return Err(format!("matrix col count {} != {}", cols.len(), n)); }
        let mut row = Vec::with_capacity(n);
        for c in cols { row.push(j_num(c)?); }
        out.push(row);
    }
    Ok(out)
}

// --- Rule 1: Exact i128 Linear Conservation ---

fn check_exact_conservation(obj: &[(String, JVal)], id: &str) -> Result<CheckedStep, String> {
    let name = j_str(j_get(obj, "name")?)?.to_string();
    let coeffs_j = j_arr(j_get(obj, "coeffs")?)?;
    let qty_j = j_arr(j_get(obj, "qty")?)?;
    if coeffs_j.is_empty() || coeffs_j.len() != qty_j.len() {
        return Err("ExactLinearConservation: empty or mismatched coeffs/qty".into());
    }
    let mut coeffs = Vec::with_capacity(coeffs_j.len());
    let mut qty = Vec::with_capacity(qty_j.len());
    let mut acc: i128 = 0;
    for (cj, qj) in coeffs_j.iter().zip(qty_j.iter()) {
        let c: i128 = j_str(cj)?.parse().map_err(|_| "invalid i128 coeff string")?;
        let q: i128 = j_str(qj)?.parse().map_err(|_| "invalid i128 qty string")?;
        let prod = c.checked_mul(q).ok_or_else(|| "i128 overflow in conservation product".to_string())?;
        acc = acc.checked_add(prod).ok_or_else(|| "i128 overflow in conservation sum".to_string())?;
        coeffs.push(c);
        qty.push(q);
    }
    if acc != 0 {
        return Err(format!("ExactLinearConservation `{}` FAILED: sum = {} != 0", name, acc));
    }
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "ExactLinearConservation".into(),
        summary: format!("Exact i128 identity `{}` verified: sum(c_i * q_i) = 0 ({} terms)", name, coeffs.len()),
        lean_conservation: Some((name, coeffs, qty)),
        lean_sylvester: None,
    })
}

// --- Rule 2: Outward-Rounded Lyapunov Contraction Witness (Zero Eigensolver Trust) ---

fn check_lyapunov_contraction(obj: &[(String, JVal)], id: &str, axioms: &[String]) -> Result<CheckedStep, String> {
    if !axioms.iter().any(|a| a == "ieee754_round_nearest_even") {
        return Err("LyapunovContractionWitness requires declared axiom `ieee754_round_nearest_even`".into());
    }
    let n_f = j_num(j_get(obj, "n")?)?;
    let n = n_f as usize;
    if n == 0 || n > 16 || (n as f64) != n_f {
        return Err("LyapunovContractionWitness: invalid dimension n (must be 1..=16)".into());
    }
    let a = j_mat(j_get(obj, "A")?, n)?;
    let p = j_mat(j_get(obj, "P")?, n)?;
    let l = j_mat(j_get(obj, "L")?, n)?;
    let q = j_mat(j_get(obj, "Q")?, n)?;
    let c_lip = j_num(j_get(obj, "C")?)?;
    let eps_p = j_num(j_get(obj, "eps_P")?)?;
    let eps_l = j_num(j_get(obj, "eps_L")?)?;
    let claimed_re = j_num(j_get(obj, "claimed_r_e")?)?;
    let claimed_rbox = j_num(j_get(obj, "claimed_r_box")?)?;
    if c_lip <= 0.0 || eps_p < 0.0 || eps_l < 0.0 || claimed_re <= 0.0 || claimed_rbox <= 0.0 {
        return Err("LyapunovContractionWitness: non-positive C/r_e/r_box or negative eps".into());
    }

    // 1. Exact symmetry of P, Q and lower-triangular positive-diagonal L
    for i in 0..n {
        if l[i][i] <= 0.0 {
            return Err(format!("Cholesky diagonal L[{}][{}] = {} <= 0", i, i, l[i][i]));
        }
        for j in 0..n {
            if p[i][j] != p[j][i] { return Err("matrix P is not exactly symmetric".into()); }
            if q[i][j] != q[j][i] { return Err("matrix Q is not exactly symmetric".into()); }
            if j > i && l[i][j] != 0.0 { return Err("matrix L is not lower-triangular".into()); }
        }
    }

    // 2. Outward-rounded Frobenius norm ||L * L^T - P||_F <= eps_P
    let mut sum_sq_p = 0.0_f64;
    for i in 0..n {
        for j in 0..n {
            let (mut lo, mut hi) = (0.0_f64, 0.0_f64);
            for k in 0..=i.min(j) {
                let prod_dn = mul_dn(l[i][k], l[j][k]);
                let prod_up = mul_up(l[i][k], l[j][k]);
                lo = add_dn(lo, prod_dn.min(prod_up));
                hi = add_up(hi, prod_dn.max(prod_up));
            }
            let diff_lo = sub_dn(lo, p[i][j]);
            let diff_hi = sub_up(hi, p[i][j]);
            let mag = diff_lo.abs().max(diff_hi.abs());
            sum_sq_p = add_up(sum_sq_p, mul_up(mag, mag));
        }
    }
    let frob_p = sqrt_up(sum_sq_p);
    if frob_p > eps_p {
        return Err(format!("Cholesky residual ||L*L^T - P||_F <= {:.3e} exceeds eps_P {:.3e}", frob_p, eps_p));
    }

    // 3. Outward-rounded Gershgorin eigenvalue bounds for P and Q (zero eigensolver trust)
    // Also support Cholesky lower bound if P is non-diagonally-dominant:
    // For symmetric P = L L^T - E with ||E||_F <= eps_P:
    //   lambda_min(P) >= sigma_min(L)^2 - eps_P; via Gershgorin on P first, or L-inverse bound if provided.
    let mut p_min_lo = f64::INFINITY;
    let mut p_max_hi = 0.0_f64;
    let mut q_min_lo = f64::INFINITY;
    for i in 0..n {
        let mut rad_p = 0.0_f64;
        let mut rad_q = 0.0_f64;
        for j in 0..n {
            if i != j {
                rad_p = add_up(rad_p, p[i][j].abs());
                rad_q = add_up(rad_q, q[i][j].abs());
            }
        }
        p_min_lo = p_min_lo.min(sub_dn(p[i][i], rad_p));
        p_max_hi = p_max_hi.max(add_up(p[i][i], rad_p));
        q_min_lo = q_min_lo.min(sub_dn(q[i][i], rad_q));
    }
    // If optional L_inv is supplied (approximate inverse of L), we can soundly lower-bound lambda_min(P)
    // via ||L_inv||_F: sigma_min(L) >= (1 - ||L*L_inv - I||_F) / ||L_inv||_F (handles non-diagonally-dominant P!)
    if let Ok(linv_val) = j_get(obj, "L_inv") {
        let linv = j_mat(linv_val, n)?;
        let mut err_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for i in 0..n {
            for j in 0..n {
                norm_sq = add_up(norm_sq, mul_up(linv[i][j].abs(), linv[i][j].abs()));
                let (mut lo, mut hi) = (0.0_f64, 0.0_f64);
                for k in 0..n {
                    let p1 = mul_dn(l[i][k], linv[k][j]);
                    let p2 = mul_up(l[i][k], linv[k][j]);
                    lo = add_dn(lo, p1.min(p2));
                    hi = add_up(hi, p1.max(p2));
                }
                let tgt = if i == j { 1.0 } else { 0.0 };
                let mag = sub_dn(lo, tgt).abs().max(sub_up(hi, tgt).abs());
                err_sq = add_up(err_sq, mul_up(mag, mag));
            }
        }
        let inv_err = sqrt_up(err_sq);
        let inv_norm = sqrt_up(norm_sq);
        if inv_err < 1.0 && inv_norm > 0.0 {
            let s_min = div_dn(sub_dn(1.0, inv_err), inv_norm);
            let chol_lmin = sub_dn(mul_dn(s_min, s_min), frob_p);
            if chol_lmin > p_min_lo {
                p_min_lo = chol_lmin;
            }
        }
    }
    if !(p_min_lo > 0.0) {
        return Err(format!("could not certify lambda_min(P) > 0 (got {:.3e}); provide L_inv witness", p_min_lo));
    }
    if !(q_min_lo > 0.0) {
        return Err(format!("could not certify lambda_min(Q) > 0 (got {:.3e})", q_min_lo));
    }

    // 4. Outward-rounded Lyapunov residual ||A^T P + P A + Q||_F <= eps_L < q_min_lo
    let mut sum_sq_l = 0.0_f64;
    for i in 0..n {
        for j in 0..n {
            let (mut lo, mut hi) = (q[i][j], q[i][j]);
            for k in 0..n {
                // (A^T P)[i][j] = sum_k A[k][i] * P[k][j]
                let a1 = mul_dn(a[k][i], p[k][j]);
                let a2 = mul_up(a[k][i], p[k][j]);
                lo = add_dn(lo, a1.min(a2));
                hi = add_up(hi, a1.max(a2));
                // (P A)[i][j] = sum_k P[i][k] * A[k][j]
                let b1 = mul_dn(p[i][k], a[k][j]);
                let b2 = mul_up(p[i][k], a[k][j]);
                lo = add_dn(lo, b1.min(b2));
                hi = add_up(hi, b1.max(b2));
            }
            let mag = lo.abs().max(hi.abs());
            sum_sq_l = add_up(sum_sq_l, mul_up(mag, mag));
        }
    }
    let frob_l = sqrt_up(sum_sq_l);
    if frob_l > eps_l {
        return Err(format!("Lyapunov residual ||A^T P + P A + Q||_F <= {:.3e} exceeds eps_L {:.3e}", frob_l, eps_l));
    }
    let gamma = sub_dn(q_min_lo, frob_l);
    if !(gamma > 0.0) {
        return Err(format!("Lyapunov decay margin gamma = {:.3e} <= 0", gamma));
    }

    // 5. Certified contraction radius r_e and invariant sublevel axis-aligned box r_box
    let denom = mul_up(mul_up(2.0, p_max_hi), c_lip);
    let cert_re = div_dn(gamma, denom);
    if claimed_re > cert_re {
        return Err(format!("claimed_r_e {:.6e} exceeds kernel-certified bound {:.6e}", claimed_re, cert_re));
    }
    // For e in [-r_box, r_box]^n, ||e||_2^2 <= n * r_box^2 => e^T P e <= p_max_hi * n * r_box^2 <= p_min_lo * r_e^2
    let ratio = div_dn(p_min_lo, mul_up(n as f64, p_max_hi));
    let cert_rbox = mul_dn(claimed_re, sqrt_dn(ratio));
    if claimed_rbox > cert_rbox {
        return Err(format!("claimed_r_box {:.6e} exceeds kernel-certified sublevel box {:.6e}", claimed_rbox, cert_rbox));
    }

    Ok(CheckedStep {
        id: id.to_string(),
        rule: "LyapunovContractionWitness".into(),
        summary: format!(
            "n={}: ||LL^T-P||_F<={:.2e}, ||A^TP+PA+Q||_F<={:.2e}, lmin(P)>={:.4}, lmax(P)<={:.4}, r_e={:.4e}, r_box={:.4e}",
            n, frob_p, frob_l, p_min_lo, p_max_hi, claimed_re, claimed_rbox
        ),
        lean_conservation: None,
        lean_sylvester: None,
    })
}

// --- Rule 3: Outward-Rounded Interval Enclosure DAG ---

fn iv_add(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (add_dn(a.0, b.0), add_up(a.1, b.1))
}

fn iv_sub(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (sub_dn(a.0, b.1), sub_up(a.1, b.0))
}

fn iv_mul(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let c1 = mul_dn(a.0, b.0); let c2 = mul_dn(a.0, b.1);
    let c3 = mul_dn(a.1, b.0); let c4 = mul_dn(a.1, b.1);
    let u1 = mul_up(a.0, b.0); let u2 = mul_up(a.0, b.1);
    let u3 = mul_up(a.1, b.0); let u4 = mul_up(a.1, b.1);
    (c1.min(c2).min(c3).min(c4), u1.max(u2).max(u3).max(u4))
}

fn eval_interval_dag(nodes: &[JVal], args: Option<&[(f64, f64)]>) -> Result<(f64, f64), String> {
    if nodes.is_empty() { return Err("Interval DAG: empty dag".into()); }
    let mut vals: Vec<(f64, f64)> = Vec::with_capacity(nodes.len());
    for nd in nodes {
        let o = j_obj(nd)?;
        let op = j_str(j_get(o, "op")?)?;
        let iv = match op {
            "const" => {
                let v = j_num(j_get(o, "v")?)?;
                (v, v)
            }
            "var" => {
                if args.is_some() {
                    return Err("Krawczyk DAG: free `var` forbidden; bind box/midpoint via `arg`".into());
                }
                let lo = j_num(j_get(o, "lo")?)?;
                let hi = j_num(j_get(o, "hi")?)?;
                if lo > hi { return Err("Interval DAG: var lo > hi".into()); }
                (lo, hi)
            }
            "arg" => {
                let av = args.ok_or("Interval DAG: `arg` only valid inside bound Krawczyk DAG")?;
                let idx = j_idx(j_get(o, "i")?)?;
                *av.get(idx).ok_or("Interval DAG: arg index out of bounds")?
            }
            "add" | "sub" | "mul" => {
                let a = j_idx(j_get(o, "a")?)?;
                let b = j_idx(j_get(o, "b")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let bv = *vals.get(b).ok_or("bad dag ref b")?;
                match op {
                    "add" => iv_add(av, bv),
                    "sub" => iv_sub(av, bv),
                    "mul" => iv_mul(av, bv),
                    _ => unreachable!(),
                }
            }
            "inv" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if al <= 0.0 && ah >= 0.0 {
                    return Err("IntervalEnclosureWitness: division by interval containing zero".into());
                }
                (div_dn(1.0, ah), div_up(1.0, al))
            }
            "sqrt" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if al < 0.0 {
                    return Err("IntervalEnclosureWitness: sqrt of interval containing negative values".into());
                }
                (sqrt_dn(al), sqrt_up(ah))
            }
            "sin" | "cos" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if al.abs().max(ah.abs()) > 1.0e6 || sub_up(ah, al) >= std::f64::consts::TAU {
                    (-1.0, 1.0)
                } else {
                    let mid = 0.5 * (al + ah);
                    let half = sub_up(mid, al).max(sub_up(ah, mid));
                    let rad = add_up(half, 8.0 * f64::EPSILON);
                    let fm = if op == "sin" { mid.sin() } else { mid.cos() };
                    (sub_dn(fm, rad).max(-1.0), add_up(fm, rad).min(1.0))
                }
            }
            "exp" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if ah > 700.0 {
                    return Err("IntervalEnclosureWitness: exp upper bound exceeds 700.0 overflow guard".into());
                }
                let mut lo = al.exp();
                let mut hi = ah.exp();
                for _ in 0..4 { lo = next_down_f64(lo).max(0.0); hi = next_up_f64(hi); }
                if !lo.is_finite() || !hi.is_finite() {
                    return Err("IntervalEnclosureWitness: non-finite exp result".into());
                }
                (lo, hi)
            }
            _ => return Err(format!("unsupported interval op `{}`", op)),
        };
        vals.push(iv);
    }
    Ok(*vals.last().unwrap())
}

fn check_interval_enclosure(obj: &[(String, JVal)], id: &str, axioms: &[String]) -> Result<CheckedStep, String> {
    if !axioms.iter().any(|a| a == "ieee754_round_nearest_even") {
        return Err("IntervalEnclosureWitness requires declared axiom `ieee754_round_nearest_even`".into());
    }
    let nodes = j_arr(j_get(obj, "dag")?)?;
    let claimed_lo = j_num(j_get(obj, "claimed_lo")?)?;
    let claimed_hi = j_num(j_get(obj, "claimed_hi")?)?;
    let (lo, hi) = eval_interval_dag(nodes, None)?;
    if claimed_lo > lo || claimed_hi < hi {
        return Err(format!("IntervalEnclosureWitness FAILED: computed [{:.6e}, {:.6e}] not inside claimed [{:.6e}, {:.6e}]", lo, hi, claimed_lo, claimed_hi));
    }
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "IntervalEnclosureWitness".into(),
        summary: format!("Outward-rounded interval enclosure certified: [{:.6e}, {:.6e}] subset [{:.6e}, {:.6e}]", lo, hi, claimed_lo, claimed_hi),
        lean_conservation: None,
        lean_sylvester: None,
    })
}

// --- Rule 4: Exact i128 Sylvester Positive-Definiteness (ZERO float axioms, exports REAL Lean 4 theorems!) ---

fn det_i128(m: &[Vec<i128>], k: usize) -> Result<i128, String> {
    match k {
        1 => Ok(m[0][0]),
        2 => {
            let a = m[0][0].checked_mul(m[1][1]).ok_or("i128 overflow in 2x2 det")?;
            let b = m[0][1].checked_mul(m[1][0]).ok_or("i128 overflow in 2x2 det")?;
            a.checked_sub(b).ok_or_else(|| "i128 overflow in 2x2 det sub".to_string())
        }
        3 => {
            let mut acc: i128 = 0;
            for col in 0..3 {
                let c1 = (col + 1) % 3;
                let c2 = (col + 2) % 3;
                let p1 = m[1][c1].checked_mul(m[2][c2]).ok_or("i128 overflow in 3x3 det")?;
                let p2 = m[1][c2].checked_mul(m[2][c1]).ok_or("i128 overflow in 3x3 det")?;
                let minor = p1.checked_sub(p2).ok_or("i128 overflow in 3x3 minor")?;
                let term = m[0][col].checked_mul(minor).ok_or("i128 overflow in 3x3 term")?;
                acc = acc.checked_add(term).ok_or("i128 overflow in 3x3 sum")?;
            }
            Ok(acc)
        }
        4 => {
            let mut acc: i128 = 0;
            for col in 0..4 {
                let mut sub = Vec::with_capacity(3);
                for r in 1..4 {
                    let mut row = Vec::with_capacity(3);
                    for c in 0..4 {
                        if c != col { row.push(m[r][c]); }
                    }
                    sub.push(row);
                }
                let minor = det_i128(&sub, 3)?;
                let term = m[0][col].checked_mul(minor).ok_or("i128 overflow in 4x4 term")?;
                acc = if col % 2 == 0 {
                    acc.checked_add(term).ok_or("i128 overflow in 4x4 add")?
                } else {
                    acc.checked_sub(term).ok_or("i128 overflow in 4x4 sub")?
                };
            }
            Ok(acc)
        }
        _ => Err("ExactIntegerSylvesterPSD supports n in 1..=4".into()),
    }
}

fn check_exact_sylvester_psd(obj: &[(String, JVal)], id: &str) -> Result<CheckedStep, String> {
    let name = j_str(j_get(obj, "name")?)?.to_string();
    let rows = j_arr(j_get(obj, "M")?)?;
    let n = rows.len();
    if n == 0 || n > 4 {
        return Err("ExactIntegerSylvesterPSD: matrix dimension must be 1..=4".into());
    }
    let mut mat = Vec::with_capacity(n);
    for r in rows {
        let cols = j_arr(r)?;
        if cols.len() != n { return Err("ExactIntegerSylvesterPSD: non-square matrix".into()); }
        let mut row = Vec::with_capacity(n);
        for c in cols {
            let v: i128 = j_str(c)?.parse().map_err(|_| "invalid i128 matrix entry")?;
            row.push(v);
        }
        mat.push(row);
    }
    for i in 0..n {
        for j in 0..n {
            if mat[i][j] != mat[j][i] {
                return Err(format!("ExactIntegerSylvesterPSD `{}`: matrix not symmetric at ({},{})", name, i, j));
            }
        }
    }
    let mut minors = Vec::with_capacity(n);
    for k in 1..=n {
        let d = det_i128(&mat, k)?;
        if d <= 0 {
            return Err(format!("ExactIntegerSylvesterPSD `{}` FAILED: leading minor delta_{} = {} <= 0", name, k, d));
        }
        minors.push(d);
    }
    let ms: Vec<String> = minors.iter().enumerate().map(|(i, d)| format!("d{}={}", i + 1, d)).collect();
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "ExactIntegerSylvesterPSD".into(),
        summary: format!("Exact i128 Sylvester PSD `{}` ({}x{}, 0 float axioms): {} > 0", name, n, n, ms.join(", ")),
        lean_conservation: None,
        lean_sylvester: Some((name, mat)),
    })
}

// --- Rule 5: Outward-Rounded Krawczyk Operator Nonlinear Root Existence & Uniqueness ---

fn check_krawczyk_root(obj: &[(String, JVal)], id: &str, axioms: &[String]) -> Result<CheckedStep, String> {
    if !axioms.iter().any(|a| a == "ieee754_round_nearest_even") {
        return Err("KrawczykRootWitness requires declared axiom `ieee754_round_nearest_even`".into());
    }
    let n_f = j_num(j_get(obj, "n")?)?;
    let n = n_f as usize;
    if n == 0 || n > 8 || (n as f64) != n_f {
        return Err("KrawczykRootWitness: invalid dimension n (must be 1..=8)".into());
    }
    let x_arr = j_arr(j_get(obj, "X")?)?;
    let m_arr = j_arr(j_get(obj, "m")?)?;
    let y_mat = j_mat(j_get(obj, "Y")?, n)?;
    let fm_dags = j_arr(j_get(obj, "f_m_dags")?)?;
    let jx_rows = j_arr(j_get(obj, "J_X_dags")?)?;
    if x_arr.len() != n || m_arr.len() != n || fm_dags.len() != n || jx_rows.len() != n {
        return Err("KrawczykRootWitness: mismatched dimension lengths".into());
    }
    let mut x_box = Vec::with_capacity(n);
    let mut m_vec = Vec::with_capacity(n);
    for i in 0..n {
        let pair = j_arr(&x_arr[i])?;
        if pair.len() != 2 { return Err("KrawczykRootWitness: X[i] must be [lo, hi]".into()); }
        let lo = j_num(&pair[0])?;
        let hi = j_num(&pair[1])?;
        let mi = j_num(&m_arr[i])?;
        if !(lo < hi) || mi < lo || mi > hi {
            return Err(format!("KrawczykRootWitness: invalid box/midpoint at dim {}", i));
        }
        x_box.push((lo, hi));
        m_vec.push(mi);
    }
    let m_args: Vec<(f64, f64)> = m_vec.iter().map(|&v| (v, v)).collect();
    let mut fm_iv = Vec::with_capacity(n);
    for d in fm_dags {
        fm_iv.push(eval_interval_dag(j_arr(d)?, Some(&m_args))?);
    }
    let mut jx_iv = Vec::with_capacity(n);
    for r in jx_rows {
        let cols = j_arr(r)?;
        if cols.len() != n { return Err("KrawczykRootWitness: J_X_dags col count mismatch".into()); }
        let mut row = Vec::with_capacity(n);
        for c in cols {
            row.push(eval_interval_dag(j_arr(c)?, Some(&x_box))?);
        }
        jx_iv.push(row);
    }
    // K(X)_i = m_i - sum_j Y[i][j] * f(m)_j + sum_j (delta_ij - sum_k Y[i][k] * J(X)[k][j]) * (X_j - m_j)
    let mut max_ratio = 0.0_f64;
    for i in 0..n {
        let mut y_fm = (0.0_f64, 0.0_f64);
        for j in 0..n {
            y_fm = iv_add(y_fm, iv_mul((y_mat[i][j], y_mat[i][j]), fm_iv[j]));
        }
        let mut k_i = iv_sub((m_vec[i], m_vec[i]), y_fm);
        for j in 0..n {
            let mut yj = (0.0_f64, 0.0_f64);
            for k in 0..n {
                yj = iv_add(yj, iv_mul((y_mat[i][k], y_mat[i][k]), jx_iv[k][j]));
            }
            let id_ij = if i == j { (1.0, 1.0) } else { (0.0, 0.0) };
            let m_ij = iv_sub(id_ij, yj);
            let dx_j = iv_sub(x_box[j], (m_vec[j], m_vec[j]));
            k_i = iv_add(k_i, iv_mul(m_ij, dx_j));
        }
        if !(k_i.0 > x_box[i].0 && k_i.1 < x_box[i].1) {
            return Err(format!(
                "KrawczykRootWitness FAILED at dim {}: K(X)=[{:.6e}, {:.6e}] not strictly inside X=[{:.6e}, {:.6e}]",
                i, k_i.0, k_i.1, x_box[i].0, x_box[i].1
            ));
        }
        let kw = sub_up(k_i.1, k_i.0);
        let xw = sub_dn(x_box[i].1, x_box[i].0);
        if xw > 0.0 {
            let r = div_up(kw, xw);
            if r > max_ratio { max_ratio = r; }
        }
    }
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "KrawczykRootWitness".into(),
        summary: format!("n={}: K(X) strictly subset int(X) (max contraction ratio {:.4e} < 1); unique nonlinear root x* in X certified", n, max_ratio),
        lean_conservation: None,
        lean_sylvester: None,
    })
}

/// Top-level zero-trust witness checker (`vexil.proof_witness.v1`).
pub fn kernel_check_witness(json: &str, module: Option<&Module>) -> Result<KernelReport, String> {
    let trimmed = json.trim();
    let key = ",\"witness_sha256\":\"";
    let idx = trimmed.rfind(key).ok_or_else(|| "missing witness_sha256 field".to_string())?;
    let rest = &trimmed[idx + key.len()..];
    let end_quote = rest.find('"').ok_or_else(|| "malformed witness_sha256".to_string())?;
    if &rest[end_quote..] != "\"}" {
        return Err("trailing characters after witness_sha256".into());
    }
    let claimed_hash = &rest[..end_quote];
    if claimed_hash.len() != 64 || !claimed_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("malformed witness_sha256 hex digest".into());
    }
    let payload = format!("{}}}", &trimmed[..idx]);
    let actual_hash = sha256_hex(payload.as_bytes());
    if claimed_hash != actual_hash {
        return Err(format!("witness_sha256 mismatch: expected {}, got {}", actual_hash, claimed_hash));
    }

    let mut parser = JParser { b: trimmed.as_bytes(), i: 0 };
    let root = parser.parse_val()?;
    parser.skip_ws();
    if parser.i != trimmed.len() {
        return Err("trailing garbage in witness JSON".into());
    }
    let obj = j_obj(&root)?;
    if j_str(j_get(obj, "schema")?)? != "vexil.proof_witness.v1" {
        return Err("invalid schema (expected vexil.proof_witness.v1)".into());
    }
    let title = j_str(j_get(obj, "title")?)?.to_string();
    let mod_sha = j_str(j_get(obj, "module_sha256")?)?.to_string();
    if let Some(m) = module {
        let actual_mod = ast_canonical_hash(m);
        if mod_sha != actual_mod {
            return Err(format!("module_sha256 mismatch: witness has {}, source AST has {}", mod_sha, actual_mod));
        }
    }
    let axioms: Vec<String> = j_arr(j_get(obj, "axioms")?)?
        .iter()
        .map(|v| j_str(v).map(|s| s.to_string()))
        .collect::<Result<_, _>>()?;
    let steps_arr = j_arr(j_get(obj, "steps")?)?;
    if steps_arr.is_empty() {
        return Err("witness has zero proof steps".into());
    }
    let mut checked = Vec::with_capacity(steps_arr.len());
    for st in steps_arr {
        let so = j_obj(st)?;
        let sid = j_str(j_get(so, "id")?)?;
        let rule = j_str(j_get(so, "rule")?)?;
        let step_res = match rule {
            "ExactLinearConservation" => check_exact_conservation(so, sid)?,
            "LyapunovContractionWitness" => check_lyapunov_contraction(so, sid, &axioms)?,
            "IntervalEnclosureWitness" => check_interval_enclosure(so, sid, &axioms)?,
            "ExactIntegerSylvesterPSD" => check_exact_sylvester_psd(so, sid)?,
            "KrawczykRootWitness" => check_krawczyk_root(so, sid, &axioms)?,
            other => return Err(format!("unknown proof rule `{}`", other)),
        };
        checked.push(step_res);
    }

    Ok(KernelReport {
        kernel_version: KERNEL_VERSION,
        witness_sha256: actual_hash,
        module_sha256: mod_sha,
        title,
        axioms,
        steps: checked,
    })
}

/// Seals a `vexil.proof_witness.v1` JSON object (without `witness_sha256`) by appending `witness_sha256`.
pub fn seal_witness_json(body_without_hash: &str) -> Result<String, String> {
    let trimmed = body_without_hash.trim();
    if !trimmed.ends_with('}') {
        return Err("witness JSON body must end with `}`".into());
    }
    let h = sha256_hex(trimmed.as_bytes());
    Ok(format!("{},\"witness_sha256\":\"{}\"}}", &trimmed[..trimmed.len() - 1], h))
}

/// Renders a publication-ready Markdown + LaTeX proof appendix from a kernel-verified report.
pub fn render_paper_markdown(report: &KernelReport, m: &Module, vxl_filename: &str, witness_filename: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Verified Scientific Proof Appendix: {}\n\n", report.title));
    out.push_str(&format!("- **Source Module**: `{}` (`module_sha256`: `{}`)\n", vxl_filename, report.module_sha256));
    out.push_str(&format!("- **Proof Witness**: `{}` (`witness_sha256`: `{}`)\n", witness_filename, report.witness_sha256));
    out.push_str(&format!("- **Independent Checker**: `{}` (zero-dependency De Bruijn kernel)\n\n", report.kernel_version));

    out.push_str("## 1. Formal Model & Contracts\n\n");
    if !m.units.is_empty() {
        let us: Vec<String> = m.units.iter().map(|u| format!("`{}`", u.name)).collect();
        out.push_str(&format!("- **Declared SI/Scientific Units**: {}\n", us.join(", ")));
    }
    if !m.laws.is_empty() {
        let ls: Vec<String> = m.laws.iter().map(|l| format!("`law {}`", l.name)).collect();
        out.push_str(&format!("- **Conservation Laws**: {}\n", ls.join(", ")));
    }
    let fns: Vec<String> = m.functions.iter().map(|f| {
        let pres = if f.pre_conds.is_empty() { String::new() } else { format!(" ({} `pre` {})", f.pre_conds.len(), if f.pre_conds.len() == 1 { "guard" } else { "guards" }) };
        format!("`{}`{}", f.name, pres)
    }).collect();
    out.push_str(&format!("- **Runtime-Guarded C-ABI Kernels**: {}\n\n", fns.join(", ")));

    out.push_str("## 2. Kernel-Checked Proof Derivation\n\n");
    out.push_str("| Step | Tier | Rule | Kernel-Verified Claim & Residual |\n| --- | --- | --- | --- |\n");
    for s in &report.steps {
        let tier = match s.rule.as_str() {
            "ExactLinearConservation" => "Kernel-Proved (Exact `i128`)",
            "LyapunovContractionWitness" => "Certified-Inner-Regime (Outward IEEE-754)",
            "IntervalEnclosureWitness" => "Certified-Inner-Regime (Outward Interval)",
            "ExactIntegerSylvesterPSD" => "Kernel-Proved (Exact `i128`, 0 float axioms)",
            "KrawczykRootWitness" => "Certified-Nonlinear-Root (Outward Krawczyk)",
            _ => "Runtime-Guarded",
        };
        out.push_str(&format!("| `{}` | {} | `{}` | {} |\n", s.id, tier, s.rule, s.summary));
    }
    out.push_str("\n## 3. Trust Boundary (`#print axioms` Equivalent)\n\n");
    out.push_str("| Axiom / Assumption | Classification |\n| --- | --- |\n");
    for ax in &report.axioms {
        let cls = if ax.contains("empirical") || ax.contains("rk4") {
            "Empirical / Finite-Horizon (NOT globally proved)"
        } else if ax.contains("ieee754") || ax.contains("taylor") {
            "Certified-Inner-Regime Mathematical Axiom"
        } else {
            "Explicit Model Assumption"
        };
        out.push_str(&format!("| `{}` | {} |\n", ax, cls));
    }
    out.push_str("\n## 4. Independent Replay Command\n\n```bash\n");
    out.push_str(&format!("vexil kernel-check {} --source {}\n", witness_filename, vxl_filename));
    out.push_str("```\n");
    out
}

/// Renders a standalone Lean 4 cross-check file (zero Mathlib required for integer conservation theorems).
pub fn render_lean4_crosscheck(report: &KernelReport) -> String {
    let mut out = String::new();
    out.push_str(&format!("-- Auto-generated Lean 4 cross-check from Vexil-Science {}\n", report.kernel_version));
    out.push_str(&format!("-- Witness SHA-256: {}\n\n", report.witness_sha256));
    out.push_str("namespace VexilScienceProof\n\n");
    let mut emitted = 0usize;
    for (idx, s) in report.steps.iter().enumerate() {
        if let Some((name, coeffs, qty)) = &s.lean_conservation {
            if coeffs.is_empty() { continue; }
            let mut safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
            if safe.is_empty() || safe.as_bytes()[0].is_ascii_digit() {
                safe.insert(0, '_');
            }
            safe.push_str(&format!("_s{}", idx + 1));
            let terms: Vec<String> = coeffs.iter().zip(qty.iter())
                .map(|(c, q)| format!("(({} : Int) * ({} : Int))", c, q))
                .collect();
            out.push_str(&format!("theorem {} : {} = 0 := by decide\n\n", safe, terms.join(" + ")));
            emitted += 1;
        } else if let Some((name, mat)) = &s.lean_sylvester {
            let mut safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
            if safe.is_empty() || safe.as_bytes()[0].is_ascii_digit() { safe.insert(0, '_'); }
            let n = mat.len();
            // Emit exact Lean 4 Int determinant > 0 theorems for every leading principal minor k=1..=n
            fn lean_det_expr(m: &[Vec<i128>], k: usize) -> String {
                match k {
                    1 => format!("({} : Int)", m[0][0]),
                    2 => format!("((({} : Int) * ({} : Int)) - (({} : Int) * ({} : Int)))", m[0][0], m[1][1], m[0][1], m[1][0]),
                    3 => {
                        let mut parts = Vec::new();
                        for col in 0..3 {
                            let c1 = (col + 1) % 3;
                            let c2 = (col + 2) % 3;
                            parts.push(format!("(({} : Int) * ((({} : Int) * ({} : Int)) - (({} : Int) * ({} : Int))))",
                                m[0][col], m[1][c1], m[2][c2], m[1][c2], m[2][c1]));
                        }
                        format!("({})", parts.join(" + "))
                    }
                    4 => {
                        let mut parts = Vec::new();
                        for col in 0..4 {
                            let mut sub = Vec::new();
                            for r in 1..4 {
                                let mut row = Vec::new();
                                for c in 0..4 { if c != col { row.push(m[r][c]); } }
                                sub.push(row);
                            }
                            let sub_e = lean_det_expr(&sub, 3);
                            let sign = if col % 2 == 0 { "" } else { "-" };
                            parts.push(format!("{}((({} : Int) * {}))", sign, m[0][col], sub_e));
                        }
                        format!("({})", parts.join(" + "))
                    }
                    _ => "0".to_string(),
                }
            }
            for k in 1..=n {
                let expr = lean_det_expr(mat, k);
                out.push_str(&format!("theorem {}_minor{}_s{} : {} > 0 := by decide\n", safe, k, idx + 1, expr));
                emitted += 1;
            }
            out.push('\n');
        } else {
            out.push_str(&format!("-- [{}] {}: {}\n", s.id, s.rule, s.summary));
        }
    }
    if emitted == 0 {
        out.push_str("-- No ExactLinearConservation theorems in this witness.\n");
    }
    out.push_str("\nend VexilScienceProof\n");
    out
}
