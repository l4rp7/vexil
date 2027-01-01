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

pub const KERNEL_VERSION: &str = "vexil-kernel-1.2";

#[derive(Debug, Clone)]
pub struct CheckedStep {
    pub id: String,
    pub rule: String,
    pub summary: String,
    pub lean_conservation: Option<(String, Vec<String>, Vec<String>)>,
    pub lean_sylvester: Option<(String, Vec<Vec<String>>)>,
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

const MAX_JSON_DEPTH: usize = 64;
const MAX_BIGINT_DIGITS: usize = 10_000;
const MAX_DAG_NODES: usize = 4_096;

struct JParser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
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
        let mut raw = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return String::from_utf8(raw).map_err(|_| "invalid UTF-8 in JSON string".into());
            }
            if c == b'\\' {
                if self.i >= self.b.len() { return Err("unterminated escape".into()); }
                let e = self.b[self.i];
                self.i += 1;
                match e {
                    b'"' => raw.push(b'"'),
                    b'\\' => raw.push(b'\\'),
                    b'/' => raw.push(b'/'),
                    b'n' => raw.push(b'\n'),
                    b'r' => raw.push(b'\r'),
                    b't' => raw.push(b'\t'),
                    _ => return Err("unsupported JSON escape".into()),
                }
            } else if c < 0x20 {
                return Err("unescaped control character in JSON string".into());
            } else {
                raw.push(c);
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
                if self.depth >= MAX_JSON_DEPTH {
                    return Err(format!("JSON nesting depth exceeds kernel limit ({})", MAX_JSON_DEPTH));
                }
                self.depth += 1;
                self.i += 1;
                let mut arr = Vec::new();
                self.skip_ws();
                if self.i < self.b.len() && self.b[self.i] == b']' {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(JVal::Arr(arr));
                }
                loop {
                    let elem = self.parse_val();
                    let elem = match elem {
                        Ok(v) => v,
                        Err(e) => { self.depth -= 1; return Err(e); }
                    };
                    arr.push(elem);
                    self.skip_ws();
                    if self.i < self.b.len() && self.b[self.i] == b',' { self.i += 1; continue; }
                    if self.i < self.b.len() && self.b[self.i] == b']' { self.i += 1; break; }
                    self.depth -= 1;
                    return Err("expected `,` or `]` in array".into());
                }
                self.depth -= 1;
                Ok(JVal::Arr(arr))
            }
            b'{' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err(format!("JSON nesting depth exceeds kernel limit ({})", MAX_JSON_DEPTH));
                }
                self.depth += 1;
                self.i += 1;
                let mut kvs = Vec::new();
                self.skip_ws();
                if self.i < self.b.len() && self.b[self.i] == b'}' {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(JVal::Obj(kvs));
                }
                loop {
                    let k = match self.parse_str() {
                        Ok(s) => s,
                        Err(e) => { self.depth -= 1; return Err(e); }
                    };
                    self.skip_ws();
                    if self.i >= self.b.len() || self.b[self.i] != b':' {
                        self.depth -= 1;
                        return Err("expected `:`".into());
                    }
                    self.i += 1;
                    let v = match self.parse_val() {
                        Ok(val) => val,
                        Err(e) => { self.depth -= 1; return Err(e); }
                    };
                    if kvs.iter().any(|(ek, _)| ek == &k) {
                        self.depth -= 1;
                        return Err(format!("duplicate JSON key `{}` rejected", k));
                    }
                    kvs.push((k, v));
                    self.skip_ws();
                    if self.i < self.b.len() && self.b[self.i] == b',' { self.i += 1; continue; }
                    if self.i < self.b.len() && self.b[self.i] == b'}' { self.i += 1; break; }
                    self.depth -= 1;
                    return Err("expected `,` or `}` in object".into());
                }
                self.depth -= 1;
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


// --- Pure-Rust arbitrary-precision signed integer (base 10^9, zero external crates) ---
// Used by ExactLinearConservation and ExactIntegerSylvesterPSD so large 200+ bit minors
// never hit i128 overflow while keeping the kernel 100% dependency-free and MSRV 1.63.0 safe.

const BIGINT_BASE: u64 = 1_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct BigInt {
    neg: bool,
    limbs: Vec<u32>, // little-endian base 10^9, no trailing zeros; zero has neg=false, limbs=[]
}

impl BigInt {
    fn zero() -> Self {
        BigInt { neg: false, limbs: Vec::new() }
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.neg = false;
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err("empty integer string".into());
        }
        let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = s.strip_prefix('+') {
            (false, rest)
        } else {
            (false, s)
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid integer string `{}`", raw));
        }
        if digits.len() > MAX_BIGINT_DIGITS {
            return Err(format!("integer string exceeds kernel limit ({} digits)", MAX_BIGINT_DIGITS));
        }
        let mut limbs = Vec::with_capacity((digits.len() + 8) / 9);
        let bytes = digits.as_bytes();
        let mut end = bytes.len();
        while end > 0 {
            let start = end.saturating_sub(9);
            let mut val: u32 = 0;
            for &b in &bytes[start..end] {
                val = val * 10 + (b - b'0') as u32;
            }
            limbs.push(val);
            end = start;
        }
        let mut out = BigInt { neg, limbs };
        out.normalize();
        Ok(out)
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn is_positive(&self) -> bool {
        !self.neg && !self.limbs.is_empty()
    }

    fn negate(&self) -> Self {
        if self.limbs.is_empty() {
            Self::zero()
        } else {
            BigInt { neg: !self.neg, limbs: self.limbs.clone() }
        }
    }

    fn cmp_mag(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
        if a.len() != b.len() {
            return a.len().cmp(&b.len());
        }
        for i in (0..a.len()).rev() {
            if a[i] != b[i] {
                return a[i].cmp(&b[i]);
            }
        }
        std::cmp::Ordering::Equal
    }

    fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let n = a.len().max(b.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry: u64 = 0;
        for i in 0..n {
            let av = *a.get(i).unwrap_or(&0) as u64;
            let bv = *b.get(i).unwrap_or(&0) as u64;
            let sum = av + bv + carry;
            out.push((sum % BIGINT_BASE) as u32);
            carry = sum / BIGINT_BASE;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        out
    }

    // Assumes a >= b
    fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(a.len());
        let mut borrow: i64 = 0;
        for i in 0..a.len() {
            let av = a[i] as i64;
            let bv = *b.get(i).unwrap_or(&0) as i64;
            let mut diff = av - bv - borrow;
            if diff < 0 {
                diff += BIGINT_BASE as i64;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(diff as u32);
        }
        out
    }

    fn add(&self, rhs: &BigInt) -> BigInt {
        if self.neg == rhs.neg {
            let mut out = BigInt { neg: self.neg, limbs: Self::add_mag(&self.limbs, &rhs.limbs) };
            out.normalize();
            out
        } else {
            match Self::cmp_mag(&self.limbs, &rhs.limbs) {
                std::cmp::Ordering::Equal => Self::zero(),
                std::cmp::Ordering::Greater => {
                    let mut out = BigInt { neg: self.neg, limbs: Self::sub_mag(&self.limbs, &rhs.limbs) };
                    out.normalize();
                    out
                }
                std::cmp::Ordering::Less => {
                    let mut out = BigInt { neg: rhs.neg, limbs: Self::sub_mag(&rhs.limbs, &self.limbs) };
                    out.normalize();
                    out
                }
            }
        }
    }

    fn sub(&self, rhs: &BigInt) -> BigInt {
        self.add(&rhs.negate())
    }

    fn mul(&self, rhs: &BigInt) -> BigInt {
        if self.is_zero() || rhs.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u32; self.limbs.len() + rhs.limbs.len()];
        for (i, &av) in self.limbs.iter().enumerate() {
            let mut carry: u64 = 0;
            let a64 = av as u64;
            for (j, &bv) in rhs.limbs.iter().enumerate() {
                let prod = (out[i + j] as u64) + a64 * (bv as u64) + carry;
                out[i + j] = (prod % BIGINT_BASE) as u32;
                carry = prod / BIGINT_BASE;
            }
            let mut k = i + rhs.limbs.len();
            while carry > 0 {
                let sum = (out[k] as u64) + carry;
                out[k] = (sum % BIGINT_BASE) as u32;
                carry = sum / BIGINT_BASE;
                k += 1;
            }
        }
        let mut res = BigInt { neg: self.neg != rhs.neg, limbs: out };
        res.normalize();
        res
    }
}

impl std::fmt::Display for BigInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.limbs.is_empty() {
            return write!(f, "0");
        }
        if self.neg {
            write!(f, "-")?;
        }
        let last = self.limbs.len() - 1;
        write!(f, "{}", self.limbs[last])?;
        for i in (0..last).rev() {
            write!(f, "{:09}", self.limbs[i])?;
        }
        Ok(())
    }
}

// --- Rule 1: Exact Arbitrary-Precision Integer Linear Conservation ---

fn check_exact_conservation(obj: &[(String, JVal)], id: &str) -> Result<CheckedStep, String> {
    let name = j_str(j_get(obj, "name")?)?.to_string();
    let coeffs_j = j_arr(j_get(obj, "coeffs")?)?;
    let qty_j = j_arr(j_get(obj, "qty")?)?;
    if coeffs_j.is_empty() || coeffs_j.len() != qty_j.len() {
        return Err("ExactLinearConservation: empty or mismatched coeffs/qty".into());
    }
    let mut coeffs = Vec::with_capacity(coeffs_j.len());
    let mut qty = Vec::with_capacity(qty_j.len());
    let mut acc = BigInt::zero();
    for (cj, qj) in coeffs_j.iter().zip(qty_j.iter()) {
        let c = BigInt::parse(j_str(cj)?).map_err(|_| "invalid integer coeff string")?;
        let q = BigInt::parse(j_str(qj)?).map_err(|_| "invalid integer qty string")?;
        let prod = c.mul(&q);
        acc = acc.add(&prod);
        coeffs.push(c.to_string());
        qty.push(q.to_string());
    }
    if !acc.is_zero() {
        return Err(format!("ExactLinearConservation `{}` FAILED: sum = {} != 0", name, acc));
    }
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "ExactLinearConservation".into(),
        summary: format!("Exact Int identity `{}` verified: sum(c_i * q_i) = 0 ({} terms)", name, coeffs.len()),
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
    if !frob_p.is_finite() || !(frob_p <= eps_p) {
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
    if !p_max_hi.is_finite() || !(p_max_hi > 0.0) {
        return Err("LyapunovContractionWitness: non-finite or non-positive lambda_max(P)".into());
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
    if !frob_l.is_finite() || !(frob_l <= eps_l) {
        return Err(format!("Lyapunov residual ||A^T P + P A + Q||_F <= {:.3e} exceeds eps_L {:.3e}", frob_l, eps_l));
    }
    let gamma = sub_dn(q_min_lo, frob_l);
    if !(gamma > 0.0) {
        return Err(format!("Lyapunov decay margin gamma = {:.3e} <= 0", gamma));
    }

    // 5. Certified contraction radius r_e and invariant sublevel axis-aligned box r_box
    let denom = mul_up(mul_up(2.0, p_max_hi), c_lip);
    let cert_re = div_dn(gamma, denom);
    if !cert_re.is_finite() || !(claimed_re <= cert_re) {
        return Err(format!("claimed_r_e {:.6e} exceeds kernel-certified bound {:.6e}", claimed_re, cert_re));
    }
    // For e in [-r_box, r_box]^n, ||e||_2^2 <= n * r_box^2 => e^T P e <= p_max_hi * n * r_box^2 <= p_min_lo * r_e^2
    let ratio = div_dn(p_min_lo, mul_up(n as f64, p_max_hi));
    let cert_rbox = mul_dn(claimed_re, sqrt_dn(ratio));
    if !cert_rbox.is_finite() || !(claimed_rbox <= cert_rbox) {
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

// --- Provably outward-rounded transcendental enclosures (ZERO libm calls) ---
// Exact IEEE-754 outward brackets for ln(2) and pi/2:
//   LN2_LO = 0.69314718055994528622676398299518041312694549560546875 < ln(2) < next_up(LN2_LO)
//   HALF_PI_LO = 1.5707963267948965579989817342720925807952880859375 < pi/2 < next_up(HALF_PI_LO)

fn ln2_iv() -> (f64, f64) {
    let lo = f64::from_bits(0x3fe6_2e42_fefa_39ef);
    (lo, next_up_f64(lo))
}

fn half_pi_iv() -> (f64, f64) {
    let lo = f64::from_bits(0x3ff9_21fb_5444_2d18);
    (lo, next_up_f64(lo))
}

fn iv_neg(a: (f64, f64)) -> (f64, f64) { (-a.1, -a.0) }

fn iv_inv(a: (f64, f64)) -> Result<(f64, f64), String> {
    if a.0 <= 0.0 && a.1 >= 0.0 {
        return Err("IntervalEnclosureWitness: division by interval containing zero".into());
    }
    Ok((div_dn(1.0, a.1), div_up(1.0, a.0)))
}

fn scale_pow2_iv(mut v: (f64, f64), mut k: i32) -> Result<(f64, f64), String> {
    while k > 512 {
        let s = f64::from_bits(((1023 + 512) as u64) << 52);
        v = (mul_dn(v.0, s), mul_up(v.1, s));
        k -= 512;
    }
    while k < -512 {
        let s = f64::from_bits(((1023 - 512) as u64) << 52);
        v = (mul_dn(v.0, s).max(0.0), mul_up(v.1, s));
        k += 512;
    }
    let s = f64::from_bits(((1023 + k) as u64) << 52);
    // Exact power-of-2 multiply for normal outputs; outward-rounded step guards subnormal underflow
    let lo = if v.0 == 0.0 { 0.0 } else { mul_dn(v.0, s).max(0.0) };
    let hi = mul_up(v.1, s);
    if !lo.is_finite() || !hi.is_finite() {
        return Err("IntervalEnclosureWitness: non-finite exp scaling result".into());
    }
    Ok((lo, hi))
}

/// Provably outward-rounded exp(x) for scalar x using range-reduced degree-17 Taylor polynomial
/// + certified Lagrange remainder (zero libm calls).
fn exp_pt_iv(x: f64) -> Result<(f64, f64), String> {
    if !x.is_finite() || x > 700.0 {
        return Err("IntervalEnclosureWitness: exp upper bound exceeds 700.0 overflow guard".into());
    }
    if x < -745.0 {
        // 0 < exp(x) < exp(-745) < 2^-1074 = f64::from_bits(1)
        return Ok((0.0, f64::from_bits(1)));
    }
    let ln2 = ln2_iv();
    let k = (x / ln2.0).round() as i32;
    let kf = k as f64;
    let r = iv_sub((x, x), iv_mul((kf, kf), ln2));
    // Horner evaluation of sum_{m=0}^{17} r^m / m!
    let mut acc = (1.0_f64, 1.0_f64);
    for m in (1..=17).rev() {
        let inv_m = (div_dn(1.0, m as f64), div_up(1.0, m as f64));
        acc = iv_add((1.0, 1.0), iv_mul(iv_mul(acc, r), inv_m));
    }
    // Certified Lagrange remainder: |R_18(r)| <= e^{|r|} * |r|^18 / 18! <= 2.0 * r_max^18 / 18!
    let r_max = r.0.abs().max(r.1.abs());
    let mut r_pow = 1.0_f64;
    for _ in 0..18 { r_pow = mul_up(r_pow, r_max); }
    let rem = mul_up(2.0, div_up(r_pow, 6_402_373_705_728_000.0));
    let poly = (sub_dn(acc.0, rem).max(0.0), add_up(acc.1, rem));
    scale_pow2_iv(poly, k)
}

pub fn exp_iv(a: (f64, f64)) -> Result<(f64, f64), String> {
    if a.1 > 700.0 || !a.0.is_finite() || !a.1.is_finite() {
        return Err("IntervalEnclosureWitness: exp upper bound exceeds 700.0 overflow guard".into());
    }
    let lo = exp_pt_iv(a.0)?.0;
    let hi = exp_pt_iv(a.1)?.1;
    Ok((lo, hi))
}

fn sin_small_iv(r: (f64, f64)) -> (f64, f64) {
    // sum_{k=0}^{8} (-1)^k r^(2k+1) / (2k+1)! via outward Horner in r^2
    let r2 = iv_mul(r, r);
    // 1 - r^2/(2*3) * (1 - r^2/(4*5) * ... * (1 - r^2/(16*17)))
    let mut acc = (1.0_f64, 1.0_f64);
    for k in (1..=8).rev() {
        let d = ((2 * k) * (2 * k + 1)) as f64;
        let inv_d = (div_dn(1.0, d), div_up(1.0, d));
        acc = iv_sub((1.0, 1.0), iv_mul(iv_mul(acc, r2), inv_d));
    }
    let poly = iv_mul(r, acc);
    // Certified Lagrange remainder: |R_19(r)| <= |r|^19 / 19!
    let r_max = r.0.abs().max(r.1.abs());
    let mut rp = 1.0_f64;
    for _ in 0..19 { rp = mul_up(rp, r_max); }
    let rem = div_up(rp, 121_645_100_408_832_000.0);
    (sub_dn(poly.0, rem).max(-1.0), add_up(poly.1, rem).min(1.0))
}

fn cos_small_iv(r: (f64, f64)) -> (f64, f64) {
    // sum_{k=0}^{8} (-1)^k r^(2k) / (2k)! via outward Horner in r^2
    let r2 = iv_mul(r, r);
    let mut acc = (1.0_f64, 1.0_f64);
    for k in (1..=8).rev() {
        let d = ((2 * k - 1) * (2 * k)) as f64;
        let inv_d = (div_dn(1.0, d), div_up(1.0, d));
        acc = iv_sub((1.0, 1.0), iv_mul(iv_mul(acc, r2), inv_d));
    }
    // Certified Lagrange remainder: |R_18(r)| <= |r|^18 / 18!
    let r_max = r.0.abs().max(r.1.abs());
    let mut rp = 1.0_f64;
    for _ in 0..18 { rp = mul_up(rp, r_max); }
    let rem = div_up(rp, 6_402_373_705_728_000.0);
    (sub_dn(acc.0, rem).max(-1.0), add_up(acc.1, rem).min(1.0))
}

fn trig_pt_iv(x: f64, is_cos: bool) -> (f64, f64) {
    let hp = half_pi_iv();
    let q = (x / hp.0).round() as i64;
    let qf = q as f64;
    let r = iv_sub((x, x), iv_mul((qf, qf), hp));
    let quad = q.rem_euclid(4);
    let res = if !is_cos {
        match quad {
            0 => sin_small_iv(r),
            1 => cos_small_iv(r),
            2 => iv_neg(sin_small_iv(r)),
            _ => iv_neg(cos_small_iv(r)),
        }
    } else {
        match quad {
            0 => cos_small_iv(r),
            1 => iv_neg(sin_small_iv(r)),
            2 => iv_neg(cos_small_iv(r)),
            _ => sin_small_iv(r),
        }
    };
    (res.0.max(-1.0), res.1.min(1.0))
}

pub fn sin_iv(a: (f64, f64)) -> (f64, f64) {
    if !a.0.is_finite() || !a.1.is_finite() || a.0.abs().max(a.1.abs()) > 1.0e6 || sub_up(a.1, a.0) >= std::f64::consts::TAU {
        return (-1.0, 1.0);
    }
    let mid = 0.5 * (a.0 + a.1);
    let half = sub_up(mid, a.0).max(sub_up(a.1, mid));
    let fm = trig_pt_iv(mid, false);
    (sub_dn(fm.0, half).max(-1.0), add_up(fm.1, half).min(1.0))
}

pub fn cos_iv(a: (f64, f64)) -> (f64, f64) {
    if !a.0.is_finite() || !a.1.is_finite() || a.0.abs().max(a.1.abs()) > 1.0e6 || sub_up(a.1, a.0) >= std::f64::consts::TAU {
        return (-1.0, 1.0);
    }
    let mid = 0.5 * (a.0 + a.1);
    let half = sub_up(mid, a.0).max(sub_up(a.1, mid));
    let fm = trig_pt_iv(mid, true);
    (sub_dn(fm.0, half).max(-1.0), add_up(fm.1, half).min(1.0))
}

fn eval_interval_dag(nodes: &[JVal], args: Option<&[(f64, f64)]>) -> Result<(f64, f64), String> {
    if nodes.is_empty() { return Err("Interval DAG: empty dag".into()); }
    if nodes.len() > MAX_DAG_NODES { return Err(format!("Interval DAG: node count {} exceeds kernel limit ({})", nodes.len(), MAX_DAG_NODES)); }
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
                iv_inv(*vals.get(a).ok_or("bad dag ref a")?)?
            }
            "sqrt" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if al < 0.0 {
                    return Err("IntervalEnclosureWitness: sqrt of interval containing negative values".into());
                }
                (sqrt_dn(al), sqrt_up(ah))
            }
            "sin" => {
                let a = j_idx(j_get(o, "a")?)?;
                sin_iv(*vals.get(a).ok_or("bad dag ref a")?)
            }
            "cos" => {
                let a = j_idx(j_get(o, "a")?)?;
                cos_iv(*vals.get(a).ok_or("bad dag ref a")?)
            }
            "exp" => {
                let a = j_idx(j_get(o, "a")?)?;
                exp_iv(*vals.get(a).ok_or("bad dag ref a")?)?
            }
            _ => return Err(format!("unsupported interval op `{}`", op)),
        };
        if !iv.0.is_finite() || !iv.1.is_finite() || !(iv.0 <= iv.1) {
            return Err("Interval DAG: non-finite or inverted interval".into());
        }
        vals.push(iv);
    }
    Ok(*vals.last().unwrap())
}

/// Forward-mode interval Automatic Differentiation over an SSA DAG bound to `args[0..n]`.
/// Returns `(primal_interval, grad_intervals[0..n])` with provable outward rounding.
fn eval_interval_dag_ad(nodes: &[JVal], args: &[(f64, f64)], n: usize) -> Result<((f64, f64), Vec<(f64, f64)>), String> {
    if nodes.is_empty() { return Err("Krawczyk AD DAG: empty dag".into()); }
    if nodes.len() > MAX_DAG_NODES { return Err(format!("Krawczyk AD DAG: node count {} exceeds kernel limit ({})", nodes.len(), MAX_DAG_NODES)); }
    let mut vals: Vec<(f64, f64)> = Vec::with_capacity(nodes.len());
    let mut grads: Vec<Vec<(f64, f64)>> = Vec::with_capacity(nodes.len());
    for nd in nodes {
        let o = j_obj(nd)?;
        let op = j_str(j_get(o, "op")?)?;
        let mut g = vec![(0.0_f64, 0.0_f64); n];
        let iv = match op {
            "const" => {
                let v = j_num(j_get(o, "v")?)?;
                (v, v)
            }
            "var" => {
                return Err("Krawczyk DAG: free `var` forbidden; bind box/midpoint via `arg`".into());
            }
            "arg" => {
                let idx = j_idx(j_get(o, "i")?)?;
                let av = *args.get(idx).ok_or("Krawczyk AD DAG: arg index out of bounds")?;
                g[idx] = (1.0, 1.0);
                av
            }
            "add" | "sub" | "mul" => {
                let a = j_idx(j_get(o, "a")?)?;
                let b = j_idx(j_get(o, "b")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let bv = *vals.get(b).ok_or("bad dag ref b")?;
                let ga = &grads[a];
                let gb = &grads[b];
                match op {
                    "add" => {
                        for k in 0..n { g[k] = iv_add(ga[k], gb[k]); }
                        iv_add(av, bv)
                    }
                    "sub" => {
                        for k in 0..n { g[k] = iv_sub(ga[k], gb[k]); }
                        iv_sub(av, bv)
                    }
                    "mul" => {
                        for k in 0..n {
                            g[k] = iv_add(iv_mul(bv, ga[k]), iv_mul(av, gb[k]));
                        }
                        iv_mul(av, bv)
                    }
                    _ => unreachable!(),
                }
            }
            "inv" => {
                let a = j_idx(j_get(o, "a")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let inv_a = iv_inv(av)?;
                let neg_inv_sq = iv_neg(iv_mul(inv_a, inv_a));
                for k in 0..n { g[k] = iv_mul(neg_inv_sq, grads[a][k]); }
                inv_a
            }
            "sqrt" => {
                let a = j_idx(j_get(o, "a")?)?;
                let (al, ah) = *vals.get(a).ok_or("bad dag ref a")?;
                if al <= 0.0 {
                    return Err("Krawczyk AD DAG: sqrt derivative requires strictly positive interval".into());
                }
                let sv = (sqrt_dn(al), sqrt_up(ah));
                let deriv = iv_inv(iv_mul((2.0, 2.0), sv))?;
                for k in 0..n { g[k] = iv_mul(deriv, grads[a][k]); }
                sv
            }
            "sin" => {
                let a = j_idx(j_get(o, "a")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let dv = cos_iv(av);
                for k in 0..n { g[k] = iv_mul(dv, grads[a][k]); }
                sin_iv(av)
            }
            "cos" => {
                let a = j_idx(j_get(o, "a")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let dv = iv_neg(sin_iv(av));
                for k in 0..n { g[k] = iv_mul(dv, grads[a][k]); }
                cos_iv(av)
            }
            "exp" => {
                let a = j_idx(j_get(o, "a")?)?;
                let av = *vals.get(a).ok_or("bad dag ref a")?;
                let ev = exp_iv(av)?;
                for k in 0..n { g[k] = iv_mul(ev, grads[a][k]); }
                ev
            }
            _ => return Err(format!("unsupported interval AD op `{}`", op)),
        };
        if !iv.0.is_finite() || !iv.1.is_finite() || !(iv.0 <= iv.1) {
            return Err("Krawczyk AD DAG: non-finite or inverted primal interval".into());
        }
        for gk in &g {
            if !gk.0.is_finite() || !gk.1.is_finite() || !(gk.0 <= gk.1) {
                return Err("Krawczyk AD DAG: non-finite or inverted derivative interval".into());
            }
        }
        vals.push(iv);
        grads.push(g);
    }
    Ok((*vals.last().unwrap(), grads.pop().unwrap()))
}

fn check_interval_enclosure(obj: &[(String, JVal)], id: &str, axioms: &[String]) -> Result<CheckedStep, String> {
    if !axioms.iter().any(|a| a == "ieee754_round_nearest_even") {
        return Err("IntervalEnclosureWitness requires declared axiom `ieee754_round_nearest_even`".into());
    }
    let nodes = j_arr(j_get(obj, "dag")?)?;
    let claimed_lo = j_num(j_get(obj, "claimed_lo")?)?;
    let claimed_hi = j_num(j_get(obj, "claimed_hi")?)?;
    let (lo, hi) = eval_interval_dag(nodes, None)?;
    if !lo.is_finite() || !hi.is_finite() || !(claimed_lo <= lo && hi <= claimed_hi) {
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

// --- Rule 4: Exact Arbitrary-Precision Integer Sylvester Positive-Definiteness (ZERO float axioms, exports REAL Lean 4 theorems!) ---

fn det_bigint(m: &[Vec<BigInt>], k: usize) -> Result<BigInt, String> {
    match k {
        1 => Ok(m[0][0].clone()),
        2 => {
            let a = m[0][0].mul(&m[1][1]);
            let b = m[0][1].mul(&m[1][0]);
            Ok(a.sub(&b))
        }
        3 => {
            let mut acc = BigInt::zero();
            for col in 0..3 {
                let c1 = (col + 1) % 3;
                let c2 = (col + 2) % 3;
                let p1 = m[1][c1].mul(&m[2][c2]);
                let p2 = m[1][c2].mul(&m[2][c1]);
                let minor = p1.sub(&p2);
                let term = m[0][col].mul(&minor);
                acc = acc.add(&term);
            }
            Ok(acc)
        }
        4 => {
            let mut acc = BigInt::zero();
            for col in 0..4 {
                let mut sub = Vec::with_capacity(3);
                for r in 1..4 {
                    let mut row = Vec::with_capacity(3);
                    for c in 0..4 {
                        if c != col { row.push(m[r][c].clone()); }
                    }
                    sub.push(row);
                }
                let minor = det_bigint(&sub, 3)?;
                let term = m[0][col].mul(&minor);
                acc = if col % 2 == 0 {
                    acc.add(&term)
                } else {
                    acc.sub(&term)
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
    let mut mat_str = Vec::with_capacity(n);
    for r in rows {
        let cols = j_arr(r)?;
        if cols.len() != n { return Err("ExactIntegerSylvesterPSD: non-square matrix".into()); }
        let mut row = Vec::with_capacity(n);
        let mut row_str = Vec::with_capacity(n);
        for c in cols {
            let v = BigInt::parse(j_str(c)?).map_err(|_| "invalid integer matrix entry")?;
            row_str.push(v.to_string());
            row.push(v);
        }
        mat.push(row);
        mat_str.push(row_str);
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
        let d = det_bigint(&mat, k)?;
        if !d.is_positive() {
            return Err(format!("ExactIntegerSylvesterPSD `{}` FAILED: leading minor delta_{} = {} <= 0", name, k, d));
        }
        minors.push(d);
    }
    let ms: Vec<String> = minors.iter().enumerate().map(|(i, d)| format!("d{}={}", i + 1, d)).collect();
    Ok(CheckedStep {
        id: id.to_string(),
        rule: "ExactIntegerSylvesterPSD".into(),
        summary: format!("Exact Int Sylvester PSD `{}` ({}x{}, 0 float axioms): {} > 0", name, n, n, ms.join(", ")),
        lean_conservation: None,
        lean_sylvester: Some((name, mat_str)),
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
    if x_arr.len() != n || m_arr.len() != n || fm_dags.len() != n {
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
    let mut ad_jm = Vec::with_capacity(n);
    let mut jx_iv = Vec::with_capacity(n);
    for d in fm_dags {
        let nodes = j_arr(d)?;
        let (f_m, grad_m) = eval_interval_dag_ad(nodes, &m_args, n)?;
        let (_, grad_x) = eval_interval_dag_ad(nodes, &x_box, n)?;
        fm_iv.push(f_m);
        ad_jm.push(grad_m);
        jx_iv.push(grad_x);
    }
    // If optional user-supplied J_X_dags is provided, cross-check it against kernel-derived
    // symbolic AD Jacobian at midpoint m and on box X (rejecting any tampered/bogus Jacobian!).
    // The Krawczyk contraction itself ALWAYS uses the kernel-derived `jx_iv` from AD.
    if let Ok(jx_val) = j_get(obj, "J_X_dags") {
        let jx_rows = j_arr(jx_val)?;
        if jx_rows.len() != n {
            return Err("KrawczykRootWitness: J_X_dags row count mismatch".into());
        }
        for (i, r) in jx_rows.iter().enumerate() {
            let cols = j_arr(r)?;
            if cols.len() != n { return Err("KrawczykRootWitness: J_X_dags col count mismatch".into()); }
            for (j, c) in cols.iter().enumerate() {
                let user_ij = eval_interval_dag(j_arr(c)?, Some(&x_box))?;
                let ad_m_ij = ad_jm[i][j];
                let ad_x_ij = jx_iv[i][j];
                // Must overlap kernel AD on X AND enclose the midpoint symbolic derivative (within 4 ULP)
                let tol = 4.0 * f64::EPSILON * ad_m_ij.0.abs().max(ad_m_ij.1.abs()).max(1.0);
                if user_ij.1 < ad_x_ij.0 || user_ij.0 > ad_x_ij.1
                    || user_ij.0 > add_up(ad_m_ij.0, tol)
                    || user_ij.1 < sub_dn(ad_m_ij.1, tol)
                {
                    return Err(format!(
                        "KrawczykRootWitness: supplied J_X_dags[{}][{}] = [{:.6e}, {:.6e}] contradicts kernel symbolic AD derivative df_{}/dx_{} (midpoint [{:.6e}, {:.6e}], box [{:.6e}, {:.6e}])",
                        i, j, user_ij.0, user_ij.1, i, j, ad_m_ij.0, ad_m_ij.1, ad_x_ij.0, ad_x_ij.1
                    ));
                }
            }
        }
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
    kernel_check_witness_with_source(json, module, None)
}

/// Zero-trust witness checker with cryptographic binding to raw `.vxl` source bytes (`source_sha256`).
pub fn kernel_check_witness_with_source(
    json: &str,
    module: Option<&Module>,
    source_bytes: Option<&[u8]>,
) -> Result<KernelReport, String> {
    let trimmed = json.trim();
    let (comma_idx, claimed_hash) = {
        let key_lit = "\"witness_sha256\"";
        let key_idx = trimmed.rfind(key_lit).ok_or_else(|| "missing witness_sha256 field".to_string())?;
        let before_key = trimmed[..key_idx].trim_end();
        if !before_key.ends_with(',') {
            return Err("missing comma before witness_sha256 field".into());
        }
        let comma_idx = before_key.len() - 1;
        let after_key = trimmed[key_idx + key_lit.len()..].trim_start();
        let after_colon = after_key.strip_prefix(':').ok_or_else(|| "malformed witness_sha256".to_string())?.trim_start();
        let after_open = after_colon.strip_prefix('"').ok_or_else(|| "malformed witness_sha256".to_string())?;
        let end_quote = after_open.find('"').ok_or_else(|| "malformed witness_sha256".to_string())?;
        let tail = after_open[end_quote + 1..].trim_start();
        if tail != "}" {
            return Err("trailing characters after witness_sha256".into());
        }
        (comma_idx, &after_open[..end_quote])
    };
    if claimed_hash.len() != 64 || !claimed_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("malformed witness_sha256 hex digest".into());
    }
    let raw_payload = format!("{}}}", trimmed[..comma_idx].trim_end());
    let actual_hash = sha256_hex(raw_payload.as_bytes());
    let claimed_hash_lc = claimed_hash.to_ascii_lowercase();
    if claimed_hash_lc != actual_hash {
        let compact_payload = {
            let mut out = String::with_capacity(raw_payload.len());
            let mut in_str = false;
            let mut esc_next = false;
            for ch in raw_payload.chars() {
                if esc_next {
                    out.push(ch);
                    esc_next = false;
                    continue;
                }
                if in_str {
                    out.push(ch);
                    if ch == '\\' {
                        esc_next = true;
                    } else if ch == '"' {
                        in_str = false;
                    }
                } else {
                    if ch == '"' {
                        in_str = true;
                        out.push(ch);
                    } else if !ch.is_ascii_whitespace() {
                        out.push(ch);
                    }
                }
            }
            out
        };
        let compact_hash = sha256_hex(compact_payload.as_bytes());
        if claimed_hash_lc != compact_hash {
            return Err(format!("witness_sha256 mismatch: expected {}, got {}", actual_hash, claimed_hash));
        }
    }

    let mut parser = JParser { b: trimmed.as_bytes(), i: 0, depth: 0 };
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
    let claimed_source_sha = match j_get(obj, "source_sha256") {
        Ok(v) => Some(j_str(v)?.to_string()),
        Err(_) => None,
    };
    if let Some(src_bytes) = source_bytes {
        let actual_src = sha256_hex(src_bytes);
        if let Some(ref c_src) = claimed_source_sha {
            if c_src != &actual_src {
                return Err(format!("source_sha256 mismatch: witness has {}, source file has {}", c_src, actual_src));
            }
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
            "KrawczykRootWitness" => {
                if source_bytes.is_some() && claimed_source_sha.is_none() {
                    return Err("KrawczykRootWitness requires `source_sha256` when verified with `--source`".into());
                }
                check_krawczyk_root(so, sid, &axioms)?
            }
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
            "ExactLinearConservation" => "Kernel-Proved (Exact `BigInt`)",
            "LyapunovContractionWitness" => "Certified-Inner-Regime (Outward IEEE-754)",
            "IntervalEnclosureWitness" => "Certified-Inner-Regime (Outward Interval)",
            "ExactIntegerSylvesterPSD" => "Kernel-Proved (Exact `BigInt`, 0 float axioms)",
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

fn sanitize_lean_ident(name: &str) -> String {
    let mut safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let is_kw = matches!(
        safe.as_str(),
        "theorem" | "lemma" | "axiom" | "def" | "sorry" | "admit" | "end" | "namespace"
            | "by" | "where" | "in" | "let" | "fun" | "match" | "with" | "if" | "then"
            | "else" | "true" | "false" | "unsafe" | "private" | "protected" | "import"
            | "open" | "section" | "structure" | "inductive" | "class" | "instance"
    );
    if safe.is_empty() || safe.as_bytes()[0].is_ascii_digit() || is_kw {
        safe.insert(0, '_');
    }
    safe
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
            let mut safe = sanitize_lean_ident(name);
            safe.push_str(&format!("_s{}", idx + 1));
            let terms: Vec<String> = coeffs.iter().zip(qty.iter())
                .map(|(c, q)| format!("(({} : Int) * ({} : Int))", c, q))
                .collect();
            out.push_str(&format!("theorem {} : {} = 0 := by decide\n\n", safe, terms.join(" + ")));
            emitted += 1;
        } else if let Some((name, mat)) = &s.lean_sylvester {
            let safe = sanitize_lean_ident(name);
            let n = mat.len();
            // Emit exact Lean 4 Int determinant > 0 theorems for every leading principal minor k=1..=n
            fn lean_det_expr(m: &[Vec<String>], k: usize) -> String {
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
                                for c in 0..4 { if c != col { row.push(m[r][c].clone()); } }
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


#[cfg(test)]
mod bigint_kernel_tests {
    use super::*;

    fn sign_witness(body_json: &str) -> String {
        let trimmed = body_json.trim();
        assert!(trimmed.ends_with('}'));
        let prefix = trimmed[..trimmed.len() - 1].trim_end();
        let canonical = format!("{}}}", prefix);
        let h = sha256_hex(canonical.as_bytes());
        format!("{},\"witness_sha256\":\"{}\"}}", prefix, h)
    }

    #[test]
    fn test_bigint_arithmetic_and_parsing() {
        let a = BigInt::parse("123456789012345678901234567890").unwrap();
        let b = BigInt::parse("-98765432109876543210987654321").unwrap();
        assert_eq!(a.add(&b).to_string(), "24691356902469135690246913569");
        assert_eq!(b.add(&a).to_string(), "24691356902469135690246913569");
        assert_eq!(a.sub(&b).to_string(), "222222221122222222112222222211");
        assert_eq!(
            a.mul(&b).to_string(),
            "-12193263113702179522618503273362292333223746380111126352690"
        );
        assert!(BigInt::parse("-0").unwrap().is_zero());
        assert_eq!(BigInt::parse("+00042").unwrap().to_string(), "42");
        assert!(BigInt::parse("12a3").is_err());
    }

    #[test]
    fn test_sylvester_psd_265bit_minors_pass_and_indefinite_fails() {
        // 3x3 symmetric integer matrix with ~88-bit entries -> ~265-bit 3x3 minor (> i128::MAX).
        let witness_pass = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "BigInt 265-bit Sylvester PSD",
            "axioms": [],
            "steps": [
                {
                    "id": "s_qint_psd",
                    "rule": "ExactIntegerSylvesterPSD",
                    "name": "Q_int_265bit",
                    "M": [
                        ["300000000000000000000000000", "-100000000000000000000000000", "50000000000000000000000000"],
                        ["-100000000000000000000000000", "400000000000000000000000000", "-100000000000000000000000000"],
                        ["50000000000000000000000000", "-100000000000000000000000000", "500000000000000000000000000"]
                    ]
                }
            ]
        }"#);
        let rep = kernel_check_witness(&witness_pass, None).expect("265-bit PSD must pass");
        assert_eq!(rep.steps.len(), 1);
        assert!(
            rep.steps[0].summary.contains("d3=52000000000000000000000000000000000000000000000000000000000000000000000000000000"),
            "unexpected summary: {}",
            rep.steps[0].summary
        );

        // Indefinite 3x3 with huge negative 3x3 minor must fail closed.
        let witness_fail = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "BigInt 265-bit Non-PSD",
            "axioms": [],
            "steps": [
                {
                    "id": "s_qint_bad",
                    "rule": "ExactIntegerSylvesterPSD",
                    "name": "Q_int_bad",
                    "M": [
                        ["300000000000000000000000000", "0", "500000000000000000000000000"],
                        ["0", "400000000000000000000000000", "0"],
                        ["500000000000000000000000000", "0", "100000000000000000000000000"]
                    ]
                }
            ]
        }"#);
        let err = kernel_check_witness(&witness_fail, None).unwrap_err();
        assert!(err.contains("FAILED: leading minor delta_3 = -88000000000000000000000000000000000000000000000000000000000000000000000000000000 <= 0"), "err={}", err);
    }

    #[test]
    fn test_exact_linear_conservation_bigint() {
        let witness = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "BigInt Conservation",
            "axioms": [],
            "steps": [
                {
                    "id": "s_cons",
                    "rule": "ExactLinearConservation",
                    "name": "big_balance",
                    "coeffs": ["1000000000000000000000000000000000000000", "-1000000000000000000000000000000000000000"],
                    "qty": ["987654321098765432109876543210987654321", "987654321098765432109876543210987654321"]
                }
            ]
        }"#);
        assert!(kernel_check_witness(&witness, None).is_ok());
    }

    #[test]
    fn test_redteam_json_depth_dos_rejected() {
        let deep = format!("{}{}", "[".repeat(128), "]".repeat(128));
        let w = sign_witness(&format!(
            r#"{{"schema":"vexil.proof_witness.v1","module_sha256":"","title":"DepthDoS","axioms":[],"steps":{}}}"#,
            deep
        ));
        let err = kernel_check_witness(&w, None).unwrap_err();
        assert!(err.contains("nesting depth exceeds"), "err={}", err);
    }

    #[test]
    fn test_redteam_bigint_digit_dos_rejected() {
        let huge = "9".repeat(MAX_BIGINT_DIGITS + 1);
        let err = BigInt::parse(&huge).unwrap_err();
        assert!(err.contains("exceeds kernel limit"), "err={}", err);
    }

    #[test]
    fn test_redteam_dag_overflow_and_node_cap_rejected() {
        // Overflow 1e308 * 1e308 -> +Inf must be rejected (cannot sneak past NaN/Inf checks)
        let w_ovf = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "DAG Overflow Attack",
            "axioms": ["ieee754_round_nearest_even"],
            "steps": [{
                "id": "s_ovf",
                "rule": "IntervalEnclosureWitness",
                "claimed_lo": -1.0,
                "claimed_hi": 1.0,
                "dag": [
                    {"op": "const", "v": 1e308},
                    {"op": "mul", "a": 0, "b": 0},
                    {"op": "sub", "a": 1, "b": 1}
                ]
            }]
        }"#);
        let err = kernel_check_witness(&w_ovf, None).unwrap_err();
        assert!(err.contains("non-finite"), "err={}", err);

        // Node cap > MAX_DAG_NODES rejected
        let nodes = vec![r#"{"op":"const","v":1.0}"#; MAX_DAG_NODES + 1].join(",");
        let w_cap = sign_witness(&format!(r#"{{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "DAG Node Cap Attack",
            "axioms": ["ieee754_round_nearest_even"],
            "steps": [{{
                "id": "s_cap",
                "rule": "IntervalEnclosureWitness",
                "claimed_lo": 0.0,
                "claimed_hi": 2.0,
                "dag": [{}]
            }}]
        }}"#, nodes));
        let err = kernel_check_witness(&w_cap, None).unwrap_err();
        assert!(err.contains("exceeds kernel limit"), "err={}", err);
    }

    #[test]
    fn test_redteam_utf8_json_string_preserved() {
        let w = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "Carrasco — α² ≥ 0",
            "axioms": [],
            "steps": [{
                "id": "s1",
                "rule": "ExactIntegerSylvesterPSD",
                "name": "P",
                "M": [["2"]]
            }]
        }"#);
        let rep = kernel_check_witness(&w, None).expect("UTF-8 witness must pass");
        assert_eq!(rep.title, "Carrasco — α² ≥ 0");
    }

    #[test]
    fn test_redteam_lyapunov_overflow_cholesky_rejected() {
        // Attempt to overflow L*L^T to Inf/NaN while P = I passes Gershgorin
        let w = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "Lyapunov Overflow Attack",
            "axioms": ["ieee754_round_nearest_even"],
            "steps": [{
                "id": "s_lyap",
                "rule": "LyapunovContractionWitness",
                "n": 2,
                "A": [[-1.0, 0.0], [0.0, -1.0]],
                "P": [[1.0, 0.0], [0.0, 1.0]],
                "L": [[1e200, 0.0], [1e200, 1e200]],
                "Q": [[2.0, 0.0], [0.0, 2.0]],
                "C": 1.0,
                "eps_P": 1e-6,
                "eps_L": 1e-6,
                "claimed_r_e": 0.1,
                "claimed_r_box": 0.05
            }]
        }"#);
        assert!(kernel_check_witness(&w, None).is_err());
    }

    #[test]
    fn test_redteam_krawczyk_tampered_jacobian_and_singular_y_rejected() {
        // Tampered J_X_dags claiming df/dx = 100 for f(x) = x^2 - 2 near sqrt(2)
        let w_bad_j = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "Tampered Krawczyk Jacobian",
            "axioms": ["ieee754_round_nearest_even"],
            "steps": [{
                "id": "s_k",
                "rule": "KrawczykRootWitness",
                "n": 1,
                "X": [[1.414, 1.415]],
                "m": [1.4142135623730951],
                "Y": [[0.35355339059327373]],
                "f_m_dags": [[
                    {"op": "arg", "i": 0},
                    {"op": "mul", "a": 0, "b": 0},
                    {"op": "const", "v": 2.0},
                    {"op": "sub", "a": 1, "b": 2}
                ]],
                "J_X_dags": [[[
                    {"op": "const", "v": 100.0}
                ]]]
            }]
        }"#);
        let err = kernel_check_witness(&w_bad_j, None).unwrap_err();
        assert!(err.contains("contradicts kernel symbolic AD"), "err={}", err);

        // Singular Y = [[0.0]] must fail strict inclusion
        let w_sing_y = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "Singular Y Krawczyk",
            "axioms": ["ieee754_round_nearest_even"],
            "steps": [{
                "id": "s_k2",
                "rule": "KrawczykRootWitness",
                "n": 1,
                "X": [[1.414, 1.415]],
                "m": [1.4142135623730951],
                "Y": [[0.0]],
                "f_m_dags": [[
                    {"op": "arg", "i": 0},
                    {"op": "mul", "a": 0, "b": 0},
                    {"op": "const", "v": 2.0},
                    {"op": "sub", "a": 1, "b": 2}
                ]]
            }]
        }"#);
        assert!(kernel_check_witness(&w_sing_y, None).is_err());
    }

    #[test]
    fn test_redteam_lean_reserved_keyword_sanitized() {
        assert_eq!(sanitize_lean_ident("sorry"), "_sorry");
        assert_eq!(sanitize_lean_ident("axiom"), "_axiom");
        assert_eq!(sanitize_lean_ident("123bad"), "_123bad");
        assert_eq!(sanitize_lean_ident("good_name"), "good_name");
    }

    /// Independent known-value 265-bit+ BigInt reference vectors generated with
    /// Python 3 arbitrary-precision `int`:
    ///   a = (1 << 265) + 0x123456789ABCDEF0123456789ABCDEF
    ///   b = (1 << 266) - 0xFEDCBA9876543210FEDCBA987654321
    #[test]
    fn test_bigint_265bit_reference_vectors() {
        let a = BigInt::parse("59285549689505892056868344324448208820874233661174043992373212061633876782206447").unwrap();
        let b = BigInt::parse("118571099379011784113736688648896417641748443124490884718011282628788977416191199").unwrap();

        assert_eq!(
            a.add(&b).to_string(),
            "177856649068517676170605032973344626462622676785664928710384494690422854198397646"
        );
        assert_eq!(
            a.sub(&b).to_string(),
            "-59285549689505892056868344324448208820874209463316840725638070567155100633984752"
        );
        // 532-bit exact product
        assert_eq!(
            a.mul(&b).to_string(),
            "7029552803973744348141466418259346654483900671409295536341349152930543957231135222977292208822012949072539325226403763175112871854614112975362688939482042459953"
        );
        assert_eq!(
            a.negate().mul(&b).to_string(),
            "-7029552803973744348141466418259346654483900671409295536341349152930543957231135222977292208822012949072539325226403763175112871854614112975362688939482042459953"
        );
        assert!(a.sub(&a).is_zero());
    }

    /// Independent reference-verified 4x4 ExactIntegerSylvesterPSD tests with a
    /// 273-bit 4th leading principal minor (constructed via L * D * L^T and
    /// cross-checked against Python arbitrary-precision `int`):
    ///   - Case 1 (SPD): delta_4 = 7588550360256754188369927797741851923169383322531437992345680831020383562877929375 (273 bits) -> PASS
    ///   - Case 2 (Barely indefinite after 205-bit cancellation): delta_4 = -25711008708143844418689306359611030005899653999369608283333125 -> REJECT
    #[test]
    fn test_sylvester_psd_273bit_reference_vectors() {
        let w_spd = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "273-bit Reference SPD Matrix",
            "axioms": [],
            "steps": [{
                "id": "psd_273",
                "rule": "ExactIntegerSylvesterPSD",
                "name": "LDLt_273bit_spd",
                "M": [
                    ["295147905179352825875", "885443715538058477625", "-1475739525896764129375", "3246626956972881084625"],
                    ["885443715538058477625", "2951479051793528258768", "-2361183241434822606874", "5902958103587056517266"],
                    ["-1475739525896764129375", "-2361183241434822606874", "22136092888451461941547", "-38074079768136514538833"],
                    ["3246626956972881084625", "5902958103587056517266", "-38074079768136514538833", "171185785004024639022166"]
                ]
            }]
        }"#);
        let rep = kernel_check_witness(&w_spd, None).expect("273-bit SPD reference matrix must pass");
        assert!(
            rep.steps[0].summary.contains("7588550360256754188369927797741851923169383322531437992345680831020383562877929375"),
            "unexpected detail: {}",
            rep.steps[0].summary
        );

        let w_indef = sign_witness(r#"{
            "schema": "vexil.proof_witness.v1",
            "module_sha256": "",
            "title": "205-bit Cancellation Indefinite Matrix",
            "axioms": [],
            "steps": [{
                "id": "psd_indef",
                "rule": "ExactIntegerSylvesterPSD",
                "name": "LDLt_205bit_indef",
                "M": [
                    ["295147905179352825875", "885443715538058477625", "-1475739525896764129375", "3246626956972881084625"],
                    ["885443715538058477625", "2951479051793528258768", "-2361183241434822606874", "5902958103587056517266"],
                    ["-1475739525896764129375", "-2361183241434822606874", "22136092888451461941547", "-38074079768136514538833"],
                    ["3246626956972881084625", "5902958103587056517266", "-38074079768136514538833", "170890637098845286196226"]
                ]
            }]
        }"#);
        let err = kernel_check_witness(&w_indef, None).unwrap_err();
        assert!(
            err.contains("-25711008708143844418689306359611030005899653999369608283333125"),
            "expected exact negative delta_4, got: {}",
            err
        );
    }
}
