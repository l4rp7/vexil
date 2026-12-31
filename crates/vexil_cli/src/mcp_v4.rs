//! Stateful 2-tool MCP v4 runtime (`vexil_find` + `vexil_exec`, std-only, MSRV 1.63.0).

use crate::sidecar::{SidecarPool, SidecarSpec};
use std::collections::{HashMap, VecDeque};
use vexil_verify::sci_kernels_p3a::{
    exec_bio_mm_kinetics, exec_bio_oligo_tm, exec_chem_arrhenius, exec_chem_nernst,
    exec_chem_ph_buffer, exec_phys_carnot, exec_phys_coulomb, exec_phys_snell, exec_stat_chi2_gof,
    exec_stat_spearman,
};
use vexil_verify::sci_kernels_p3b::{
    exec_clim_albedo_eq, exec_clim_clausius, exec_clim_co2_forcing, exec_clim_planck,
    exec_mat_fick, exec_mat_hall_petch, exec_mat_young, exec_sig_fir, exec_sig_hann,
    exec_sig_snr_db,
};
use vexil_verify::sci_tools::{
    exec_chem_balance, exec_ode_rk4_harmonic, exec_phys_unit_convert, exec_stat_desc,
    exec_stat_fdr_bh, exec_stat_ols, find_tools,
};
use vexil_verify::sha256_hex;
use vexil_verify::sci_kernels_math::{
    exec_math_iv_krawczyk, exec_math_lin_eig_sym, exec_math_lin_solve, exec_math_ode_hopf_l1,
};
use vexil_verify::sci_kernels_p4::{
    exec_bio_align_sw, exec_bio_phylo_nj, exec_clim_idx_enso, exec_mat_dos_smear,
    exec_sig_welch_psd, exec_stat_anova_oneway, render_heatmap_svg, render_violin_svg,
};
use vexil_verify::viz_ext::{render_hist_ecdf_svg, render_line_band_svg};
use vexil_verify::viz_ir::{
    render_svg, verify_scene, VizAxis, VizLayer, VizLayerKind, VizScale, VizScene,
};

pub const DEFAULT_MAX_BYTES: usize = 32 * 1024 * 1024;

const TOOLS: &[(&str, usize)] = &[
    // Phase 1 & 2 native tools (14)
    ("stat.desc.summary", 1),
    ("stat.ols.fit", 2),
    ("phys.unit.convert", 3),
    ("phys.ode.rk4_harmonic", 5),
    ("chem.balance.check", 2),
    ("stat.test.fdr_bh", 1),
    ("viz.plot.scatter_ci", 2),
    ("viz.check.prepixel", 3),
    ("phys.gas.ideal", 3),
    ("mat.xrd.bragg", 3),
    ("chem.mass.molar", 1),
    ("bio.seq.gc", 1),
    ("stat.welch.ttest", 2),
    ("sig.fft.power", 1),
    // Phase 3A & 3B native tools (20) + viz aliases (2) -> 36 native Rust tools
    ("stat.corr.spearman", 2),
    ("stat.chi2.gof", 2),
    ("phys.em.coulomb", 3),
    ("phys.thermo.carnot", 2),
    ("phys.optics.snell", 3),
    ("chem.ph.buffer", 3),
    ("chem.arrhenius.k", 3),
    ("chem.nernst.emf", 3),
    ("bio.seq.tm", 1),
    ("bio.kin.mm", 3),
    ("sig.win.hann", 1),
    ("sig.snr.db", 2),
    ("sig.filt.fir", 2),
    ("clim.rad.planck", 2),
    ("clim.albedo.eq", 2),
    ("clim.sat.clausius", 1),
    ("clim.co2.forcing", 2),
    ("mat.mech.young", 2),
    ("mat.diff.fick", 2),
    ("mat.hall.petch", 3),
    ("viz.svg.scatter", 2),
    ("viz.svg.hist", 2),
    // Phase 4 native tools (11) -> 47 native Rust tools
    ("stat.test.ttest", 2),
    ("viz.plot.line_band", 3),
    ("viz.plot.hist_ecdf", 1),
    ("stat.anova.oneway", 1),
    ("bio.align.sw", 2),
    ("bio.phylo.nj", 1),
    ("sig.welch.psd", 2),
    ("clim.idx.enso", 1),
    ("mat.dos.smear", 2),
    ("viz.svg.heatmap", 1),
    ("viz.svg.violin", 1),
    // [S]-tier live Python sidecar tools (12) -> 59 unique catalog tools (100% parity)
    ("stat.boot.ci", 2),
    ("sig.stft.spec", 2),
    ("chem.rdkit.desc", 1),
    ("stat.mcmc.nuts", 1),
    ("phys.fem.poisson", 1),
    ("phys.quantum.tdse", 2),
    ("chem.dft.sp", 1),
    ("bio.fold.rna", 1),
    ("clim.netcdf.slice", 2),
    ("mat.md.lammps", 1),
    ("viz.geo.choropleth", 2),
    ("viz.mol.render", 1),
    // General math.* native Rust kernels (4) -> 51 native + 12 sidecar = 63 unique tools
    ("math.lin.solve", 2),
    ("math.lin.eig_sym", 1),
    ("math.iv.krawczyk", 6),
    ("math.ode.hopf_l1", 4),
    ("doc.preprint", 2),
];

#[derive(Clone, Debug, PartialEq)]
pub enum RefValue {
    Scalar(f64),
    VecF64(Vec<f64>),
    Text(String),
    Svg(String),
}

impl RefValue {
    pub fn byte_len(&self) -> usize {
        match self {
            RefValue::Scalar(_) => 8,
            RefValue::VecF64(v) => v.len() * 8,
            RefValue::Text(s) | RefValue::Svg(s) => s.len(),
        }
    }

    pub fn fingerprint(&self) -> String {
        match self {
            RefValue::Scalar(x) => format!("S:{:016x}", x.to_bits()),
            RefValue::VecF64(v) => {
                let mut s = format!("V:{}:", v.len());
                for x in v {
                    s.push_str(&format!("{:016x},", x.to_bits()));
                }
                sha256_hex(s.as_bytes())
            }
            RefValue::Text(t) => sha256_hex(format!("T:{}:{}", t.len(), t).as_bytes()),
            RefValue::Svg(t) => sha256_hex(format!("G:{}:{}", t.len(), t).as_bytes()),
        }
    }

    fn summary(&self) -> String {
        match self {
            RefValue::Scalar(x) => format!("{:.6}", x),
            RefValue::VecF64(v) => {
                let preview: Vec<String> = v.iter().take(4).map(|x| format!("{:.4}", x)).collect();
                format!("vec[{}]:[{}]", v.len(), preview.join(","))
            }
            RefValue::Text(s) => format!("text[{}]:{}", s.len(), s),
            RefValue::Svg(s) => format!("svg[{}]", s.len()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RefEntry {
    pub val: RefValue,
    pub unit: String,
    pub evidence_json: String,
    pub bytes: usize,
}

#[derive(Clone, Debug)]
pub struct CachedNode {
    pub val: RefValue,
    pub unit: String,
    pub summary: String,
    pub opaque_axiom: Option<String>,
}

pub struct SessionStore {
    max_bytes: usize,
    used_bytes: usize,
    entries: HashMap<String, RefEntry>,
    order: VecDeque<String>,
    pub node_cache: HashMap<String, CachedNode>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_BYTES)
    }
}

impl SessionStore {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
            node_cache: HashMap::new(),
        }
    }

    pub fn put(&mut self, ref_id: &str, val: RefValue, unit: &str, evidence_json: &str) {
        self.drop_refs(&[ref_id.to_string()]);
        let bytes = val.byte_len() + unit.len() + evidence_json.len();
        if bytes > self.max_bytes {
            return;
        }
        self.entries.insert(
            ref_id.to_string(),
            RefEntry {
                val,
                unit: unit.to_string(),
                evidence_json: evidence_json.to_string(),
                bytes,
            },
        );
        self.order.push_back(ref_id.to_string());
        self.used_bytes += bytes;
        while self.used_bytes > self.max_bytes {
            match self.order.pop_front() {
                Some(old) => {
                    if let Some(e) = self.entries.remove(&old) {
                        self.used_bytes = self.used_bytes.saturating_sub(e.bytes);
                    }
                }
                None => break,
            }
        }
    }

    pub fn get(&mut self, ref_id: &str) -> Option<&RefEntry> {
        if !self.entries.contains_key(ref_id) {
            return None;
        }
        self.order.retain(|k| k != ref_id);
        self.order.push_back(ref_id.to_string());
        self.entries.get(ref_id)
    }

    pub fn peek(&self, ref_id: &str) -> Option<&RefEntry> {
        self.entries.get(ref_id)
    }

    pub fn drop_refs(&mut self, refs: &[String]) {
        for r in refs {
            if let Some(e) = self.entries.remove(r) {
                self.used_bytes = self.used_bytes.saturating_sub(e.bytes);
            }
            self.order.retain(|k| k != r);
        }
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            _ => o.push(c),
        }
    }
    o
}

fn lev(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut dp: Vec<usize> = (0..=b.len()).collect();
    for i in 0..a.len() {
        let mut prev = dp[0];
        dp[0] = i + 1;
        for j in 0..b.len() {
            let tmp = dp[j + 1];
            dp[j + 1] = (dp[j] + 1)
                .min(dp[j + 1] + 1)
                .min(prev + if a[i] == b[j] { 0 } else { 1 });
            prev = tmp;
        }
    }
    dp[b.len()]
}

fn suggest_tool(name: &str) -> Option<&'static str> {
    let prefix = name.split('.').next().unwrap_or("");
    if !prefix.is_empty() {
        let best_same = TOOLS
            .iter()
            .filter(|(id, _)| id.split('.').next() == Some(prefix))
            .map(|(id, _)| (lev(name, id), *id))
            .min_by_key(|(d, _)| *d);
        if let Some((d, id)) = best_same {
            if d <= 8 {
                return Some(id);
            }
            return None;
        }
    }
    TOOLS
        .iter()
        .map(|(id, _)| (lev(name, id), *id))
        .filter(|(d, _)| *d <= 4)
        .min_by_key(|(d, _)| *d)
        .map(|(_, id)| id)
}

fn err_json(msg: &str, patch: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":\"{}\",\"patch\":\"{}\"}}",
        esc(msg),
        esc(patch)
    )
}

pub fn handle_vexil_find(query: &str, k: usize) -> String {
    let hits = find_tools(query, k);
    let items: Vec<String> = hits
        .into_iter()
        .map(|t| {
            let not: Vec<String> = t
                .neg_scope
                .iter()
                .map(|n| format!("\"{}\"", esc(n)))
                .collect();
            let units = format!("{}->{}", t.in_units, t.out_unit);
            format!(
                "{{\"id\":\"{}\",\"sig\":\"{}\",\"units\":\"{}\",\"not\":[{}]}}",
                esc(t.id),
                esc(t.ai_sig),
                esc(&units),
                not.join(",")
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut d, mut q) = (Vec::new(), String::new(), 0i32, false);
    for c in s.chars() {
        match c {
            '"' => {
                q = !q;
                cur.push(c);
            }
            '[' if !q => {
                d += 1;
                cur.push(c);
            }
            ']' if !q => {
                d -= 1;
                cur.push(c);
            }
            ',' if !q && d == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn parse_line(line: &str) -> Result<(String, String, Vec<String>), String> {
    let eq = match line.find('=') {
        Some(i) => i,
        None => return Err("missing `=`".into()),
    };
    let lhs = line[..eq].trim();
    if lhs.is_empty() {
        return Err("empty lhs binding".into());
    }
    let rhs = line[eq + 1..].trim();
    let lp = match rhs.find('(') {
        Some(i) => i,
        None => return Err("missing `(`".into()),
    };
    if !rhs.ends_with(')') {
        return Err("missing `)`".into());
    }
    Ok((
        lhs.to_string(),
        rhs[..lp].trim().to_string(),
        split_args(&rhs[lp + 1..rhs.len() - 1]),
    ))
}

fn parse_finite_f64(s: &str, label: &str) -> Result<f64, String> {
    let v: f64 = s.trim().parse().map_err(|_| format!("bad {} `{}`", label, s))?;
    if !v.is_finite() {
        return Err(format!("non-finite {} `{}`", label, s));
    }
    Ok(v)
}

fn strip_single_brackets(s: &str) -> Result<&str, String> {
    let t = s.trim();
    match (t.strip_prefix('['), t.strip_suffix(']')) {
        (Some(_), Some(_)) => {
            let inner = &t[1..t.len() - 1];
            if inner.contains('[') || inner.contains(']') {
                return Err(format!("nested brackets not allowed in `{}`", s));
            }
            Ok(inner)
        }
        _ => Err(format!("expected `[...]` list, got `{}`", s)),
    }
}

fn strip_matching_quotes(s: &str) -> Result<&str, String> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix('"') {
        match rest.strip_suffix('"') {
            Some(inner) => return Ok(inner),
            None => return Err(format!("unclosed double quote in `{}`", s)),
        }
    }
    if let Some(rest) = t.strip_prefix('\'') {
        match rest.strip_suffix('\'') {
            Some(inner) => return Ok(inner),
            None => return Err(format!("unclosed single quote in `{}`", s)),
        }
    }
    Ok(t)
}

fn parse_vec(arg: &str, store: &mut SessionStore) -> Result<Vec<f64>, String> {
    if let Some(id) = arg.strip_prefix("ref:") {
        match store.get(id).map(|e| &e.val) {
            Some(RefValue::VecF64(v)) => return Ok(v.clone()),
            Some(RefValue::Scalar(x)) => return Ok(vec![*x]),
            _ => return Err(format!("missing numeric ref `{}`", id)),
        }
    }
    let body = strip_single_brackets(arg)?;
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    body.split(',')
        .map(|t| parse_finite_f64(t, "number"))
        .collect()
}

fn parse_matrix(arg: &str) -> Result<Vec<Vec<f64>>, String> {
    let inner = arg.trim();
    if !inner.starts_with('[') || !inner.ends_with(']') {
        return Err(format!("expected nested matrix `[[...],[...]]`, got `{}`", arg));
    }
    let body = &inner[1..inner.len() - 1].trim();
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let bytes = body.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => depth -= 1,
            b',' if depth == 0 => {
                let row_str = body[start..i].trim();
                let rb = strip_single_brackets(row_str)?;
                let row: Result<Vec<f64>, String> = rb
                    .split(',')
                    .map(|t| parse_finite_f64(t, "matrix entry"))
                    .collect();
                rows.push(row?);
                start = i + 1;
            }
            _ => {}
        }
    }
    let last_str = body[start..].trim();
    if !last_str.is_empty() {
        let rb = strip_single_brackets(last_str)?;
        let row: Result<Vec<f64>, String> = rb
            .split(',')
            .map(|t| parse_finite_f64(t, "matrix entry"))
            .collect();
        rows.push(row?);
    }
    Ok(rows)
}

fn parse_i128_vec(arg: &str) -> Result<Vec<i128>, String> {
    let body = strip_single_brackets(arg)?;
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    body.split(',')
        .map(|t| {
            t.trim()
                .parse::<i128>()
                .map_err(|_| format!("bad integer `{}`", t))
        })
        .collect()
}

fn fmt_json_f64_vec(xs: &[f64]) -> String {
    let parts: Vec<String> = xs.iter().map(|v| format!("{}", v)).collect();
    format!("[{}]", parts.join(","))
}

fn resolve_sidecar_worker() -> Result<String, String> {
    if let Ok(path) = std::env::var("VEXIL_SIDECAR_PY") {
        if std::path::Path::new(&path).exists() {
            return Ok(path);
        }
        return Err(format!("VEXIL_SIDECAR_PY not found: {}", path));
    }
    for cand in &[
        "examples/vexil_sidecar_worker.py",
        "../../examples/vexil_sidecar_worker.py",
    ] {
        if std::path::Path::new(cand).exists() {
            return Ok((*cand).to_string());
        }
    }
    Err("sidecar worker not found (set VEXIL_SIDECAR_PY or run from repo root)".into())
}

fn run_sidecar(id: &str, payload: &str) -> Result<(String, String), String> {
    let worker = resolve_sidecar_worker()?;
    let bytes = std::fs::read(&worker).map_err(|e| format!("read sidecar {}: {}", worker, e))?;
    let lock = sha256_hex(&bytes);
    if let Ok(expected) = std::env::var("VEXIL_SIDECAR_LOCK_SHA256") {
        if expected.trim() != lock {
            return Err(format!("sidecar SHA-256 lock mismatch: got {}", lock));
        }
    }
    let mut pool = SidecarPool::new();
    pool.register(SidecarSpec {
        id: id.to_string(),
        lock_sha256: lock.clone(),
        program: "python3".to_string(),
        args: vec![worker],
        canary_input: "{\"tool\":\"__canary__\"}".to_string(),
        canary_expected_substr: "vexil-sidecar-v1-ok".to_string(),
    })?;
    if !pool.run_canary(&lock)? {
        return Err(format!("sidecar canary failed for `{}`", id));
    }
    let rc = pool.invoke(&lock, payload)?;
    let out = rc.stdout.trim().to_string();
    if !(out.starts_with('{') && out.ends_with('}') && out.contains("\"ok\":true") && !out.contains("\"ok\":false")) {
        return Err(format!("sidecar `{}` rejected input: {}", id, out));
    }
    Ok((out, format!("sidecar:{}:{}", id, &lock[..12])))
}

fn resolved_cache_key(tool: &str, args: &[String], store: &SessionStore) -> String {
    let mut parts = format!("T({}:{})#", tool.len(), tool);
    for a in args {
        if let Some(id) = a.strip_prefix("ref:") {
            match store.peek(id) {
                Some(e) => {
                    let fp = e.val.fingerprint();
                    parts.push_str(&format!(
                        "R({}:{},{}:{})#",
                        e.unit.len(),
                        e.unit,
                        fp.len(),
                        fp
                    ));
                }
                None => parts.push_str(&format!("M({}:{})#", id.len(), id)),
            }
        } else {
            parts.push_str(&format!("L({}:{})#", a.len(), a));
        }
    }
    sha256_hex(parts.as_bytes())
}

fn eval_node(
    tool: &str,
    args: &[String],
    store: &mut SessionStore,
) -> Result<(RefValue, &'static str, Option<String>), String> {
    match tool {
        "stat.desc.summary" => {
            let v = parse_vec(&args[0], store)?;
            let (mean, std, min_v, max_v) = exec_stat_desc(&v)?;
            Ok((RefValue::VecF64(vec![mean, std, min_v, max_v]), "tuple4", None))
        }
        "stat.ols.fit" => {
            let (x, y) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            let (slope, intercept, r2) = exec_stat_ols(&x, &y)?;
            Ok((RefValue::VecF64(vec![slope, intercept, r2]), "fit", None))
        }
        "phys.unit.convert" => {
            let val = parse_finite_f64(&args[0], "scalar")?;
            let (u0, u1) = (
                strip_matching_quotes(&args[1])?,
                strip_matching_quotes(&args[2])?,
            );
            let out = exec_phys_unit_convert(val, u0, u1)?;
            Ok((RefValue::Scalar(out), "converted", None))
        }
        "phys.ode.rk4_harmonic" => {
            let x0 = parse_finite_f64(&args[0], "x0")?;
            let v0 = parse_finite_f64(&args[1], "v0")?;
            let omega = parse_finite_f64(&args[2], "omega")?;
            let dt = parse_finite_f64(&args[3], "dt")?;
            let steps: usize = args[4].trim().parse().map_err(|_| "bad steps".to_string())?;
            let (x, v, drift) = exec_ode_rk4_harmonic(x0, v0, omega, dt, steps)?;
            Ok((RefValue::VecF64(vec![x, v, drift]), "state", None))
        }
        "chem.balance.check" => {
            let lhs = parse_i128_vec(&args[0])?;
            let rhs = parse_i128_vec(&args[1])?;
            let ok = exec_chem_balance(&lhs, &rhs);
            Ok((
                RefValue::Text(if ok { "balanced" } else { "unbalanced" }.to_string()),
                "bool",
                None,
            ))
        }
        "stat.test.fdr_bh" => {
            let p = parse_vec(&args[0], store)?;
            let q = exec_stat_fdr_bh(&p)?;
            Ok((RefValue::VecF64(q), "qval", None))
        }
        "viz.plot.scatter_ci" | "viz.svg.scatter" => {
            let (x, y) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            if x.is_empty() || x.len() != y.len() {
                return Err("x and y must be non-empty and same length".into());
            }
            let (mut xmin, mut xmax) = (x[0], x[0]);
            let (mut ymin, mut ymax) = (y[0], y[0]);
            for (&xv, &yv) in x.iter().zip(y.iter()) {
                if xv < xmin {
                    xmin = xv;
                }
                if xv > xmax {
                    xmax = xv;
                }
                if yv < ymin {
                    ymin = yv;
                }
                if yv > ymax {
                    ymax = yv;
                }
            }
            if (xmax - xmin).abs() < 1e-12 {
                xmin -= 0.5;
                xmax += 0.5;
            }
            if (ymax - ymin).abs() < 1e-12 {
                ymin -= 0.5;
                ymax += 0.5;
            }
            let scene = VizScene {
                title: "Scatter CI".to_string(),
                width: 480,
                height: 320,
                x_axis: VizAxis {
                    label: "x".to_string(),
                    unit: "1".to_string(),
                    scale: VizScale::Linear,
                    domain: (xmin, xmax),
                },
                y_axis: VizAxis {
                    label: "y".to_string(),
                    unit: "1".to_string(),
                    scale: VizScale::Linear,
                    domain: (ymin, ymax),
                },
                colormap: "viridis".to_string(),
                facet_sync: false,
                layers: vec![VizLayer {
                    name: "series".to_string(),
                    kind: VizLayerKind::Scatter,
                    x,
                    y,
                    y_err: Vec::new(),
                    x_unit: "1".to_string(),
                    y_unit: "1".to_string(),
                    color_hex: "#2563eb".to_string(),
                    alpha: 0.7,
                }],
                data_sha256: sha256_hex(format!("{:?}", args).as_bytes()),
                code_sha256: sha256_hex(tool.as_bytes()),
            };
            let svg = render_svg(&scene)?;
            Ok((RefValue::Svg(svg), "svg", None))
        }
        "viz.svg.hist" => {
            let x = parse_vec(&args[0], store)?;
            let bins: usize = args[1]
                .trim()
                .parse()
                .map_err(|_| "bad bins".to_string())?;
            if bins == 0 || bins > 256 {
                return Err("bins must be in 1..=256".to_string());
            }
            let svg = render_hist_ecdf_svg("Histogram", &x, bins, "1")?;
            Ok((RefValue::Svg(svg), "svg", None))
        }
        "viz.check.prepixel" => {
            let ymin = parse_finite_f64(&args[0], "ymin")?;
            let ymax = parse_finite_f64(&args[1], "ymax")?;
            let cmap = strip_matching_quotes(&args[2])?;
            let scene = VizScene {
                title: "Bar Audit".to_string(),
                width: 400,
                height: 300,
                x_axis: VizAxis {
                    label: "x".to_string(),
                    unit: "1".to_string(),
                    scale: VizScale::Linear,
                    domain: (0.0, 2.0),
                },
                y_axis: VizAxis {
                    label: "y".to_string(),
                    unit: "1".to_string(),
                    scale: VizScale::Linear,
                    domain: (ymin, ymax),
                },
                colormap: cmap.to_string(),
                facet_sync: false,
                layers: vec![VizLayer {
                    name: "bars".to_string(),
                    kind: VizLayerKind::Bar,
                    x: vec![1.0, 2.0],
                    y: vec![ymin.max(0.0) + 1.0, ymax],
                    y_err: Vec::new(),
                    x_unit: "1".to_string(),
                    y_unit: "1".to_string(),
                    color_hex: "#2563eb".to_string(),
                    alpha: 0.9,
                }],
                data_sha256: sha256_hex(format!("{:?}", args).as_bytes()),
                code_sha256: sha256_hex(b"viz.check.prepixel"),
            };
            let manifest = verify_scene(&scene);
            Ok((RefValue::Text(manifest.to_compact_json()), "manifest", None))
        }
        "phys.gas.ideal" => {
            let n = parse_finite_f64(&args[0], "n_mol")?;
            let t = parse_finite_f64(&args[1], "temp_k")?;
            let v = parse_finite_f64(&args[2], "vol_m3")?;
            let p = vexil_verify::sci_tools_ext::exec_phys_ideal_gas(n, t, v)?;
            Ok((RefValue::Scalar(p), "Pa", None))
        }
        "mat.xrd.bragg" => {
            let lam = parse_finite_f64(&args[0], "lambda_nm")?;
            let theta = parse_finite_f64(&args[1], "theta_deg")?;
            let ord_f = parse_finite_f64(&args[2], "order")?;
            if ord_f < 1.0 || ord_f.fract() != 0.0 || ord_f > u32::MAX as f64 {
                return Err("order must be positive integer >= 1".to_string());
            }
            let d = vexil_verify::sci_tools_ext::exec_mat_bragg_d(lam, theta, ord_f as u32)?;
            Ok((RefValue::Scalar(d), "nm", None))
        }
        "chem.mass.molar" => {
            let formula = strip_matching_quotes(&args[0])?;
            let mass = vexil_verify::sci_tools_ext::exec_chem_molar_mass(formula)?;
            Ok((RefValue::Scalar(mass), "g/mol", None))
        }
        "bio.seq.gc" => {
            let seq = strip_matching_quotes(&args[0])?;
            let (gc, len) = vexil_verify::sci_tools_ext::exec_bio_gc_content(seq)?;
            Ok((
                RefValue::Text(format!("{{\"gc\":{:.6},\"len\":{}}}", gc, len)),
                "ratio",
                None,
            ))
        }
        "stat.welch.ttest" => {
            let a = parse_vec(&args[0], store)?;
            let b = parse_vec(&args[1], store)?;
            let (t, df) = vexil_verify::sci_tools_ext::exec_stat_ttest(&a, &b)?;
            Ok((
                RefValue::Text(format!("{{\"t\":{:.6},\"df\":{:.4}}}", t, df)),
                "t_stat",
                None,
            ))
        }
        "sig.fft.power" => {
            let sig = parse_vec(&args[0], store)?;
            let pwr = vexil_verify::sci_tools_ext::exec_sig_fft_power(&sig)?;
            Ok((RefValue::VecF64(pwr), "power", None))
        }
        // --- Phase 3A native kernels ---
        "stat.corr.spearman" => {
            let (x, y) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            Ok((RefValue::Scalar(exec_stat_spearman(&x, &y)?), "rho", None))
        }
        "stat.chi2.gof" => {
            let (obs, exp) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            Ok((
                RefValue::Scalar(exec_stat_chi2_gof(&obs, &exp)?),
                "chi2",
                None,
            ))
        }
        "phys.em.coulomb" => {
            let q1 = parse_finite_f64(&args[0], "q1")?;
            let q2 = parse_finite_f64(&args[1], "q2")?;
            let r = parse_finite_f64(&args[2], "r")?;
            Ok((RefValue::Scalar(exec_phys_coulomb(q1, q2, r)?), "N", None))
        }
        "phys.thermo.carnot" => {
            let th = parse_finite_f64(&args[0], "t_hot_k")?;
            let tc = parse_finite_f64(&args[1], "t_cold_k")?;
            Ok((RefValue::Scalar(exec_phys_carnot(th, tc)?), "frac", None))
        }
        "phys.optics.snell" => {
            let n1 = parse_finite_f64(&args[0], "n1")?;
            let n2 = parse_finite_f64(&args[1], "n2")?;
            let th = parse_finite_f64(&args[2], "theta1_deg")?;
            Ok((RefValue::Scalar(exec_phys_snell(n1, n2, th)?), "deg", None))
        }
        "chem.ph.buffer" => {
            let pka = parse_finite_f64(&args[0], "pka")?;
            let base = parse_finite_f64(&args[1], "base_m")?;
            let acid = parse_finite_f64(&args[2], "acid_m")?;
            Ok((
                RefValue::Scalar(exec_chem_ph_buffer(pka, base, acid)?),
                "pH",
                None,
            ))
        }
        "chem.arrhenius.k" => {
            let a = parse_finite_f64(&args[0], "a_pre")?;
            let ea = parse_finite_f64(&args[1], "ea_j_mol")?;
            let t = parse_finite_f64(&args[2], "temp_k")?;
            Ok((
                RefValue::Scalar(exec_chem_arrhenius(a, ea, t)?),
                "1/s",
                None,
            ))
        }
        "chem.nernst.emf" => {
            let e0 = parse_finite_f64(&args[0], "e0_v")?;
            let n = parse_finite_f64(&args[1], "n_elec")?;
            let q = parse_finite_f64(&args[2], "q_rxn")?;
            Ok((RefValue::Scalar(exec_chem_nernst(e0, n, q)?), "V", None))
        }
        "bio.seq.tm" => {
            let seq = strip_matching_quotes(&args[0])?;
            Ok((RefValue::Scalar(exec_bio_oligo_tm(seq)?), "C", None))
        }
        "bio.kin.mm" => {
            let s = parse_finite_f64(&args[0], "s_conc")?;
            let vmax = parse_finite_f64(&args[1], "vmax")?;
            let km = parse_finite_f64(&args[2], "km")?;
            Ok((
                RefValue::Scalar(exec_bio_mm_kinetics(s, vmax, km)?),
                "rate",
                None,
            ))
        }
        // --- Phase 3B native kernels ---
        "sig.win.hann" => {
            let x = parse_vec(&args[0], store)?;
            Ok((RefValue::VecF64(exec_sig_hann(&x)?), "x[]", None))
        }
        "sig.snr.db" => {
            let (s, n) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            Ok((RefValue::Scalar(exec_sig_snr_db(&s, &n)?), "dB", None))
        }
        "sig.filt.fir" => {
            let (x, h) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            Ok((RefValue::VecF64(exec_sig_fir(&x, &h)?), "y[]", None))
        }
        "clim.rad.planck" => {
            let lam = parse_finite_f64(&args[0], "lambda_m")?;
            let t = parse_finite_f64(&args[1], "temp_k")?;
            Ok((
                RefValue::Scalar(exec_clim_planck(lam, t)?),
                "W/sr/m3",
                None,
            ))
        }
        "clim.albedo.eq" => {
            let s0 = parse_finite_f64(&args[0], "s0_wm2")?;
            let a = parse_finite_f64(&args[1], "albedo")?;
            Ok((RefValue::Scalar(exec_clim_albedo_eq(s0, a)?), "K", None))
        }
        "clim.sat.clausius" => {
            let t = parse_finite_f64(&args[0], "temp_k")?;
            Ok((RefValue::Scalar(exec_clim_clausius(t)?), "Pa", None))
        }
        "clim.co2.forcing" => {
            let c = parse_finite_f64(&args[0], "c_ppm")?;
            let c0 = parse_finite_f64(&args[1], "c0_ppm")?;
            Ok((
                RefValue::Scalar(exec_clim_co2_forcing(c, c0)?),
                "W/m2",
                None,
            ))
        }
        "mat.mech.young" => {
            let stress = parse_finite_f64(&args[0], "stress_pa")?;
            let strain = parse_finite_f64(&args[1], "strain")?;
            Ok((
                RefValue::Scalar(exec_mat_young(stress, strain)?),
                "Pa",
                None,
            ))
        }
        "mat.diff.fick" => {
            let d = parse_finite_f64(&args[0], "d_m2_s")?;
            let t = parse_finite_f64(&args[1], "time_s")?;
            Ok((RefValue::Scalar(exec_mat_fick(d, t)?), "m", None))
        }
        "mat.hall.petch" => {
            let s0 = parse_finite_f64(&args[0], "sigma0_pa")?;
            let ky = parse_finite_f64(&args[1], "k_y")?;
            let d = parse_finite_f64(&args[2], "d_m")?;
            Ok((
                RefValue::Scalar(exec_mat_hall_petch(s0, ky, d)?),
                "Pa",
                None,
            ))
        }
        // --- [S]-tier live Python sidecar tools ---
        "stat.boot.ci" => {
            let x = parse_vec(&args[0], store)?;
            let n: usize = args[1]
                .trim()
                .parse()
                .map_err(|_| "bad n_boot".to_string())?;
            let payload = format!(
                "{{\"tool\":\"stat.boot.ci\",\"args\":[{},{}]}}",
                fmt_json_f64_vec(&x),
                n
            );
            let (out, ax) = run_sidecar("stat.boot.ci", &payload)?;
            Ok((RefValue::Text(out), "ci2", Some(ax)))
        }
        "sig.stft.spec" => {
            let x = parse_vec(&args[0], store)?;
            let win: usize = args[1]
                .trim()
                .parse()
                .map_err(|_| "bad win_len".to_string())?;
            let payload = format!(
                "{{\"tool\":\"sig.stft.spec\",\"args\":[{},{}]}}",
                fmt_json_f64_vec(&x),
                win
            );
            let (out, ax) = run_sidecar("sig.stft.spec", &payload)?;
            Ok((RefValue::Text(out), "mat", Some(ax)))
        }
        "chem.rdkit.desc" => {
            let smiles = strip_matching_quotes(&args[0])?;
            let payload = format!(
                "{{\"tool\":\"chem.rdkit.desc\",\"args\":[\"{}\"]}}",
                esc(smiles)
            );
            let (out, ax) = run_sidecar("chem.rdkit.desc", &payload)?;
            Ok((RefValue::Text(out), "desc", Some(ax)))
        }
        // --- Phase 4 native tools (100% catalog parity) ---
        "stat.test.ttest" => {
            let (a, b) = (parse_vec(&args[0], store)?, parse_vec(&args[1], store)?);
            let (t, df) = vexil_verify::sci_tools_ext::exec_stat_ttest(&a, &b)?;
            Ok((
                RefValue::Text(format!("{{\"t\":{:.6},\"df\":{:.4}}}", t, df)),
                "t_p",
                None,
            ))
        }
        "viz.plot.line_band" => {
            let x = parse_vec(&args[0], store)?;
            let y = parse_vec(&args[1], store)?;
            let band = parse_vec(&args[2], store)?;
            let svg = render_line_band_svg("Line Band", &x, &y, &band, "1", "1")?;
            Ok((RefValue::Svg(svg), "svg", None))
        }
        "viz.plot.hist_ecdf" => {
            let x = parse_vec(&args[0], store)?;
            if x.is_empty() {
                return Err("empty histogram input".into());
            }
            let bins = ((x.len() as f64).log2().ceil() as usize + 1).clamp(1, 64);
            let svg = render_hist_ecdf_svg("Hist + ECDF", &x, bins, "1")?;
            Ok((RefValue::Svg(svg), "svg", None))
        }
        "stat.anova.oneway" => {
            let spec = strip_matching_quotes(&args[0])?;
            let (f, df1, df2) = exec_stat_anova_oneway(spec)?;
            Ok((
                RefValue::Text(format!("{{\"f\":{:.6},\"df1\":{},\"df2\":{}}}", f, df1, df2)),
                "f_p",
                None,
            ))
        }
        "bio.align.sw" => {
            let a = strip_matching_quotes(&args[0])?;
            let b = strip_matching_quotes(&args[1])?;
            Ok((RefValue::Scalar(exec_bio_align_sw(a, b)? as f64), "score", None))
        }
        "bio.phylo.nj" => {
            let spec = strip_matching_quotes(&args[0])?;
            Ok((RefValue::Text(exec_bio_phylo_nj(spec)?), "nwk", None))
        }
        "sig.welch.psd" => {
            let x = parse_vec(&args[0], store)?;
            let fs = parse_finite_f64(&args[1], "fs")?;
            Ok((RefValue::VecF64(exec_sig_welch_psd(&x, fs)?), "psd[]", None))
        }
        "clim.idx.enso" => {
            let sst = parse_vec(&args[0], store)?;
            Ok((RefValue::Scalar(exec_clim_idx_enso(&sst)?), "K", None))
        }
        "mat.dos.smear" => {
            let e = parse_vec(&args[0], store)?;
            let sigma = parse_finite_f64(&args[1], "sigma")?;
            Ok((RefValue::VecF64(exec_mat_dos_smear(&e, sigma)?), "dos[]", None))
        }
        "viz.svg.heatmap" => {
            let spec = strip_matching_quotes(&args[0])?;
            Ok((RefValue::Svg(render_heatmap_svg(spec)?), "svg", None))
        }
        "viz.svg.violin" => {
            let spec = strip_matching_quotes(&args[0])?;
            Ok((RefValue::Svg(render_violin_svg(spec)?), "svg", None))
        }
        // --- Phase 4 [S]-tier live Python sidecar tools ---
        "stat.mcmc.nuts" => {
            let spec = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"stat.mcmc.nuts\",\"args\":[\"{}\"]}}", esc(spec));
            let (out, ax) = run_sidecar("stat.mcmc.nuts", &payload)?;
            Ok((RefValue::Text(out), "trace", Some(ax)))
        }
        "phys.fem.poisson" => {
            let spec = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"phys.fem.poisson\",\"args\":[\"{}\"]}}", esc(spec));
            let (out, ax) = run_sidecar("phys.fem.poisson", &payload)?;
            Ok((RefValue::Text(out), "field", Some(ax)))
        }
        "phys.quantum.tdse" => {
            let psi0 = parse_vec(&args[0], store)?;
            let pot = parse_vec(&args[1], store)?;
            let payload = format!(
                "{{\"tool\":\"phys.quantum.tdse\",\"args\":[{},{}]}}",
                fmt_json_f64_vec(&psi0),
                fmt_json_f64_vec(&pot)
            );
            let (out, ax) = run_sidecar("phys.quantum.tdse", &payload)?;
            Ok((RefValue::Text(out), "psi", Some(ax)))
        }
        "chem.dft.sp" => {
            let spec = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"chem.dft.sp\",\"args\":[\"{}\"]}}", esc(spec));
            let (out, ax) = run_sidecar("chem.dft.sp", &payload)?;
            Ok((RefValue::Text(out), "Ha", Some(ax)))
        }
        "bio.fold.rna" => {
            let seq = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"bio.fold.rna\",\"args\":[\"{}\"]}}", esc(seq));
            let (out, ax) = run_sidecar("bio.fold.rna", &payload)?;
            Ok((RefValue::Text(out), "dot", Some(ax)))
        }
        "clim.netcdf.slice" => {
            let grid = strip_matching_quotes(&args[0])?;
            let box_s = strip_matching_quotes(&args[1])?;
            let payload = format!(
                "{{\"tool\":\"clim.netcdf.slice\",\"args\":[\"{}\",\"{}\"]}}",
                esc(grid),
                esc(box_s)
            );
            let (out, ax) = run_sidecar("clim.netcdf.slice", &payload)?;
            Ok((RefValue::Text(out), "grid", Some(ax)))
        }
        "mat.md.lammps" => {
            let spec = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"mat.md.lammps\",\"args\":[\"{}\"]}}", esc(spec));
            let (out, ax) = run_sidecar("mat.md.lammps", &payload)?;
            Ok((RefValue::Text(out), "dump", Some(ax)))
        }
        "viz.geo.choropleth" => {
            let regs = strip_matching_quotes(&args[0])?;
            let vals = parse_vec(&args[1], store)?;
            let payload = format!(
                "{{\"tool\":\"viz.geo.choropleth\",\"args\":[\"{}\",{}]}}",
                esc(regs),
                fmt_json_f64_vec(&vals)
            );
            let (out, ax) = run_sidecar("viz.geo.choropleth", &payload)?;
            Ok((RefValue::Text(out), "svg", Some(ax)))
        }
        "viz.mol.render" => {
            let spec = strip_matching_quotes(&args[0])?;
            let payload = format!("{{\"tool\":\"viz.mol.render\",\"args\":[\"{}\"]}}", esc(spec));
            let (out, ax) = run_sidecar("viz.mol.render", &payload)?;
            Ok((RefValue::Text(out), "svg", Some(ax)))
        }
        "math.lin.solve" => {
            let a = parse_matrix(&args[0])?;
            let b = parse_vec(&args[1], store)?;
            let x = exec_math_lin_solve(&a, &b)?;
            Ok((RefValue::VecF64(x), "vec", None))
        }
        "math.lin.eig_sym" => {
            let a = parse_matrix(&args[0])?;
            let e = exec_math_lin_eig_sym(&a)?;
            Ok((RefValue::VecF64(e), "eig", None))
        }
        "math.iv.krawczyk" => {
            let x_lo = parse_finite_f64(&args[0], "x_lo")?;
            let x_hi = parse_finite_f64(&args[1], "x_hi")?;
            let fx_lo = parse_finite_f64(&args[2], "fx_lo")?;
            let fx_hi = parse_finite_f64(&args[3], "fx_hi")?;
            let j_lo = parse_finite_f64(&args[4], "j_lo")?;
            let j_hi = parse_finite_f64(&args[5], "j_hi")?;
            let r = exec_math_iv_krawczyk(x_lo, x_hi, fx_lo, fx_hi, j_lo, j_hi)?;
            Ok((
                RefValue::Text(format!(
                    "certified={},k=[{:.12},{:.12}],contraction={:.6e}",
                    r.certified, r.k_lo, r.k_hi, r.contraction
                )),
                "cert",
                None,
            ))
        }
        "math.ode.hopf_l1" => {
            let w0 = parse_finite_f64(&args[0], "omega0")?;
            let g20 = parse_vec(&args[1], store)?;
            let g11 = parse_vec(&args[2], store)?;
            let g21 = parse_vec(&args[3], store)?;
            let (l1, kind) = exec_math_ode_hopf_l1(w0, &g20, &g11, &g21)?;
            Ok((
                RefValue::Text(format!("l1={:.12e},kind={}", l1, kind)),
                "l1",
                None,
            ))
        }
        "doc.preprint" => {
            let witness_path = args[0].trim().trim_matches('"').trim_matches('\'');
            let fmt_str = args[1].trim().trim_matches('"').trim_matches('\'');
            let format = if fmt_str.eq_ignore_ascii_case("md") || fmt_str.eq_ignore_ascii_case("markdown") {
                crate::preprint::PreprintFormat::Md
            } else {
                crate::preprint::PreprintFormat::Tex
            };
            let wp = std::path::Path::new(witness_path);
            let wname = wp.file_name().and_then(|n| n.to_str()).unwrap_or(witness_path).to_string();
            let opts = crate::preprint::PreprintOptions {
                title: None,
                author: "Author".to_string(),
                orcid: None,
                format,
                witness_filename: wname,
                source_filename: None,
                lean_filename: None,
                output_filename: None,
            };
            let (doc, _rep) = crate::preprint::generate_preprint_from_files(wp, None, None, &opts)?;
            Ok((RefValue::Text(doc), "text", None))
        }
        _ => Err(format!("unknown tool `{}`", tool)),
    }
}

#[allow(dead_code)]
pub fn handle_vexil_exec(store: &mut SessionStore, flat_ir: &str, dry_run: bool) -> String {
    handle_vexil_exec_with_mode(store, flat_ir, dry_run, false)
}

pub fn handle_vexil_exec_with_mode(
    store: &mut SessionStore,
    flat_ir: &str,
    dry_run: bool,
    compact: bool,
) -> String {
    let mut nodes = Vec::new();
    for raw in flat_ir.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (lhs, tool, args) = match parse_line(line) {
            Ok(t) => t,
            Err(e) => return err_json(&e, "r1 = stat.desc.summary([1.0, 2.0])"),
        };
        let arity = match TOOLS.iter().find(|(id, _)| *id == tool) {
            Some((_, n)) => *n,
            None => {
                let patch = match suggest_tool(&tool) {
                    Some(sug) => format!("{} = {}({})", lhs, sug, args.join(", ")),
                    None => format!("no close catalog match for `{}`; run `vexil sci-find {}` to search available tools", tool, tool.replace('.', " ")),
                };
                return err_json(&format!("unknown tool `{}`", tool), &patch);
            }
        };
        if args.len() != arity {
            return err_json(
                &format!("{} expects {} args, got {}", tool, arity, args.len()),
                &format!("adjust arg count for {}", tool),
            );
        }
        nodes.push((lhs, tool, args));
    }
    if dry_run {
        let plan: Vec<String> = nodes
            .iter()
            .map(|(l, t, a)| format!("\"{}={}:{}\"", esc(l), esc(t), a.len()))
            .collect();
        return format!("{{\"ok\":true,\"plan\":[{}]}}", plan.join(","));
    }
    let (mut refs, mut sum, mut receipt_parts, mut axioms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (lhs, tool, args) in &nodes {
        let key = resolved_cache_key(tool, args, store);
        if let Some(cached) = store.node_cache.get(&key).cloned() {
            let fp = cached.val.fingerprint();
            receipt_parts.push(format!(
                "{}:{}:{}:{}:{}:{}",
                lhs.len(),
                lhs,
                tool.len(),
                tool,
                fp.len(),
                fp
            ));
            let ev = match &cached.opaque_axiom {
                Some(ax) => {
                    axioms.push(format!("\"{}\"", esc(ax)));
                    format!(
                        "{{\"tool\":\"{}\",\"cached\":true,\"opaque_axiom\":\"{}\"}}",
                        esc(tool),
                        esc(ax)
                    )
                }
                None => format!("{{\"tool\":\"{}\",\"cached\":true}}", esc(tool)),
            };
            store.put(lhs, cached.val, &cached.unit, &ev);
            refs.push(format!("\"{}\"", esc(lhs)));
            sum.push(format!("\"{}\":\"{}\"", esc(lhs), esc(&cached.summary)));
            continue;
        }
        let (val, unit, opaque) = match eval_node(tool, args, store) {
            Ok(v) => v,
            Err(e) => return err_json(&e, &format!("check args for {}", tool)),
        };
        let s = val.summary();
        let ev = match &opaque {
            Some(ax) => {
                axioms.push(format!("\"{}\"", esc(ax)));
                format!(
                    "{{\"tool\":\"{}\",\"opaque_axiom\":\"{}\"}}",
                    esc(tool),
                    esc(ax)
                )
            }
            None => format!("{{\"tool\":\"{}\"}}", esc(tool)),
        };
        store.put(lhs, val.clone(), unit, &ev);
        let fp = val.fingerprint();
        receipt_parts.push(format!(
            "{}:{}:{}:{}:{}:{}",
            lhs.len(),
            lhs,
            tool.len(),
            tool,
            fp.len(),
            fp
        ));
        store.node_cache.insert(
            key,
            CachedNode {
                val,
                unit: unit.to_string(),
                summary: s.clone(),
                opaque_axiom: opaque,
            },
        );
        refs.push(format!("\"{}\"", esc(lhs)));
        sum.push(format!("\"{}\":\"{}\"", esc(lhs), esc(&s)));
    }
    let sha = sha256_hex(receipt_parts.join("|").as_bytes());
    if compact {
        let short_sha = &sha[..16.min(sha.len())];
        if axioms.is_empty() {
            format!(
                "{{\"ok\":true,\"r\":{{{}}},\"h\":\"{}\"}}",
                sum.join(","),
                short_sha
            )
        } else {
            format!(
                "{{\"ok\":true,\"r\":{{{}}},\"ax\":[{}],\"h\":\"{}\"}}",
                sum.join(","),
                axioms.join(","),
                short_sha
            )
        }
    } else if axioms.is_empty() {
        format!(
            "{{\"ok\":true,\"refs\":[{}],\"summary\":{{{}}},\"receipt_sha256\":\"{}\"}}",
            refs.join(","),
            sum.join(","),
            sha
        )
    } else {
        format!(
            "{{\"ok\":true,\"refs\":[{}],\"summary\":{{{}}},\"opaque_axioms\":[{}],\"receipt_sha256\":\"{}\"}}",
            refs.join(","),
            sum.join(","),
            axioms.join(","),
            sha
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vexil_find() {
        let out = handle_vexil_find("ols", 4);
        assert!(out.starts_with('[') && out.ends_with(']'));
        assert!(out.contains("stat.ols.fit"));
    }

    #[test]
    fn test_exec_ref_reuse_rebind_and_dry_run() {
        let mut s = SessionStore::default();
        let ir = "r1 = stat.desc.summary([0.01, 0.04, 0.5])\nr2 = stat.test.fdr_bh(ref:r1)\nr3 = phys.unit.convert(100.0, \"C\", \"K\")";
        let plan = handle_vexil_exec(&mut s, ir, true);
        assert!(plan.contains("\"plan\":[") && s.get("r1").is_none());
        let res = handle_vexil_exec(&mut s, ir, false);
        assert!(res.contains("\"ok\":true") && res.contains("\"receipt_sha256\":"));
        assert!(s.get("r2").is_some() && s.get("r3").is_some());

        let res2 = handle_vexil_exec(
            &mut s,
            "r1 = stat.desc.summary([0.2, 0.4, 0.6])\nr2 = stat.test.fdr_bh(ref:r1)",
            false,
        );
        assert!(res2.contains("\"ok\":true"));
        assert_ne!(res, res2);
    }

    #[test]
    fn test_rejects_nan_and_rk4_dos() {
        let mut s = SessionStore::default();
        assert!(
            handle_vexil_exec(&mut s, "r1 = stat.desc.summary([1.0, NaN])", false)
                .contains("\"ok\":false")
        );
        assert!(handle_vexil_exec(
            &mut s,
            "r1 = phys.ode.rk4_harmonic(1.0, 0.0, 1.0, 0.01, 99999999)",
            false
        )
        .contains("\"ok\":false"));
    }

    #[test]
    fn test_p3_strict_brackets_quotes_and_full_fingerprint_receipt() {
        let mut st = SessionStore::default();
        assert!(
            handle_vexil_exec(&mut st, "r = stat.desc.summary([1,2)", false)
                .contains("\"ok\":false")
        );
        assert!(
            handle_vexil_exec(&mut st, "r = chem.mass.molar(\"H2O')", false)
                .contains("\"ok\":false")
        );
        let r1 = handle_vexil_exec(&mut st, "r = sig.fft.power([1,0,0,0,0,0])", false);
        let r2 = handle_vexil_exec(&mut st, "r = sig.fft.power([1,0,0,0,0,0.00001])", false);
        assert!(r1.contains("\"ok\":true") && r2.contains("\"ok\":true"));
        assert_ne!(
            r1, r2,
            "full-fingerprint receipt_sha256 must distinguish vectors past index 3 / 1e-4"
        );
    }

    #[test]
    fn test_lru_eviction() {
        let mut s = SessionStore::new(24);
        s.put("a", RefValue::Text("0123456789".into()), "u", "");
        s.put("b", RefValue::Text("0123456789".into()), "u", "");
        assert!(s.get("a").is_some());
        s.put("c", RefValue::Text("0123456789".into()), "u", "");
        assert!(s.get("b").is_none() && s.get("a").is_some() && s.get("c").is_some());
    }

    #[test]
    fn test_typo_repair_patch() {
        let mut s = SessionStore::default();
        let res = handle_vexil_exec(&mut s, "r1 = stat.ols.fiit([1,2],[2,4])", false);
        assert!(res.contains("\"ok\":false") && res.contains("stat.ols.fit"));
    }

    #[test]
    fn test_p3_native_and_sidecar_tools() {
        let mut s = SessionStore::default();
        let ir = "r1 = phys.thermo.carnot(600.0, 300.0)\nr2 = clim.co2.forcing(560.0, 280.0)\nr3 = viz.svg.hist([1,2,2,3,4], 4)";
        let res = handle_vexil_exec(&mut s, ir, false);
        assert!(res.contains("\"ok\":true") && res.contains("0.500000"));
        assert!(handle_vexil_exec(&mut s, "r = viz.svg.scatter([1,2], [1])", false)
            .contains("\"ok\":false"));
        let sc = handle_vexil_exec(&mut s, "r1 = stat.boot.ci([1.0,2.0,3.0,4.0], 100)", false);
        assert!(sc.contains("\"ok\":true") && sc.contains("\"opaque_axioms\":[\"sidecar:stat.boot.ci:"));
        assert!(s.peek("r1").unwrap().evidence_json.contains("opaque_axiom"));
    }

    #[test]
    fn test_full_catalog_100pct_parity_and_p4_exec() {
        for manifest in vexil_verify::sci_tools::catalog()
            .iter()
            .chain(vexil_verify::sci_tools_ext::ext_catalog().iter())
        {
            assert!(
                TOOLS.iter().any(|(id, _)| *id == manifest.id),
                "catalog tool `{}` missing from mcp_v4::TOOLS",
                manifest.id
            );
        }
        let mut s = SessionStore::default();
        let native_ir = concat!(
            "r1 = stat.test.ttest([10,11,12], [8,9,10])\n",
            "r2 = viz.plot.line_band([0,1,2], [1,2,3], [0.2,0.2,0.2])\n",
            "r3 = viz.plot.hist_ecdf([1,2,2,3,4,5])\n",
            "r4 = stat.anova.oneway(\"1,2,3;10,11,12\")\n",
            "r5 = bio.align.sw(\"ACGTACGT\", \"ACGTCGT\")\n",
            "r6 = bio.phylo.nj(\"0,5,9;5,0,10;9,10,0\")\n",
            "r7 = sig.welch.psd([1,0,-1,0,1,0,-1,0], 8.0)\n",
            "r8 = clim.idx.enso([0.2,0.5,0.8,1.1])\n",
            "r9 = mat.dos.smear([-1,0,1], 0.5)\n",
            "r10 = viz.svg.heatmap(\"1,2;3,4\")\n",
            "r11 = viz.svg.violin(\"1,2,3;4,5,6\")"
        );
        let res = handle_vexil_exec(&mut s, native_ir, false);
        assert!(res.contains("\"ok\":true"), "native p4 failed: {}", res);

        let sidecar_ir = concat!(
            "s1 = stat.mcmc.nuts(\"normal(0,1,100)\")\n",
            "s2 = phys.fem.poisson(\"5,5\")\n",
            "s3 = phys.quantum.tdse([1,0,0,1], [0,1,1,0])\n",
            "s4 = chem.dft.sp(\"H 0 0 0; H 0 0 0.74\")\n",
            "s5 = bio.fold.rna(\"GGGAAACCC\")\n",
            "s6 = clim.netcdf.slice(\"1,2,3;4,5,6;7,8,9\", \"0,1,0,1\")\n",
            "s7 = mat.md.lammps(\"n=4,steps=10,dt=0.005\")\n",
            "s8 = viz.geo.choropleth(\"A,B,C\", [10,20,30])\n",
            "s9 = viz.mol.render(\"O 0 0 0; H 0.75 0.58 0; H -0.75 0.58 0\")"
        );
        let sc = handle_vexil_exec(&mut s, sidecar_ir, false);
        assert!(sc.contains("\"ok\":true") && sc.contains("\"opaque_axioms\":"), "sidecar p4 failed: {}", sc);
    }

    #[test]
    fn test_math_kernels_and_compact_receipt() {
        let mut s = SessionStore::default();
        let ir = "r1 = math.lin.solve([[2.0,1.0],[1.0,3.0]], [5.0,10.0])\n                  r2 = math.lin.eig_sym([[2.0,1.0],[1.0,2.0]])\n                  r3 = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)\n                  r4 = math.ode.hopf_l1(1.0, [1.0, 0.0], [0.0, 1.0], [-1.0, 0.0])";
        let full = handle_vexil_exec_with_mode(&mut s, ir, false, false);
        assert!(full.contains("\"ok\":true"), "math full failed: {}", full);
        assert!(full.contains("certified=true"));
        assert!(full.contains("supercritical"));
        let compact = handle_vexil_exec_with_mode(&mut s, "r5 = math.lin.solve([[2,1],[1,3]], [5,10])", false, true);
        assert!(compact.contains("\"ok\":true") && compact.contains("\"h\":\""));
        assert!(compact.len() < full.len());
    }
}
