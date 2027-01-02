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
    fs::create_dir_all(out_dir).map_err(|e| format!("create_dir_all failed: {}", e))?;
    let mut files_written = Vec::new();
    let json_name = "vexil-bundle.v1.json";

    if cfg.include_apptainer {
        let def_name = "vexil.def";
        let def = render_apptainer_def(&cfg.name);
        fs::write(out_dir.join(def_name), def.as_bytes())
            .map_err(|e| format!("write {} failed: {}", def_name, e))?;
    }

    let bundle_files = collect_bundle_files(out_dir)?;
    let files_json: Vec<String> = bundle_files
        .iter()
        .map(|(rel, bytes, digest)| {
            format!(
                "{{\"path\":\"{}\",\"bytes\":{},\"sha256\":\"{}\"}}",
                esc(rel),
                bytes,
                digest
            )
        })
        .collect();

    let dom_json = match cfg.domain_filter {
        Some(ref d) => format!("\"{}\"", esc(d)),
        None => "null".to_string(),
    };
    let body = format!(
        "\"schema\":\"vexil-bundle.v1\",\"name\":\"{}\",\"domain_filter\":{},\"env\":{{{}}},\"tools\":[{}],\"packs\":[{}],\"files\":[{}]",
        esc(&cfg.name),
        dom_json,
        env_json.join(","),
        tools_json.join(","),
        packs_json.join(","),
        files_json.join(",")
    );
    let bundle_sha256 = sha256_hex(body.as_bytes());
    let manifest = format!("{{{body},\"bundle_sha256\":\"{bundle_sha256}\"}}\n");

    fs::write(out_dir.join(json_name), manifest.as_bytes())
        .map_err(|e| format!("write {} failed: {}", json_name, e))?;
    files_written.push(json_name.to_string());
    for (rel, _, _) in &bundle_files {
        files_written.push(rel.clone());
    }

    Ok(BundleSummary {
        bundle_sha256,
        tool_count: tools.len(),
        pack_count: packs.len(),
        files_written,
    })
}

fn collect_bundle_files_rec(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, u64, String)>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("read_dir {} failed: {}", dir.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry failed: {}", e))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("metadata {} failed: {}", path.display(), e))?;
        if meta.file_type().is_symlink() {
            return Err(format!("symlinks are not allowed in bundle: {}", path.display()));
        }
        if meta.is_dir() {
            collect_bundle_files_rec(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("strip_prefix failed: {}", e))?;
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if rel_str == "vexil-bundle.v1.json" {
                continue;
            }
            let bytes = fs::read(&path)
                .map_err(|e| format!("read {} failed: {}", path.display(), e))?;
            let digest = sha256_hex(&bytes);
            out.push((rel_str, bytes.len() as u64, digest));
        }
    }
    Ok(())
}

fn collect_bundle_files(root: &Path) -> Result<Vec<(String, u64, String)>, String> {
    let mut out = Vec::new();
    collect_bundle_files_rec(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn unescape_json_str(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('/') => out.push('/'),
                _ => return Err("unsupported escape in bundle files manifest".into()),
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

fn parse_manifest_files(body: &str) -> Result<Vec<(String, u64, String)>, String> {
    let marker = ",\"files\":[";
    let start = match body.rfind(marker) {
        Some(i) => i + marker.len(),
        None => {
            return Err(
                "bundle manifest missing required 'files' integrity table (refusing fail-open verify)"
                    .into(),
            )
        }
    };
    let rest = &body[start..];
    let inner = match rest.strip_suffix(']') {
        Some(s) => s,
        None => return Err("malformed 'files' array in bundle manifest".into()),
    };
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let bytes = inner.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if bytes[pos] != b'{' {
            return Err("malformed entry in bundle 'files' array".into());
        }
        // Find matching '}' respecting quotes
        let mut in_str = false;
        let mut escaped = false;
        let mut end = None;
        for j in (pos + 1)..bytes.len() {
            let b = bytes[j];
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else if b == b'"' {
                in_str = true;
            } else if b == b'}' {
                end = Some(j);
                break;
            }
        }
        let end_idx = end.ok_or_else(|| "unterminated object in bundle 'files' array".to_string())?;
        let obj = &inner[pos + 1..end_idx];

        let p_key = "\"path\":\"";
        let b_key = "\",\"bytes\":";
        let s_key = ",\"sha256\":\"";
        let p_pos = obj.find(p_key).ok_or_else(|| "missing 'path' in files entry".to_string())?;
        let b_pos = obj.find(b_key).ok_or_else(|| "missing 'bytes' in files entry".to_string())?;
        let s_pos = obj.find(s_key).ok_or_else(|| "missing 'sha256' in files entry".to_string())?;
        if !(p_pos < b_pos && b_pos < s_pos) {
            return Err("malformed field order in bundle files entry".into());
        }
        let raw_path = &obj[p_pos + p_key.len()..b_pos];
        let rel_path = unescape_json_str(raw_path)?;
        let size_str = &obj[b_pos + b_key.len()..s_pos];
        let size_val: u64 = size_str
            .parse()
            .map_err(|_| format!("invalid byte count '{}' in bundle files entry", size_str))?;
        let sha_rest = &obj[s_pos + s_key.len()..];
        let sha = sha_rest
            .strip_suffix('"')
            .ok_or_else(|| "malformed sha256 in bundle files entry".to_string())?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(format!("invalid sha256 '{}' for '{}'", sha, rel_path));
        }
        if rel_path.is_empty()
            || rel_path.starts_with('/')
            || Path::new(&rel_path)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir))
        {
            return Err(format!("unsafe path '{}' in bundle manifest", rel_path));
        }
        result.push((rel_path, size_val, sha.to_string()));
        pos = end_idx + 1;
        if pos < bytes.len() {
            if bytes[pos] != b',' {
                return Err("expected ',' between bundle 'files' entries".into());
            }
            pos += 1;
        }
    }
    Ok(result)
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

    // Fail-closed verification of every file in the bundle directory
    let expected_files = parse_manifest_files(body)?;
    let actual_files = collect_bundle_files(bundle_dir)?;

    let mut expected_map = std::collections::BTreeMap::new();
    for (rel, sz, digest) in &expected_files {
        if expected_map.insert(rel.as_str(), (*sz, digest.as_str())).is_some() {
            return Err(format!("duplicate file entry '{}' in bundle manifest", rel));
        }
    }
    let mut actual_map = std::collections::BTreeMap::new();
    for (rel, sz, digest) in &actual_files {
        actual_map.insert(rel.as_str(), (*sz, digest.as_str()));
    }

    for (rel, (exp_sz, exp_sha)) in &expected_map {
        match actual_map.get(rel) {
            None => return Err(format!("missing bundle file '{}'", rel)),
            Some((act_sz, act_sha)) => {
                if act_sz != exp_sz || act_sha != exp_sha {
                    return Err(format!(
                        "tampered bundle file '{}': expected sha256 {} ({} bytes), found {} ({} bytes)",
                        rel, exp_sha, exp_sz, act_sha, act_sz
                    ));
                }
            }
        }
    }
    for rel in actual_map.keys() {
        if !expected_map.contains_key(rel) {
            return Err(format!("unexpected unmanifested file '{}' in bundle", rel));
        }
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

    #[test]
    fn verify_rejects_tampered_deleted_and_injected_bundle_files() {
        let dir = tmp_dir("fail_closed");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("proofs")).unwrap();
        fs::write(dir.join("model.vxl"), "fn main() -> int { return 0; }\n").unwrap();
        fs::write(dir.join("proofs").join("Main.lean"), "theorem ok : True := by trivial\n").unwrap();

        let cfg = BundleConfig {
            name: "sci-audit".into(),
            domain_filter: Some("stats".into()),
            include_apptainer: true,
        };
        let s = generate_bundle(&dir, &cfg).unwrap();
        assert!(s.files_written.contains(&"model.vxl".to_string()));
        assert!(s.files_written.contains(&"proofs/Main.lean".to_string()));
        assert!(s.files_written.contains(&"vexil.def".to_string()));
        assert_eq!(verify_bundle_dir(&dir).unwrap(), s.bundle_sha256);

        // 1. Tampering a staged .vxl file must fail closed
        fs::write(dir.join("model.vxl"), "fn main() -> int { return 1; }\n").unwrap();
        let err_tamper = verify_bundle_dir(&dir).unwrap_err();
        assert!(err_tamper.contains("tampered bundle file 'model.vxl'"), "err={}", err_tamper);
        fs::write(dir.join("model.vxl"), "fn main() -> int { return 0; }\n").unwrap();
        assert!(verify_bundle_dir(&dir).is_ok());

        // 2. Deleting a staged .lean file must fail closed
        fs::remove_file(dir.join("proofs").join("Main.lean")).unwrap();
        let err_del = verify_bundle_dir(&dir).unwrap_err();
        assert!(err_del.contains("missing bundle file 'proofs/Main.lean'"), "err={}", err_del);
        fs::write(dir.join("proofs").join("Main.lean"), "theorem ok : True := by trivial\n").unwrap();
        assert!(verify_bundle_dir(&dir).is_ok());

        // 3. Injecting an unexpected file must fail closed
        fs::write(dir.join("rogue.txt"), "injected").unwrap();
        let err_inj = verify_bundle_dir(&dir).unwrap_err();
        assert!(err_inj.contains("unexpected unmanifested file 'rogue.txt'"), "err={}", err_inj);
        fs::remove_file(dir.join("rogue.txt")).unwrap();
        assert!(verify_bundle_dir(&dir).is_ok());

        // 4. Tampering vexil.def must fail closed
        fs::write(dir.join("vexil.def"), "Bootstrap: docker\n# tampered\n").unwrap();
        let err_def = verify_bundle_dir(&dir).unwrap_err();
        assert!(err_def.contains("tampered bundle file 'vexil.def'"), "err={}", err_def);

        let _ = fs::remove_dir_all(&dir);
    }
}
