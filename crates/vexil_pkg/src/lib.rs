//! Vexil (`vexil_pkg`) — Zero-dependency multi-file `import` module bundler
//! and cryptographic SHA-256 lockfile engine (with legacy FNV-1a helper).
//!
//! Compatible with `rustc 1.63.0` and uses only the Rust standard library.

pub mod manifest;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Diagnostic code emitted when a circular import dependency is detected.
pub const DIAG_CYCLE: &str = "VXL-PKG-CYCLE";
/// Diagnostic code emitted when an imported module cannot be found on disk.
pub const DIAG_NOT_FOUND: &str = "VXL-PKG-NOTFOUND";
/// Diagnostic code emitted when a file cannot be read or written.
pub const DIAG_IO: &str = "VXL-PKG-IO";

const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Structured diagnostic error for module resolution, bundling, and I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgError {
    pub code: String,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<usize>,
}

impl PkgError {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        file: Option<String>,
        line: Option<usize>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            file,
            line,
        }
    }
}

impl fmt::Display for PkgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => write!(f, "[{}] {}:{}: {}", self.code, file, line, self.message),
            (Some(file), None) => write!(f, "[{}] {}: {}", self.code, file, self.message),
            (None, _) => write!(f, "[{}] {}", self.code, self.message),
        }
    }
}

impl std::error::Error for PkgError {}

/// A single parsed `import "...";` directive from a `.vxl` source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDirective {
    pub spec: String,
    pub line: usize,
}

/// Metadata and stripped source for a resolved Vexil module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModule {
    pub name: String,
    pub path: String,
    pub hash: String,
    pub imports: Vec<String>,
    pub stripped_source: String,
}

/// Output of bundling a Vexil entry module and its transitive dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleResult {
    pub entry: String,
    pub modules: Vec<ResolvedModule>,
    pub bundled_source: String,
    pub lockfile_json: String,
}

/// Compute a deterministic 64-bit FNV-1a hash of the provided byte slice.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

/// Format a deterministic FNV-1a 64-bit hash string (`fnv1a64:<16-hex>`).
pub fn fnv1a_64_hex(bytes: &[u8]) -> String {
    format!("fnv1a64:{:016x}", fnv1a_64(bytes))
}

/// Compute a FIPS 180-4 SHA-256 digest (pure `std`, zero external crates).
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Format a cryptographic SHA-256 hash string (`sha256:<64-hex>`).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = sha256_bytes(bytes);
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for b in &digest {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Parse `import "./rel_path.vxl";` and `import "mod_name";` directives from a
/// `.vxl` source string, ignoring comments.
pub fn parse_imports(source: &str) -> Vec<ImportDirective> {
    let mut directives = Vec::new();
    let mut in_block_comment = false;

    for (idx, raw_line) in source.lines().enumerate() {
        let cleaned = strip_comments_from_line(raw_line, &mut in_block_comment);
        if let Some(spec) = parse_import_line(&cleaned) {
            directives.push(ImportDirective {
                spec,
                line: idx + 1,
            });
        }
    }

    directives
}

/// Strip `import "...";` lines from a `.vxl` source string so the bundled unit
/// can be compiled directly by `vexil`.
pub fn strip_imports(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_block_comment = false;

    for raw_line in source.lines() {
        let mut block_state = in_block_comment;
        let cleaned = strip_comments_from_line(raw_line, &mut block_state);
        in_block_comment = block_state;

        if parse_import_line(&cleaned).is_some() {
            continue;
        }
        out.push_str(raw_line);
        out.push('\n');
    }

    out
}

fn strip_comments_from_line(line: &str, in_block_comment: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_string = false;

    while i < bytes.len() {
        if *in_block_comment {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if in_string {
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            if ch == '\\' && i + 1 < bytes.len() {
                let next_ch = line[i + 1..].chars().next().unwrap();
                out.push(next_ch);
                i += 1 + next_ch.len_utf8();
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *in_block_comment = true;
            i += 2;
            continue;
        }

        let ch = line[i..].chars().next().unwrap();
        if ch == '"' {
            in_string = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn parse_import_line(cleaned_line: &str) -> Option<String> {
    let trimmed = cleaned_line.trim();
    if !trimmed.starts_with("import") {
        return None;
    }
    let after_kw = &trimmed["import".len()..];
    if !after_kw.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = after_kw.trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let after_open = &rest[1..];
    let end_quote = after_open.find('"')?;
    let spec = &after_open[..end_quote];
    let tail = after_open[end_quote + 1..].trim();
    if tail != ";" || spec.is_empty() {
        return None;
    }
    Some(spec.to_string())
}

/// Resolve, cycle-check, topologically sort, and bundle a Vexil project starting
/// from `entry_path`, returning the bundled source and deterministic `vexil.lock` JSON.
pub fn bundle_file(entry_path: &Path) -> Result<BundleResult, PkgError> {
    let entry_canonical = canonicalize_existing(entry_path).map_err(|_| {
        PkgError::new(
            DIAG_NOT_FOUND,
            format!("entry module `{}` not found", entry_path.display()),
            Some(entry_path.display().to_string()),
            None,
        )
    })?;

    let entry_dir = entry_canonical
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut visiting_stack: Vec<PathBuf> = Vec::new();
    let mut ordered_paths: Vec<PathBuf> = Vec::new();
    let mut raw_cache: HashMap<PathBuf, (String, Vec<ImportDirective>)> = HashMap::new();

    dfs_resolve(
        &entry_canonical,
        &entry_dir,
        &mut visited,
        &mut visiting_stack,
        &mut ordered_paths,
        &mut raw_cache,
    )?;

    let mut modules = Vec::with_capacity(ordered_paths.len());
    let mut bundled_source = String::new();
    let total_modules = ordered_paths.len();

    for (idx, path) in ordered_paths.iter().enumerate() {
        let (raw_src, directives) = raw_cache.get(path).unwrap();
        let rel_path = normalize_rel_path(path, &entry_dir);
        let mod_name = derive_module_name(path);
        let hash = sha256_hex(raw_src.as_bytes());
        let is_entry = idx + 1 == total_modules;

        let mut stripped = strip_imports(raw_src);
        if !is_entry {
            stripped = comment_out_mod_decl(&stripped);
        }
        let stripped_trimmed = stripped.trim().to_string();

        if !bundled_source.is_empty() {
            bundled_source.push('\n');
        }
        bundled_source.push_str(&format!("// @module {} ({})\n", mod_name, hash));
        if !stripped_trimmed.is_empty() {
            bundled_source.push_str(&stripped_trimmed);
            bundled_source.push('\n');
        }

        let imports = directives.iter().map(|d| d.spec.clone()).collect();
        modules.push(ResolvedModule {
            name: mod_name,
            path: rel_path,
            hash,
            imports,
            stripped_source: stripped_trimmed,
        });
    }

    let entry_rel = normalize_rel_path(&entry_canonical, &entry_dir);
    let bundle_hash = sha256_hex(bundled_source.as_bytes());
    let lockfile_json = generate_lockfile_json(&entry_rel, &bundle_hash, &modules);

    Ok(BundleResult {
        entry: entry_rel,
        modules,
        bundled_source,
        lockfile_json,
    })
}


fn builtin_std_by_name(name: &str) -> Option<&'static str> {
    match name {
        "math" => Some(include_str!("../std/math.vxl")),
        "algo" => Some(include_str!("../std/algo.vxl")),
        "result" => Some(include_str!("../std/result.vxl")),
        "str" => Some(include_str!("../std/str.vxl")),
        "collections" => Some(include_str!("../std/collections.vxl")),
        "json" => Some(include_str!("../std/json.vxl")),
        "http" => Some(include_str!("../std/http.vxl")),
        _ => None,
    }
}

fn builtin_std_source(path: &Path) -> Option<&'static str> {
    let s = path.to_str()?;
    let rest = s.strip_prefix("__vexil_std__/std/")?;
    let name = rest.strip_suffix(".vxl").unwrap_or(rest);
    builtin_std_by_name(name)
}

fn resolve_builtin_std(current_file: &Path, spec: &str) -> Option<PathBuf> {
    let normalized = spec.replace('\\', "/");
    let rest = if let Some(r) = normalized.strip_prefix("std/") {
        r
    } else if current_file.starts_with("__vexil_std__") {
        let r = normalized.strip_prefix("./").unwrap_or(&normalized);
        r.strip_prefix("std/").unwrap_or(r)
    } else {
        return None;
    };
    let name = rest.strip_suffix(".vxl").unwrap_or(rest);
    if builtin_std_by_name(name).is_some() {
        Some(PathBuf::from(format!("__vexil_std__/std/{}.vxl", name)))
    } else {
        None
    }
}

fn dfs_resolve(
    current: &Path,
    entry_dir: &Path,
    visited: &mut HashSet<PathBuf>,
    visiting_stack: &mut Vec<PathBuf>,
    ordered: &mut Vec<PathBuf>,
    raw_cache: &mut HashMap<PathBuf, (String, Vec<ImportDirective>)>,
) -> Result<(), PkgError> {
    if let Some(cycle_start) = visiting_stack.iter().position(|p| p == current) {
        let mut chain: Vec<String> = visiting_stack[cycle_start..]
            .iter()
            .map(|p| normalize_rel_path(p, entry_dir))
            .collect();
        chain.push(normalize_rel_path(current, entry_dir));
        return Err(PkgError::new(
            DIAG_CYCLE,
            format!("circular module dependency detected: {}", chain.join(" -> ")),
            Some(normalize_rel_path(current, entry_dir)),
            None,
        ));
    }

    if visited.contains(current) {
        return Ok(());
    }

    let raw_src = if let Some(embedded) = builtin_std_source(current) {
        embedded.to_string()
    } else {
        fs::read_to_string(current).map_err(|e| {
            PkgError::new(
                DIAG_IO,
                format!("failed to read module `{}`: {}", current.display(), e),
                Some(normalize_rel_path(current, entry_dir)),
                None,
            )
        })?
    };

    let directives = parse_imports(&raw_src);
    raw_cache.insert(current.to_path_buf(), (raw_src, directives.clone()));

    visiting_stack.push(current.to_path_buf());

    for directive in &directives {
        let resolved = resolve_import_spec(current, entry_dir, &directive.spec).ok_or_else(|| {
            PkgError::new(
                DIAG_NOT_FOUND,
                format!(
                    "cannot resolve imported module `{}` from `{}`",
                    directive.spec,
                    normalize_rel_path(current, entry_dir)
                ),
                Some(normalize_rel_path(current, entry_dir)),
                Some(directive.line),
            )
        })?;

        dfs_resolve(
            &resolved,
            entry_dir,
            visited,
            visiting_stack,
            ordered,
            raw_cache,
        )?;
    }

    visiting_stack.pop();
    visited.insert(current.to_path_buf());
    ordered.push(current.to_path_buf());
    Ok(())
}

fn resolve_import_spec(current_file: &Path, entry_dir: &Path, spec: &str) -> Option<PathBuf> {
    let current_dir = current_file.parent().unwrap_or(entry_dir);
    let mut candidates: Vec<PathBuf> = Vec::new();

    if spec.starts_with("./") || spec.starts_with("../") {
        let base = current_dir.join(spec);
        candidates.push(base.clone());
        if base.extension().is_none() {
            candidates.push(with_vxl_ext(&base));
            candidates.push(base.join("mod.vxl"));
        }
    } else {
        // Bare module or `std/*`: search sibling dir, entry dir, vexil_modules, and std roots
        let mut search_roots = vec![
            current_dir.to_path_buf(),
            entry_dir.to_path_buf(),
            entry_dir.join("vexil_modules"),
            entry_dir.join("std"),
            entry_dir.join(".."),
            entry_dir.join("../.."),
        ];
        if let Ok(std_env) = std::env::var("VEXIL_STD_DIR") {
            search_roots.push(PathBuf::from(std_env));
        }
        for root in &search_roots {
            let direct = root.join(spec);
            if direct.extension().is_some() {
                candidates.push(direct);
            } else {
                candidates.push(with_vxl_ext(&direct));
                candidates.push(direct.join("mod.vxl"));
                candidates.push(direct);
            }
        }
    }

    for cand in candidates {
        if cand.is_file() {
            if let Ok(canon) = fs::canonicalize(&cand) {
                return Some(canon);
            }
        }
    }
    resolve_builtin_std(current_file, spec)
}

fn with_vxl_ext(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".vxl");
    PathBuf::from(os)
}

fn canonicalize_existing(path: &Path) -> Result<PathBuf, std::io::Error> {
    fs::canonicalize(path)
}

fn derive_module_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module")
        .to_string()
}

fn normalize_rel_path(path: &Path, base_dir: &Path) -> String {
    if path.starts_with("__vexil_std__") {
        return path.to_string_lossy().replace('\\', "/");
    }
    let rel = diff_paths(path, base_dir).unwrap_or_else(|| path.to_path_buf());
    let parts: Vec<String> = rel
        .components()
        .map(|c| match c {
            Component::ParentDir => "..".to_string(),
            Component::CurDir => ".".to_string(),
            Component::Normal(s) => s.to_string_lossy().into_owned(),
            Component::RootDir => "/".to_string(),
            Component::Prefix(p) => p.as_os_str().to_string_lossy().into_owned(),
        })
        .collect();
    if parts.is_empty() {
        derive_module_name(path)
    } else {
        parts.join("/")
    }
}

fn diff_paths(path: &Path, base: &Path) -> Option<PathBuf> {
    let path_comps: Vec<Component<'_>> = path.components().collect();
    let base_comps: Vec<Component<'_>> = base.components().collect();

    if path_comps.is_empty() || base_comps.is_empty() {
        return None;
    }

    let mut common = 0;
    while common < path_comps.len()
        && common < base_comps.len()
        && path_comps[common] == base_comps[common]
    {
        common += 1;
    }

    if common == 0 {
        return None;
    }

    let mut out = PathBuf::new();
    for _ in common..base_comps.len() {
        out.push("..");
    }
    for comp in &path_comps[common..] {
        out.push(comp.as_os_str());
    }
    Some(out)
}

fn comment_out_mod_decl(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("mod ") && trimmed.ends_with(';') {
            out.push_str("// @bundled-mod ");
            out.push_str(trimmed);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Emit a deterministic JSON manifest for `vexil.lock`.
pub fn generate_lockfile_json(
    entry: &str,
    bundle_hash: &str,
    modules: &[ResolvedModule],
) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"version\": 1,\n");
    out.push_str("  \"algorithm\": \"sha256\",\n");
    out.push_str(&format!("  \"entry\": \"{}\",\n", json_escape(entry)));
    out.push_str(&format!(
        "  \"bundle_hash\": \"{}\",\n",
        json_escape(bundle_hash)
    ));
    out.push_str("  \"modules\": [\n");

    for (i, m) in modules.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"name\": \"{}\",\n", json_escape(&m.name)));
        out.push_str(&format!("      \"path\": \"{}\",\n", json_escape(&m.path)));
        out.push_str(&format!("      \"hash\": \"{}\",\n", json_escape(&m.hash)));
        if m.imports.is_empty() {
            out.push_str("      \"imports\": []\n");
        } else {
            out.push_str("      \"imports\": [\n");
            for (j, imp) in m.imports.iter().enumerate() {
                let comma = if j + 1 < m.imports.len() { "," } else { "" };
                out.push_str(&format!("        \"{}\"{}\n", json_escape(imp), comma));
            }
            out.push_str("      ]\n");
        }
        let mod_comma = if i + 1 < modules.len() { "," } else { "" };
        out.push_str(&format!("    }}{}\n", mod_comma));
    }

    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

/// Write a `vexil.lock` manifest string to disk.
pub fn write_lockfile(lock_path: &Path, lockfile_json: &str) -> Result<(), PkgError> {
    fs::write(lock_path, lockfile_json).map_err(|e| {
        PkgError::new(
            DIAG_IO,
            format!("failed to write lockfile `{}`: {}", lock_path.display(), e),
            Some(lock_path.display().to_string()),
            None,
        )
    })
}

/// Verify an on-disk Vexil project against a `vexil.lock` JSON manifest.
///
/// Returns `Ok(())` if every module's FNV-1a 64-bit hash, dependency set, and
/// overall bundle hash match the lockfile; otherwise returns `Err(diagnostics)`.
pub fn verify_lockfile(entry_path: &Path, lockfile_json: &str) -> Result<(), Vec<String>> {
    let parsed = parse_lockfile_json(lockfile_json).map_err(|e| vec![e])?;
    let current = bundle_file(entry_path).map_err(|e| vec![e.to_string()])?;

    let mut errors = Vec::new();

    if let Some(expected_entry) = &parsed.entry {
        if expected_entry != &current.entry {
            errors.push(format!(
                "entry mismatch: lockfile expects `{}`, found `{}`",
                expected_entry, current.entry
            ));
        }
    }

    let mut actual_map: BTreeMap<String, String> = BTreeMap::new();
    for m in &current.modules {
        actual_map.insert(m.path.clone(), m.hash.clone());
    }

    for (locked_path, locked_hash) in &parsed.module_hashes {
        match actual_map.get(locked_path) {
            None => errors.push(format!(
                "missing locked module `{}` (expected hash {})",
                locked_path, locked_hash
            )),
            Some(actual_hash) if actual_hash != locked_hash => errors.push(format!(
                "hash mismatch for `{}`: lockfile has {}, actual is {}",
                locked_path, locked_hash, actual_hash
            )),
            Some(_) => {}
        }
    }

    for (actual_path, actual_hash) in &actual_map {
        if !parsed.module_hashes.contains_key(actual_path) {
            errors.push(format!(
                "unlocked module `{}` (hash {}) not present in lockfile",
                actual_path, actual_hash
            ));
        }
    }

    if let Some(expected_bundle_hash) = &parsed.bundle_hash {
        let actual_bundle_hash = sha256_hex(current.bundled_source.as_bytes());
        if expected_bundle_hash != &actual_bundle_hash {
            errors.push(format!(
                "bundle_hash mismatch: lockfile has {}, actual is {}",
                expected_bundle_hash, actual_bundle_hash
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency JSON parser for `vexil.lock` verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum JsonVal {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Array(arr) => Some(arr.as_slice()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b't') => self.expect_lit(b"true").map(|_| JsonVal::Bool(true)),
            Some(b'f') => self.expect_lit(b"false").map(|_| JsonVal::Bool(false)),
            Some(b'n') => self.expect_lit(b"null").map(|_| JsonVal::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number().map(JsonVal::Number),
            Some(b) => Err(format!(
                "invalid JSON: unexpected byte `{}` at offset {}",
                b as char, self.pos
            )),
            None => Err("invalid JSON: unexpected end of input".to_string()),
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8(self.bytes[start..self.pos].to_vec())
            .map_err(|_| "invalid UTF-8 in JSON number".to_string())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected `\"` at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err("unterminated escape sequence in JSON string".to_string());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err("invalid \\u escape in JSON string".to_string());
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| "invalid UTF-8 in \\u escape".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "invalid hex in \\u escape".to_string())?;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| "invalid unicode scalar in \\u escape".to_string())?;
                            out.push(ch);
                            self.pos += 4;
                        }
                        other => {
                            return Err(format!("unknown JSON escape `\\{}`", other as char));
                        }
                    }
                }
                _ => {
                    // Decode UTF-8 character starting at self.pos - 1
                    let start = self.pos - 1;
                    let s = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    let ch = s.chars().next().unwrap();
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // `[`
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(format!("expected `,` or `]` at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // `{`
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected `:` after object key at offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(entries));
                }
                _ => return Err(format!("expected `,` or `}}` at offset {}", self.pos)),
            }
        }
    }
}

struct ParsedLockfile {
    entry: Option<String>,
    bundle_hash: Option<String>,
    module_hashes: BTreeMap<String, String>,
}

fn parse_lockfile_json(input: &str) -> Result<ParsedLockfile, String> {
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("invalid lockfile JSON: trailing characters".to_string());
    }

    let entry = root.get("entry").and_then(JsonVal::as_str).map(String::from);
    let bundle_hash = root
        .get("bundle_hash")
        .and_then(JsonVal::as_str)
        .map(String::from);

    let modules_arr = root
        .get("modules")
        .and_then(JsonVal::as_array)
        .ok_or_else(|| "invalid lockfile JSON: missing `modules` array".to_string())?;

    let mut module_hashes = BTreeMap::new();
    for item in modules_arr {
        let path = item
            .get("path")
            .and_then(JsonVal::as_str)
            .ok_or_else(|| "invalid lockfile JSON: module missing `path`".to_string())?;
        let hash = item
            .get("hash")
            .and_then(JsonVal::as_str)
            .ok_or_else(|| "invalid lockfile JSON: module missing `hash`".to_string())?;
        module_hashes.insert(path.to_string(), hash.to_string());
    }

    Ok(ParsedLockfile {
        entry,
        bundle_hash,
        module_hashes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "vexil_pkg_test_{}_{}_{}",
            std::process::id(),
            id,
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn test_sha256_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_fnv1a_64_known_vectors() {
        // Standard FNV-1a 64-bit test vectors
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(fnv1a_64_hex(b"foobar"), "fnv1a64:85944171f73967e8");
    }

    #[test]
    fn test_parse_and_strip_imports() {
        let src = r#"
// import "./commented_out.vxl";
/* import "./block_comment.vxl"; */
mod app;
import "./math_lib.vxl";
import "utils"; // inline comment

fn main() @[io] -> int {
    return 0;
}
"#;
        let imports = parse_imports(src);
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].spec, "./math_lib.vxl");
        assert_eq!(imports[0].line, 5);
        assert_eq!(imports[1].spec, "utils");
        assert_eq!(imports[1].line, 6);

        let stripped = strip_imports(src);
        assert!(!stripped.contains("import \"./math_lib.vxl\";"));
        assert!(!stripped.contains("import \"utils\";"));
        assert!(stripped.contains("// import \"./commented_out.vxl\";"));
        assert!(stripped.contains("fn main() @[io] -> int"));
    }

    #[test]
    fn test_valid_multi_file_diamond_bundle() {
        let dir = make_temp_dir("diamond");
        fs::write(
            dir.join("base.vxl"),
            "fn one() -> int {\n    return 1;\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("left.vxl"),
            "import \"./base.vxl\";\nfn two() -> int {\n    return one() + 1;\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("right.vxl"),
            "import \"base\";\nfn three() -> int {\n    return one() + 2;\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("main.vxl"),
            "mod main;\nimport \"./left.vxl\";\nimport \"./right.vxl\";\nfn main() @[io] -> int {\n    return two() + three();\n}\n",
        )
        .unwrap();

        let res = bundle_file(&dir.join("main.vxl")).expect("diamond bundle should succeed");
        assert_eq!(res.entry, "main.vxl");
        // Topological order: base before left & right, main last, base included only once.
        let names: Vec<&str> = res.modules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["base", "left", "right", "main"]);

        // Provenance comments present and import lines stripped
        assert!(res.bundled_source.contains("// @module base (sha256:"));
        assert!(res.bundled_source.contains("// @module main (sha256:"));
        assert!(!res.bundled_source.contains("import \"./base.vxl\";"));
        assert!(!res.bundled_source.contains("import \"./left.vxl\";"));

        // Lockfile verification passes on untouched project
        verify_lockfile(&dir.join("main.vxl"), &res.lockfile_json)
            .expect("lockfile should verify cleanly");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cycle_detection_vxl_pkg_cycle() {
        let dir = make_temp_dir("cycle");
        fs::write(dir.join("a.vxl"), "import \"./b.vxl\";\nfn a() -> int { return 1; }\n").unwrap();
        fs::write(dir.join("b.vxl"), "import \"./c.vxl\";\nfn b() -> int { return 2; }\n").unwrap();
        fs::write(dir.join("c.vxl"), "import \"./a.vxl\";\nfn c() -> int { return 3; }\n").unwrap();

        let err = bundle_file(&dir.join("a.vxl")).expect_err("cycle must fail");
        assert_eq!(err.code, DIAG_CYCLE);
        assert!(
            err.message.contains("a.vxl -> b.vxl -> c.vxl -> a.vxl"),
            "expected full cycle chain in diagnostic, got: {}",
            err.message
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_missing_module_vxl_pkg_notfound() {
        let dir = make_temp_dir("notfound");
        fs::write(
            dir.join("entry.vxl"),
            "import \"./does_not_exist.vxl\";\nfn main() @[io] -> int { return 0; }\n",
        )
        .unwrap();

        let err = bundle_file(&dir.join("entry.vxl")).expect_err("missing module must fail");
        assert_eq!(err.code, DIAG_NOT_FOUND);
        assert!(err.message.contains("./does_not_exist.vxl"));
        assert_eq!(err.line, Some(1));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_lockfile_generation_and_tamper_detection() {
        let dir = make_temp_dir("lockfile");
        let lib_path = dir.join("helper.vxl");
        let app_path = dir.join("app.vxl");

        fs::write(&lib_path, "fn inc(x: int) -> int { return x + 1; }\n").unwrap();
        fs::write(
            &app_path,
            "import \"./helper.vxl\";\nfn main() @[io] -> int { return inc(1); }\n",
        )
        .unwrap();

        let bundle1 = bundle_file(&app_path).expect("bundle 1");
        let bundle2 = bundle_file(&app_path).expect("bundle 2");
        // Deterministic output
        assert_eq!(bundle1.lockfile_json, bundle2.lockfile_json);
        assert_eq!(bundle1.bundled_source, bundle2.bundled_source);

        // Clean verification succeeds
        assert!(verify_lockfile(&app_path, &bundle1.lockfile_json).is_ok());

        // Tamper with helper.vxl
        fs::write(&lib_path, "fn inc(x: int) -> int { return x + 999; }\n").unwrap();
        let mismatches = verify_lockfile(&app_path, &bundle1.lockfile_json)
            .expect_err("tampered module must fail lockfile verification");
        assert!(
            mismatches.iter().any(|m| m.contains("hash mismatch for `helper.vxl`")),
            "expected hash mismatch error, got: {:?}",
            mismatches
        );
        assert!(
            mismatches.iter().any(|m| m.contains("bundle_hash mismatch")),
            "expected bundle_hash mismatch error, got: {:?}",
            mismatches
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_real_examples_multi_module_app() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let example_app = manifest_dir
            .join("..")
            .join("..")
            .join("examples")
            .join("multi_module")
            .join("app.vxl");

        let res = bundle_file(&example_app).expect("examples/multi_module/app.vxl should bundle");
        assert_eq!(res.entry, "app.vxl");
        assert_eq!(res.modules.len(), 2);
        assert_eq!(res.modules[0].name, "math_lib");
        assert_eq!(res.modules[1].name, "app");

        assert!(res.bundled_source.contains("// @module math_lib (sha256:"));
        assert!(res.bundled_source.contains("// @module app (sha256:"));
        assert!(!res.bundled_source.contains("import \"./math_lib.vxl\";"));
        assert!(res.bundled_source.contains("fn add(a: int, b: int) -> int"));
        assert!(res.bundled_source.contains("test \"multi_module_math\""));

        verify_lockfile(&example_app, &res.lockfile_json)
            .expect("example lockfile should verify cleanly");
    }
}
