//! Reproducible air-gapped HPC bundle generator (`vexil wrap --bundle`).
//! Pure `std` (zero `unsafe`), MSRV `rustc 1.63.0`, zero external crates.

use std::fs;
use std::path::Path;
use vexil_verify::packs::PackScheduler;
use vexil_verify::sci_tools::{catalog, ToolManifest, ToolTier};
use vexil_verify::sci_tools_ext::ext_catalog;
use vexil_verify::sha256_hex;

const DETERMINISM_ENV: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("OMP_NUM_THREADS", "1"),
    ("OPENBLAS_NUM_THREADS", "1"),
    ("PYTHONHASHSEED", "0"),
    ("SOURCE_DATE_EPOCH", "0"),
    ("TZ", "UTC"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleConfig {
    pub name: String,
    pub domain_filter: Option<String>,
    pub include_apptainer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleSummary {
    pub bundle_sha256: String,
    pub tool_count: usize,
    pub pack_count: usize,
    pub files_written: Vec<String>,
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

fn tier_str(t: ToolTier) -> &'static str {
    match t {
        ToolTier::Native => "native",
        ToolTier::Wasm => "wasm",
        ToolTier::Sidecar => "sidecar",
    }
}

fn render_apptainer_def(name: &str) -> String {
    let mut s = String::from(
        "Bootstrap: scratch\n\n%files\n    vexil-bundle.v1.json /opt/vexil/vexil-bundle.v1.json\n\n%environment\n",
    );
    for &(k, v) in DETERMINISM_ENV {
        s.push_str(&format!("    export {}={}\n", k, v));
    }
    s.push_str(&format!(
        "\n%labels\n    vexil.bundle {}\n",
        name.replace('\n', " ")
    ));
    s.push_str("\n%runscript\n    echo \"vexil air-gapped bundle ready\"\n");
    s
}

pub fn generate_bundle(out_dir: &Path, cfg: &BundleConfig) -> Result<BundleSummary, String> {
    if cfg.name.trim().is_empty() {
        return Err("bundle name must not be empty".into());
    }
    let mut tools: Vec<ToolManifest> = catalog().to_vec();
    tools.extend(ext_catalog().iter().cloned());
    if let Some(ref dom) = cfg.domain_filter {
        let d = dom.trim();
        let mut valid_domains: Vec<&'static str> = tools.iter().map(|t| t.domain).collect();
        valid_domains.sort();
        valid_domains.dedup();
        tools.retain(|t| t.domain.eq_ignore_ascii_case(d));
        if tools.is_empty() {
            return Err(format!(
                "unknown domain `{}`; valid domains: {}",
                d,
                valid_domains.join(", ")
            ));
        }
    }
    tools.sort_by(|a, b| a.id.cmp(b.id));

    let mut packs = PackScheduler::builtin_packs();
    PackScheduler::validate_dag(&packs)?;
    packs.sort_by(|a, b| a.id.cmp(&b.id));

    let env_json: Vec<String> = DETERMINISM_ENV
        .iter()
        .map(|&(k, v)| format!("\"{}\":\"{}\"", k, v))
        .collect();
    let tools_json: Vec<String> = tools
        .iter()
        .map(|t| {
            format!(
                "{{\"id\":\"{}\",\"domain\":\"{}\",\"tier\":\"{}\",\"in\":\"{}\",\"out\":\"{}\"}}",
                esc(t.id),
                esc(t.domain),
                tier_str(t.tier),
                esc(t.in_units),
                esc(t.out_unit)
            )
        })
        .collect();
    let packs_json: Vec<String> = packs
        .iter()
        .map(|p| {
            format!(
                "{{\"id\":\"{}\",\"ns\":\"{}\",\"sha256\":\"{}\"}}",
                esc(&p.id),
                esc(&p.namespace),
                esc(&p.sha256)
            )
        })
        .collect();
    let dom_json = match cfg.domain_filter {
        Some(ref d) => format!("\"{}\"", esc(d)),
        None => "null".to_string(),
    };
    let body = format!(
        "\"schema\":\"vexil-bundle.v1\",\"name\":\"{}\",\"domain_filter\":{},\"env\":{{{}}},\"tools\":[{}],\"packs\":[{}]",
        esc(&cfg.name),
        dom_json,
        env_json.join(","),
        tools_json.join(","),
        packs_json.join(",")
    );
    let bundle_sha256 = sha256_hex(body.as_bytes());
    let manifest = format!("{{{body},\"bundle_sha256\":\"{bundle_sha256}\"}}\n");

    fs::create_dir_all(out_dir).map_err(|e| format!("create_dir_all failed: {}", e))?;
    let mut files_written = Vec::new();
    let json_name = "vexil-bundle.v1.json";
    fs::write(out_dir.join(json_name), manifest.as_bytes())
        .map_err(|e| format!("write {} failed: {}", json_name, e))?;
    files_written.push(json_name.to_string());

    if cfg.include_apptainer {
        let def_name = "vexil.def";
        let def = render_apptainer_def(&cfg.name);
        fs::write(out_dir.join(def_name), def.as_bytes())
            .map_err(|e| format!("write {} failed: {}", def_name, e))?;
        files_written.push(def_name.to_string());
    }

    Ok(BundleSummary {
        bundle_sha256,
        tool_count: tools.len(),
        pack_count: packs.len(),
        files_written,
    })
}

pub fn verify_bundle_dir(bundle_dir: &Path) -> Result<String, String> {
    if bundle_dir.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("path traversal ('..') not allowed in bundle_dir".into());
    }
    let path = bundle_dir.join("vexil-bundle.v1.json");
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("read {} failed: {}", path.display(), e))?;
    let trimmed = raw.strip_suffix('\n').unwrap_or(&raw);
    let key = ",\"bundle_sha256\":\"";
    let idx = match trimmed.rfind(key) {
        Some(i) => i,
        None => return Err("missing trailing bundle_sha256 field".into()),
    };
    let rest = &trimmed[idx + key.len()..];
    let sha = match rest.strip_suffix("\"}") {
        Some(s) => s,
        None => return Err("malformed trailing bundle_sha256".into()),
    };
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("invalid lowercase 64-hex bundle_sha256".into());
    }
    if !trimmed.starts_with('{') {
        return Err("malformed bundle JSON (missing leading '{')".into());
    }
    let body = &trimmed[1..idx];
    let actual = sha256_hex(body.as_bytes());
    if actual != sha {
        return Err(format!("bundle_sha256 mismatch: expected {}, got {}", actual, sha));
    }
    Ok(sha.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("vexil_wrap_{}_{}", tag, std::process::id()))
    }

    #[test]
    fn generates_filters_apptainer_and_verifies() {
        let dir = tmp_dir("ok");
        let _ = fs::remove_dir_all(&dir);
        let cfg = BundleConfig {
            name: "hpc-stats".into(),
            domain_filter: Some("stats".into()),
            include_apptainer: true,
        };
        let s = generate_bundle(&dir, &cfg).unwrap();
        assert_eq!(s.bundle_sha256.len(), 64);
        assert!(s.tool_count > 0 && s.pack_count == 4);
        assert_eq!(s.files_written, vec!["vexil-bundle.v1.json", "vexil.def"]);
        assert_eq!(verify_bundle_dir(&dir).unwrap(), s.bundle_sha256);
        let def = fs::read_to_string(dir.join("vexil.def")).unwrap();
        assert!(def.contains("PYTHONHASHSEED=0") && def.contains("SOURCE_DATE_EPOCH=0"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_rejects_missing_dir() {
        assert!(verify_bundle_dir(&tmp_dir("missing_xyz")).is_err());
    }
}
