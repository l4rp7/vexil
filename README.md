# Vexil (`.vxl`) — v2.1.0

[![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.25121139.svg)](https://doi.org/10.5281/zenodo.25121139) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) [![ORCID](https://img.shields.io/badge/ORCID-0009--0004--8376--4387-a6ce39.svg)](https://orcid.org/0009-0004-8376-4387) [![Website](https://img.shields.io/badge/Showcase-GitHub%20Pages-58a6ff.svg)](https://l4rp7.github.io/vexil/)

> **Author:** [Shlok Bendkule](https://l4rp7.github.io/) · [ORCID `0009-0004-8376-4387`](https://orcid.org/0009-0004-8376-4387) · [Figshare Preprint DOI](https://doi.org/10.6084/m9.figshare.35306329)

**The systems language built for AI coding agents.**

Vexil is a zero-dependency pure-Rust compiler (13 crates, 0 external crates) designed around the failure modes of LLM code generation: instead of emitting walls of cascading compiler noise, Vexil returns a **sub-millisecond causal JSON oracle** with speculatively verified byte-span patches (**100.0% Pass@1** across 60 adversarial cases), enforces explicit algebraic effects (`@[io]`, `@[fs]`, `@[net]`, `@[clock]`, `@[async]`, `@[dom]`), ships a **built-in zero-dep MCP server (`vexil mcp`)** for Claude Code / Cursor / Codex, and compiles to portable native C11 or standalone WebAssembly / WASI Preview 1 binaries with lists, `Option`/`Result`, strings, structs, and `fd_write` parity.

---


## Vexil v4 Scientific Platform

**Verified scientific computing for AI agents—without bloated tool schemas or silent errors.**

Vexil v4 turns the zero-dependency `vexil` binary into a stateful scientific runtime designed for LLM workflows. Instead of loading dozens of JSON schemas into context or blindly trusting unverified Python snippets, agents interact with **just two MCP tools** and receive tamper-evident receipts on every step:

- **2-Tool Stateful MCP (`vexil_find` + `vexil_exec`)**:
  - `vexil_find(query, k)` searches the 60-tool scientific catalog on demand and returns compact signatures, unit contracts, and negative scopes (`not`).
  - `vexil_exec(ir, dry_run)` runs flat SSA-style lines (`r1 = op(args...)`), passes intermediate results across calls via `ref:r1` handles, and emits a deterministic `receipt_sha256` JSON receipt with actionable repair patches on error.
- **4-Axis `Evidence` Product**: Every result tracks four orthogonal verification axes—**Formal** (`none`/`checked`/`proven`), **Numeric** (`none`/`tol_banded`/`outward_bound`), **Empirical** (`none`/`sampled`/`controlled`/`blinded`), and **Repro** (`none`/`seeded`/`locked`/`bit_exact`)—so unverified external sidecars (`OpaqueAxiom`) or holdout re-entry (`BlindHoldoutGuard`) downgrade evidence explicitly rather than inflating confidence.
- **Executable Scientific Catalog (51 Native Zero-Dep Rust Tools + 12 Python Sidecars = 63 Unique Tools)**: Covers Math (`math.lin.solve`, `math.lin.eig_sym`, `math.iv.krawczyk`, `math.ode.hopf_l1`), Statistics, Physics, Chemistry, Biology, Signal/FFT, Climate, Materials/XRD, and Pre-Pixel Visualization. The 51 `[R]`-tier Rust kernels execute in-process with zero external crates; the 12 `[S]`-tier sidecar tools (`stat.boot.ci`, `chem.rdkit.desc`, `mat.md.lammps`, etc.) bridge external Python ecosystems via `SidecarPool` and explicitly tag outputs as `"opaque_axiom"`.
- **Reproducible Bundles (`vexil wrap --bundle` / `vexil wrap-verify`)**: Package scientific runs, inputs, flat-IR DAGs, and SHA-256 receipts into portable, tamper-evident bundles.


### Quick Install & MCP Setup (Claude Desktop / Cursor / Any MCP Client)

Download the prebuilt binary archive for Linux, macOS, or Windows from [GitHub Releases](https://github.com/l4rp7/vexil/releases/latest) (each archive includes `vexil`, `vexild`, `examples/vexil_sidecar_worker.py`, and `docs/VEXIL_AI_CARD.md`), or build locally with `cargo build --release --bin vexil`.

Add Vexil to your MCP client config (`claude_desktop_config.json` or `.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "vexil": {
      "command": "/path/to/vexil",
      "args": ["mcp"],
      "env": {
        "VEXIL_SIDECAR_PY": "/path/to/examples/vexil_sidecar_worker.py"
      }
    }
  }
}
```

### v4 Benchmark Snapshot (100-Task Live Eval)

| Metric (100-task live eval, `tiktoken:o200k_base`) | Arm C (`vexil sci-exec`) | Arm B+ (real `python3 -c`) | Delta / Ratio (paired bootstrap `B=2000, seed=42`) |
|---|---:|---:|---|
| Valid scientific tasks (8 domains) | **70 / 70** | 70 / 70 | Parity (`0` failures) |
| Domain traps caught (0 unknown-tool) | **30 / 30** | 30 / 30 | Parity (domain-guarded) |
| Agent-emitted code tokens | **1,978** | 2,789 | **1.41x fewer** (`-8.11`/task, 95% CI `[-11.81, -4.77]`) |
| Round-trip tokens (full SHA-256 JSON receipt) | 7,584 | 4,160 | `+34.24`/task (full receipt overhead) |
| Round-trip tokens (`--receipt-mode compact`) | **5,117** | 4,160 | **-32.5% vs full receipt** (`+9.57`/task for structured JSON + 64-bit SHA-256 prefix) |

> Quick start: `vexil sci-find "ode"` · `vexil sci-exec 'r1 = phys.unit.convert(100, "C", "K")'` · `vexil wrap --bundle` · Release notes: [`docs/VEXIL_V4_RELEASE_NOTES.md`](docs/VEXIL_V4_RELEASE_NOTES.md) · Cheat-sheet: [`docs/VEXIL_AI_CARD.md`](docs/VEXIL_AI_CARD.md)

## Verified Install (SHA-256 Checked Release Tarball)

Download a release archive and its checksum from [GitHub Releases](https://github.com/l4rp7/vexil/releases/latest) (recommended over piping scripts to `sh`):

```bash
# Example for Linux x86_64 — verify SHA-256 before unpacking
curl -fsSLO https://github.com/l4rp7/vexil/releases/latest/download/vexil-linux-x86_64.tar.gz
curl -fsSLO https://github.com/l4rp7/vexil/releases/latest/download/SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt --ignore-missing
tar -xzf vexil-linux-x86_64.tar.gz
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

fn classify(n: int) -> str {
	return if n >= 100 { "high" } else if n >= 10 { "mid" } else { "low" };
}

fn main() @[io] -> int {
	let who = unwrap_or(arg_get(1), "Vexil");
	println(str_concat("Hello, ", who));
	for x in [5, 42, 120] {
		if x < 10 { continue; }
		println(classify(x));
	}
	return 0;
}

test "starter_checks" {
	assert(str_eq(classify(5), "low"));
	assert(str_eq(classify(42), "mid"));
	assert(str_eq(classify(120), "high"));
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
- `vexil_run` — compile to portable native C11 and execute
- `vexil_test` — run Vexil `test` blocks
- `vexil_verify` — Tier 1 interval/sign div-by-zero checks, Tier 3 boundary fuzzing, and `vexil-kernel-1.2` proof-witness checker
- `vexil_fmt` — canonical formatter (`--wire` supported, preserves `import "..."`)
- `vexil_build_wasm` — emit standalone `.wasm` or WASI Preview 1 binary metrics
- `vexil_ui` — compile dual-theme spatial UI & WCAG 2.2 AA contrast audit
- `vexil_grammar` — export constrained-decoding grammars (`gbnf` for `llama.cpp`, `lark` for `vLLM`/`Outlines`)

---

## What Works Today (v2.0.0 Verified Scope)

| Subsystem | Status (`v2.0.0`) | Verified In CI |
| :--- | :--- | :--- |
| **Core Language & Native C11 Backend** (`vexil build` / `run` / `test`) | Full language: `int`/`uint`/`float` (`f64`)/`bool`/`str`, `break`/`continue`, `for item in list`, `if`/`else if` expressions, structs, enums, exhaustive `match` on enums/`Option[T]`/`Result[T, E]` (with single-statement arms), `?`, `List[T]` (polymorphic `list_sum`/`list_min`/`list_max`, `list_pop`), `Map[K, V]` (`map_keys`, `map_remove`), CLI args/env/stdin (`arg_count`/`arg_get`/`env_get`/`read_line`), `fs_append`, full string/parsing builtins (`str_split`/`str_join`/`str_replace`/`str_trim`/`str_starts_with`/`str_ends_with`/`str_to_int`/`str_to_float`), `@[async]` pthreads/channels, `@[net]` HTTP/JSON, `std/` (7 modules), `--target c`, `-- <args>` forwarding, tracked arena cleanup | 15 E2E suites (**38/38** live Vexil tests), **21/21** GCC (`-Wall -Wextra -Werror -fsanitize=address,undefined`, LSan) & Clang `-O2` clean (**0** warnings, **0** UB, **0** leaks) |
| **Self-Repair JSON Oracle & MCP Server** (`vexil check --json`, `vexil ui --diff-json`, `vexil mcp`) | Root-cause cascade suppression, speculatively verified byte-span patches (immutability, identifier & callee typos, missing effects), unified spatial + WCAG contrast `vexil.render_diff.v1`, zero-dep RFC 8259 MCP stdio server (8 tools) | **60-case adversarial eval**: **60/60 (100.0%)** JSON & CLI hit rate, **21/21 (100.0%)** fully-patchable Pass@1 (**24/24** all-patched), **43** cascades suppressed, **1.11 ms** median (`350 B` / `120` `o200k_base` tokens) + **10/10** MCP E2E |
| **Direct Pure-Rust WebAssembly & WASI Emitter** (`--target wasm` / `--target wasi`) | `int` (`i64`), `float` (`f64`), `bool`, `str`, flat & nested structs, unit enums, linear-memory **`List[T]`** (bounds-checked OOB trap, `list_push`/`list_pop`/`list_sum`/`list_min`/`list_max`, `for in`), **`Option[T]` & `Result[T, E]`** (`match`, `?`, `unwrap_or`), `break`/`continue`, `if`-expr, `str_trim`/`str_starts_with`/`str_ends_with`/`str_to_int`, `__vexil_alloc` + `memory.grow`, and WASI Preview 1 (`fd_write` stdout/stderr, `proc_exit`, `_start`) + `vexil run --target wasi` | Live Node.js V8 WASM + `node:wasi` Preview 1 E2E (`wasm_e2e.mjs`, `wasi_e2e.mjs --rc1`, `wasi_e2e.mjs --v1`: `4,366 B` standalone [0 imports], `6,724 B` WASI, OOB trap verified, exact C11 stdout/stderr/exit parity) |
| **Empirical `tiktoken` Benchmarks** (`benchmarks/REPORT.md`) | Measured with real **`tiktoken` (`o200k_base` & `cl100k_base`)** across 5 real tasks: Vexil canonical uses **21.2%** fewer tokens than Python, **30.2%** fewer than TypeScript, and **18.5%** fewer than Rust (`o200k_base`); `--wire` reaches **30.9%–38.8%** savings. Native C11 beats `rustc -O3` (`0.962x` runtime, **20.6x smaller** binary). | Reproducible via `python3 benchmarks/run_benchmarks.py --require-tiktoken` |
| **Self-Hosting Prototype** | Vexil-in-Vexil lexer, recursive-descent parser, and mini C11 codegen (`examples/v07–v09_selfhost_*.vxl`) | 13/13 self-host E2E tests |
| **Tooling, Manifest & Fuzzing** | `vexil.toml` manifest auto-discovery, `vexild` LSP 3.17 daemon (7/7 E2E), `vexil repl`, `vexil_pkg` DAG bundler + SHA-256 lockfile, `vexil_ui` WCAG 2.2 AA spatial UI compiler, VS Code extension (`editors/vscode-vexil/`), [Language Spec](docs/SPEC.md), [Tour](docs/TOUR.md), [MCP Guide](docs/MCP_GUIDE.md) | **237/237** Rust workspace tests (`RUSTFLAGS="-D warnings"`) + **17,000-input** mutation fuzzer (**0** panics/hangs/crashes) |

---

## Development & Verification

```bash
RUSTFLAGS="-D warnings" cargo test --workspace
cargo build --release --bin vexil --bin vexild
./target/release/vexil test examples/v13_v1_full_wasi.vxl
./target/release/vexil test examples/v14_csv_pipeline.vxl
./target/release/vexil run examples/v14_csv_pipeline.vxl
node benchmarks/wasi_e2e.mjs --v1 ./target/release/vexil
python3 benchmarks/mcp_e2e.py ./target/release/vexil
python3 benchmarks/lsp_e2e.py ./target/release/vexild
python3 benchmarks/oracle_eval.py
python3 benchmarks/run_benchmarks.py --require-tiktoken
```

## Documentation

- **Interactive Showcase**: [l4rp7.github.io/vexil](https://l4rp7.github.io/vexil/)
- **Language Specification (v2.0.0)**: [`docs/SPEC.md`](docs/SPEC.md)
- **Language Tour**: [`docs/TOUR.md`](docs/TOUR.md)
- **MCP & AI Agent Guide**: [`docs/MCP_GUIDE.md`](docs/MCP_GUIDE.md)
- **Empirical `tiktoken` & Runtime Benchmark Report**: [`benchmarks/REPORT.md`](benchmarks/REPORT.md)
- **60-Case Oracle Eval Report**: [`benchmarks/ORACLE_EVAL_REPORT.md`](benchmarks/ORACLE_EVAL_REPORT.md)
- **Compact AI Agent Skill (1,638 `o200k_base` tokens)**: [`skill/SKILL.md`](skill/SKILL.md)

## Author

**Shlok Bendkule** (`l4rp7`) — ORCID [`0009-0004-8376-4387`](https://orcid.org/0009-0004-8376-4387) · Portfolio [`l4rp7.github.io`](https://l4rp7.github.io/)

## What's New in v2.0.0

- **Algebraic Enum Payloads & Exhaustive Payload Matching** across C11, WASI Preview 1, REPL, and verifier.
- **Monomorphized Generic Functions (`fn id[T](x: T) -> T`) & UB-Safe Bitwise Ops (`&`, `|`, `^`, `<<`, `>>`, `~`)**.
- **Inline Lambdas & Higher-Order List Ops** (`list_map`, `list_filter`, `list_reduce`).
- **Sound Interval Prover & Tamper-Evident Proof Certificates** (`vexil verify --cert-json`, schema `vexil.proof_cert.v1`).
- **WASI Preview 1 Parity**: demand-gated `clock_time_get` (`now_ms`), `args_sizes_get`/`args_get` (`arg_count`/`arg_get`), and `environ_sizes_get`/`environ_get` (`env_get`).
- **C11 & WASM Runtime Upgrades**: CoW O(1)-amortized C11 lists, `VXL_INLINE` + guarded loop unroll pragmas, C11 `argc`/`argv` & `vxl_fn_*` collision guards, and 16-class WASM free-list recycling.
- **AI-Native Tooling v2**: `vexil doc --json`, `vexil repair [--apply]` (multi-hunk atomic patching), LSP `quickfix.all`, and generic/enum/impl hover signatures.
- **Author**: Shlok Bendkule (`ORCID 0009-0004-8376-4387`, GitHub `l4rp7`). Zero external Rust dependencies.

## What's New in v2.1.0 & VexilReel

- **Pure Float Math Builtins (`[G01]`)**: `sin`, `cos`, `sqrt`, `floor`, `ceil`, `fabs`, `fmin`, `fmax`, and `pow` across Typeck, REPL, C11 (`<math.h>` + `-lm`), and **zero-import Browser WASM** (MVP `f64.*` opcodes + pure-WASM 13th-order Horner `sin`/`cos`).
- **Zero-Copy Linear-Memory RGBA Framebuffer & Binary I/O (`[G02]`)**: `fb_alloc`, `fb_set_px`, `fb_get_px`, `fb_write_ppm`, and `fs_write_bytes` — matching HTML5 Canvas `ImageData` `[R,G,B,A]` byte order (`0xAABBGGRR`) in both Native C11 and Browser WASM (with `fb < 128 || idx < 0` trap guards).
- **Mockable Effects & Typeck Hardening (`[G03]`)**: `clock_mock_set(ms)` (`@[clock]`) and `fs_mock_register(path, data)` (`@[fs]`) for deterministic offline testing, plus `VXL-T024` recursion depth guard.
- **Polymorphic WebAssembly 1.0 Stack Validator (`[G04]`)**: Full operand-stack type-checking, control-frame height/polymorphism (`br`, `br_if`, `else`, `end`, `select`, `return`, `unreachable`), and OOM-safe LEB128 bounds validation.
- **VexilReel Flagship Showcase (`examples/vexilreel/`)**:
  - `vexilreel_wasm.vxl` -> **2,698-byte (2.63 KB) zero-import Browser WASM** driving an offline HTML5 `<canvas>` player (`examples/vexilreel/vexilreel_player.html`) at **245.9 FPS** (`320×180`, Node 18 V8).
  - `vexilreel_native.vxl` -> **Native C11 `-O3`** rendering 30 binary PPM P6 frames in **93 ms (322.6 FPS)** + 1.0s 22.05 kHz PCM WAV in **2 ms**, ASan+UBSan clean, bit-identical Frame-0 center pixel (`4294868385`).
  - `reel_kernel.vxl` -> **8/8 pure-`int` safety contracts statically proven** (`vexil.proof_cert.v1`, `cert_hash: 22aa7e364e726f02`). Float shader/WAV loops are runtime-checked.
  - See `docs/LAUNCH_PLAYBOOK.md` for Show HN, X, and MCP distribution steps.

## Verified Case Studies (`l4rp7/verified-science-proofs`)

Real scientific proofs certified with Vexil's frozen witness kernel (`vexil-kernel-1.2`) alongside independent 60-digit `mpmath.iv` interval arithmetic and Lean 4 (`0 sorry`, `0` custom axioms) live in [`l4rp7/verified-science-proofs`](https://github.com/l4rp7/verified-science-proofs):

- **Class 3 Minimal Zero-One CRN Bautin Bifurcation (`crnt/crnt_class3_bautin`)**: Certifies a codimension-2 supercritical order-2 Bautin (generalized Hopf) bifurcation ($l_1 = 0$, $l_1' > 0$, $l_2 < 0$, $\det J_T > 0$, $\lambda_{3,4} < 0$) proving local coexistence of two positive limit cycles.
  - **Stage 1 (`vexil-kernel-1.2`)**: 13/13 steps (`4 ExactLinearConservation`, `6 KrawczykRootWitness`, `3 ExactIntegerSylvesterPSD`), `witness_sha256: 3157f4fbb7b13266eda8db82ef0ed0ff674561ae337de740cec4191bcc688a4f`.
  - **Stage 2 (`independent_verify.py`)**: 60-digit `mpmath.iv` + interval forward-mode AD (zero float64 casts).
  - **Stage 3 (`crnt_class3_bautin.lean`)**: Lean 4 (`0 sorry`, `0` custom axioms).

Reproduce locally in under a minute:

```bash
# 60-second Vexil showcase (63/63 catalog, math.*, SHA-256 lockfile, wrap-verify)
bash examples/demo_60s.sh

# Verify the CRNT Bautin proof bundle directly
git clone https://github.com/l4rp7/verified-science-proofs
cd verified-science-proofs/crnt/crnt_class3_bautin
sha256sum -c SHA256SUMS.txt
```

### Open End-to-End LLM Eval Harness & Roadmap
- **Unseen 24-task LLM harness**: [`examples/e2e_llm_eval.py`](examples/e2e_llm_eval.py) ([protocol](benchmarks/E2E_EVAL_PROTOCOL.md)) — run any OpenAI-compatible or Gemini model head-to-head on Vexil (`--receipt-mode compact`) vs. raw Python and inspect raw JSONL transcripts.
- **Governance & Release**: [`docs/ROADMAP.md`](docs/ROADMAP.md) (`v4.4+` feature-freeze policy) · [`scripts/publish_crates.sh`](scripts/publish_crates.sh) (topological `crates.io` publisher for all 13 crates).

## Scope, Limitations & Eval Caveats

- **Self-authored regression suites vs. independent benchmarks**: The 60-case oracle repair suite and 5-task token comparison are author-written regression tests, not third-party benchmarks. See `examples/v4_heldout_eval.py` for live adversarial kernel, closure-effect, SHA-256 lockfile, and compact-receipt checks.
- **Verification scope**: `vexil verify` combines Tier 1 interval/sign abstract interpretation (div-by-zero) with Tier 3 boundary fuzzing (testing, not general formal proof). `vexil kernel-check` (`vexil-kernel-1.2`) is a narrow, zero-trust witness checker for three specific rules (`ExactLinearConservation`, `KrawczykRootWitness`, `ExactIntegerSylvesterPSD`), not a general SMT solver.
- **Zero-dependency boundary**: The compiler, CLI, MCP/LSP servers, SHA-256 lockfile engine, and 51 `[R]`-tier scientific kernels use zero external Rust crates. The 12 `[S]`-tier sidecar tools (`examples/vexil_sidecar_worker.py`) require external Python packages when full library backends are used.
- **Experimental optimizer**: `--opt-policy learned` is an experimental heuristic (~2% delta on `count_primes` vs. `--opt-policy deterministic`), not a peer-reviewed ML compiler pass.
- **LLM familiarity tax**: Frontier models have far more training data in Python/Rust than raw `.vxl` syntax. For day-to-day scientific workflows, prefer the 2-tool MCP `vexil_find` + `vexil_exec` path (`--receipt-mode compact` for lower round-trip tokens) paired with [`docs/VEXIL_AI_CARD.md`](docs/VEXIL_AI_CARD.md).
