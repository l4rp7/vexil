//! Zero-dependency Model Context Protocol (MCP) JSON-RPC 2.0 stdio server (`vexil mcp`).
//! Supports both NDJSON and `Content-Length` framing with strict RFC 8259 JSON parsing.

use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::{self, Command};
use std::time::{SystemTime, UNIX_EPOCH};
use vexil_ir::{optimize_module, OptPolicyMode};
use std::sync::Mutex;
use crate::mcp_v4::{handle_vexil_exec_with_mode, handle_vexil_find, SessionStore};

static V4_STORE: Mutex<Option<SessionStore>> = Mutex::new(None);


#[cfg(not(test))]
use crate::json::{parse_json, JsonValue};
#[cfg(test)]
use crate::json::{parse_json, JsonValue};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_CONTENT_LENGTH: usize = 16 * 1024 * 1024;

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

fn jsonrpc_result(id: JsonValue, result: JsonValue) -> String {
    JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".to_string())),
        ("id", id),
        ("result", result),
    ])
    .to_json_string()
}

fn jsonrpc_error(id: JsonValue, code: i64, message: &str) -> String {
    JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".to_string())),
        ("id", id),
        (
            "error",
            JsonValue::object(vec![
                ("code", JsonValue::Int(code)),
                ("message", JsonValue::Str(message.to_string())),
            ]),
        ),
    ])
    .to_json_string()
}

fn load_source_from_args(args: Option<&JsonValue>) -> Result<String, String> {
    let args = args.ok_or_else(|| "missing `arguments` object".to_string())?;
    if let Some(src) = args
        .get("source")
        .or_else(|| args.get("code"))
        .and_then(|v| v.as_str())
    {
        return Ok(src.to_string());
    }
    if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read `{}`: {}", path, e))?;
        if vexil_pkg::parse_imports(&raw).is_empty() {
            return Ok(raw);
        }
        return vexil_pkg::bundle_file(Path::new(path))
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
    let cc = if Command::new("clang").arg("--version").output().is_ok() {
        "clang"
    } else {
        "gcc"
    };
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
            (
                false,
                format!(
                    "{} compile failed:\n{}",
                    cc,
                    String::from_utf8_lossy(&out.stderr)
                ),
            )
        }
        Err(e) => {
            let _ = fs::remove_file(&bin_path);
            (false, format!("failed to invoke {}: {}", cc, e))
        }
    }
}

fn dispatch_tool(name: &str, args: Option<&JsonValue>) -> (bool, String) {
    match name {
        "vexil_check" => match load_source_from_args(args) {
            Ok(src) => {
                let (_m, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
                let json = vexil_typeck::format_oracle_json(&src, &res, &pre_errs);
                let ok = pre_errs.is_empty() && res.diagnostics.is_empty();
                (ok, json)
            }
            Err(e) => (false, e),
        },
        "vexil_run" => match load_source_from_args(args) {
            Ok(src) => run_compiled_vxl(&src, false),
            Err(e) => (false, e),
        },
        "vexil_test" => match load_source_from_args(args) {
            Ok(src) => run_compiled_vxl(&src, true),
            Err(e) => (false, e),
        },
        "vexil_verify" => match load_source_from_args(args) {
            Ok(src) => {
                let (module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
                if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                    return (false, vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
                }
                let cert_json = args
                    .and_then(|a| a.get("cert_json"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if cert_json {
                    let (reports, json) = vexil_verify::verify_with_cert_json(&module);
                    let ok = !reports.iter().any(|r| r.counterexample.is_some());
                    return (ok, json);
                }
                let reports = vexil_verify::verify_module(&module);
                let mut lines = Vec::new();
                let mut ok = true;
                for r in &reports {
                    lines.push(format!(
                        "[VERIFY] fn `{}`: tier1_div_proven={}, tier1_warnings={}, tier3_tested={}",
                        r.fn_name,
                        r.tier1_div_checks_proven,
                        r.tier1_warnings.len(),
                        r.tier3_cases_tested
                    ));
                    for w in &r.tier1_warnings {
                        lines.push(format!("  [WARN] {}", w));
                    }
                    if let Some((inputs, ret)) = &r.counterexample {
                        ok = false;
                        let kv: Vec<String> =
                            inputs.iter().map(|(k, v)| format!("\"{}\":{}", k, v)).collect();
                        lines.push(format!(
                            "  [COUNTEREXAMPLE] {{\"fn\":\"{}\",\"inputs\":{{{}}},\"returned\":{}}}",
                            r.fn_name,
                            kv.join(","),
                            ret
                        ));
                    }
                }
                (ok, lines.join("\n"))
            }
            Err(e) => (false, e),
        },
        "vexil_fmt" => {
            let raw_res = match args {
                Some(a) => {
                    if let Some(src) = a.get("source").and_then(|v| v.as_str()) {
                        Ok(src.to_string())
                    } else if let Some(path) = a.get("path").and_then(|v| v.as_str()) {
                        fs::read_to_string(path).map_err(|e| format!("failed to read `{}`: {}", path, e))
                    } else {
                        Err("missing required parameter `source` or `path`".to_string())
                    }
                }
                None => Err("missing required parameter `source` or `path`".to_string()),
            };
            match raw_res {
                Ok(src) => {
                    let wire = args.and_then(|a| a.get("wire")).and_then(|v| v.as_bool()).unwrap_or(false);
                    match vexil_parser::format_source(&src, wire) {
                        Ok(formatted) => (true, formatted),
                        Err(errs) => (
                            false,
                            errs.iter()
                                .map(|e| format!("L{}:{}: {}", e.span.line, e.span.col, e.message))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        ),
                    }
                }
                Err(e) => (false, e),
            }
        }
        "vexil_build_wasm" => match load_source_from_args(args) {
            Ok(src) => {
                let target_str = args
                    .and_then(|a| a.get("target"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("wasm");
                let target = match target_str {
                    "wasm" => vexil_codegen_wasm::WasmTarget::Standalone,
                    "wasi" => vexil_codegen_wasm::WasmTarget::Wasi,
                    other => {
                        return (
                            false,
                            format!("unknown wasm target `{}` (expected `wasm` or `wasi`)", other),
                        );
                    }
                };
                let (module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
                if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                    return (false, vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
                }
                match vexil_codegen_wasm::emit_wasm_with_target(&module, target) {
                    Ok(bytes) => {
                        let out = JsonValue::object(vec![
                            ("target", JsonValue::Str(target_str.to_string())),
                            ("bytes", JsonValue::Int(bytes.len() as i64)),
                            ("valid_header", JsonValue::Bool(bytes.starts_with(b"\0asm\x01\0\0\0"))),
                        ]);
                        (true, out.to_json_string())
                    }
                    Err(e) => (false, e.to_string()),
                }
            }
            Err(e) => (false, e),
        },
        "vexil_ui" => match load_source_from_args(args) {
            Ok(src) => match vexil_ui::compile_ui(&src) {
                Ok(ui) => {
                    let diag_vals: Vec<JsonValue> = ui
                        .diagnostics
                        .iter()
                        .map(|d| {
                            JsonValue::object(vec![
                                ("code", JsonValue::Str(d.code.clone())),
                                ("message", JsonValue::Str(d.message.clone())),
                                ("fix_hint", JsonValue::Str(d.fix_hint.clone())),
                            ])
                        })
                        .collect();
                    let ok = !ui.has_errors() && ui.oracle.collapsed_issues.is_empty();
                    let payload = JsonValue::object(vec![
                        ("ok", JsonValue::Bool(ok)),
                        ("raw_bytes", JsonValue::Int(ui.bundle.raw_bytes as i64)),
                        ("gzip_bytes", JsonValue::Int(ui.bundle.gzip_bytes as i64)),
                        ("diagnostics", JsonValue::Array(diag_vals)),
                        ("render_diff_json", JsonValue::Str(ui.oracle.render_diff_json)),
                    ]);
                    (ok, payload.to_json_string())
                }
                Err(e) => (false, e.to_string()),
            },
            Err(e) => (false, e),
        },
        "vexil_grammar" => {
            let fmt = args
                .and_then(|a| a.get("format"))
                .and_then(|v| v.as_str())
                .unwrap_or("gbnf");
            match fmt {
                "gbnf" => (true, vexil_parser::export_gbnf().to_string()),
                "lark" => (true, vexil_parser::export_lark().to_string()),
                other => (
                    false,
                    format!(
                        "unknown grammar format `{}` (expected `gbnf` or `lark`)",
                        other
                    ),
                ),
            }
        }
        "vexil_repair" => match load_source_from_args(args) {
            Ok(src) => {
                let rounds = args.and_then(|a| a.get("max_rounds")).and_then(|v| v.as_i64()).map(|n| n.max(1) as usize).unwrap_or(6);
                let val = run_vexil_repair(&src, rounds);
                let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                (ok, val.to_json_string())
            }
            Err(e) => (false, e),
        },
        "vexil_doc_json" => match load_source_from_args(args) {
            Ok(src) => run_vexil_doc_json(&src),
            Err(e) => (false, e),
        },
        "vexil_find" => {
            let q = args
                .and_then(|a| a.get("query").or_else(|| a.get("q")))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let k = args
                .and_then(|a| a.get("k"))
                .and_then(|v| v.as_i64())
                .map(|n| n.max(1) as usize)
                .unwrap_or(4);
            (true, handle_vexil_find(q, k))
        }
        "vexil_exec" => {
            let ir = args
                .and_then(|a| a.get("ir").or_else(|| a.get("flat_ir")))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let dry_run = args
                .and_then(|a| a.get("dry_run"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let compact = args
                .and_then(|a| a.get("receipt_mode"))
                .and_then(|v| v.as_str())
                .map(|m| m.eq_ignore_ascii_case("compact"))
                .unwrap_or(false);
            let mut guard = V4_STORE.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(SessionStore::default());
            }
            let out = handle_vexil_exec_with_mode(guard.as_mut().unwrap(), ir, dry_run, compact);
            let ok = !out.contains("\"ok\":false");
            (ok, out)
        },
        other => (false, format!("unknown MCP tool `{}`", other)),
    }
}


pub(crate) fn run_vexil_repair(source: &str, max_rounds: usize) -> JsonValue {
    let mut current = source.to_string();
    let mut rounds_applied: i64 = 0;
    for _ in 0..max_rounds.min(12) {
        let (_m, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&current);
        if pre_errs.is_empty() && res.diagnostics.is_empty() {
            return JsonValue::object(vec![
                ("ok", JsonValue::Bool(true)),
                ("rounds_applied", JsonValue::Int(rounds_applied)),
                ("remaining_errors", JsonValue::Int(0)),
                ("repaired_source", JsonValue::Str(current)),
            ]);
        }
        let orig_errs = res.diagnostics.len();
        let all_patches: Vec<&vexil_typeck::VerifiedPatch> = res
            .diagnostics
            .iter()
            .flat_map(|d| d.patches.iter())
            .filter(|p| p.verified_resolves_error)
            .collect();
        if let Ok((next, _count)) = vexil_typeck::apply_patches_atomic(&current, &all_patches, orig_errs) {
            current = next;
            rounds_applied += 1;
            continue;
        }
        let mut applied = false;
        'diag: for d in &res.diagnostics {
            for p in &d.patches {
                if p.verified_resolves_error && p.start <= p.end && p.end <= current.len() && current.is_char_boundary(p.start) && current.is_char_boundary(p.end) {
                    let mut next = String::with_capacity(current.len() + p.replacement.len());
                    next.push_str(&current[..p.start]);
                    next.push_str(&p.replacement);
                    next.push_str(&current[p.end..]);
                    if next != current {
                        current = next;
                        rounds_applied += 1;
                        applied = true;
                        break 'diag;
                    }
                }
            }
        }
        if !applied { break; }
    }
    let (_m, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&current);
    let rem = (pre_errs.len() + res.diagnostics.len()) as i64;
    JsonValue::object(vec![
        ("ok", JsonValue::Bool(rem == 0)),
        ("rounds_applied", JsonValue::Int(rounds_applied)),
        ("remaining_errors", JsonValue::Int(rem)),
        ("repaired_source", JsonValue::Str(current.clone())),
        ("oracle", JsonValue::Str(vexil_typeck::format_oracle_json(&current, &res, &pre_errs))),
    ])
}

fn doc_fn_json(f: &vexil_ast::FnDecl) -> JsonValue {
    let type_params = f.type_params.iter().map(|t| JsonValue::Str(t.clone())).collect();
    let params = f.params.iter().map(|p| JsonValue::object(vec![
        ("name", JsonValue::Str(p.name.clone())),
        ("type", JsonValue::Str(p.ty.display_str())),
        ("ownership", JsonValue::Str(format!("{:?}", p.ownership))),
    ])).collect();
    let effects = f.effects.iter().map(|e| JsonValue::Str(e.clone())).collect();
    let pre = f.pre_conds.iter().map(|c| JsonValue::Str(vexil_parser::fmt_expr(c, false))).collect();
    let post = f.post_conds.iter().map(|c| JsonValue::Str(vexil_parser::fmt_expr(c, false))).collect();
    JsonValue::object(vec![
        ("name", JsonValue::Str(f.name.clone())),
        ("type_params", JsonValue::Array(type_params)),
        ("params", JsonValue::Array(params)),
        ("ret", JsonValue::Str(f.ret_ty.display_str())),
        ("effects", JsonValue::Array(effects)),
        ("pre_count", JsonValue::Int(f.pre_conds.len() as i64)),
        ("post_count", JsonValue::Int(f.post_conds.len() as i64)),
        ("pre", JsonValue::Array(pre)),
        ("post", JsonValue::Array(post)),
    ])
}

pub(crate) fn run_vexil_doc_json(source: &str) -> (bool, String) {
    let (tokens, lex_errs) = vexil_lexer::tokenize(source);
    let (module, parse_errs) = vexil_parser::parse(&tokens);
    let mut funcs = Vec::new();
    let mut structs = Vec::new();
    let mut enums = Vec::new();
    let mut impls = Vec::new();
    for f in &module.functions {
        funcs.push(doc_fn_json(f));
    }
    for st in &module.structs {
        let fields = st.fields.iter().map(|fld| JsonValue::object(vec![
            ("name", JsonValue::Str(fld.name.clone())),
            ("type", JsonValue::Str(fld.ty.display_str())),
        ])).collect();
        structs.push(JsonValue::object(vec![("name", JsonValue::Str(st.name.clone())), ("fields", JsonValue::Array(fields))]));
    }
    for e in &module.enums {
        let variants = e.variants.iter().enumerate().map(|(i, v)| {
            let payload = e.variant_payloads.get(i)
                .map(|tys| tys.iter().map(|t| JsonValue::Str(t.display_str())).collect())
                .unwrap_or_default();
            JsonValue::object(vec![
                ("name", JsonValue::Str(v.clone())),
                ("payload", JsonValue::Array(payload)),
            ])
        }).collect();
        enums.push(JsonValue::object(vec![("name", JsonValue::Str(e.name.clone())), ("variants", JsonValue::Array(variants))]));
    }
    for ib in &module.impls {
        let methods = ib.methods.iter().map(|m| doc_fn_json(m)).collect();
        impls.push(JsonValue::object(vec![
            ("target", JsonValue::Str(ib.target.clone())),
            ("methods", JsonValue::Array(methods)),
        ]));
    }
    let total_errs = (lex_errs.len() + parse_errs.len()) as i64;
    let out = JsonValue::object(vec![
        ("parse_errors", JsonValue::Int(total_errs)),
        ("functions", JsonValue::Array(funcs)),
        ("structs", JsonValue::Array(structs)),
        ("enums", JsonValue::Array(enums)),
        ("impls", JsonValue::Array(impls)),
    ]);
    (total_errs == 0, out.to_json_string())
}

fn tool_schema_source_or_path() -> JsonValue {
    JsonValue::object(vec![
        ("type", JsonValue::Str("object".to_string())),
        (
            "properties",
            JsonValue::object(vec![
                (
                    "source",
                    JsonValue::object(vec![
                        ("type", JsonValue::Str("string".to_string())),
                        ("description", JsonValue::Str("Inline Vexil (.vxl) source code".to_string())),
                    ]),
                ),
                (
                    "path",
                    JsonValue::object(vec![
                        ("type", JsonValue::Str("string".to_string())),
                        ("description", JsonValue::Str("Path to a .vxl file".to_string())),
                    ]),
                ),
            ]),
        ),
    ])
}

fn scientific_tools_vec() -> Vec<JsonValue> {
    vec![
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_find".to_string())),
            ("description", JsonValue::Str("Discover Vexil v4 scientific tools by keyword/domain with unit specs and negative scopes.".to_string())),
            ("inputSchema", JsonValue::object(vec![
                ("type", JsonValue::Str("object".to_string())),
                ("properties", JsonValue::object(vec![
                    ("query", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                    ("k", JsonValue::object(vec![("type", JsonValue::Str("integer".to_string()))])),
                ])),
                ("required", JsonValue::Array(vec![JsonValue::Str("query".to_string())])),
            ])),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_exec".to_string())),
            ("description", JsonValue::Str("Execute Vexil v4 flat line IR against stateful ref: session store with compact SHA-256 receipts.".to_string())),
            ("inputSchema", JsonValue::object(vec![
                ("type", JsonValue::Str("object".to_string())),
                ("properties", JsonValue::object(vec![
                    ("ir", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                    ("dry_run", JsonValue::object(vec![("type", JsonValue::Str("boolean".to_string()))])),
                    ("receipt_mode", JsonValue::object(vec![
                        ("type", JsonValue::Str("string".to_string())),
                        ("enum", JsonValue::Array(vec![
                            JsonValue::Str("full".to_string()),
                            JsonValue::Str("compact".to_string()),
                        ])),
                    ])),
                ])),
                ("required", JsonValue::Array(vec![JsonValue::Str("ir".to_string())])),
            ])),
        ]),
    ]
}

fn tools_list_json(full_tools: bool) -> JsonValue {
    if !full_tools {
        return JsonValue::object(vec![("tools", JsonValue::Array(scientific_tools_vec()))]);
    }
    let tools = vec![
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_check".to_string())),
            ("description", JsonValue::Str("Run Vexil's sub-millisecond causal self-repair JSON oracle with verified byte-span patches.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_run".to_string())),
            ("description", JsonValue::Str("Typecheck, compile to C11 native binary, and execute Vexil code.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_test".to_string())),
            ("description", JsonValue::Str("Compile and execute Vexil test blocks.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_verify".to_string())),
            ("description", JsonValue::Str("Run formal pre/post contract verification and counterexample search on Vexil code.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_fmt".to_string())),
            ("description", JsonValue::Str("Format Vexil (.vxl) source code into canonical LL(1) style.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_build_wasm".to_string())),
            ("description", JsonValue::Str("Compile Vexil (.vxl) code to standalone WebAssembly or WASI Preview 1 binary.".to_string())),
            (
                "inputSchema",
                JsonValue::object(vec![
                    ("type", JsonValue::Str("object".to_string())),
                    (
                        "properties",
                        JsonValue::object(vec![
                            ("source", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                            ("path", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                            (
                                "target",
                                JsonValue::object(vec![
                                    ("type", JsonValue::Str("string".to_string())),
                                    ("enum", JsonValue::Array(vec![JsonValue::Str("wasm".to_string()), JsonValue::Str("wasi".to_string())])),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_ui".to_string())),
            ("description", JsonValue::Str("Compile Vexil spatial UI blocks and audit WCAG 2.2 AA contrast + 3-viewport layout.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_grammar".to_string())),
            ("description", JsonValue::Str("Export constrained-decoding grammar for Vexil (gbnf or lark).".to_string())),
            (
                "inputSchema",
                JsonValue::object(vec![
                    ("type", JsonValue::Str("object".to_string())),
                    (
                        "properties",
                        JsonValue::object(vec![(
                            "format",
                            JsonValue::object(vec![
                                ("type", JsonValue::Str("string".to_string())),
                                ("enum", JsonValue::Array(vec![JsonValue::Str("gbnf".to_string()), JsonValue::Str("lark".to_string())])),
                            ]),
                        )]),
                    ),
                ]),
            ),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_repair".to_string())),
            ("description", JsonValue::Str("Iteratively apply verified causal oracle patches to auto-repair Vexil source code.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_doc_json".to_string())),
            ("description", JsonValue::Str("Extract machine-readable JSON symbol graph from Vexil source.".to_string())),
            ("inputSchema", tool_schema_source_or_path()),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_find".to_string())),
            ("description", JsonValue::Str("Discover Vexil v4 scientific tools by keyword/domain with unit specs and negative scopes.".to_string())),
            ("inputSchema", JsonValue::object(vec![
                ("type", JsonValue::Str("object".to_string())),
                ("properties", JsonValue::object(vec![
                    ("query", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                    ("k", JsonValue::object(vec![("type", JsonValue::Str("integer".to_string()))])),
                ])),
                ("required", JsonValue::Array(vec![JsonValue::Str("query".to_string())])),
            ])),
        ]),
        JsonValue::object(vec![
            ("name", JsonValue::Str("vexil_exec".to_string())),
            ("description", JsonValue::Str("Execute Vexil v4 flat line IR against stateful ref: session store with compact SHA-256 receipts.".to_string())),
            ("inputSchema", JsonValue::object(vec![
                ("type", JsonValue::Str("object".to_string())),
                ("properties", JsonValue::object(vec![
                    ("ir", JsonValue::object(vec![("type", JsonValue::Str("string".to_string()))])),
                    ("dry_run", JsonValue::object(vec![("type", JsonValue::Str("boolean".to_string()))])),
                    ("receipt_mode", JsonValue::object(vec![
                        ("type", JsonValue::Str("string".to_string())),
                        ("enum", JsonValue::Array(vec![
                            JsonValue::Str("full".to_string()),
                            JsonValue::Str("compact".to_string()),
                        ])),
                    ])),
                ])),
                ("required", JsonValue::Array(vec![JsonValue::Str("ir".to_string())])),
            ])),
        ]),
    ];
    JsonValue::object(vec![("tools", JsonValue::Array(tools))])
}

#[allow(dead_code)]
pub fn handle_mcp_line(line: &str) -> Option<String> {
    handle_mcp_line_with_mode(line, true)
}

pub fn handle_mcp_line_with_mode(line: &str, full_tools: bool) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let req = match parse_json(trimmed) {
        Ok(v) => v,
        Err(e) => return Some(jsonrpc_error(JsonValue::Null, ERR_PARSE, &e.to_string())),
    };
    let id = req.get("id").cloned();
    let method = match req.get("method").and_then(|v| v.as_str()) {
        Some(m) => m,
        None => {
            return id.map(|req_id| jsonrpc_error(req_id, ERR_INVALID_REQUEST, "missing `method` field"));
        }
    };
    let req_id = id?;
    let params = req.get("params");

    let resp = match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");
            let negotiated = match requested {
                "2025-06-18" | "2025-03-26" | "2024-11-05" => requested,
                _ => "2024-11-05",
            };
            jsonrpc_result(
                req_id,
                JsonValue::object(vec![
                    ("protocolVersion", JsonValue::Str(negotiated.to_string())),
                    ("capabilities", JsonValue::object(vec![("tools", JsonValue::object(vec![]))])),
                    (
                        "serverInfo",
                        JsonValue::object(vec![
                            ("name", JsonValue::Str("vexil".to_string())),
                            ("version", JsonValue::Str(VERSION.to_string())),
                        ]),
                    ),
                ]),
            )
        }
        "ping" => jsonrpc_result(req_id, JsonValue::object(vec![])),
        "tools/list" => jsonrpc_result(req_id, tools_list_json(full_tools)),
        "tools/call" => {
            let p = match params {
                Some(v) => v,
                None => {
                    return Some(jsonrpc_error(req_id, ERR_INVALID_PARAMS, "missing params"));
                }
            };
            let tool_name = match p.get("name").and_then(|v| v.as_str()) {
                Some(n) => n,
                None => {
                    return Some(jsonrpc_error(req_id, ERR_INVALID_PARAMS, "missing tool `name`"));
                }
            };
            let args = p.get("arguments");
            let (ok, text) = if !full_tools && tool_name != "vexil_find" && tool_name != "vexil_exec" {
                (false, format!("tool `{}` requires `vexil mcp --full-tools` (default MCP mode exposes only `vexil_find` and `vexil_exec`)", tool_name))
            } else {
                dispatch_tool(tool_name, args)
            };
            jsonrpc_result(
                req_id,
                JsonValue::object(vec![
                    (
                        "content",
                        JsonValue::Array(vec![JsonValue::object(vec![
                            ("type", JsonValue::Str("text".to_string())),
                            ("text", JsonValue::Str(text)),
                        ])]),
                    ),
                    ("isError", JsonValue::Bool(!ok)),
                ]),
            )
        }
        other => jsonrpc_error(req_id, ERR_METHOD_NOT_FOUND, &format!("method not found: {}", other)),
    };
    Some(resp)
}

#[allow(dead_code)]
pub fn run_mcp_stdio() {
    run_mcp_stdio_with_mode(false);
}

pub fn run_mcp_stdio_with_mode(full_tools: bool) {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut out = stdout.lock();

    loop {
        let mut first_line = String::new();
        match reader.read_line(&mut first_line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = first_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(len_str) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let content_len = match len_str.trim().parse::<usize>() {
                Ok(n) if n <= MAX_CONTENT_LENGTH => n,
                _ => {
                    let err = jsonrpc_error(JsonValue::Null, ERR_INVALID_REQUEST, "invalid or oversized Content-Length");
                    let frame = format!("Content-Length: {}\r\n\r\n{}", err.len(), err);
                    let _ = out.write_all(frame.as_bytes());
                    let _ = out.flush();
                    break;
                }
            };
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; content_len];
            if reader.read_exact(&mut buf).is_err() {
                break;
            }
            let payload = String::from_utf8_lossy(&buf);
            if let Some(resp) = handle_mcp_line_with_mode(&payload, full_tools) {
                let frame = format!("Content-Length: {}\r\n\r\n{}", resp.len(), resp);
                let _ = out.write_all(frame.as_bytes());
                let _ = out.flush();
            }
        } else if let Some(resp) = handle_mcp_line_with_mode(trimmed, full_tools) {
            let _ = writeln!(out, "{}", resp);
            let _ = out.flush();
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
        assert!(list.contains("vexil_fmt"));
        assert!(list.contains("vexil_build_wasm"));
        assert!(list.contains("vexil_ui"));
    }

    #[test]
    fn mcp_check_oracle_returns_verified_patch() {
        let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"vexil_check","arguments":{"source":"fn main() -> void { print(42); }"}}}"#;
        let resp = handle_mcp_line(req).unwrap();
        assert!(resp.contains("\"isError\":true"));
        assert!(resp.contains("@[io]"));
    }

    #[test]
    fn mcp_malformed_json_returns_parse_error_and_string_key_not_hijacked() {
        let bad = handle_mcp_line("{broken").unwrap();
        assert!(bad.contains("-32700"));

        // String literal containing `"name":"evil"` must not hijack `tools/call`
        let req = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"arguments":{"source":"fn main() -> int { let s = \"\\\"name\\\":\\\"evil\\\"\"; return 0; }"},"name":"vexil_check"}}"#;
        let resp = handle_mcp_line(req).unwrap();
        assert!(resp.contains("\"isError\":false"));
    }

    #[test]
    fn mcp_fmt_wasm_ui_and_grammar_work() {
        let fmt_req = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"vexil_fmt","arguments":{"source":"fn main()->int{return 0;}"}}}"#;
        assert!(handle_mcp_line(fmt_req).unwrap().contains("\"isError\":false"));

        let wasm_req = r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"vexil_build_wasm","arguments":{"source":"fn add(a: int, b: int) -> int { return a + b; }","target":"wasm"}}}"#;
        assert!(handle_mcp_line(wasm_req).unwrap().contains("\"isError\":false"));

        let ui_req = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"vexil_ui","arguments":{"source":"ui Card { box(bg: #000000, fg: #FFFFFF, w: 300px) { txt(label: \"Hi\") } }"}}}"#;
        assert!(handle_mcp_line(ui_req).unwrap().contains("\"isError\":false"));

        let g_req = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"vexil_grammar","arguments":{"format":"gbnf"}}}"#;
        assert!(handle_mcp_line(g_req).unwrap().contains("\"isError\":false"));
    }

    #[test]
    fn b01_e2e_c11_and_wasm_place_assign_impl_methods() {
        let src = r#"
type Vec2 { x: int; y: int; }
impl Vec2 {
    fn sum(self, bonus: int) -> int {
        return self.x + self.y + bonus;
    }
}
fn main() @[io] -> int {
    mut v = new Vec2 { x: 3, y: 4 };
    v.x = 10;
    mut xs = [1, 2, 3];
    xs[2] = v.sum(5);
    println(int_to_str(xs[2]));
    return 0;
}
"#;
        let (ok, out) = run_compiled_vxl(src, false);
        assert!(ok, "C11 run failed: {}", out);
        assert_eq!(out.trim(), "19");
        let (m, res, pre) = vexil_typeck::check_with_speculative_patches(src);
        assert!(pre.is_empty() && res.diagnostics.is_empty());
        let wasm = vexil_codegen_wasm::emit_wasm_wasi(&m).expect("wasi emit");
        vexil_codegen_wasm::validate_wasm_binary(&wasm).expect("wasi valid");
    }


    #[test]
    fn b02_e2e_c11_and_wasm_algebraic_enum_payloads() {
        let src = r#"
type Pt { x: int; y: int; }
enum Shape { Circle(int), Rect(int, int), At(Pt), Unit }

impl Shape {
    fn score(self) -> int {
        match self {
            Shape::Circle(r) => { return r * r * 3; }
            Shape::Rect(w, h) => { return w * h; }
            Shape::At(p) => { return p.x + p.y; }
            Shape::Unit => { return 0; }
        }
    }
}

fn main() -> int @[io] {
    let c = Shape::Circle(5);
    let r = Shape::Rect(3, 4);
    let a = Shape::At(new Pt { x: 10, y: 20 });
    let u = Shape::Unit;
    let total = c.score() + r.score() + a.score() + u.score();
    println(int_to_str(total));
    return 0;
}
"#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex errors: {:?}", lerrs);
        let (mut m, perrs) = vexil_parser::parse(&toks);
        assert!(perrs.is_empty(), "parse errors: {:?}", perrs);
        let ck = vexil_typeck::check_module(&m);
        assert!(ck.diagnostics.is_empty(), "typeck errors: {:?}", ck.diagnostics);
        vexil_typeck::desugar_impls_and_methods(&mut m);
        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);

        // 1. C11 compile & run with -Wall -Wextra -Werror
        let c_code = vexil_codegen_c::emit_c(&m, &decs, false);
        let pid = std::process::id();
        let c_path = std::env::temp_dir().join(format!("vxl_b02_{}.c", pid));
        let bin_path = std::env::temp_dir().join(format!("vxl_b02_{}", pid));
        std::fs::write(&c_path, &c_code).unwrap();
        let comp = std::process::Command::new("gcc")
            .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-o"])
            .arg(&bin_path)
            .arg(&c_path)
            .arg("-lm")
            .output()
            .expect("gcc");
        assert!(comp.status.success(), "gcc failed:\n{}\nC:\n{}", String::from_utf8_lossy(&comp.stderr), c_code);
        let run_c = std::process::Command::new(&bin_path).output().expect("run c");
        assert!(run_c.status.success());
        let out_c = String::from_utf8_lossy(&run_c.stdout).trim().to_string();
        assert_eq!(out_c, "117", "expected 75 + 12 + 30 + 0 = 117");
        let _ = std::fs::remove_file(&c_path);
        let _ = std::fs::remove_file(&bin_path);

        // 2. WASM/WASI compile, validate, and run with Node WASI
        let w_bytes = vexil_codegen_wasm::emit_wasm_with_target(&m, vexil_codegen_wasm::WasmTarget::Wasi)
            .expect("wasm emit failed");
        let wasm_path = std::env::temp_dir().join(format!("vxl_b02_{}.wasm", pid));
        let js_path = std::env::temp_dir().join(format!("vxl_b02_{}.mjs", pid));
        std::fs::write(&wasm_path, &w_bytes).unwrap();
        let js = format!(
            "import fs from 'fs'; import {{ WASI }} from 'wasi';\nconst wasi = new WASI({{ version: 'preview1', args: [], env: {{}} }});\nconst mod = await WebAssembly.compile(fs.readFileSync({:?}));\nconst inst = await WebAssembly.instantiate(mod, {{ wasi_snapshot_preview1: wasi.wasiImport }});\nwasi.start(inst);\n",
            wasm_path.to_string_lossy()
        );
        std::fs::write(&js_path, js).unwrap();
        let run_w = std::process::Command::new("node").arg(&js_path).output().expect("node wasi");
        assert!(run_w.status.success(), "node wasi failed: {}", String::from_utf8_lossy(&run_w.stderr));
        let out_w = String::from_utf8_lossy(&run_w.stdout).trim().to_string();
        assert_eq!(out_w, out_c, "C11 vs WASI stdout mismatch");
        let _ = std::fs::remove_file(&wasm_path);
        let _ = std::fs::remove_file(&js_path);

        // 3. Negative typeck checks (arity + type mismatch)
        let bad_src = r#"
enum E { A(int), B }
fn main() -> int {
    let x = E::A("wrong");
    let y = E::A(1, 2);
    match x {
        E::A(a, b) => { return 1; }
        E::B => { return 0; }
    }
    return 0;
}
"#;
        let (bt, _) = vexil_lexer::tokenize(bad_src);
        let (bm, _) = vexil_parser::parse(&bt);
        let bck = vexil_typeck::check_module(&bm);
        assert!(bck.diagnostics.iter().any(|d| d.code == "VXL-T012"), "expected VXL-T012: {:?}", bck.diagnostics);
        assert!(bck.diagnostics.iter().filter(|d| d.code == "VXL-T011").count() >= 2, "expected 2x VXL-T011: {:?}", bck.diagnostics);
    }


    #[test]
    fn b03a_e2e_c11_and_wasm_generics_and_bitwise() {
        let src = r#"
type Pair { a: int; b: int; }

fn id[T](x: T) -> T {
    return x;
}

fn pick_first[A, B](x: A, y: B) -> A {
    return x;
}

fn main() -> int @[io] {
    let n = id(42);
    let p = id(new Pair { a: 10, b: 20 });
    let s = pick_first("ok", 99);
    let bits = ((240 & 60) | (1 << 4)) ^ ((~0) & 7);
    let shifted = (1 << 66) + (32 >> 2);
    let total = n + p.a + p.b + bits + shifted;
    println(s);
    println(int_to_str(total));
    return 0;
}
"#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex errors: {:?}", lerrs);
        let (mut m, perrs) = vexil_parser::parse(&toks);
        assert!(perrs.is_empty(), "parse errors: {:?}", perrs);
        let ck = vexil_typeck::check_module(&m);
        assert!(ck.diagnostics.is_empty(), "typeck errors: {:?}", ck.diagnostics);
        vexil_typeck::desugar_impls_and_methods(&mut m);
        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);

        // 1. C11 compile & run with -Wall -Wextra -Werror
        let c_code = vexil_codegen_c::emit_c(&m, &decs, false);
        let pid = std::process::id();
        let c_path = std::env::temp_dir().join(format!("vxl_b03a_{}.c", pid));
        let bin_path = std::env::temp_dir().join(format!("vxl_b03a_{}", pid));
        std::fs::write(&c_path, &c_code).unwrap();
        let comp = std::process::Command::new("gcc")
            .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-o"])
            .arg(&bin_path)
            .arg(&c_path)
            .arg("-lm")
            .output()
            .expect("gcc");
        assert!(comp.status.success(), "gcc failed:\n{}\nC:\n{}", String::from_utf8_lossy(&comp.stderr), c_code);
        let run_c = std::process::Command::new(&bin_path).output().expect("run c");
        assert!(run_c.status.success());
        let out_c = String::from_utf8_lossy(&run_c.stdout).trim().to_string();
        // bits = ((48 | 16) ^ 7) = 48 ^ 7 = 55; shifted = (1 << 2) + 8 = 12; total = 42 + 10 + 20 + 55 + 12 = 139
        assert_eq!(out_c, "ok\n139", "unexpected C11 output: {}", out_c);
        let _ = std::fs::remove_file(&c_path);
        let _ = std::fs::remove_file(&bin_path);

        // 2. WASM/WASI compile, validate, and run with Node WASI
        let w_bytes = vexil_codegen_wasm::emit_wasm_with_target(&m, vexil_codegen_wasm::WasmTarget::Wasi)
            .expect("wasm emit failed");
        let wasm_path = std::env::temp_dir().join(format!("vxl_b03a_{}.wasm", pid));
        let js_path = std::env::temp_dir().join(format!("vxl_b03a_{}.mjs", pid));
        std::fs::write(&wasm_path, &w_bytes).unwrap();
        let js = format!(
            "import fs from 'fs'; import {{ WASI }} from 'wasi';\nconst wasi = new WASI({{ version: 'preview1', args: [], env: {{}} }});\nconst mod = await WebAssembly.compile(fs.readFileSync({:?}));\nconst inst = await WebAssembly.instantiate(mod, {{ wasi_snapshot_preview1: wasi.wasiImport }});\nwasi.start(inst);\n",
            wasm_path.to_string_lossy()
        );
        std::fs::write(&js_path, js).unwrap();
        let run_w = std::process::Command::new("node").arg(&js_path).output().expect("node wasi");
        assert!(run_w.status.success(), "node wasi failed: {}", String::from_utf8_lossy(&run_w.stderr));
        let out_w = String::from_utf8_lossy(&run_w.stdout).trim().to_string();
        assert_eq!(out_w, out_c, "C11 vs WASI stdout mismatch");
        let _ = std::fs::remove_file(&wasm_path);
        let _ = std::fs::remove_file(&js_path);
    }

    #[test]
    fn w12_e2e_c11_asan_wasm_hof_and_fixes() {
        // 1. Verify W11 payload-enum == rejection (VXL-T009)
        let bad_eq = r#"
enum Boxed { Val(int), Empty }
fn main() -> int {
    let a = Boxed::Val(1);
    let b = Boxed::Val(1);
    if a == b { return 1; }
    return 0;
}
"#;
        let (t1, l1) = vexil_lexer::tokenize(bad_eq);
        assert!(l1.is_empty());
        let (m1, p1) = vexil_parser::parse(&t1);
        assert!(p1.is_empty());
        let c1 = vexil_typeck::check_module(&m1);
        assert!(c1.diagnostics.iter().any(|e| e.code == "VXL-T009"), "expected VXL-T009 on payload enum ==, got: {:?}", c1.diagnostics);

        // 2. Verify standalone closure rejection (VXL-T020)
        let bad_clo = "fn main() -> int { let f = |x| x + 1; return 0; }";
        let (t2, _) = vexil_lexer::tokenize(bad_clo);
        let (m2, _) = vexil_parser::parse(&t2);
        let c2 = vexil_typeck::check_module(&m2);
        assert!(c2.diagnostics.iter().any(|e| e.code == "VXL-T020"), "expected VXL-T020 on standalone closure, got: {:?}", c2.diagnostics);

        // 3. Full E2E C11 (ASan+UBSan) + WASM/WASI parity for [B03b] HOFs + [F08] non-Po2 list stress + generics + impl methods
        let src = r#"
type Pt { x: int; y: int; }
impl Pt {
    fn norm(self) -> int { return self.x * self.x + self.y * self.y; }
}
fn id[T](x: T) -> T { return x; }

fn main() @[io] -> int {
    let xs = [1, 2, 3, 4, 5];
    let doubled = list_map(xs, |x| id(x) * 2);
    let big = list_filter(doubled, |y| y > 4);
    let total = list_reduce(big, 0, |acc, v| acc + v);
    let nested = list_reduce(list_filter(list_map(xs, |x| x + 1), |y| y % 2 == 0), 10, |a, b| a + b);

    let pts = [new Pt { x: 3, y: 4 }, new Pt { x: 5, y: 12 }];
    let norms = list_map(pts, |p| p.norm());
    let norm_sum = list_reduce(norms, 0, |a, b| a + b);

    // [F08] CRITICAL non-Po2 ListLit (len=3 -> 24B) push + 32B alloc stress
    mut non_po2 = [10, 20, 30];
    non_po2 = list_push(non_po2, 40);
    let sentinel = [100, 200, 300, 400];
    let po2_check = non_po2[0] + non_po2[3] + sentinel[0] + sentinel[3];

    println(int_to_str(total));
    println(int_to_str(nested));
    println(int_to_str(norm_sum));
    println(int_to_str(po2_check));
    return 0;
}
"#;
        // Formatter round-trip check for generic fn + closure
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex errors: {:?}", lerrs);
        let (mut m, perrs) = vexil_parser::parse(&toks);
        assert!(perrs.is_empty(), "parse errors: {:?}", perrs);
        let formatted = vexil_parser::format_module(&m, false);
        assert!(formatted.contains("fn id[T]"), "formatter dropped type_params: {}", formatted);
        assert!(formatted.contains("|x|"), "formatter dropped closure: {}", formatted);

        let chk = vexil_typeck::check_module(&m);
        assert!(chk.diagnostics.is_empty(), "typeck errors: {:?}", chk.diagnostics);
        vexil_typeck::desugar_impls_and_methods(&mut m);

        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);
        let c_code = vexil_codegen_c::emit_c(&m, &decs, false);
        let dir = std::env::temp_dir().join("vexil_w12_test");
        let _ = std::fs::create_dir_all(&dir);
        let c_path = dir.join("w12.c");
        let bin_path = dir.join("w12_bin");
        std::fs::write(&c_path, &c_code).unwrap();
        let cc = std::process::Command::new("gcc")
            .args(&["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined", c_path.to_str().unwrap(), "-o", bin_path.to_str().unwrap(), "-lm"])
            .output()
            .expect("gcc failed");
        assert!(cc.status.success(), "gcc ASan+UBSan failed:
{}", String::from_utf8_lossy(&cc.stderr));
        let run = std::process::Command::new(&bin_path).output().expect("run c bin");
        assert!(run.status.success(), "c bin ASan/UBSan failed:
{}", String::from_utf8_lossy(&run.stderr));
        let c_out = String::from_utf8_lossy(&run.stdout).to_string();
        // total = 6+8+10 = 24; nested = 10 + (2+4+6) = 22; norm_sum = 25 + 169 = 194; po2_check = 10+40+100+400 = 550
        assert_eq!(c_out, "24
22
194
550
");

        let wasm = vexil_codegen_wasm::emit_wasm_with_target(&m, vexil_codegen_wasm::WasmTarget::Wasi).expect("emit_wasm_wasi");
        let wasm_path = dir.join("w12.wasm");
        let runner = dir.join("run_w12.mjs");
        std::fs::write(&wasm_path, &wasm).unwrap();
        std::fs::write(&runner, format!(
            "import fs from 'fs'; import {{ WASI }} from 'wasi';
const wasi = new WASI({{ version: 'preview1' }});
const mod = await WebAssembly.compile(fs.readFileSync({:?}));
const inst = await WebAssembly.instantiate(mod, {{ wasi_snapshot_preview1: wasi.wasiImport }});
wasi.start(inst);
",
            wasm_path.to_str().unwrap()
        )).unwrap();
        let node = std::process::Command::new("node").arg(&runner).output().expect("node wasi");
        assert!(node.status.success(), "WASI failed:
{}", String::from_utf8_lossy(&node.stderr));
        let wasi_out = String::from_utf8_lossy(&node.stdout).to_string();
        assert_eq!(wasi_out, c_out, "WASM/WASI vs C11 parity mismatch for W12");
    }

    #[test]
    fn w13_proof_cert_soundness_and_atomic_multi_hunk_repair() {
        // 1. Proved contract JSON certificate + tamper-evident FNV-1a cert_hash
        let ok_src = "fn safe_div(x: int) -> int pre(x >= 1) post(result >= 0) { return 10 / x; }";
        let (toks, _) = vexil_lexer::tokenize(ok_src);
        let (m, _) = vexil_parser::parse(&toks);
        let (reps, cert_json) = vexil_verify::verify_with_cert_json(&m);
        assert_eq!(reps.len(), 1);
        assert_eq!(reps[0].tier1_div_checks_proven, 1);
        assert!(reps[0].counterexample.is_none());
        assert!(cert_json.contains("\"schema\":\"vexil.proof_cert.v1\""));
        assert!(cert_json.contains("\"status\":\"proven\""));
        assert!(vexil_verify::verify_cert_integrity(&cert_json), "valid cert rejected: {}", cert_json);
        // Flip 1 byte inside payload -> integrity check MUST fail
        let tampered = cert_json.replacen("safe_div", "safe_diX", 1);
        assert!(!vexil_verify::verify_cert_integrity(&tampered), "tampered cert must be rejected");

        // 2. Soundness: loop-mutated divisor MUST NOT be falsely proven safe
        let loop_src = "fn loop_div(n: int) -> int { mut x = 1; mut i = 0; while i < n { let y = 10 / x; x = 0; i = i + 1; } return 0; }";
        let (t2, _) = vexil_lexer::tokenize(loop_src);
        let (m2, _) = vexil_parser::parse(&t2);
        let r2 = vexil_verify::verify_module(&m2);
        assert_eq!(r2[0].tier1_div_checks_proven, 0, "loop-mutated divisor falsely proven!");
        assert!(!r2[0].tier1_warnings.is_empty(), "expected warning on loop-mutated divisor");

        // 3. Disproved contract emits disproven status & counterexample
        let bad_post = "fn bad(x: int) -> int post(result >= 0) { return x; }";
        let (t3, _) = vexil_lexer::tokenize(bad_post);
        let (m3, _) = vexil_parser::parse(&t3);
        let (r3, cert3) = vexil_verify::verify_with_cert_json(&m3);
        assert!(r3[0].counterexample.is_some());
        assert!(cert3.contains("\"status\":\"disproven\""));
        assert!(vexil_verify::verify_cert_integrity(&cert3));

        // 4. Multi-hunk atomic repair: fix missing `mut` AND missing `@[io]` in 1 atomic round!
        let broken = "fn main() -> int { let x = 1; x = 2; println(\"hi\"); return x; }";
        let rep_json = run_vexil_repair(broken, 5);
        let rep_str = rep_json.to_json_string();
        assert!(rep_str.contains("\"ok\":true"), "multi-hunk repair failed: {}", rep_str);
        assert!(rep_str.contains("\"rounds_applied\":1"), "expected 1 atomic round, got: {}", rep_str);
        assert!(rep_str.contains("mut x") && rep_str.contains("@[io]"), "missing fixes: {}", rep_str);

        // 5. Monotonic rollback gate: bogus patch that introduces parse errors MUST fail & rollback
        let bogus = vexil_typeck::VerifiedPatch {
            start: 0,
            end: 2,
            replacement: "???".into(),
            description: "bogus".into(),
            verified_resolves_error: true,
        };
        assert!(vexil_typeck::apply_patches_atomic(broken, &[&bogus], 2).is_err());
    }

    #[test]
    fn w14_e2e_wasi_clock_args_env_parity() {
        let src = r#"
fn main() @[io, clock] -> int {
    let t = now_ms();
    if t >= 0 { println("clk=ok"); }
    let ac = arg_count();
    println(int_to_str(ac));
    match arg_get(1) {
        Some(a) => println(a);
        None => println("noarg");
    }
    match env_get("VXL_W14") {
        Some(v) => println(v);
        None => println("noenv");
    }
    match env_get("VXL_MISSING_KEY") {
        Some(v) => println(v);
        None => println("missing=ok");
    }
    return 0;
}
"#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex: {:?}", lerrs);
        let (mut m, perrs) = vexil_parser::parse(&toks);
        assert!(perrs.is_empty(), "parse: {:?}", perrs);
        let ck = vexil_typeck::check_module(&m);
        assert!(ck.diagnostics.is_empty(), "typeck: {:?}", ck.diagnostics);
        vexil_typeck::desugar_impls_and_methods(&mut m);
        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);

        // 1. C11 ASan+UBSan
        let c_code = vexil_codegen_c::emit_c(&m, &decs, false);
        let dir = std::env::temp_dir().join("vexil_w14_test");
        let _ = std::fs::create_dir_all(&dir);
        let c_path = dir.join("w14.c");
        let bin_path = dir.join("w14_bin");
        std::fs::write(&c_path, &c_code).unwrap();
        let cc = std::process::Command::new("gcc")
            .args(&["-std=gnu11", "-O2", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined", c_path.to_str().unwrap(), "-o", bin_path.to_str().unwrap(), "-lm"])
            .output()
            .expect("gcc");
        assert!(cc.status.success(), "gcc failed:\n{}", String::from_utf8_lossy(&cc.stderr));
        let run_c = std::process::Command::new(&bin_path)
            .arg("hello_w14")
            .env("VXL_W14", "vexil_goated")
            .output()
            .expect("run c");
        assert!(run_c.status.success(), "c run failed:\n{}", String::from_utf8_lossy(&run_c.stderr));
        let c_out = String::from_utf8_lossy(&run_c.stdout).to_string();
        assert_eq!(c_out, "clk=ok\n2\nhello_w14\nvexil_goated\nmissing=ok\n");

        // 2. WASI Preview 1 (Node 18) parity
        let wasm = vexil_codegen_wasm::emit_wasm_with_target(&m, vexil_codegen_wasm::WasmTarget::Wasi)
            .expect("emit_wasm_wasi");
        let wasm_path = dir.join("w14.wasm");
        let runner = dir.join("run_w14.mjs");
        std::fs::write(&wasm_path, &wasm).unwrap();
        std::fs::write(&runner, format!(
            "import fs from 'fs'; import {{ WASI }} from 'wasi';\nconst wasi = new WASI({{ version: 'preview1', args: ['w14.wasm', 'hello_w14'], env: {{ VXL_W14: 'vexil_goated' }} }});\nconst mod = await WebAssembly.compile(fs.readFileSync({:?}));\nconst inst = await WebAssembly.instantiate(mod, {{ wasi_snapshot_preview1: wasi.wasiImport }});\nwasi.start(inst);\n",
            wasm_path.to_str().unwrap()
        )).unwrap();
        let run_w = std::process::Command::new("node").arg(&runner).output().expect("node wasi");
        assert!(run_w.status.success(), "WASI failed:\n{}", String::from_utf8_lossy(&run_w.stderr));
        let w_out = String::from_utf8_lossy(&run_w.stdout).to_string();
        assert_eq!(w_out, c_out, "WASI vs C11 mismatch for W14");
    }

    #[test]
    fn w15_ir_inline_unroll_and_repl_parity() {
        let src = r#"
fn sq(x: int) -> int { return x * x; }
fn fact(n: int) -> int { if n <= 1 { return 1; } return n * fact(n - 1); }
fn main() -> int {
    mut s = 0;
    for i in 0..8 {
        s = s + sq(i);
    }
    return s + fact(4);
}
"#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty());
        let (mut m, perrs) = vexil_parser::parse(&toks);
        assert!(perrs.is_empty());
        let ck = vexil_typeck::check_module(&m);
        assert!(ck.diagnostics.is_empty(), "{:?}", ck.diagnostics);

        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);
        let sq = decs.iter().find(|d| d.fn_name == "sq").unwrap();
        let fact = decs.iter().find(|d| d.fn_name == "fact").unwrap();
        assert!(sq.inline_hint);
        assert!(!fact.inline_hint);

        let c_src = vexil_codegen_c::emit_c(&m, &decs, false);
        assert!(c_src.contains("VXL_INLINE") && c_src.contains("vxl_sq("));
        assert!(c_src.contains("GCC unroll 16"));

        let dir = std::env::temp_dir().join("vexil_w15_test");
        let _ = std::fs::create_dir_all(&dir);
        let (c_path, bin) = (dir.join("w15.c"), dir.join("w15_bin"));
        std::fs::write(&c_path, &c_src).unwrap();
        let st = std::process::Command::new("gcc")
            .args(["-std=gnu11", "-O2", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined"])
            .arg(&c_path).arg("-o").arg(&bin).status().unwrap();
        assert!(st.success());

        let mut repl = vexil_repl::ReplSession::new();
        for (expr, want) in [
            ("now_ms() >= 0", "true"),
            ("is_some(env_get(\"PATH\"))", "true"),
            ("is_none(env_get(\"VXL_NO_SUCH_VAR\"))", "true"),
            ("~0 == -1", "true"),
            ("1 << 66 == 4", "true"),
            ("len(list_push([1, 2], 3)) == 3", "true"),
        ] {
            let out = repl.eval_line(expr);
            assert_eq!(out.kind, vexil_repl::ReplOutputKind::Value, "{}: {:?}", expr, out);
            assert!(out.text.contains(want), "{} -> {}", expr, out.text);
        }
    }


    #[test]
    fn w16_doc_json_v2_and_repair_noop_filter() {
        let src = r#"
enum Msg {
    Data(int, str),
    Ping,
}
type BoxVal { val: int; }
impl BoxVal {
    fn get(self) -> int { return self.val; }
}
fn id[T](x: T) @[io, clock] -> T pre(true) post(true) {
    return x;
}
fn main() -> int { return 0; }
"#;
        let (ok, json) = run_vexil_doc_json(src);
        assert!(ok, "doc json failed: {}", json);
        assert!(json.contains("\"type_params\":[\"T\"]"), "missing type_params: {}", json);
        assert!(json.contains("\"payload\":[\"int\",\"str\"]"), "missing enum payload: {}", json);
        assert!(json.contains("\"impls\":[{\"target\":\"BoxVal\""), "missing impls: {}", json);
        assert!(json.contains("\"pre\":[\"true\"]"), "missing pre expr: {}", json);
        assert!(json.contains("\"effects\":[\"io\",\"clock\"]"), "missing effects: {}", json);

        // Verify repair dry-run returns ok=true with 0 remaining errors on clean source
        let rep = run_vexil_repair(src, 3);
        assert_eq!(rep.get("ok").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(rep.get("remaining_errors").and_then(|v| v.as_i64()), Some(0));
    }

    #[test]
    fn w19_fuzzer_25000_inputs_no_panic() {
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let alphabet: &[&str] = &[
            "fn ", "let ", "mut ", "if ", "else ", "match ", "enum ", "type ", "impl ",
            "pre(", "post(", "@[io]", "=> ", "|x| ", "return ", "for ", "in ", "0..8",
            "(", ")", "[", "]", "{", "}", ",", ";", ":", "+", "-", "*", "/", "<<", ">>",
            "&", "|", "^", "~", "&&", "||", "==", "!=", "<=", ">=", "\"abc", "/*unclosed",
            "9223372036854775807", "-9223372036854775808", "1e9999", "T", "x", "A(int)",
            "\n", " ", "é", "Ω", "\0",
        ];
        for i in 0..25_000usize {
            let mut src = String::with_capacity(96);
            if i % 500 == 0 {
                // Deep nesting stress (up to 160 levels)
                let d = 160;
                for _ in 0..d { src.push('('); }
                src.push('1');
                for _ in 0..d { src.push(')'); }
            } else {
                let len = (next() % 18 + 1) as usize;
                for _ in 0..len {
                    let tok = alphabet[(next() as usize) % alphabet.len()];
                    src.push_str(tok);
                }
            }
            let (toks, _) = vexil_lexer::tokenize(&src);
            let (module, _) = vexil_parser::parse(&toks);
            let _ = vexil_typeck::check_module(&module);
        }
    }

    #[test]
    fn w4_v21_math_mocks_bytes_fb_c11_asan() {
        let src = r#"
fn main() @[io, clock, fs] -> int {
    clock_mock_set(42000);
    let t = now_ms();
    let _mr = fs_mock_register("virtual://cfg.txt", "hello-mock");
    mut mocked = "fail";
    match fs_read("virtual://cfg.txt") {
        Ok(v) => { mocked = v; }
        Err(_) => { mocked = "err"; }
    }
    let s = float_to_int(sqrt(81.0) + floor(3.9) + ceil(1.1) + fabs(-2.0) + fmin(5.0, 2.0) + fmax(1.0, 4.0) + pow(2.0, 3.0));
    let trig = float_to_int(floor((sin(0.0) + cos(0.0)) * 100.0 + 0.5));
    let fb = fb_alloc(2, 2);
    fb_set_px(fb, 0, 255);
    let px0 = fb_get_px(fb, 0);
    let ppm_n = fb_write_ppm("/tmp/w4_test.ppm", fb, 2, 2);
    let bin_n = fs_write_bytes("/tmp/w4_test.bin", [82, 73, 70, 70, 0, 255]);
    println(int_to_str(t));
    println(mocked);
    println(int_to_str(s));
    println(int_to_str(trig));
    println(int_to_str(px0));
    println(int_to_str(ppm_n));
    println(int_to_str(bin_n));
    return 0;
}
"#;
        let (toks, lex_e) = vexil_lexer::tokenize(src);
        assert!(lex_e.is_empty(), "lex errs: {:?}", lex_e);
        let (mut m, parse_e) = vexil_parser::parse(&toks);
        assert!(parse_e.is_empty(), "parse errs: {:?}", parse_e);
        let res = vexil_typeck::check_module(&m);
        assert!(res.diagnostics.is_empty(), "typeck errs: {:?}", res.diagnostics);
        let decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);
        let c_src = vexil_codegen_c::emit_c(&m, &decs, false);
        let c_path = "/tmp/w4_v21_test.c";
        let bin_path = "/tmp/w4_v21_test.asan";
        std::fs::write(c_path, &c_src).unwrap();
        let st = std::process::Command::new("gcc")
            .args(&["-std=c11", "-O1", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined", c_path, "-o", bin_path, "-lm"])
            .status()
            .unwrap();
        assert!(st.success(), "gcc ASan+UBSan failed");
        let out = std::process::Command::new(bin_path).output().unwrap();
        assert!(out.status.success(), "asan run failed: {}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines, vec!["42000", "hello-mock", "30", "100", "255", "23", "6"]);
        let raw_bin = std::fs::read("/tmp/w4_test.bin").unwrap();
        assert_eq!(raw_bin, vec![82u8, 73, 70, 70, 0, 255]);
        let raw_ppm = std::fs::read("/tmp/w4_test.ppm").unwrap();
        assert!(raw_ppm.starts_with(b"P6\n2 2\n255\n"));
        assert_eq!(raw_ppm.len(), 23);
    }

    #[test]
    fn w5_v21_wasm_math_fb_and_repl_parity() {
        let code = r#"
fn render_demo(w: int, h: int, angle: float) -> int {
    let fb: int = fb_alloc(w, h);
    let s: float = sin(angle);
    let c: float = cos(angle);
    let r: int = float_to_int(floor(fabs(s) * 255.0 + 0.5));
    let g: int = float_to_int(ceil(fmin(fmax(c, 0.0), 1.0) * 100.0));
    let b: int = float_to_int(sqrt(625.0));
    let rgba: int = 4278190080 + b * 65536 + g * 256 + r;
    fb_set_px(fb, 0, rgba);
    fb_set_px(fb, 1, 4294901760);
    return fb;
}
fn read_px(fb: int, idx: int) -> int {
    return fb_get_px(fb, idx);
}
fn test_sin(x: float) -> float {
    return sin(x);
}
fn test_cos(x: float) -> float {
    return cos(x);
}
"#;
        let (toks, lex_e) = vexil_lexer::tokenize(code);
        assert!(lex_e.is_empty(), "lex errs: {:?}", lex_e);
        let (mut m, parse_e) = vexil_parser::parse(&toks);
        assert!(parse_e.is_empty(), "parse errs: {:?}", parse_e);
        let res = vexil_typeck::check_module(&m);
        assert!(res.diagnostics.is_empty(), "typeck errs: {:?}", res.diagnostics);
        let _decs = vexil_ir::optimize_module(&mut m, vexil_ir::OptPolicyMode::Deterministic);
        let wasm_res = vexil_codegen_wasm::emit_wasm_with_target(
            &m,
            vexil_codegen_wasm::WasmTarget::Standalone,
        )
        .expect("standalone WASM codegen failed");
        assert!(wasm_res.len() < 4096, "standalone WASM too big: {}", wasm_res.len());

        let wasm_path = "/tmp/w5_v21_test.wasm";
        std::fs::write(wasm_path, &wasm_res).unwrap();
        let js = r#"
const fs = require('fs');
const bytes = fs.readFileSync('/tmp/w5_v21_test.wasm');
const mod = new WebAssembly.Module(bytes);
const imports = WebAssembly.Module.imports(mod);
if (imports.length !== 0) {
  console.error('Expected 0 imports, got', imports);
  process.exit(1);
}
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
const fb = ex.render_demo(4n, 4n, 1.5707963267948966);
if (Number(fb) < 128) { console.error('fb_alloc returned low/null ptr:', fb); process.exit(3); }
const p0 = ex.read_px(fb, 0n);
const p1 = ex.read_px(fb, 1n);
const mem = new Uint8ClampedArray(ex.memory.buffer, Number(fb), 8);
const s1 = ex.test_sin(1.5707963267948966);
const s2 = ex.test_sin(-10.0);
const c1 = ex.test_cos(0.0);
const c2 = ex.test_cos(3.141592653589793);
const err = Math.max(
  Math.abs(s1 - 1.0),
  Math.abs(s2 - Math.sin(-10.0)),
  Math.abs(c1 - 1.0),
  Math.abs(c2 - (-1.0))
);
if (err > 1e-6) {
  console.error('Trig error too high:', err, {s1, s2, c1, c2});
  process.exit(2);
}
console.log([
  Number(p0),
  Number(p1),
  mem[0], mem[1], mem[2], mem[3],
  mem[4], mem[5], mem[6], mem[7]
].join(','));
"#;
        let out = std::process::Command::new("node")
            .args(&["-e", js])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "node standalone WASM failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // angle = pi/2 -> sin=1.0 -> r=255, cos~0 -> g=0, sqrt(625)=25 -> b=25, a=255
        // pixel 1 = 0xFFFF0000 -> R=0, G=0, B=255, A=255
        assert_eq!(line, "4279828735,4294901760,255,0,25,255,0,0,255,255");

        // REPL math parity check
        let mut repl = vexil_repl::ReplSession::new();
        let r1 = repl.eval_line("float_to_int(sqrt(81.0) + floor(2.9) + ceil(1.1) + fabs(-3.0))");
        assert!(r1.text.contains("16"), "REPL math unexpected: {:?}", r1);
        let r2 = repl.eval_line("float_to_int(fmin(5.0, 2.0) + fmax(1.0, 4.0) + pow(2.0, 3.0))");
        assert!(r2.text.contains("14"), "REPL math2 unexpected: {:?}", r2);
    }

    #[test]
    fn w11_vexilreel_multiframe_wasm_and_kernel_verify() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent().unwrap().parent().unwrap();
        let kernel_src = std::fs::read_to_string(root.join("examples/vexilreel/reel_kernel.vxl")).unwrap();
        let (ktoks, kle) = vexil_lexer::tokenize(&kernel_src);
        assert!(kle.is_empty());
        let (km, kpe) = vexil_parser::parse(&ktoks);
        assert!(kpe.is_empty());
        assert!(vexil_typeck::check_module(&km).diagnostics.is_empty());
        let (reports, cert_json) = vexil_verify::verify_with_cert_json(&km);
        assert!(!reports.is_empty());
        assert!(vexil_verify::verify_cert_integrity(&cert_json), "cert integrity failed");
        assert!(!cert_json.contains("\"status\":\"unknown\"") && !cert_json.contains("\"status\":\"violated\""), "unproven contract in kernel: {}", cert_json);

        let wasm_src = std::fs::read_to_string(root.join("examples/vexilreel/vexilreel_wasm.vxl")).unwrap();
        let (wtoks, wle) = vexil_lexer::tokenize(&wasm_src);
        assert!(wle.is_empty());
        let (wm, wpe) = vexil_parser::parse(&wtoks);
        assert!(wpe.is_empty());
        assert!(vexil_typeck::check_module(&wm).diagnostics.is_empty());
        let bytes = vexil_codegen_wasm::emit_wasm_with_target(&wm, vexil_codegen_wasm::WasmTarget::Standalone)
            .expect("vexilreel wasm emit failed");
        assert!(bytes.len() < 4096, "vexilreel wasm > 4KB: {}", bytes.len());
        let wp = "/tmp/w11_vexilreel_test.wasm";
        std::fs::write(wp, &bytes).unwrap();
        let js = r#"
const fs = require('fs');
const mod = new WebAssembly.Module(fs.readFileSync('/tmp/w11_vexilreel_test.wasm'));
if (WebAssembly.Module.imports(mod).length !== 0) process.exit(1);
const ex = new WebAssembly.Instance(mod, {}).exports;
const fb = ex.init_canvas(64n, 36n);
if (Number(fb) < 128) process.exit(2);
const c0 = ex.render_frame(fb, 64n, 36n, 0n, 0n);
const c15 = ex.render_frame(fb, 64n, 36n, 15n, 1n);
const c29 = ex.render_frame(fb, 64n, 36n, 29n, 2n);
if (ex.render_frame(fb, 0n, 36n, 0n, 0n) !== 0n) process.exit(3);
console.log([c0, c15, c29].map(String).join(','));
"#;
        let out = std::process::Command::new("node").args(&["-e", js]).output().unwrap();
        assert!(out.status.success(), "node vexilreel test failed: {}", String::from_utf8_lossy(&out.stderr));
        let parts: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().trim().split(',').collect();
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn test_mcp_initialize_negotiates_protocol_version_and_schemas() {
        let r1 = handle_mcp_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#).unwrap();
        assert!(r1.contains(r#""protocolVersion":"2025-03-26""#));
        let r2 = handle_mcp_line(r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#).unwrap();
        assert!(r2.contains(r#""protocolVersion":"2024-11-05""#));
        let list = handle_mcp_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#).unwrap();
        assert!(list.contains(r#""receipt_mode""#));
        assert!(list.contains(r#""required":["ir"]"#));
        assert!(list.contains(r#""required":["query"]"#));
    }
}
