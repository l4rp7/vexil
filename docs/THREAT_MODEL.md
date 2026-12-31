# Vexil Threat Model & Trust Boundaries (`v4.3.x`)

This document states the explicit security assumptions, trust boundaries, and non-goals of `l4rp7/vexil`.

## 1. Trusted Computing Base (TCB)

| Component | Role | Trust Assumption |
| :--- | :--- | :--- |
| **Core Rust workspace (13 crates)** | Lexer, parser, typechecker, IR, C11/WASM codegen, `vexil-kernel-1.2`, CLI, MCP, LSP | Zero external third-party crates; compiled with `RUSTFLAGS="-D warnings"`. Not formally verified in Lean 4 or Coq. |
| **`vexil-kernel-1.2` witness checker** | Outward-rounded interval arithmetic, Krawczyk, conservation, and PSD checks | Soundness relies on IEEE-754 directed/outward-rounded enclosure arithmetic in Rust. High-assurance proofs should be cross-checked independently (e.g., `mpmath.iv` + Lean 4, as in `l4rp7/verified-science-proofs`). |
| **Optional `[S]`-tier Python sidecar** | 12 specialized numerical/statistical tools (`examples/vexil_sidecar_worker.py`) | Runs as an explicit local subprocess when invoked; inherits the local user's Python environment and OS permissions. |
| **Installer (`install.sh`)** | Downloads prebuilt release archives | Verifies SHA-256 checksums against the release `.sha256` file before extraction; falls back to `cargo install vexil_cli` if no archive matches. |

## 2. Assets & Threat Scenarios

### A. Untrusted `.vxl` Source or Witness JSON
- **Threat**: Crafted `.vxl` files, deeply nested expressions, or malformed witness JSON triggering panics, stack overflows, or unbounded allocation in `vexil check`, `vexil verify`, or `vexild`.
- **Mitigation**: Pure safe Rust across core modules, explicit error diagnostics instead of `unwrap()` on user input, and adversarial/fuzz smoke checks in CI.

### B. MCP Stdio Server (`vexil mcp`)
- **Threat**: Prompt-injected or malformed JSON-RPC tool calls from an LLM client attempting arbitrary command execution, path traversal, or memory exhaustion.
- **Mitigation**: `vexil mcp` runs locally over stdio (no remote server or network listener) and defaults to a bounded 2-tool scientific surface (`vexil_find` + `vexil_exec`) with strict JSON schema validation. Legacy compiler/IDE tools (`vexil_check`, `vexil_run`, `vexil_test`, etc.) are disabled by default and require opting in via `vexil mcp --full-tools`. Callers running untrusted prompts should still isolate the host process (e.g., container/VM) if `[S]`-tier sidecars or file-system stdlib functions are enabled.

### C. Package Lockfile Integrity (`vexil.lock`)
- **Threat**: Tampered or drifted dependency artifacts in reproducible scientific runs.
- **Mitigation**: `vexil.lock` pins SHA-256 hashes verified before execution.

## 3. Explicit Non-Goals
- `vexil` is **not** a multi-tenant OS sandbox for arbitrary untrusted native binaries or C11 output compiled with a host C compiler.
- `vexil-kernel-1.2` is **not** a substitute for a formally verified proof assistant kernel (such as Lean 4) when formal peer-reviewed proof certificates are required.
- Solo-authored status: `l4rp7/vexil` has not yet undergone an independent third-party cryptographic or formal security audit.
