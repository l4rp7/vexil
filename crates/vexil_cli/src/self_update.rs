//! Explicit, opt-in, SHA-256-verified self-updater (`vexil self-update`).
//!
//! Privacy & reproducibility guarantee: Vexil NEVER makes background network
//! requests or checks for updates automatically. Network access occurs ONLY
//! when the user explicitly runs `vexil self-update` (or `vexil self-update --check`).
//! Pure `std` + `vexil_verify::sha256_hex`, zero external crates, MSRV `rustc 1.63.0`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vexil_verify::sha256_hex;

const REPO: &str = "l4rp7/vexil";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateOptions {
    pub check_only: bool,
    pub target_tag: Option<String>,
}

pub fn is_valid_release_tag(tag: &str) -> bool {
    let rest = match tag.strip_prefix('v') {
        Some(r) => r,
        None => return false,
    };
    parse_semver(rest).is_some()
}

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s.strip_prefix('v').unwrap_or(s);
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let maj = parts[0].parse::<u64>().ok()?;
    let min = parts[1].parse::<u64>().ok()?;
    let pat = parts[2].parse::<u64>().ok()?;
    Some((maj, min, pat))
}

pub fn platform_asset_name(os: &str, arch: &str) -> Option<(&'static str, bool)> {
    match (os, arch) {
        ("linux", "x86_64") => Some(("vexil-linux-x86_64.tar.gz", false)),
        ("macos", "aarch64") => Some(("vexil-macos-aarch64.tar.gz", false)),
        ("macos", "x86_64") => Some(("vexil-macos-x86_64.tar.gz", false)),
        ("windows", "x86_64") => Some(("vexil-windows-x86_64.zip", true)),
        _ => None,
    }
}

pub fn extract_tag_name_from_json(json: &str) -> Option<String> {
    let key = "\"tag_name\"";
    let idx = json.find(key)?;
    let rest = &json[idx + key.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end_quote = after_quote.find('"')?;
    let tag = &after_quote[..end_quote];
    if is_valid_release_tag(tag) {
        Some(tag.to_string())
    } else {
        None
    }
}

pub fn parse_sha256_checksum_file(text: &str) -> Result<String, String> {
    let token = text
        .split_whitespace()
        .next()
        .ok_or_else(|| "empty .sha256 checksum file".to_string())?;
    let lower = token.to_ascii_lowercase();
    if lower.len() != 64
        || !lower
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!("malformed SHA-256 checksum '{}'", token));
    }
    Ok(lower)
}

pub fn verify_bytes_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    if actual != expected_hex {
        return Err(format!(
            "SHA-256 verification failed (refusing to install): expected {}, got {}",
            expected_hex, actual
        ));
    }
    Ok(())
}

fn fetch_url_text(url: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            "vexil-self-update",
            url,
        ])
        .output()
        .map_err(|e| format!("failed to invoke `curl` (install curl or use `cargo install vexil_cli --locked`): {}", e))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("curl failed for {}: {}", url, stderr.trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("non-UTF-8 response from {}: {}", url, e))
}

fn download_url_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let dest_str = dest
        .to_str()
        .ok_or_else(|| "non-UTF-8 destination path".to_string())?;
    let out = Command::new("curl")
        .args(["-fsSL", "-A", "vexil-self-update", "-o", dest_str, url])
        .output()
        .map_err(|e| format!("failed to invoke `curl`: {}", e))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("download failed for {}: {}", url, stderr.trim()));
    }
    Ok(())
}

fn find_extracted_binary(dir: &Path, is_windows: bool) -> Option<PathBuf> {
    let target_name = if is_windows { "vexil.exe" } else { "vexil" };
    let direct = dir.join(target_name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_extracted_binary(&p, is_windows) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub fn run_self_update(opts: &SelfUpdateOptions) -> Result<String, String> {
    let current = parse_semver(CURRENT_VERSION)
        .ok_or_else(|| format!("invalid compiled version '{}'", CURRENT_VERSION))?;

    let target_tag = match &opts.target_tag {
        Some(t) => {
            let normalized = if t.starts_with('v') {
                t.clone()
            } else {
                format!("v{}", t)
            };
            if !is_valid_release_tag(&normalized) {
                return Err(format!(
                    "invalid release tag '{}' (expected SemVer like v4.4.5)",
                    t
                ));
            }
            normalized
        }
        None => {
            let api_url = format!("https://api.github.com/repos/{}/releases/latest", REPO);
            let json = fetch_url_text(&api_url)?;
            extract_tag_name_from_json(&json).ok_or_else(|| {
                "could not parse valid SemVer tag_name from GitHub releases/latest".to_string()
            })?
        }
    };

    let latest = parse_semver(&target_tag)
        .ok_or_else(|| format!("invalid target version '{}'", target_tag))?;

    if opts.check_only {
        if latest > current {
            return Ok(format!(
                "Update available: v{} -> {} (run `vexil self-update` to install)",
                CURRENT_VERSION, target_tag
            ));
        } else {
            return Ok(format!(
                "vexil v{} is already up to date (latest: {})",
                CURRENT_VERSION, target_tag
            ));
        }
    }

    if opts.target_tag.is_none() && latest <= current {
        return Ok(format!(
            "vexil v{} is already up to date (latest: {})",
            CURRENT_VERSION, target_tag
        ));
    }

    let (asset_name, is_windows) =
        platform_asset_name(std::env::consts::OS, std::env::consts::ARCH).ok_or_else(|| {
            format!(
                "no prebuilt binary for {}/{}; update with `cargo install vexil_cli --locked`",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;

    let base_url = format!(
        "https://github.com/{}/releases/download/{}",
        REPO, target_tag
    );
    let archive_url = format!("{}/{}", base_url, asset_name);
    let sha_url = format!("{}/{}.sha256", base_url, asset_name);

    let tmp_dir = std::env::temp_dir().join(format!(
        "vexil_self_update_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("failed to create temp dir {}: {}", tmp_dir.display(), e))?;

    let result = (|| -> Result<String, String> {
        let archive_path = tmp_dir.join(asset_name);
        let sha_text = fetch_url_text(&sha_url)?;
        let expected_sha = parse_sha256_checksum_file(&sha_text)?;
        download_url_to_file(&archive_url, &archive_path)?;

        let archive_bytes = fs::read(&archive_path)
            .map_err(|e| format!("failed to read downloaded archive: {}", e))?;
        verify_bytes_sha256(&archive_bytes, &expected_sha)?;

        let extract_dir = tmp_dir.join("extracted");
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("failed to create extract dir: {}", e))?;

        let status = if is_windows {
            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                        archive_path.display(),
                        extract_dir.display()
                    ),
                ])
                .status()
                .map_err(|e| format!("failed to extract zip via powershell: {}", e))?
        } else {
            Command::new("tar")
                .arg("-xzf")
                .arg(&archive_path)
                .arg("-C")
                .arg(&extract_dir)
                .status()
                .map_err(|e| format!("failed to extract tarball via tar: {}", e))?
        };
        if !status.success() {
            return Err("failed to extract verified release archive".to_string());
        }

        let new_bin = find_extracted_binary(&extract_dir, is_windows)
            .ok_or_else(|| "verified archive did not contain a `vexil` binary".to_string())?;

        let current_exe = std::env::current_exe()
            .map_err(|e| format!("could not locate current executable: {}", e))?;
        let parent = current_exe
            .parent()
            .ok_or_else(|| "current executable has no parent directory".to_string())?;
        let staged = parent.join(format!(".vexil_update_{}.tmp", std::process::id()));

        fs::copy(&new_bin, &staged).map_err(|e| {
            format!(
                "failed to stage updated binary in {} (check write permissions or run with sudo / `cargo install vexil_cli --locked`): {}",
                parent.display(),
                e
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
        }

        if let Err(e) = fs::rename(&staged, &current_exe) {
            // Windows cannot rename over a running executable directly; move old binary aside first.
            let backup = parent.join(format!(".vexil_old_{}.bak", std::process::id()));
            let _ = fs::remove_file(&backup);
            if fs::rename(&current_exe, &backup).is_ok() {
                if let Err(e2) = fs::rename(&staged, &current_exe) {
                    let _ = fs::rename(&backup, &current_exe);
                    let _ = fs::remove_file(&staged);
                    return Err(format!("failed to replace binary: {}", e2));
                }
            } else {
                let _ = fs::remove_file(&staged);
                return Err(format!("failed to replace {}: {}", current_exe.display(), e));
            }
        }

        Ok(format!(
            "Updated vexil v{} -> {} at {} (SHA-256 verified: {})",
            CURRENT_VERSION,
            target_tag,
            current_exe.display(),
            expected_sha
        ))
    })();

    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_and_tag_validation() {
        assert_eq!(parse_semver("v4.4.5"), Some((4, 4, 5)));
        assert_eq!(parse_semver("4.4.12"), Some((4, 4, 12)));
        assert_eq!(parse_semver("4.0.0.1"), None);
        assert!(is_valid_release_tag("v4.4.5"));
        assert!(!is_valid_release_tag("4.4.5"));
        assert!(!is_valid_release_tag("v4.4.5;rm -rf /"));
        assert!(!is_valid_release_tag("../v4.4.5"));
    }

    #[test]
    fn extracts_tag_name_from_github_json() {
        let sample = r#"{"url":"https://api.github.com/repos/l4rp7/vexil/releases/1","tag_name":"v4.4.6","draft":false}"#;
        assert_eq!(
            extract_tag_name_from_json(sample),
            Some("v4.4.6".to_string())
        );
        let bad = r#"{"tag_name":"v4.4.6/../../evil"}"#;
        assert_eq!(extract_tag_name_from_json(bad), None);
    }

    #[test]
    fn sha256_verification_fails_closed_on_tamper() {
        let payload = b"vexil release tarball bytes";
        let digest = sha256_hex(payload);
        let checksum_file = format!("{}  vexil-linux-x86_64.tar.gz\n", digest);
        let parsed = parse_sha256_checksum_file(&checksum_file).unwrap();
        assert_eq!(parsed, digest);
        assert!(verify_bytes_sha256(payload, &parsed).is_ok());
        assert!(verify_bytes_sha256(b"tampered bytes", &parsed).is_err());
        assert!(parse_sha256_checksum_file("not-a-valid-sha").is_err());
    }

    #[test]
    fn platform_asset_names_match_release_workflow() {
        assert_eq!(
            platform_asset_name("linux", "x86_64"),
            Some(("vexil-linux-x86_64.tar.gz", false))
        );
        assert_eq!(
            platform_asset_name("macos", "aarch64"),
            Some(("vexil-macos-aarch64.tar.gz", false))
        );
        assert_eq!(
            platform_asset_name("macos", "x86_64"),
            Some(("vexil-macos-x86_64.tar.gz", false))
        );
        assert_eq!(
            platform_asset_name("windows", "x86_64"),
            Some(("vexil-windows-x86_64.zip", true))
        );
        assert_eq!(platform_asset_name("freebsd", "riscv64"), None);
    }
}
