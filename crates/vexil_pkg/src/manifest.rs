use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectManifest {
    pub root_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub name: String,
    pub version: String,
    pub edition: String,
    pub entry: String,
    pub target: String,
    pub native: bool,
    pub dependencies: BTreeMap<String, String>,
}

impl Default for ProjectManifest {
    fn default() -> Self {
        Self {
            root_dir: PathBuf::from("."),
            manifest_path: PathBuf::from("vexil.toml"),
            name: "vexil_app".to_string(),
            version: "0.1.0".to_string(),
            edition: "v1.0".to_string(),
            entry: "src/main.vxl".to_string(),
            target: "c".to_string(),
            native: false,
            dependencies: BTreeMap::new(),
        }
    }
}

pub fn find_manifest(start_dir: &Path) -> Option<PathBuf> {
    let mut cur = fs::canonicalize(start_dir).unwrap_or_else(|_| start_dir.to_path_buf());
    loop {
        let cand = cur.join("vexil.toml");
        if cand.is_file() {
            return Some(cand);
        }
        if !cur.pop() {
            return None;
        }
    }
}

pub fn load_manifest(manifest_path: &Path) -> Result<ProjectManifest, String> {
    let raw = fs::read_to_string(manifest_path)
        .map_err(|e| format!("failed to read {}: {}", manifest_path.display(), e))?;
    let root_dir = manifest_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let mut m = ProjectManifest {
        root_dir,
        manifest_path: manifest_path.to_path_buf(),
        ..ProjectManifest::default()
    };

    let mut section = String::new();
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let eq = match line.find('=') {
            Some(pos) => pos,
            None => {
                return Err(format!(
                    "{}:{}: expected `key = value`",
                    manifest_path.display(),
                    idx + 1
                ))
            }
        };
        let key = line[..eq].trim();
        let val_raw = line[eq + 1..].trim();
        let val = unquote_toml(val_raw);

        match section.as_str() {
            "" | "package" => match key {
                "name" => m.name = val,
                "version" => m.version = val,
                "edition" => m.edition = val,
                "entry" => m.entry = val,
                "target" => m.target = val,
                "native" => m.native = val == "true",
                _ => {}
            },
            "dependencies" => {
                m.dependencies.insert(key.to_string(), val);
            }
            _ => {}
        }
    }
    Ok(m)
}

impl ProjectManifest {
    pub fn entry_path(&self) -> PathBuf {
        self.root_dir.join(&self.entry)
    }

    pub fn discover_test_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let entry = self.entry_path();
        if entry.is_file() {
            files.push(entry);
        }
        let tests_dir = self.root_dir.join("tests");
        if tests_dir.is_dir() {
            if let Ok(rd) = fs::read_dir(&tests_dir) {
                let mut found: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("vxl"))
                    .collect();
                found.sort();
                files.extend(found);
            }
        }
        files
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (i, b) in line.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' && in_str {
            escaped = true;
            continue;
        }
        if b == b'"' {
            in_str = !in_str;
            continue;
        }
        if b == b'#' && !in_str {
            return &line[..i];
        }
    }
    line
}

fn unquote_toml(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_discover_manifest() {
        let dir = std::env::temp_dir().join("vexil_manifest_unit_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(
            dir.join("vexil.toml"),
            "[package]\nname = \"demo\"\nversion = \"1.0.0\"\nedition = \"v1.0\"\nentry = \"src/main.vxl\"\ntarget = \"wasi\"\nnative = true\n\n[dependencies]\nhelper = \"./helper.vxl\"\n",
        )
        .unwrap();
        fs::write(dir.join("src/main.vxl"), "fn main() -> int { return 0; }\n").unwrap();
        fs::write(dir.join("tests/basic.vxl"), "test \"t\" { assert(true); }\n").unwrap();

        let found = find_manifest(&dir.join("src")).expect("should find parent vexil.toml");
        let m = load_manifest(&found).expect("should parse vexil.toml");
        assert_eq!(m.name, "demo");
        assert_eq!(m.target, "wasi");
        assert!(m.native);
        assert_eq!(m.dependencies.get("helper").map(|s| s.as_str()), Some("./helper.vxl"));
        assert_eq!(m.discover_test_files().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
