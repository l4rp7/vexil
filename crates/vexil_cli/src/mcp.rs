//! Zero-dependency Model Context Protocol (MCP) JSON-RPC 2.0 stdio server (`vexil mcp`).
//! Exposes Vexil's sub-millisecond self-repair JSON oracle, compiler, test runner, formal verifier,
//! and constrained-decoding grammars directly to Claude Code, Cursor, Codex, Windsurf, and Gemini CLI.

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::{self, Command};
use std::time::{SystemTime, UNIX_EPOCH};
use vexil_ir::{optimize_module, OptPolicyMode};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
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

/// Minimal zero-dep JSON string extractor for a top-level or nested key `"key": "value"`.
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let mut search_from = 0usize;
    while let Some(pos) = json[search_from..].find(&needle) {
        let abs = search_from + pos + needle.len();
        let rest = json[abs..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_part = after_colon.trim_start();
            if val_part.starts_with('"') {
                let mut chars = val_part[1..].chars();
                let mut res = String::new();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        match chars.next() {
                            Some('"') => res.push('"'),
                            Some('\\') => res.push('\\'),
                            Some('/') => res.push('/'),
                            Some('n') => res.push('\n'),
                            Some('r') => res.push('\r'),
                            Some('t') => res.push('\t'),
                            Some('u') => {
                                let hex: String = chars.by_ref().take(4).collect();
                                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                    if let Some(uc) = char::from_u32(code) {
                                        res.push(uc);
                                    }
                                }
                            }
                            Some(other) => res.push(other),
                            None => break,
                        }
                    } else if c == '"' {
                        return Some(res);
                    } else {
                        res.push(c);
                    }
                }
            }
        }
        search_from = abs;
    }
    None
}

/// Extract raw JSON `id` token (integer or quoted string) for JSON-RPC 2.0 replies.
fn extract_json_id(json: &str) -> Option<String> {
    let needle = "\"id\"";
    let pos = json.find(needle)?;
    let rest = json[pos + needle.len()..].trim_start();
    let after = rest.strip_prefix(':')?.trim_start();
    if after.starts_with('"') {
        let mut end = 1usize;
        let bytes = after.as_bytes();
        let mut esc = false;
        while end < bytes.len() {
            if esc {
                esc = false;
            } else if bytes[end] == b'\\' {
                esc = true;
            } else if bytes[end] == b'"' {
                return Some(after[..=end].to_string());
            }
            end += 1;
        }
        None
    } else if after.starts_with("null") {
        Some("null".to_string())
    } else {
        let tok: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        if tok.is_empty() { None } else { Some(tok) }
    }
}

fn load_source_arg(line: &str) -> Result<String, String> {
    if let Some(src) = extract_json_string(line, "source") {
        return Ok(src);
    }
    if let Some(path) = extract_json_string(line, "path") {
        let raw = fs::read_to_string(&path).map_err(|e| format!("failed to read `{}`: {}", path, e))?;
        if vexil_pkg::parse_imports(&raw).is_empty() {
            return Ok(raw);
        }
        return vexil_pkg::bundle_file(Path::new(&path))
            .map(|b| b.bundled_source)
            .map_err(|e| format!("[{}] {}", e.code, e.message));
    }
    Err("missing required argument: provide either `source` (Vexil code) or `path` (file path)".into())
}

fn run_compiled_vxl(src: &str, test_mode: bool) -> (bool, String) {
    let (mut module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(src);
    if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
        return (false, vexil_typeck::format_oracle_json(src, &res, &pre_errs));
    }
    let decisions = optimize_module(&mut module, OptPolicyMode::Learned);
    let c_code = vexil_codegen_c::emit_c(&module, &decisions, test_mode);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = env::temp_dir().join(format!("vxl_mcp_{}_{}", process::id(), nanos));
    let c_path = format!("{}.c", stem.display());
    let bin_path = format!("{}.out", stem.display());
    if let Err(e) = fs::write(&c_path, &c_code) {
        return (false, format!("failed to write temporary C file: {}", e));
    }
    let cc = if Command::new("clang").arg("--version").output().is_ok() { "clang" } else { "gcc" };
    let build = Command::new(cc)
        .args(&["-std=gnu11", "-O2", "-pthread", &c_path, "-o", &bin_path])
        .output();
    let _ = fs::remove_file(&c_path);
    match build {
        Ok(out) if out.status.success() => {
            let run = Command::new(&bin_path).output();
            let _ = fs::remove_file(&bin_path);
            match run {
                Ok(rout) => {
                    let stdout = String::from_utf8_lossy(&rout.stdout);
                    let stderr = String::from_utf8_lossy(&rout.stderr);
                    let combined = if stderr.is_empty() {
                        stdout.into_owned()
                    } else if stdout.is_empty() {
                        stderr.into_owned()
                    } else {
                        format!("{}\n[stderr]\n{}", stdout, stderr)
                    };
                    (rout.status.success(), combined)
                }
                Err(e) => (false, format!("failed to execute compiled binary: {}", e)),
            }
        }
        Ok(out) => {
            let _ = fs::remove_file(&bin_path);
            (false, format!("{} compile failed:\n{}", cc, String::from_utf8_lossy(&out.stderr)))
        }
        Err(e) => {
            let _ = fs::remove_file(&bin_path);
            (false, format!("failed to invoke {}: {}", cc, e))
        }
    }
}

fn dispatch_tool(name: &str, raw_request: &str) -> (bool, String) {
    match name {
        "vexil_check" => match load_source_arg(raw_request) {
            Ok(src) => {
                let (_m, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
                let json = vexil_typeck::format_oracle_json(&src, &res, &pre_errs);
                let ok = pre_errs.is_empty() && res.diagnostics.is_empty();
                (ok, json)
            }
            Err(e) => (false, e),
        },
        "vexil_run" => match load_source_arg(raw_request) {
            Ok(src) => run_compiled_vxl(&src, false),
            Err(e) => (false, e),
        },
        "vexil_test" => match load_source_arg(raw_request) {
            Ok(src) => run_compiled_vxl(&src, true),
            Err(e) => (false, e),
        },
        "vexil_verify" => match load_source_arg(raw_request) {
            Ok(src) => {
                let (module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
                if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                    return (false, vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
                }
                let reports = vexil_verify::verify_module(&module);
                let mut lines = Vec::new();
                let mut ok = true;
                for r in &reports {
                    lines.push(format!(
                        "[VERIFY] fn `{}`: tier1_div_proven={}, tier1_warnings={}, tier3_tested={}",
                        r.fn_name, r.tier1_div_checks_proven, r.tier1_warnings.len(), r.tier3_cases_tested
                    ));
                    for w in &r.tier1_warnings {
                        lines.push(format!("  [WARN] {}", w));
                    }
                    if let Some((inputs, ret)) = &r.counterexample {
                        ok = false;
                        let kv: Vec<String> = inputs.iter().map(|(k, v)| format!("\"{}\":{}", k, v)).collect();
                        lines.push(format!(
                            "  [COUNTEREXAMPLE] {{\"fn\":\"{}\",\"inputs\":{{{}}},\"returned\":{}}}",
                            r.fn_name, kv.join(","), ret
                        ));
                    }
                }
                (ok, lines.join("\n"))
            }
            Err(e) => (false, e),
        },
        "vexil_grammar" => {
            let fmt = extract_json_string(raw_request, "format").unwrap_or_else(|| "gbnf".into());
            match fmt.as_str() {
                "gbnf" => (true, vexil_parser::export_gbnf().to_string()),
                "lark" => (true, vexil_parser::export_lark().to_string()),
                other => (false, format!("unknown grammar format `{}` (expected `gbnf` or `lark`)", other)),
            }
        }
        other => (false, format!("unknown MCP tool `{}`", other)),
    }
}

pub fn handle_mcp_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let method = extract_json_string(trimmed, "method").unwrap_or_default();
    let id = extract_json_id(trimmed);

    // Notifications (no id) get no JSON-RPC response
    let id_str = id?;

    let response = match method.as_str() {
        "initialize" => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"vexil\",\"version\":\"{}\"}}}}}}",
            id_str, VERSION
        ),
        "ping" => format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{}}}}", id_str),
        "tools/list" => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"tools\":[\
{{\"name\":\"vexil_check\",\"description\":\"Run Vexil's sub-millisecond causal self-repair JSON oracle with verified byte-span patches.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\",\"description\":\"Inline Vexil (.vxl) source code\"}},\"path\":{{\"type\":\"string\",\"description\":\"Path to a .vxl file\"}}}}}}}},\
{{\"name\":\"vexil_run\",\"description\":\"Typecheck, compile to C11 native binary, and execute Vexil code.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"path\":{{\"type\":\"string\"}}}}}}}},\
{{\"name\":\"vexil_test\",\"description\":\"Compile and execute Vexil test blocks.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"path\":{{\"type\":\"string\"}}}}}}}},\
{{\"name\":\"vexil_verify\",\"description\":\"Run formal pre/post contract verification and counterexample search on Vexil code.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"path\":{{\"type\":\"string\"}}}}}}}},\
{{\"name\":\"vexil_grammar\",\"description\":\"Export constrained-decoding grammar for Vexil (gbnf or lark).\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"format\":{{\"type\":\"string\",\"enum\":[\"gbnf\",\"lark\"]}}}}}}}}\
]}}}}",
            id_str
        ),
        "tools/call" => {
            let tool_name = extract_json_string(trimmed, "name").unwrap_or_default();
            let (ok, text) = dispatch_tool(&tool_name, trimmed);
            format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"isError\":{}}}}}",
                id_str,
                json_escape(&text),
                if ok { "false" } else { "true" }
            )
        }
        other => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32601,\"message\":\"method not found: {}\"}}}}",
            id_str,
            json_escape(other)
        ),
    };
    Some(response)
}

pub fn run_mcp_stdio() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        match line {
            Ok(l) => {
                if let Some(resp) = handle_mcp_line(&l) {
                    let _ = writeln!(out, "{}", resp);
                    let _ = out.flush();
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list() {
        let init = handle_mcp_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
        assert!(init.contains("\"name\":\"vexil\""));
        assert!(init.contains(VERSION));

        let list = handle_mcp_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#).unwrap();
        assert!(list.contains("vexil_check"));
        assert!(list.contains("vexil_run"));
        assert!(list.contains("vexil_verify"));
    }

    #[test]
    fn mcp_check_oracle_returns_verified_patch() {
        let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"vexil_check","arguments":{"source":"fn main() -> void { print(42); }"}}}"#;
        let resp = handle_mcp_line(req).unwrap();
        assert!(resp.contains("\"isError\":true"));
        assert!(resp.contains("@[io]"));
    }

    #[test]
    fn mcp_grammar_export_works() {
        let req = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"vexil_grammar","arguments":{"format":"gbnf"}}}"#;
        let resp = handle_mcp_line(req).unwrap();
        assert!(resp.contains("\"isError\":false"));
    }
}
