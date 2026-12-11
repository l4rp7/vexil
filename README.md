# Vexil (`.vxl`) — v0.9.1

[![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.25083221.svg)](https://doi.org/10.5281/zenodo.25083221) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) [![ORCID](https://img.shields.io/badge/ORCID-0009--0004--8376--4387-a6ce39.svg)](https://orcid.org/0009-0004-8376-4387)

A tokenizer-aligned, effect-checked systems, WebAssembly 2.0, and spatial-UI programming language implemented as a **13-crate zero-dependency pure-Rust workspace** (`rustc 1.63.0`, `RUSTFLAGS="-D warnings"`, **74/74 Rust tests** + **29/29 live Vexil E2E tests** passing).

## Highlights (v0.1 – v0.9.0)

- **Self-Hosting Lexer, Parser & Mini C11 Codegen**: Vexil-in-Vexil mini lexer (`examples/v07_selfhost_lexer.vxl`, 4/4 tests), recursive-descent expression/statement parser & evaluator (`examples/v08_selfhost_parser.vxl`, 4/4 tests), and self-hosting Vexil-in-Vexil mini C11 compiler (`examples/v09_selfhost_codegen.vxl`, 5/5 tests).
- **Structured Concurrency (`@[async]` + `Channel[T]` + `Task[T]`)**: Effect-checked POSIX `pthread` worker fan-out/join (`spawn_task`, `join_task`) and bounded mutex/condvar channels (`chan_new`, `chan_send`, `chan_recv`, `chan_len`, `chan_close`) with static `VXL-C001`/`VXL-C002` diagnostics and 1-shot verified `@[async]` patches (`examples/v07_concurrency.vxl`, 3/3 tests).
- **Effect-Checked Networking (`@[net]`) + Pure-Vexil JSON Parser**: `http_get`, `http_post`, `http_status`, and offline deterministic `http_mock_register` backed by POSIX TCP HTTP/1.1 + mock C runtime, paired with pure-Vexil `std/json.vxl` and `std/http.vxl` (`examples/v07_net_json.vxl`, 3/3 tests).
- **30-Case AI Self-Repair Oracle Eval (100% Pass@1)**: Sub-millisecond causal JSON oracle with root-cause cascade suppression and verified byte-span patches.
- **Trained 1.58-Bit Ternary JEPA-IR + Q10 GBDT Policy**: `4.76 KB` static ternary weights (`81.45%` sparsity, `0` integer-parity mismatches, `L1 > 6000` OOD fallback) embedded directly in `vexil_ir`.
- **Dual-Theme WCAG 2.2 AA Spatial UI Compiler (`vexil_ui`)**: Light/dark contrast math, 44px touch guardrails, 3-viewport solver, atomic CSS, and SVG wireframe emitter.
- **Full Developer Tooling**: `vexil` CLI (portable temp/target output paths & warning-free C11 codegen), `vexild` LSP 3.17 daemon, `vexil-repl`, `vexil_pkg` DAG bundler + FNV-1a `vexil.lock`, and zero-dep VS Code extension (`editors/vscode-vexil/`).

## Verified Metrics (v0.9.0)

| Metric | Verified Result |
| :--- | :--- |
| **Rust Workspace Tests** (13 crates, 0 external deps, `-D warnings`) | `74/74 (100%)` |
| **Live Vexil E2E Tests** (9 suites across `std/` & `v0.5`–`v0.9`) | `29/29 (100%)` |
| **30-Case Oracle CLI Diagnostic Hit Rate** | `30/30 (100.0%)` |
| **Cascading Errors Suppressed** | `28` |
| **1-Shot Auto-Repair Pass@1** (fully-patchable / all-patched) | `10/10 (100.0%)` / `13/13 (100.0%)` |
| **Oracle Median Latency** | `0.71 ms` |
| **Median JSON Payload** | `352 B` / `130` tokens |
| **Trained 1.58-Bit Ternary JEPA-IR + Q10 GBDT Policy** | `4.76 KB`, `81.45%` sparsity, `0` parity mismatches |

## Pure-Vexil Standard Library (`std/`, 7 Modules)

`std/math.vxl` · `std/algo.vxl` · `std/result.vxl` · `std/str.vxl` · `std/collections.vxl` · `std/json.vxl` · `std/http.vxl`

## Quickstart

```bash
RUSTFLAGS="-D warnings" cargo test --workspace
cargo build --release
./target/release/vexil test examples/v07_concurrency.vxl
./target/release/vexil test examples/v07_net_json.vxl
./target/release/vexil test examples/v07_selfhost_lexer.vxl
./target/release/vexil test examples/v08_selfhost_parser.vxl
./target/release/vexil test examples/v09_selfhost_codegen.vxl
python3 benchmarks/oracle_eval.py
```

## Documentation

- **Specification**: `docs/SPEC_v0.7.md`
- **Compact AI Coding Skill (<1,900 tokens)**: `skill/SKILL.md`
- **30-Case Oracle Report**: `benchmarks/ORACLE_EVAL_REPORT.md`

## Author

**Shlok Bendkule** (`l4rp7`) — ORCID [`0009-0004-8376-4387`](https://orcid.org/0009-0004-8376-4387) · Portfolio [`l4rp7.github.io`](https://l4rp7.github.io/)
