//! Vexil (`vexil`) CLI — AI-First Compiler, Zero-Dep MCP/LSP Server, Self-Repair JSON Oracle, Verifier, Spatial UI Compiler, REPL, Multi-File Bundler, Formatter, and Dual Native/WASM Builder.

mod diag;
mod json;
mod mcp;
mod mcp_v4;
mod preprint;
mod sidecar;
mod self_update;
mod wrap_bundle;

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::{self, Command};
use std::time::Instant;
use vexil_ast::split_hash_fn;
use vexil_ir::{optimize_module, OptPolicyMode};
use vexil_pkg::manifest::{find_manifest, load_manifest, ProjectManifest};
use vexil_repl::{ReplOutputKind, ReplSession};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    eprintln!(
"Vexil v{ver} — Zero-Dependency Scientific Verification & Systems Toolchain

USAGE:
  vexil mcp     [--print-config | --full-tools] (Local MCP stdio server: 2-tool scientific default)
  vexil sci-find <query> [--k <n>]          (Search 64-tool scientific catalog)
  vexil preprint <witness.json> [--source <file.vxl>] [--lean <file.lean>] [--format tex|md] [-o <out>]
  vexil preprint --check <paper.tex|paper.md> [--witness <w.json> [--source <.vxl>] [--lean <.lean>]]
  vexil sci-exec <ir> [--dry-run] [--compact | --receipt-mode full|compact]
  vexil wrap     [--bundle <dir>] [--domain <d>] [--name <n>] [--apptainer]
  vexil wrap-verify <bundle_dir>            (Verify SHA-256 integrity of a wrapped bundle)
  vexil self-update [--check] [--version vX.Y.Z] (Opt-in SHA-256 verified update; zero background checks)
  vexil kernel-check <witness.json> [--source <file.vxl>]
  vexil cert-verify <cert.json> [--source <file.vxl>]
  vexil paper-export <file.vxl> --witness <witness.json> [-o <out.md>] [--lean <out.lean>]
  vexil new     <project_name>
  vexil check   [file.vxl] [--json] [--no-color]
  vexil build   [file.vxl] [--target native|c|cdylib|wasm|wasi] [--native] [--opt-policy deterministic|learned] [-o <out>]
  vexil run     [file.vxl] [--target native|wasi] [--native] [--opt-policy deterministic|learned] [-- <args...>]
  vexil test    [file.vxl] [--native] [--opt-policy deterministic|learned]
  vexil verify  [file.vxl] [--cert-v2 | --cert-json]
  vexil lsp                                 (Start zero-dep LSP 3.17 stdio daemon)
  vexil ui      <file.vxl> [--out <dir>] [--svg-out <dir>] [--diff-json]
  vexil bundle  <entry.vxl> [--out <bundled.vxl>] [--lock <vexil.lock>]
  vexil repl
  vexil fmt     <file.vxl> [--wire] [--check]
  vexil emit    --human <file.vxl>
  vexil grammar --format gbnf|lark
  vexil hash    <file.vxl>
  vexil doc     --json <file.vxl>
  vexil repair  <file.vxl> [--apply]
  vexil --version",
        ver = VERSION
    );
}

fn cli_args_before_dash<'a>(args: &'a [String]) -> &'a [String] {
    match args.iter().position(|a| a == "--") {
        Some(idx) => &args[..idx],
        None => args,
    }
}

fn passthrough_args<'a>(args: &'a [String]) -> &'a [String] {
    match args.iter().position(|a| a == "--") {
        Some(idx) if idx + 1 < args.len() => &args[idx + 1..],
        _ => &[],
    }
}

fn find_positional_file(args: &[String]) -> Option<String> {
    let cli = cli_args_before_dash(args);
    let mut skip_next = false;
    for arg in cli.iter().skip(2) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(arg.as_str(), "--target" | "--opt-policy" | "-o" | "--out" | "--svg-out" | "--lock" | "--format" | "--source" | "--receipt-mode") {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let cli = cli_args_before_dash(args);
    cli.iter()
        .position(|a| a == flag)
        .and_then(|i| cli.get(i + 1))
        .map(|s| s.as_str())
}

fn validate_cli_flags(
    args: &[String],
    allowed_val_flags: &[&str],
    allowed_bool_flags: &[&str],
) -> Result<(), String> {
    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            break;
        }
        if a.starts_with('-') && a != "-" {
            if allowed_val_flags.contains(&a) {
                if i + 1 >= args.len() {
                    return Err(format!("flag `{}` requires a value", a));
                }
                i += 2;
                continue;
            }
            if allowed_bool_flags.contains(&a) {
                i += 1;
                continue;
            }
            return Err(format!("unknown flag `{}`", a));
        }
        i += 1;
    }
    Ok(())
}

fn try_load_cwd_manifest() -> Option<ProjectManifest> {
    let cwd = env::current_dir().ok()?;
    let mpath = find_manifest(&cwd)?;
    load_manifest(&mpath).ok()
}

fn resolve_input_file(args: &[String], allow_manifest: bool) -> Result<(String, Option<ProjectManifest>), String> {
    let manifest = if allow_manifest { try_load_cwd_manifest() } else { None };
    if let Some(p) = find_positional_file(args) {
        return Ok((p, manifest));
    }
    if let Some(ref m) = manifest {
        let entry = m.entry_path();
        if entry.is_file() {
            return Ok((entry.to_string_lossy().into_owned(), manifest));
        }
        return Err(format!(
            "found {} but entry file `{}` does not exist",
            m.manifest_path.display(),
            entry.display()
        ));
    }
    Err("missing <file.vxl> (and no vexil.toml found in current or parent directories)".to_string())
}

fn scaffold_project(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(format!("invalid project name `{}`", name));
    }
    let root = Path::new(name);
    if root.exists() {
        return Err(format!("directory `{}` already exists", name));
    }
    let src_dir = root.join("src");
    fs::create_dir_all(&src_dir).map_err(|e| format!("failed to create `{}`: {}", src_dir.display(), e))?;

    let manifest = format!(
        "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"v1.0\"\nentry = \"src/main.vxl\"\n",
        name
    );
    fs::write(root.join("vexil.toml"), manifest).map_err(|e| e.to_string())?;
    fs::write(root.join(".gitignore"), "target/\n*.wasm\n").map_err(|e| e.to_string())?;

    let main_vxl = format!(
r#"mod {mod_name};

fn safe_div(a: int, b: int) -> int ! int pre(b > 0) {{
	guard b > 0 else fail 1;
	return a / b;
}}

fn fib(n: int) -> int pre(n >= 0) post(result >= 0) {{
	guard n > 1 else return n;
	mut a = 0;
	mut b = 1;
	mut i = 2;
	while i <= n {{
		let next = a + b;
		a = b;
		b = next;
		i = i + 1;
	}}
	return b;
}}

fn main() @[io] -> void {{
	println("Hello from Vexil!");
	print(fib(20));
}}

test "starter_checks" {{
	assert(fib(10) == 55);
	assert(fib(20) == 6765);
}}
"#,
        mod_name = name.replace('-', "_")
    );
    fs::write(src_dir.join("main.vxl"), main_vxl).map_err(|e| e.to_string())?;
    Ok(())
}

fn load_vxl_source_checked(path: &str) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {}", path, e))?;
    let raw = String::from_utf8(bytes)
        .map_err(|e| format!("file `{}` is not valid UTF-8: {}", path, e))?;
    if vexil_pkg::parse_imports(&raw).is_empty() {
        return Ok(raw);
    }
    vexil_pkg::bundle_file(Path::new(path))
        .map(|b| b.bundled_source)
        .map_err(|e| format!("[{}] {}", e.code, e.message))
}

fn load_vxl_source(path: &str) -> String {
    match load_vxl_source_checked(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {}", e);
            process::exit(1);
        }
    }
}

fn default_out_bin_path() -> String {
    let fname = format!("vxl_out_{}", process::id());
    if let Ok(cwd) = env::current_dir() {
        let target_dir = cwd.join("target");
        if target_dir.is_dir() || fs::create_dir_all(&target_dir).is_ok() {
            let probe = target_dir.join(format!(".vxl_probe_{}", process::id()));
            if fs::write(&probe, b"").is_ok() {
                let _ = fs::remove_file(&probe);
                return target_dir.join(&fname).to_string_lossy().into_owned();
            }
        }
    }
    env::temp_dir().join(&fname).to_string_lossy().into_owned()
}

fn find_c_compiler() -> &'static str {
    if Command::new("clang").arg("--version").output().is_ok() {
        "clang"
    } else {
        "gcc"
    }
}

fn compile_c_to_bin(c_code: &str, out_bin: &str, march_native: bool) -> Result<(), String> {
    let c_path = format!("{}.c", out_bin);
    fs::write(&c_path, c_code).map_err(|e| format!("failed to write C file: {}", e))?;
    let cc = find_c_compiler();
    let mut cmd = Command::new(cc);
    cmd.args(&["-std=gnu11", "-O3", "-ffp-contract=off", "-fno-fast-math"]);
    if march_native {
        cmd.arg("-march=native");
    }
    cmd.args(&["-pthread", &c_path, "-o", out_bin, "-lm"]);
    let status = cmd
        .status()
        .map_err(|e| format!("failed to invoke {}: {}", cc, e))?;
    let _ = fs::remove_file(&c_path);
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with status {}", cc, status))
    }
}

fn compile_c_to_cdylib(c_code: &str, out_so: &str) -> Result<(), String> {
    let c_path = format!("{}.c", out_so);
    fs::write(&c_path, c_code).map_err(|e| format!("failed to write C file: {}", e))?;
    let cc = find_c_compiler();
    let mut cmd = Command::new(cc);
    cmd.args(&["-std=gnu11", "-O3", "-ffp-contract=off", "-fno-fast-math", "-shared", "-fPIC", "-pthread", &c_path, "-o", out_so, "-lm"]);
    let status = cmd
        .status()
        .map_err(|e| format!("failed to invoke {}: {}", cc, e))?;
    let _ = fs::remove_file(&c_path);
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with status {}", cc, status))
    }
}

fn run_repl() {
    println!("Vexil v{} Interactive REPL & Self-Repair Oracle (type :help for commands)", VERSION);
    let mut session = ReplSession::new();
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut buf = String::new();
    let mut depth: i32 = 0;

    loop {
        if buf.is_empty() {
            print!("vxl> ");
        } else {
            print!("...> ");
        }
        let _ = stdout.flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => {
                println!();
                break;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("REPL read error: {}", e);
                break;
            }
        }
        let trimmed = line.trim();
        if buf.is_empty() && trimmed.starts_with(':') {
            let out = session.eval_line(trimmed);
            if !out.text.is_empty() {
                println!("{}", out.text);
            }
            if out.should_quit {
                break;
            }
            continue;
        }
        for ch in line.chars() {
            match ch {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth = (depth - 1).max(0),
                _ => {}
            }
        }
        buf.push_str(&line);
        if depth > 0 {
            continue;
        }
        let out = session.eval_line(buf.trim());
        buf.clear();
        depth = 0;
        match out.kind {
            ReplOutputKind::Empty => {}
            ReplOutputKind::Diagnostic => {
                eprintln!("{}", out.text);
                if let Some(json) = out.oracle_json {
                    eprintln!("oracle: {}", json);
                }
            }
            _ => {
                if !out.text.is_empty() {
                    println!("{}", out.text);
                }
            }
        }
        if out.should_quit {
            break;
        }
    }
}

fn run_single_test_file(path: &str, policy: OptPolicyMode, march_native: bool, no_color: bool) -> Result<(), String> {
    let src = load_vxl_source_checked(path)?;
    let (mut module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
    if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
        let rendered = diag::format_human_diagnostics(
            path,
            &src,
            &res.diagnostics,
            res.total_cascades_suppressed,
            diag::should_use_color(no_color),
        );
        for e in &pre_errs {
            eprintln!("error: {}", e);
        }
        eprint!("{}", rendered);
        return Err(format!("typecheck failed for `{}`", path));
    }
    let decisions = optimize_module(&mut module, policy);
    let c_code = vexil_codegen_c::emit_c(&module, &decisions, true);
    let out_bin = default_out_bin_path();
    compile_c_to_bin(&c_code, &out_bin, march_native)?;
    let status = Command::new(&out_bin)
        .status()
        .map_err(|e| format!("failed to execute `{}`: {}", out_bin, e))?;
    let _ = fs::remove_file(&out_bin);
    if !status.success() {
        return Err(format!("tests in `{}` failed with {}", path, status));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        usage();
        process::exit(1);
    }
    let no_color = args.iter().any(|a| a == "--no-color");
    match args[1].as_str() {
        "--version" | "-V" => {
            println!("vexil {}", VERSION);
        }
        "--help" | "-h" | "help" => {
            usage();
        }
        "new" => {
            let name = match args.get(2) {
                Some(n) => n,
                None => {
                    eprintln!("usage: vexil new <project_name>");
                    process::exit(1);
                }
            };
            match scaffold_project(name) {
                Ok(()) => {
                    println!("Created Vexil project `{}/`", name);
                    println!("  cd {} && vexil test && vexil run", name);
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "mcp" => {
            if args.iter().any(|a| a == "--help" || a == "-h") {
                println!("Usage: vexil mcp [--print-config | --full-tools]");
                println!("  (default)       Run local JSON-RPC 2.0 stdio MCP server exposing the bounded 2-tool scientific surface (vexil_find, vexil_exec).");
                println!("  --full-tools    Also expose the 10 compiler/IDE tools (vexil_check, vexil_run, vexil_test, etc.) for trusted local workspaces.");
                println!("  --print-config  Print a ready-to-paste mcpServers JSON block for Claude Code, Cursor, or Codex.");
            } else if args.iter().any(|a| a == "--print-config") {
                println!(
                    "{{
  \"mcpServers\": {{
    \"vexil\": {{
      \"command\": \"vexil\",
      \"args\": [\"mcp\"]
    }}
  }}
}}"
                );
            } else {
                let full_tools = args.iter().any(|a| a == "--full-tools");
                mcp::run_mcp_stdio_with_mode(full_tools);
            }
        }
        "sci-find" => {
            let query = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let k = flag_value(&args, "--k")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(4);
            println!("{}", mcp_v4::handle_vexil_find(query, k));
        }
        "sci-exec" => {
            let dry_run = args.iter().any(|a| a == "--dry-run");
            let compact = args.iter().any(|a| a == "--compact")
                || flag_value(&args, "--receipt-mode").map(|m| m.eq_ignore_ascii_case("compact")).unwrap_or(false);
            let ir = find_positional_file(&args).unwrap_or_default();
            let mut store = mcp_v4::SessionStore::default();
            let out = mcp_v4::handle_vexil_exec_with_mode(&mut store, &ir, dry_run, compact);
            println!("{}", out);
            if out.contains("\"ok\":false") {
                process::exit(1);
            }
        }
        "wrap" => {
            let out_dir = flag_value(&args, "--bundle").unwrap_or("vexil_bundle");
            let name = flag_value(&args, "--name").unwrap_or("vexil-sci-bundle").to_string();
            let domain_filter = flag_value(&args, "--domain").map(|s| s.to_string());
            let include_apptainer = args.iter().any(|a| a == "--apptainer");
            let cfg = wrap_bundle::BundleConfig {
                name,
                domain_filter,
                include_apptainer,
            };
            match wrap_bundle::generate_bundle(Path::new(out_dir), &cfg) {
                Ok(summary) => {
                    println!(
                        "{{\"ok\":true,\"bundle_sha256\":\"{}\",\"tool_count\":{},\"pack_count\":{},\"files\":{}}}",
                        summary.bundle_sha256,
                        summary.tool_count,
                        summary.pack_count,
                        summary.files_written.len()
                    );
                }
                Err(e) => {
                    eprintln!("wrap error: {}", e);
                    process::exit(1);
                }
            }
        }
        "self-update" => {
            if let Err(e) = validate_cli_flags(&args, &["--version"], &["--check", "--no-color"]) {
                eprintln!("error: {}", e);
                process::exit(1);
            }
            let opts = self_update::SelfUpdateOptions {
                check_only: args.iter().any(|a| a == "--check"),
                target_tag: flag_value(&args, "--version").map(|s| s.to_string()),
            };
            match self_update::run_self_update(&opts) {
                Ok(msg) => println!("{}", msg),
                Err(e) => {
                    eprintln!("self-update error: {}", e);
                    process::exit(1);
                }
            }
        }
        "wrap-verify" => {
            let dir = args.get(2).map(|s| s.as_str()).unwrap_or("vexil_bundle");
            match wrap_bundle::verify_bundle_dir(Path::new(dir)) {
                Ok(sha) => {
                    println!("{{\"ok\":true,\"bundle_sha256\":\"{}\"}}", sha);
                }
                Err(e) => {
                    eprintln!("wrap-verify error: {}", e);
                    process::exit(1);
                }
            }
        }
        "lsp" => {
            let mut srv = vexil_lsp::VexilServer::new();
            let stdin = io::stdin();
            let stdout = io::stdout();
            let mut r = stdin.lock();
            let mut w = stdout.lock();
            match srv.run_stdio(&mut r, &mut w) {
                Ok(code) if code != 0 => process::exit(code),
                Err(e) => {
                    eprintln!("LSP error: {}", e);
                    process::exit(1);
                }
                _ => {}
            }
        }
        "repl" => {
            run_repl();
        }
        "bundle" => {
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <entry.vxl>"); process::exit(1); }
            };
            let out_file = flag_value(&args, "--out").map(|s| s.to_string());
            let lock_file = flag_value(&args, "--lock").map(|s| s.to_string());
            match vexil_pkg::bundle_file(Path::new(&path)) {
                Ok(b) => {
                    if let Some(of) = &out_file {
                        if let Err(e) = fs::write(of, &b.bundled_source) {
                            eprintln!("error: failed to write `{}`: {}", of, e);
                            process::exit(1);
                        }
                    }
                    if let Some(lf) = &lock_file {
                        if let Err(e) = vexil_pkg::write_lockfile(Path::new(lf), &b.lockfile_json) {
                            eprintln!("error: failed to write lockfile `{}`: {}", lf, e);
                            process::exit(1);
                        }
                    }
                    println!(
                        "Bundled {} module(s) from `{}` ({} bytes){}{}",
                        b.modules.len(),
                        b.entry,
                        b.bundled_source.len(),
                        out_file.as_ref().map(|f| format!(" -> {}", f)).unwrap_or_default(),
                        lock_file.as_ref().map(|f| format!(" [lock: {}]", f)).unwrap_or_default()
                    );
                }
                Err(e) => {
                    eprintln!("[{}] {}", e.code, e.message);
                    process::exit(1);
                }
            }
        }
        "grammar" => {
            let fmt = flag_value(&args, "--format").unwrap_or("gbnf");
            match fmt {
                "gbnf" => print!("{}", vexil_parser::export_gbnf()),
                "lark" => print!("{}", vexil_parser::export_lark()),
                other => { eprintln!("unknown grammar format `{}` (use gbnf or lark)", other); process::exit(1); }
            }
        }
        "check" => {
            if let Err(e) = validate_cli_flags(&args, &[], &["--json", "--no-color"]) {
                eprintln!("error: {}", e);
                process::exit(1);
            }
            let json_mode = args.iter().any(|a| a == "--json");
            let (path, _) = match resolve_input_file(&args, true) {
                Ok(v) => v,
                Err(e) => { eprintln!("error: {}", e); process::exit(1); }
            };
            let src = match load_vxl_source_checked(&path) {
                Ok(s) => s,
                Err(e) => {
                    if json_mode {
                        println!("{{\"schema\":\"vexil.oracle.v1\",\"ok\":false,\"roots\":1,\"cascades_suppressed\":0,\"diagnostics\":[{{\"code\":\"VXL-IO\",\"msg\":\"{}\"}}],\"patches\":[]}}", e.replace('\\', "\\\\").replace('"', "\\\""));
                    } else {
                        eprintln!("error: {}", e);
                    }
                    process::exit(1);
                }
            };
            let t0 = Instant::now();
            let (_module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if json_mode {
                println!("{}", vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
            } else if pre_errs.is_empty() && res.diagnostics.is_empty() {
                println!("OK ({:.2} ms, 0 errors, {} cascades suppressed)", elapsed_ms, res.total_cascades_suppressed);
            } else {
                for e in &pre_errs { eprintln!("error: {}", e); }
                eprint!("{}", diag::format_human_diagnostics(&path, &src, &res.diagnostics, res.total_cascades_suppressed, diag::should_use_color(no_color)));
            }
            if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                process::exit(1);
            }
        }
        "verify" => {
            let (path, _) = match resolve_input_file(&args, true) {
                Ok(v) => v,
                Err(e) => { eprintln!("error: {}", e); process::exit(1); }
            };
            let src = load_vxl_source(&path);
            let (module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
            if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                eprintln!("{}", vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
                process::exit(1);
            }
            let cert_v2 = args.iter().any(|a| a == "--cert-v2");
            let cert_json = args.iter().any(|a| a == "--cert-json");
            if cert_v2 {
                let (reports, json) = vexil_verify::verify_with_cert_v2(&module, "c11-libm-v1", false);
                println!("{}", json);
                if reports.iter().any(|r| r.counterexample.is_some()) {
                    process::exit(1);
                }
            } else if cert_json {
                let (reports, json) = vexil_verify::verify_with_cert_json(&module);
                println!("{}", json);
                if reports.iter().any(|r| r.counterexample.is_some()) {
                    process::exit(1);
                }
            } else {
                let reports = vexil_verify::verify_module(&module);
                let mut failed = false;
                for r in &reports {
                    println!(
                        "[VERIFY] fn `{}`: tier1_div_proven={}, tier1_warnings={}, tier3_tested={}",
                        r.fn_name, r.tier1_div_checks_proven, r.tier1_warnings.len(), r.tier3_cases_tested
                    );
                    for w in &r.tier1_warnings {
                        println!("  [WARN] {}", w);
                    }
                    if let Some((inputs, ret)) = &r.counterexample {
                        failed = true;
                        let kv: Vec<String> = inputs.iter().map(|(k, v)| format!("\"{}\":{}", k, v)).collect();
                        println!("  [COUNTEREXAMPLE JSON] {{\"fn\":\"{}\",\"inputs\":{{{}}},\"returned\":{}}}", r.fn_name, kv.join(","), ret);
                    }
                }
                if failed { process::exit(1); }
            }
        }
        "preprint" => {
            if args.iter().any(|a| a == "--help" || a == "-h") {
                println!("Usage:");
                println!("  vexil preprint <witness.json> [--source <file.vxl>] [--lean <file.lean>] [--title <t>] [--author <a>] [--orcid <id>] [--format tex|md] [-o <out>] [--receipt-log <ledger.jsonl>] [--sign-key-env <ENV_VAR> [--key-id <id>]] [--keyring-env <ENV_VAR>]");
                println!("  vexil preprint --check <paper.tex|paper.md> [--witness <witness.json> [--source <file.vxl>] [--lean <file.lean>]] [--receipt-log <ledger.jsonl>] [--sign-key-env <ENV_VAR> [--key-id <id>]] [--keyring-env <ENV_VAR>]");
                println!("");
                println!("Note: Standalone `--check` checks accidental edits against the inline SHA-256 marker.");
                println!("      Pass `--witness` to re-verify against vexil-kernel-1.2 and catch forged hashes.");
                println!("      Pass `--receipt-log` (and optional `--sign-key-env` + `--key-id` / `--keyring-env` with `id=secret` pairs) to bind provenance to an external append-only hash-chained ledger with key rotation.");
                process::exit(0);
            }
            let receipt_log_flag = flag_value(&args, "--receipt-log");
            let key_id_flag = flag_value(&args, "--key-id");
            if let Some(kid) = key_id_flag {
                if let Err(e) = preprint::validate_key_id(kid) {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
            let sign_key_bytes: Option<Vec<u8>> = match flag_value(&args, "--sign-key-env") {
                Some(var_name) => match std::env::var(var_name) {
                    Ok(v) if !v.is_empty() => Some(v.into_bytes()),
                    _ => {
                        eprintln!("error: --sign-key-env `{}` is not set or empty", var_name);
                        process::exit(1);
                    }
                },
                None => None,
            };
            if key_id_flag.is_some() && sign_key_bytes.is_none() {
                eprintln!("error: --key-id requires --sign-key-env");
                process::exit(1);
            }
            let mut verify_keyring: Option<preprint::ProvenanceKeyring> = match flag_value(&args, "--keyring-env") {
                Some(var_name) => match std::env::var(var_name) {
                    Ok(v) if !v.trim().is_empty() => match preprint::ProvenanceKeyring::parse_env_str(&v) {
                        Ok(kr) => Some(kr),
                        Err(e) => {
                            eprintln!("error: invalid --keyring-env `{}`: {}", var_name, e);
                            process::exit(1);
                        }
                    },
                    _ => {
                        eprintln!("error: --keyring-env `{}` is not set or empty", var_name);
                        process::exit(1);
                    }
                },
                None => None,
            };
            if let Some(ref k) = sign_key_bytes {
                let kr = verify_keyring.get_or_insert_with(preprint::ProvenanceKeyring::default);
                match key_id_flag {
                    Some(kid) => {
                        if let Err(e) = kr.add_named_key(kid, k) {
                            eprintln!("error: {}", e);
                            process::exit(1);
                        }
                    }
                    None => {
                        if kr.legacy_key.is_none() {
                            kr.legacy_key = Some(k.clone());
                        }
                    }
                }
            }
            if let Some(check_path) = flag_value(&args, "--check") {
                let text = match fs::read_to_string(&check_path) {
                    Ok(t) => t,
                    Err(e) => { eprintln!("error reading {}: {}", check_path, e); process::exit(1); }
                };
                if let Some(wp_str) = flag_value(&args, "--witness") {
                    let source_path = flag_value(&args, "--source").map(Path::new);
                    let lean_path = flag_value(&args, "--lean").map(Path::new);
                    let out_base = Path::new(&check_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_string());
                    match preprint::verify_preprint_against_witness(
                        &text,
                        Path::new(&wp_str),
                        source_path,
                        lean_path,
                        out_base,
                    ) {
                        Ok(sha) => {
                            if let Some(log_str) = receipt_log_flag {
                                let w_raw = match fs::read_to_string(&wp_str) {
                                    Ok(s) => s,
                                    Err(e) => {
                                        eprintln!("{{\"valid\":false,\"mode\":\"provenance_verified\",\"file\":\"{}\",\"error\":\"failed reading witness: {}\"}}", check_path, e);
                                        process::exit(1);
                                    }
                                };
                                let rep = match vexil_verify::kernel::kernel_check_witness(&w_raw, None) {
                                    Ok(r) => r,
                                    Err(e) => {
                                        eprintln!("{{\"valid\":false,\"mode\":\"provenance_verified\",\"file\":\"{}\",\"error\":\"{}\"}}", check_path, e.replace('"', "'"));
                                        process::exit(1);
                                    }
                                };
                                match preprint::verify_provenance_receipt_with_keyring(
                                    Path::new(log_str),
                                    &rep.witness_sha256,
                                    &sha,
                                    verify_keyring.as_ref(),
                                ) {
                                    Ok(vr) => {
                                        let signed = verify_keyring.as_ref().map(|kr| !kr.is_empty()).unwrap_or(false);
                                        match vr.key_id {
                                            Some(ref kid) => println!(
                                                "{{\"valid\":true,\"mode\":\"provenance_verified\",\"file\":\"{}\",\"verified_block_sha256\":\"{}\",\"receipt_seq\":{},\"hmac_verified\":{},\"key_id\":\"{}\"}}",
                                                check_path, sha, vr.seq, signed, kid
                                            ),
                                            None => println!(
                                                "{{\"valid\":true,\"mode\":\"provenance_verified\",\"file\":\"{}\",\"verified_block_sha256\":\"{}\",\"receipt_seq\":{},\"hmac_verified\":{}}}",
                                                check_path, sha, vr.seq, signed
                                            ),
                                        }
                                        process::exit(0);
                                    }
                                    Err(e) => {
                                        eprintln!("{{\"valid\":false,\"mode\":\"provenance_verified\",\"file\":\"{}\",\"error\":\"{}\"}}", check_path, e.replace('"', "'"));
                                        process::exit(1);
                                    }
                                }
                            }
                            println!("{{\"valid\":true,\"mode\":\"witness_verified\",\"file\":\"{}\",\"verified_block_sha256\":\"{}\"}}", check_path, sha);
                            process::exit(0);
                        }
                        Err(e) => {
                            eprintln!("{{\"valid\":false,\"mode\":\"witness_verified\",\"file\":\"{}\",\"error\":\"{}\"}}", check_path, e.replace('"', "'"));
                            process::exit(1);
                        }
                    }
                } else {
                    match preprint::verify_preprint_integrity(&text) {
                        Ok((sha, _fmt)) => {
                            println!("{{\"valid\":true,\"mode\":\"inline_drift_check\",\"file\":\"{}\",\"verified_block_sha256\":\"{}\",\"note\":\"pass --witness for cryptographic re-verification against vexil-kernel-1.2\"}}", check_path, sha);
                            process::exit(0);
                        }
                        Err(e) => {
                            eprintln!("{{\"valid\":false,\"mode\":\"inline_drift_check\",\"file\":\"{}\",\"error\":\"{}\"}}", check_path, e.replace('"', "'"));
                            process::exit(1);
                        }
                    }
                }
            }
            let witness_path = match find_positional_file(&args) {
                Some(p) => p,
                None => {
                    eprintln!("error: usage: vexil preprint <witness.json> [--source <file.vxl>] [--lean <file.lean>] [--format tex|md] [-o <out>] [--receipt-log <ledger.jsonl>] [--sign-key-env <ENV_VAR>]");
                    process::exit(1);
                }
            };
            let source_path = flag_value(&args, "--source");
            let lean_path = flag_value(&args, "--lean");
            let out_flag = flag_value(&args, "-o").or_else(|| flag_value(&args, "--out"));
            let format = match flag_value(&args, "--format") {
                Some("md") | Some("markdown") => preprint::PreprintFormat::Md,
                _ => preprint::PreprintFormat::Tex,
            };
            let wp = Path::new(&witness_path);
            let opts = preprint::PreprintOptions {
                title: flag_value(&args, "--title").map(|s| s.to_string()),
                author: flag_value(&args, "--author").unwrap_or("Author").to_string(),
                orcid: flag_value(&args, "--orcid").map(|s| s.to_string()),
                format,
                witness_filename: wp.file_name().and_then(|n| n.to_str()).unwrap_or(&witness_path).to_string(),
                source_filename: source_path.map(|p| Path::new(p).file_name().and_then(|n| n.to_str()).unwrap_or(p).to_string()),
                lean_filename: lean_path.map(|p| Path::new(p).file_name().and_then(|n| n.to_str()).unwrap_or(p).to_string()),
                output_filename: out_flag.map(|p| Path::new(p).file_name().and_then(|n| n.to_str()).unwrap_or(p).to_string()),
            };
            match preprint::generate_preprint_from_files(
                wp,
                source_path.map(Path::new),
                lean_path.map(Path::new),
                &opts,
            ) {
                Ok((doc, rep)) => {
                    let receipt_info = if let Some(log_str) = receipt_log_flag {
                        let (block_sha, _) = match preprint::verify_preprint_integrity(&doc) {
                            Ok(v) => v,
                            Err(e) => {
                                eprintln!("error computing sealed block hash: {}", e);
                                process::exit(1);
                            }
                        };
                        match preprint::append_provenance_receipt_with_key_id(
                            Path::new(log_str),
                            &rep.witness_sha256,
                            &block_sha,
                            &rep.module_sha256,
                            sign_key_bytes.as_deref(),
                            key_id_flag,
                            verify_keyring.as_ref(),
                        ) {
                            Ok(r) => Some((r.seq, r.key_id)),
                            Err(e) => {
                                eprintln!("error appending provenance receipt: {}", e);
                                process::exit(1);
                            }
                        }
                    } else {
                        None
                    };
                    if let Some(out_path) = out_flag {
                        if let Err(e) = fs::write(&out_path, &doc) {
                            eprintln!("error writing {}: {}", out_path, e);
                            process::exit(1);
                        }
                        if let Some((seq, kid)) = receipt_info {
                            match kid {
                                Some(ref k) => println!(
                                    "{{\"ok\":true,\"out\":\"{}\",\"kernel\":\"{}\",\"rules_checked\":{},\"witness_sha256\":\"{}\",\"receipt_seq\":{},\"hmac_signed\":{},\"key_id\":\"{}\"}}",
                                    out_path, rep.kernel_version, rep.steps.len(), rep.witness_sha256, seq, sign_key_bytes.is_some(), k
                                ),
                                None => println!(
                                    "{{\"ok\":true,\"out\":\"{}\",\"kernel\":\"{}\",\"rules_checked\":{},\"witness_sha256\":\"{}\",\"receipt_seq\":{},\"hmac_signed\":{}}}",
                                    out_path, rep.kernel_version, rep.steps.len(), rep.witness_sha256, seq, sign_key_bytes.is_some()
                                ),
                            }
                        } else {
                            println!(
                                "{{\"ok\":true,\"out\":\"{}\",\"kernel\":\"{}\",\"rules_checked\":{},\"witness_sha256\":\"{}\"}}",
                                out_path, rep.kernel_version, rep.steps.len(), rep.witness_sha256
                            );
                        }
                    } else {
                        print!("{}", doc);
                    }
                }
                Err(e) => {
                    eprintln!("error: preprint generation refused (verification failed): {}", e);
                    process::exit(1);
                }
            }
        }
        "lean-audit" => {
            if args.iter().any(|a| a == "--help" || a == "-h") {
                println!("Usage: vexil lean-audit <file-or-dir>... [--format text|json|sarif] [--json] [--sarif] [-o <out>] [--strict]");
                println!("Zero-dependency, comment/string-aware Lean 4 trust-escape auditor.");
                println!("Detects sorry/admit/sorryAx, custom axioms, and compiler escapes (native_decide, unsafe, implemented_by, extern, ofReduceBool, trustCompiler).");
                println!("Pass `--format sarif` (optionally with `-o results.sarif`) to emit OASIS SARIF v2.1.0 for GitHub Code Scanning.");
                process::exit(0);
            }
            let mut fmt_mode = "text";
            let mut strict = false;
            let mut out_path: Option<String> = None;
            let mut targets: Vec<String> = Vec::new();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--json" => fmt_mode = "json",
                    "--sarif" => fmt_mode = "sarif",
                    "--strict" => strict = true,
                    "--format" => {
                        if i + 1 >= args.len() {
                            eprintln!("error: --format requires a value (text|json|sarif)");
                            process::exit(1);
                        }
                        i += 1;
                        match args[i].as_str() {
                            "text" => fmt_mode = "text",
                            "json" => fmt_mode = "json",
                            "sarif" => fmt_mode = "sarif",
                            other => {
                                eprintln!("error: unsupported --format `{}` (expected text, json, or sarif)", other);
                                process::exit(1);
                            }
                        }
                    }
                    "-o" | "--out" => {
                        if i + 1 >= args.len() {
                            eprintln!("error: {} requires an output file path", args[i]);
                            process::exit(1);
                        }
                        i += 1;
                        out_path = Some(args[i].clone());
                    }
                    other if other.starts_with('-') => {
                        eprintln!("error: unknown option `{}` for `vexil lean-audit`", other);
                        process::exit(1);
                    }
                    path => targets.push(path.to_string()),
                }
                i += 1;
            }
            if targets.is_empty() {
                eprintln!("error: usage: vexil lean-audit <file-or-dir>... [--format text|json|sarif] [--json] [--sarif] [-o <out>] [--strict]");
                process::exit(1);
            }
            fn collect_lean_files(p: &Path, out: &mut Vec<std::path::PathBuf>) {
                if p.is_file() {
                    if p.extension().and_then(|e| e.to_str()) == Some("lean") {
                        out.push(p.to_path_buf());
                    }
                } else if p.is_dir() {
                    if let Ok(rd) = fs::read_dir(p) {
                        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
                        entries.sort();
                        for sub in entries {
                            let name = sub.file_name().and_then(|n| n.to_str()).unwrap_or("");
                            if name == ".git" || name == ".lake" || name == "target" {
                                continue;
                            }
                            collect_lean_files(&sub, out);
                        }
                    }
                }
            }
            let t0 = std::time::Instant::now();
            let mut files = Vec::new();
            for t in &targets {
                collect_lean_files(Path::new(t), &mut files);
            }
            let mut total_theorems = 0usize;
            let mut total_sorry = 0usize;
            let mut total_axioms = 0usize;
            let mut total_escapes = 0usize;
            let mut files_with_sorry = 0usize;
            let mut files_with_axioms = 0usize;
            let mut files_with_escapes = 0usize;
            let mut flagged_files: Vec<(String, usize, usize, usize)> = Vec::new();
            let mut all_findings: Vec<preprint::LeanFinding> = Vec::new();
            for f in &files {
                if let Ok(text) = fs::read_to_string(f) {
                    let fname = f.to_string_lossy().to_string();
                    let (a, mut findings) = preprint::audit_lean_source_detailed(&fname, &text);
                    total_theorems += a.theorem_count;
                    total_sorry += a.sorry_count;
                    total_axioms += a.custom_axiom_count;
                    total_escapes += a.unsound_escape_count;
                    if a.sorry_count > 0 { files_with_sorry += 1; }
                    if a.custom_axiom_count > 0 { files_with_axioms += 1; }
                    if a.unsound_escape_count > 0 { files_with_escapes += 1; }
                    if a.sorry_count > 0 || a.custom_axiom_count > 0 || a.unsound_escape_count > 0 {
                        flagged_files.push((fname, a.sorry_count, a.custom_axiom_count, a.unsound_escape_count));
                    }
                    if fmt_mode == "sarif" {
                        all_findings.append(&mut findings);
                    }
                }
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let clean_files = files.len().saturating_sub(flagged_files.len());
            let rendered = match fmt_mode {
                "sarif" => preprint::format_lean_audit_sarif(&all_findings, env!("CARGO_PKG_VERSION")),
                "json" => format!(
                    "{{\"files_scanned\":{},\"clean_files\":{},\"flagged_files\":{},\"theorems\":{},\"sorry_hits\":{},\"files_with_sorry\":{},\"custom_axioms\":{},\"files_with_axioms\":{},\"unsound_escapes\":{},\"files_with_escapes\":{},\"elapsed_ms\":{:.2}}}\n",
                    files.len(), clean_files, flagged_files.len(), total_theorems,
                    total_sorry, files_with_sorry, total_axioms, files_with_axioms,
                    total_escapes, files_with_escapes, elapsed_ms
                ),
                _ => format!(
                    "vexil lean-audit: {} files ({} clean, {} flagged) | {} theorems | {} sorry ({} files) | {} axioms ({} files) | {} escapes ({} files) | {:.2} ms\n",
                    files.len(), clean_files, flagged_files.len(), total_theorems,
                    total_sorry, files_with_sorry, total_axioms, files_with_axioms,
                    total_escapes, files_with_escapes, elapsed_ms
                ),
            };
            if let Some(ref op) = out_path {
                if let Err(e) = fs::write(op, &rendered) {
                    eprintln!("error writing {}: {}", op, e);
                    process::exit(1);
                }
            } else {
                print!("{}", rendered);
            }
            if strict && !flagged_files.is_empty() {
                process::exit(1);
            }
        }
        "kernel-check" => {
            let witness_path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: usage: vexil kernel-check <witness.json> [--source <file.vxl>]"); process::exit(1); }
            };
            let wtext = match fs::read_to_string(&witness_path) {
                Ok(t) => t,
                Err(e) => { eprintln!("error reading {}: {}", witness_path, e); process::exit(1); }
            };
            let (parsed_mod, raw_src) = if let Some(sp) = flag_value(&args, "--source") {
                let src = load_vxl_source(&sp);
                let (toks, _) = vexil_lexer::tokenize(&src);
                let (m, _) = vexil_parser::parse(&toks);
                (Some(m), Some(src))
            } else {
                (None, None)
            };
            match vexil_verify::kernel::kernel_check_witness_with_source(
                &wtext,
                parsed_mod.as_ref(),
                raw_src.as_deref().map(|s| s.as_bytes()),
            ) {
                Ok(rep) => {
                    let axs: Vec<String> = rep.axioms.iter().map(|a| format!("\"{}\"", a)).collect();
                    println!(
                        "{{\"kernel\":\"{}\",\"valid\":true,\"rules_checked\":{},\"axioms\":[{}],\"witness_sha256\":\"{}\"}}",
                        rep.kernel_version, rep.steps.len(), axs.join(","), rep.witness_sha256
                    );
                }
                Err(e) => {
                    eprintln!(
                        "{{\"kernel\":\"{}\",\"valid\":false,\"error\":\"{}\"}}",
                        vexil_verify::kernel::KERNEL_VERSION,
                        e.replace('\"', "'")
                    );
                    process::exit(1);
                }
            }
        }
        "paper-export" => {
            if let Err(e) = validate_cli_flags(&args, &["--witness", "-o", "--lean"], &["--no-color"]) {
                eprintln!("error: {}", e);
                process::exit(1);
            }
            let vxl_path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: usage: vexil paper-export <file.vxl> --witness <witness.json> -o <out.md> [--lean <out.lean>]"); process::exit(1); }
            };
            let witness_path = match flag_value(&args, "--witness") {
                Some(p) => p.to_string(),
                None => { eprintln!("error: --witness <witness.json> is required"); process::exit(1); }
            };
            let out_md = flag_value(&args, "-o").unwrap_or("proof_appendix.md").to_string();
            if out_md.to_ascii_lowercase().ends_with(".tex") {
                eprintln!(
                    "error: `vexil paper-export` emits Markdown only (refusing to write Markdown to `{}`); use `vexil preprint {} --format tex -o {}` for LaTeX output",
                    out_md, witness_path, out_md
                );
                process::exit(1);
            }
            let wtext = match fs::read_to_string(&witness_path) {
                Ok(t) => t,
                Err(e) => { eprintln!("error reading {}: {}", witness_path, e); process::exit(1); }
            };
            let src = load_vxl_source(&vxl_path);
            let (toks, _) = vexil_lexer::tokenize(&src);
            let (raw_mod, _) = vexil_parser::parse(&toks);
            let rep = match vexil_verify::kernel::kernel_check_witness_with_source(&wtext, Some(&raw_mod), Some(src.as_bytes())) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("REFUSING paper-export: kernel check failed: {}", e);
                    process::exit(1);
                }
            };
            let md = vexil_verify::kernel::render_paper_markdown(&rep, &raw_mod, &vxl_path, &witness_path);
            if let Err(e) = fs::write(&out_md, md) {
                eprintln!("failed to write {}: {}", out_md, e);
                process::exit(1);
            }
            if let Some(lean_path) = flag_value(&args, "--lean") {
                let lean = vexil_verify::kernel::render_lean4_crosscheck(&rep);
                if let Err(e) = fs::write(lean_path, lean) {
                    eprintln!("failed to write {}: {}", lean_path, e);
                    process::exit(1);
                }
                println!("Exported verified paper appendix ({}) + Lean 4 cross-check ({})", out_md, lean_path);
            } else {
                println!("Exported verified paper appendix ({})", out_md);
            }
        }
        "cert-verify" => {
            let cert_path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: usage: vexil cert-verify <cert.json> [--source <file.vxl>]"); process::exit(1); }
            };
            let cert_text = match fs::read_to_string(&cert_path) {
                Ok(t) => t,
                Err(e) => { eprintln!("error reading {}: {}", cert_path, e); process::exit(1); }
            };
            let src_opt = flag_value(&args, "--source");
            let parsed_mod = if let Some(sp) = src_opt {
                let src = load_vxl_source(&sp);
                let (toks, _) = vexil_lexer::tokenize(&src);
                let (m, _) = vexil_parser::parse(&toks);
                Some(m)
            } else {
                None
            };
            match vexil_verify::verify_cert_v2(&cert_text, parsed_mod.as_ref()) {
                Ok(status) => println!("{{\"replay_status\":\"{}\",\"valid\":true}}", status),
                Err(e) => {
                    eprintln!("{{\"replay_status\":\"failed\",\"valid\":false,\"error\":\"{}\"}}", e.replace('\"', "'"));
                    process::exit(1);
                }
            }
        }
        "ui" => {
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let diff_json = args.iter().any(|a| a == "--diff-json");
            let out_dir = flag_value(&args, "--out").map(|s| s.to_string());
            let svg_dir = flag_value(&args, "--svg-out").map(|s| s.to_string());
            let src = load_vxl_source(&path);
            match vexil_ui::compile_ui(&src) {
                Ok(res) => {
                    if let Some(dir) = &out_dir {
                        fs::create_dir_all(dir).expect("failed to create --out directory");
                        fs::write(Path::new(dir).join("index.html"), &res.bundle.full_document).expect("failed to write index.html");
                        fs::write(Path::new(dir).join("atomic.css"), &res.bundle.atomic_css.css).expect("failed to write atomic.css");
                        fs::write(Path::new(dir).join("render_diff.json"), &res.oracle.render_diff_json).expect("failed to write render_diff.json");
                    }
                    if let Some(dir) = &svg_dir {
                        fs::create_dir_all(dir).expect("failed to create --svg-out directory");
                        for vp in &vexil_ui::VIEWPORTS {
                            let svg = vexil_ui::emit_svg_wireframe(&res.oracle, &vp.label());
                            fs::write(Path::new(dir).join(format!("wireframe_{}.svg", vp.label())), svg)
                                .expect("failed to write wireframe svg");
                        }
                    }
                    if diff_json {
                        println!("{}", res.oracle.render_diff_json);
                    } else {
                        println!(
                            "UI OK: {} component(s), {} diagnostic(s), {} spatial issue(s), bundle {} B raw / {} B gzip",
                            res.components.len(),
                            res.diagnostics.len(),
                            res.oracle.collapsed_issues.len(),
                            res.bundle.raw_bytes,
                            res.bundle.gzip_bytes
                        );
                        for d in &res.diagnostics {
                            eprintln!("[{}] L{}:{}: {}", d.code, d.span.line, d.span.col, d.message);
                        }
                    }
                    if res.has_errors() {
                        process::exit(1);
                    }
                }
                Err(d) => {
                    eprintln!("[{}] L{}:{}: {}", d.code, d.span.line, d.span.col, d.message);
                    process::exit(1);
                }
            }
        }
        "fmt" => {
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let wire = args.iter().any(|a| a == "--wire");
            let check_only = args.iter().any(|a| a == "--check");
            let src = match fs::read_to_string(&path) {
                Ok(s) => s,
                Err(e) => { eprintln!("error: failed to read `{}`: {}", path, e); process::exit(1); }
            };
            let formatted = match vexil_parser::format_source(&src, wire) {
                Ok(f) => f,
                Err(errs) => {
                    for e in errs { eprintln!("parse error L{}:{}: {}", e.span.line, e.span.col, e.message); }
                    process::exit(1);
                }
            };
            if check_only {
                if formatted != src {
                    eprintln!("fmt check: `{}` is not formatted", path);
                    process::exit(1);
                }
            } else {
                print!("{}", formatted);
            }
        }
        "emit" => {
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let src = load_vxl_source(&path);
            let (toks, _) = vexil_lexer::tokenize(&src);
            let (module, _) = vexil_parser::parse(&toks);
            print!("{}", vexil_parser::emit_human(&module));
        }
        "hash" => {
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let src = load_vxl_source(&path);
            let (toks, _) = vexil_lexer::tokenize(&src);
            let (module, _) = vexil_parser::parse(&toks);
            for f in &module.functions {
                let h = split_hash_fn(f);
                println!("{}: sig={:016x} body={:016x}", f.name, h.sig_hash, h.body_hash);
            }
        }
        "doc" => {
            if !args.iter().any(|a| a == "--json") {
                eprintln!("usage: vexil doc --json <file.vxl>");
                process::exit(1);
            }
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let src = load_vxl_source(&path);
            let (ok, json) = mcp::run_vexil_doc_json(&src);
            println!("{}", json);
            if !ok { process::exit(1); }
        }
        "repair" => {
            let apply = args.iter().any(|a| a == "--apply");
            let path = match find_positional_file(&args) {
                Some(p) => p,
                None => { eprintln!("error: missing <file.vxl>"); process::exit(1); }
            };
            let src = load_vxl_source(&path);
            let (_m, init_res, init_pre) = vexil_typeck::check_with_speculative_patches(&src);
            let orig_total = (init_pre.len() + init_res.diagnostics.len()) as i64;
            let val = mcp::run_vexil_repair(&src, 5);
            println!("{}", val.to_json_string());
            let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let rem = val.get("remaining_errors").and_then(|v| v.as_i64()).unwrap_or(orig_total);
            if apply && rem < orig_total {
                if let Some(repaired) = val.get("repaired_source").and_then(|v| v.as_str()) {
                    let tmp = format!("{}.vxl.tmp.{}", path, process::id());
                    if let Err(e) = fs::write(&tmp, repaired).and_then(|_| fs::rename(&tmp, &path)) {
                        let _ = fs::remove_file(&tmp);
                        eprintln!("error: failed to write `{}`: {}", path, e);
                        process::exit(1);
                    }
                }
            }
            if !ok { process::exit(1); }
        }
        "build" | "run" | "test" => {
            let subcmd = args[1].as_str();
            if let Err(e) = validate_cli_flags(&args, &["--opt-policy", "--target", "-o"], &["--native", "--no-color"]) {
                eprintln!("error: {}", e);
                process::exit(1);
            }
            let policy_str = flag_value(&args, "--opt-policy").unwrap_or("learned");
            let policy = match policy_str {
                "deterministic" => OptPolicyMode::Deterministic,
                "learned" => OptPolicyMode::Learned,
                other => {
                    eprintln!("error: unknown --opt-policy `{}` (expected `learned` or `deterministic`)", other);
                    process::exit(1);
                }
            };

            if subcmd == "test" && find_positional_file(&args).is_none() {
                if let Some(m) = try_load_cwd_manifest() {
                    let files = m.discover_test_files();
                    if files.is_empty() {
                        eprintln!("error: no test files found for `{}`", m.name);
                        process::exit(1);
                    }
                    let march_native = args.iter().any(|a| a == "--native") || m.native;
                    let mut failed = 0usize;
                    for f in &files {
                        let fstr = f.to_string_lossy();
                        if let Err(e) = run_single_test_file(&fstr, policy, march_native, no_color) {
                            eprintln!("error: {}", e);
                            failed += 1;
                        }
                    }
                    if failed > 0 {
                        process::exit(1);
                    }
                    return;
                }
            }

            let (path, manifest) = match resolve_input_file(&args, true) {
                Ok(v) => v,
                Err(e) => { eprintln!("error: {}", e); process::exit(1); }
            };
            let target = flag_value(&args, "--target")
                .map(|s| s.to_string())
                .or_else(|| manifest.as_ref().map(|m| m.target.clone()))
                .unwrap_or_else(|| "native".to_string());
            if !matches!(target.as_str(), "native" | "c" | "wasm" | "wasi" | "cdylib") {
                eprintln!("error: unknown --target `{}` (expected one of: native, c, wasm, wasi, cdylib)", target);
                process::exit(1);
            }
            let march_native = args.iter().any(|a| a == "--native")
                || manifest.as_ref().map(|m| m.native).unwrap_or(false);

            if subcmd == "test" {
                if let Err(e) = run_single_test_file(&path, policy, march_native, no_color) {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
                return;
            }

            let src = load_vxl_source(&path);
            let (mut module, res, pre_errs) = vexil_typeck::check_with_speculative_patches(&src);
            if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
                eprintln!("{}", vexil_typeck::format_oracle_json(&src, &res, &pre_errs));
                process::exit(1);
            }

            let decisions = optimize_module(&mut module, policy);
            if target == "wasm" || target == "wasi" {
                if subcmd == "run" && target == "wasi" {
                    let bytes = match vexil_codegen_wasm::emit_wasm_wasi(&module) {
                        Ok(b) => b,
                        Err(e) => { eprintln!("WASI codegen error: {}", e); process::exit(1); }
                    };
                    let tmp_wasm = std::env::temp_dir().join(format!(
                        "vexil_wasi_run_{}_{}.wasm",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0)
                    ));
                    if let Err(e) = fs::write(&tmp_wasm, &bytes) {
                        eprintln!("error: failed to write temp WASI binary: {}", e);
                        process::exit(1);
                    }
                    let app_args = passthrough_args(&args);
                    let status = if let Ok(st) = Command::new("wasmtime").arg(&tmp_wasm).args(app_args).status() {
                        st
                    } else {
                        let runner = "import { WASI } from 'node:wasi'; import fs from 'node:fs'; const wasi = new WASI({ version: 'preview1', args: process.argv.slice(1), returnOnExit: true }); const wasm = await WebAssembly.compile(fs.readFileSync(process.argv[1])); const inst = await WebAssembly.instantiate(wasm, (typeof wasi.getImportObject === 'function' ? wasi.getImportObject() : { wasi_snapshot_preview1: wasi.wasiImport })); const code = wasi.start(inst); process.exit(typeof code === 'number' ? code : 0);";
                        Command::new("node")
                            .arg("--no-warnings")
                            .arg("--input-type=module")
                            .arg("-e")
                            .arg(runner)
                            .arg(&tmp_wasm)
                            .args(app_args)
                            .status()
                            .expect("failed to execute WASI runtime (wasmtime or node)")
                    };
                    let _ = fs::remove_file(&tmp_wasm);
                    if !status.success() {
                        process::exit(status.code().unwrap_or(1));
                    }
                    return;
                }
                let out_wasm = flag_value(&args, "-o")
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{}.wasm", path));
                let res = if target == "wasi" {
                    vexil_codegen_wasm::emit_wasm_wasi(&module)
                } else {
                    vexil_codegen_wasm::emit_wasm(&module)
                };
                match res {
                    Ok(bytes) => {
                        if let Err(e) = fs::write(&out_wasm, &bytes) {
                            eprintln!("error: failed to write `{}`: {}", out_wasm, e);
                            process::exit(1);
                        }
                        println!("Built {} binary: {} ({} bytes)", target.to_uppercase(), out_wasm, bytes.len());
                    }
                    Err(e) => { eprintln!("WASM codegen error: {}", e); process::exit(1); }
                }
                return;
            }

            let c_code = vexil_codegen_c::emit_c(&module, &decisions, false);
            if target == "cdylib" {
                let (raw_toks, _) = vexil_lexer::tokenize(&src);
                let (raw_mod, _) = vexil_parser::parse(&raw_toks);
                let (udefs, _) = vexil_typeck::collect_unit_defs(&raw_mod);
                let mut unit_scales: std::collections::HashMap<String, (f64, f64)> = std::collections::HashMap::new();
                for (k, ud) in &udefs {
                    unit_scales.insert(k.clone(), (ud.factor(), ud.offset()));
                }
                let (_, cert_v2_json) = vexil_verify::verify_with_cert_v2(&raw_mod, "c11-libm-v1", true);
                let mut verified_mod = module.clone();
                vexil_typeck::desugar_impls_and_methods(&mut verified_mod);
                let c_code = vexil_codegen_c::emit_cdylib_c(&verified_mod, &decisions);
                let base_out = flag_value(&args, "-o").unwrap_or("vexil_kernel").to_string();
                let raw_stem = base_out.trim_end_matches(".so").trim_end_matches(".dylib");
                let p_stem = std::path::Path::new(raw_stem);
                let fname = p_stem.file_name().and_then(|s| s.to_str()).unwrap_or("vexil_kernel");
                let parent = p_stem.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                let so_name = if fname.starts_with("lib") { format!("{}.so", fname) } else { format!("lib{}.so", fname) };
                let py_stem = fname.trim_start_matches("lib");
                let so_path = if parent.as_os_str().is_empty() { so_name } else { parent.join(so_name).to_string_lossy().into_owned() };
                let py_path = if parent.as_os_str().is_empty() { format!("{}.py", py_stem) } else { parent.join(format!("{}.py", py_stem)).to_string_lossy().into_owned() };
                let stem = if parent.as_os_str().is_empty() { py_stem.to_string() } else { parent.join(py_stem).to_string_lossy().into_owned() };
                let cert_path = format!("{}.proof_cert.v2.json", stem);
                let lib_fname = std::path::Path::new(&so_path).file_name().and_then(|s| s.to_str()).unwrap_or("vexil_kernel.so");
                let cert_fname = std::path::Path::new(&cert_path).file_name().and_then(|s| s.to_str()).unwrap_or("vexil_kernel.proof_cert.v2.json");
                if let Err(e) = compile_c_to_cdylib(&c_code, &so_path) {
                    eprintln!("cdylib build error: {}", e);
                    process::exit(1);
                }
                let py_code = vexil_codegen_c::emit_python_ctypes(&raw_mod, lib_fname, cert_fname, &unit_scales);
                if let Err(e) = fs::write(&py_path, py_code) {
                    eprintln!("failed to write {}: {}", py_path, e);
                    process::exit(1);
                }
                if let Err(e) = fs::write(&cert_path, cert_v2_json) {
                    eprintln!("failed to write {}: {}", cert_path, e);
                    process::exit(1);
                }
                println!("Built hardened cdylib: {} + {} + {}", so_path, py_path, cert_path);
                return;
            }
            if target == "c" {
                let out_c = flag_value(&args, "-o")
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{}.c", path));
                if let Err(e) = fs::write(&out_c, &c_code) {
                    eprintln!("error: failed to write `{}`: {}", out_c, e);
                    process::exit(1);
                }
                println!("Emitted C11 source: {} ({} bytes)", out_c, c_code.len());
                return;
            }
            let out_bin = flag_value(&args, "-o")
                .map(|s| s.to_string())
                .unwrap_or_else(default_out_bin_path);

            if let Err(e) = compile_c_to_bin(&c_code, &out_bin, march_native) {
                eprintln!("Native build error: {}", e);
                process::exit(1);
            }

            if subcmd == "build" {
                println!("Built native binary: {} (policy={}, portable={})", out_bin, policy_str, !march_native);
                for d in &decisions {
                    println!("  [OPT] {}: policy={}, inline={}, unroll={}, folds={}, rewrites={}, latent={:016x}",
                        d.fn_name, d.policy_used, d.inline_hint, d.unroll_hint, d.const_folds, d.algebraic_rewrites, d.latent_hash);
                }
            } else {
                let app_args = passthrough_args(&args);
                let status = Command::new(&out_bin).args(app_args).status().expect("failed to execute binary");
                let _ = fs::remove_file(&out_bin);
                if !status.success() {
                    process::exit(status.code().unwrap_or(1));
                }
            }
        }
        _ => {
            usage();
            process::exit(1);
        }
    }
}
