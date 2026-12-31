//! `vexil-tool-v1` framed IPC sidecar protocol & deterministic pool manager.
//! Pure `std`, zero `unsafe`, MSRV `rustc 1.63.0`, zero external crates.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub fn encode_frame(payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(format!("frame exceeds MAX_FRAME_BYTES ({})", payload.len()));
    }
    let len = payload.len() as u32;
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    Ok(buf)
}

pub fn decode_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut hdr = [0u8; 4];
    reader
        .read_exact(&mut hdr)
        .map_err(|e| format!("frame header read failed: {}", e))?;
    let len = u32::from_be_bytes(hdr) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!("invalid frame length: {}", len));
    }
    let mut payload = Vec::new();
    reader
        .take(len as u64)
        .read_to_end(&mut payload)
        .map_err(|e| format!("frame payload read failed: {}", e))?;
    if payload.len() != len {
        return Err(format!("truncated frame: expected {} bytes, got {}", len, payload.len()));
    }
    Ok(payload)
}

pub fn deterministic_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("OMP_NUM_THREADS", "1"),
        ("OPENBLAS_NUM_THREADS", "1"),
        ("MKL_NUM_THREADS", "1"),
        ("NUMEXPR_NUM_THREADS", "1"),
        ("VECLIB_MAXIMUM_THREADS", "1"),
        ("BLIS_NUM_THREADS", "1"),
        ("PYTHONHASHSEED", "0"),
        ("SOURCE_DATE_EPOCH", "0"),
        ("TZ", "UTC"),
        ("LC_ALL", "C"),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSpec {
    pub id: String,
    pub lock_sha256: String,
    pub program: String,
    pub args: Vec<String>,
    pub canary_input: String,
    pub canary_expected_substr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarReceipt {
    pub sidecar_id: String,
    pub lock_sha256: String,
    pub input_sha256: String,
    pub output_sha256: String,
    pub canary_ok: bool,
    pub stdout: String,
}

#[derive(Default)]
pub struct SidecarPool {
    specs: HashMap<String, SidecarSpec>,
    verified_canaries: HashSet<String>,
}

fn is_valid_lock_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) && s.bytes().any(|b| b != b'0')
}

fn run_spec(spec: &SidecarSpec, input: &str) -> Result<String, String> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in deterministic_env() {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {} failed: {}", spec.program, e))?;
    let writer_handle = if let Some(mut stdin) = child.stdin.take() {
        let bytes = input.as_bytes().to_vec();
        Some(std::thread::spawn(move || stdin.write_all(&bytes)))
    } else {
        None
    };
    let timeout_ms: u64 = std::env::var("VEXIL_SIDECAR_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let mut limited = std::io::Read::take(r, 16 * 1024 * 1024);
            std::io::Read::read_to_end(&mut limited, &mut buf)?;
        }
        Ok(buf)
    });
    let stderr_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let mut limited = std::io::Read::take(r, 1024 * 1024);
            std::io::Read::read_to_end(&mut limited, &mut buf)?;
        }
        Ok(buf)
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("sidecar {} timed out after {} ms", spec.id, timeout_ms));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(format!("try_wait failed: {}", e)),
        }
    };
    let stdout_bytes = stdout_handle
        .join()
        .map_err(|_| "stdout reader thread panicked".to_string())?
        .map_err(|e| format!("stdout read failed: {}", e))?;
    let stderr_bytes = stderr_handle
        .join()
        .map_err(|_| "stderr reader thread panicked".to_string())?
        .map_err(|e| format!("stderr read failed: {}", e))?;
    let out = std::process::Output {
        status,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    };
    if let Some(h) = writer_handle {
        match h.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("stdin write failed: {}", e)),
            Err(_) => return Err("stdin writer thread panicked".to_string()),
        }
    }
    if !out.status.success() {
        let err_snip = String::from_utf8_lossy(&out.stderr);
        let err_trim: String = err_snip.trim().chars().take(512).collect();
        if err_trim.is_empty() {
            return Err(format!("sidecar {} exited with {}", spec.id, out.status));
        }
        return Err(format!("sidecar {} exited with {}: {}", spec.id, out.status, err_trim));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("stdout utf8 error: {}", e))
}

impl SidecarPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, spec: SidecarSpec) -> Result<(), String> {
        if spec.canary_expected_substr.is_empty() {
            return Err("canary_expected_substr must be non-empty".into());
        }
        if !is_valid_lock_sha256(&spec.lock_sha256) {
            return Err("lock_sha256 must be 64 non-zero hex chars".into());
        }
        if spec.program.trim().is_empty() {
            return Err("program must be non-empty".into());
        }
        self.verified_canaries.remove(&spec.lock_sha256);
        self.specs.insert(spec.lock_sha256.clone(), spec);
        Ok(())
    }

    pub fn run_canary(&mut self, lock_sha256: &str) -> Result<bool, String> {
        let spec = match self.specs.get(lock_sha256) {
            Some(s) => s,
            None => return Err(format!("unregistered sidecar lock: {}", lock_sha256)),
        };
        let stdout = run_spec(spec, &spec.canary_input)?;
        let ok = stdout.contains(spec.canary_expected_substr.as_str());
        if ok {
            self.verified_canaries.insert(lock_sha256.to_string());
        } else {
            self.verified_canaries.remove(lock_sha256);
        }
        Ok(ok)
    }

    pub fn invoke(&mut self, lock_sha256: &str, input: &str) -> Result<SidecarReceipt, String> {
        if !self.verified_canaries.contains(lock_sha256) {
            return Err("canary must pass before invoke".into());
        }
        let spec = match self.specs.get(lock_sha256) {
            Some(s) => s,
            None => return Err(format!("unregistered sidecar lock: {}", lock_sha256)),
        };
        let stdout = run_spec(spec, input)?;
        Ok(SidecarReceipt {
            sidecar_id: spec.id.clone(),
            lock_sha256: spec.lock_sha256.clone(),
            input_sha256: vexil_verify::sha256_hex(input.as_bytes()),
            output_sha256: vexil_verify::sha256_hex(stdout.as_bytes()),
            canary_ok: true,
            stdout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lock_hex() -> String {
        format!("{:064x}", 1)
    }

    #[test]
    fn frame_roundtrip_and_bounds() {
        let frame = encode_frame(b"vexil-tool-v1").unwrap();
        let out = decode_frame(&mut Cursor::new(frame)).unwrap();
        assert_eq!(out, b"vexil-tool-v1");
        assert!(encode_frame(&vec![0u8; MAX_FRAME_BYTES + 1]).is_err());
        assert!(decode_frame(&mut Cursor::new(0u32.to_be_bytes())).is_err());
        assert!(decode_frame(&mut Cursor::new(
            ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes()
        ))
        .is_err());
    }

    #[test]
    fn env_and_lock_validation() {
        let env = deterministic_env();
        assert!(env.contains(&("OMP_NUM_THREADS", "1")));
        assert!(env.contains(&("OPENBLAS_NUM_THREADS", "1")));
        assert!(env.contains(&("MKL_NUM_THREADS", "1")));
        assert!(env.contains(&("NUMEXPR_NUM_THREADS", "1")));
        assert!(env.contains(&("PYTHONHASHSEED", "0")));
        assert!(env.contains(&("LC_ALL", "C")));
        let mut pool = SidecarPool::new();
        let bad = SidecarSpec {
            id: "bad".into(),
            lock_sha256: "0".repeat(64),
            program: "cat".into(),
            args: vec![],
            canary_input: "ok".into(),
            canary_expected_substr: "ok".into(),
        };
        assert!(pool.register(bad).is_err());
    }

    #[test]
    fn pool_canary_and_invoke_cat() {
        let mut pool = SidecarPool::new();
        let lock = lock_hex();
        pool.register(SidecarSpec {
            id: "echo".into(),
            lock_sha256: lock.clone(),
            program: "cat".into(),
            args: vec![],
            canary_input: "canary-ok".into(),
            canary_expected_substr: "canary-ok".into(),
        })
        .unwrap();
        assert!(pool.invoke(&lock, "hello").is_err());
        assert!(pool.run_canary(&lock).unwrap());
        let rc = pool.invoke(&lock, "hello").unwrap();
        assert!(rc.canary_ok && rc.stdout == "hello");
        assert_eq!(rc.input_sha256, rc.output_sha256);
    }
}
