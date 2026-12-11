# Vexil (`.vxl`) — v1.0.0-rc1

[![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.25083221.svg)](https://doi.org/10.5281/zenodo.25083221) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) [![ORCID](https://img.shields.io/badge/ORCID-0009--0004--8376--4387-a6ce39.svg)](https://orcid.org/0009-0004-8376-4387) [![Website](https://img.shields.io/badge/Showcase-GitHub%20Pages-58a6ff.svg)](https://l4rp7.github.io/vexil/)

**The systems language built for AI coding agents.**

Vexil is a zero-dependency pure-Rust compiler (13 crates, 0 external crates) designed around the failure modes of LLM code generation: instead of emitting walls of cascading compiler noise, Vexil returns a **sub-millisecond causal JSON oracle** with verified byte-span patches, enforces explicit algebraic effects (`@[io]`, `@[async]`, `@[net]`), ships a **built-in zero-dep MCP server (`vexil mcp`)** for Claude Code / Cursor / Codex, and compiles to native C11 or compact standalone WebAssembly / WASI Preview 1 binaries (including strings, linear memory, and `fd_write`).

---

## 10-Second Install

```bash
curl -fsSL https://raw.githubusercontent.com/l4rp7/vexil/main/install.sh | sh
```

Or build from source (requires only `rustc`/`cargo` + `gcc`/`clang`—zero external Rust crates):

```bash
cargo install --git https://github.com/l4rp7/vexil --bin vexil
```

### Hello World & Project Scaffold

```bash
vexil new hello_ai
cd hello_ai
vexil check
vexil test
vexil run
vexil run --target wasi
```

```vexil
mod hello_ai;

fn fib(n: int) -> int pre(n >= 0) post(result >= 0) {
	guard n > 1 else return n;
	mut a = 0; mut b = 1; mut i = 2;
	while i <= n {
		let next = a + b; a = b; b = next; i = i + 1;
	}
	return b;
}

fn main() @[io] -> void {
	println("Hello from Vexil!");
	print(fib(20));
}

test "starter_checks" {
	assert(fib(10) == 55);
	assert(fib(20) == 6765);
}
```

---

## Connect to Claude Code, Cursor, Windsurf, or Codex (`vexil mcp`)

`vexil mcp` runs a zero-dependency **Model Context Protocol (MCP)** JSON-RPC 2.0 stdio server directly out of the single `vexil` binary:

```json
{
  "mcpServers": {
    "vexil": {
      "command": "vexil",
      "args": ["mcp"]
    }
  }
}
```

Exposed MCP tools (8 tools over RFC 8259 JSON-RPC 2.0):
- `vexil_check` — sub-millisecond causal self-repair JSON oracle with verified byte-span patches
- `vexil_run` — compile to native C11 and execute
- `vexil_test` — run Vexil `test` blocks
- `vexil_verify` — formal `pre`/`post` contract & division-by-zero verification
- `vexil_fmt` — canonical formatter / `--check` verifier
- `vexil_build_wasm` — emit standalone `.wasm` or WASI Preview 1 binary metrics
- `vexil_ui` — compile dual-theme spatial UI & WCAG 2.2 AA contrast audit
- `vexil_grammar` — export constrained-decoding grammars (`gbnf` for `llama.cpp`, `lark` for `vLLM`/`Outlines`)

---

## What Works Today (Honest Scope)

| Subsystem | Status (`v1.0.0-rc1`) | Verified In CI |
| :--- | :--- | :--- |
| **Native C11 Backend** (`vexil build` / `run` / `test`) | Full language: `f64` floats, structs, enums, `Result`, `Option`, `List`, strings, `println`/`eprintln`, `@[async]` pthreads/channels, `@[net]` HTTP/JSON, `std/` (7 modules), portable binaries by default (`--native` for `-march=native`), tracked arena cleanup | 13 E2E suites (**36/36** live Vexil tests), **31/31** GCC & Clang `-Wall -Wextra -Werror`, **0** ASan/UBSan/LSan errors |
| **Self-Repair JSON Oracle & MCP Server** (`vexil check --json`, `vexil mcp`) | Root-cause cascade suppression, speculatively verified byte-span patches, zero-dep RFC 8259 MCP stdio server (8 tools) | **60-case adversarial eval**: **95.2%** (`20/21`) patchable Pass@1, **1.02 ms** median (`121` `o200k_base` tokens) + **10/10** MCP E2E |
| **Direct Pure-Rust WebAssembly & WASI Emitter** (`--target wasm` / `--target wasi`) | `int` (`i64`), **`float` (`f64` + `int_to_float`/`float_to_int`/`float_to_str`)**, `bool`, `str`, **flat & nested structs + unit enums in linear memory**, `__vexil_alloc` with `memory.grow`, and **WASI Preview 1 (`fd_write` stdout/stderr, `proc_exit`, `_start`)** + `vexil run --target wasi` | Live Node.js V8 WASM + `node:wasi` Preview 1 E2E (`wasm_e2e.mjs`, `wasi_e2e.mjs --rc1`, exact C11 stdout/stderr/exit parity) |
| **Empirical `tiktoken` Benchmarks** (`benchmarks/REPORT.md`) | Measured with real **`tiktoken` (`o200k_base` & `cl100k_base`)** across 5 real tasks: Vexil canonical uses **21.2%** fewer tokens than Python, **30.2%** fewer than TypeScript, and **18.5%** fewer than Rust (`o200k_base`); `--wire` reaches **30.9%–38.8%** savings. Native C11 matches `rustc -O3` (`0.982x` runtime, **20.6x smaller** binary). | Reproducible via `python3 benchmarks/run_benchmarks.py --require-tiktoken` |
| **Self-Hosting Prototype** | Vexil-in-Vexil lexer, recursive-descent parser, and mini C11 codegen (`examples/v07–v09_selfhost_*.vxl`) | 13/13 self-host E2E tests |
| **Tooling, Manifest & Fuzzing** | `vexil.toml` manifest auto-discovery, `vexild` LSP 3.17 daemon (7/7 E2E), `vexil repl`, `vexil_pkg` DAG bundler + FNV-1a lockfile, `vexil_ui` WCAG 2.2 AA spatial UI compiler, VS Code extension (`editors/vscode-vexil/`), [Language Spec](docs/SPEC.md), [Tour](docs/TOUR.md), [MCP Guide](docs/MCP_GUIDE.md) | **126/126** Rust workspace tests (`RUSTFLAGS="-D warnings"`) + **11,500-input** fuzzer (**0** panics/hangs/crashes) |

---

## Development & Verification

```bash
RUSTFLAGS="-D warnings" cargo test --workspace
cargo build --release
./target/release/vexil test examples/v10_wasm_e2e.vxl
./target/release/vexil test examples/v11_wasm_strings_wasi.vxl
./target/release/vexil build examples/v10_wasm_e2e.vxl --target wasm -o /tmp/v10_wasm_e2e.wasm
node benchmarks/wasm_e2e.mjs /tmp/v10_wasm_e2e.wasm
./target/release/vexil build examples/v11_wasm_strings_wasi.vxl --target wasm -o /tmp/v11_standalone.wasm
./target/release/vexil build examples/v11_wasm_strings_wasi.vxl --target wasi -o /tmp/v11_wasi.wasm
node benchmarks/wasi_e2e.mjs /tmp/v11_standalone.wasm /tmp/v11_wasi.wasm
python3 benchmarks/mcp_e2e.py ./target/release/vexil
python3 benchmarks/oracle_eval.py
python3 benchmarks/run_benchmarks.py --require-tiktoken
```

## Documentation

- **Interactive Showcase**: [l4rp7.github.io/vexil](https://l4rp7.github.io/vexil/)
- **Empirical `tiktoken` & Runtime Benchmark Report**: [`benchmarks/REPORT.md`](benchmarks/REPORT.md)
- **30-Case Oracle Eval Report**: [`benchmarks/ORACLE_EVAL_REPORT.md`](benchmarks/ORACLE_EVAL_REPORT.md)
- **Language Specification**: [`docs/SPEC_v0.7.md`](docs/SPEC_v0.7.md)
- **Compact AI Agent Skill (1,232 `o200k_base` tokens)**: [`skill/SKILL.md`](skill/SKILL.md)

## Author

**Shlok Bendkule** (`l4rp7`) — ORCID [`0009-0004-8376-4387`](https://orcid.org/0009-0004-8376-4387) · Portfolio [`l4rp7.github.io`](https://l4rp7.github.io/)
