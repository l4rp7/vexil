# Vexil Threat Model & Trust Boundaries (`v4.4.3`)

This document states the explicit security assumptions, trust boundaries, and non-goals of `l4rp7/vexil` (alpha / early-stage software).

## 1. Trusted Computing Base (TCB)

| Component | Role | Trust Assumption |
| :--- | :--- | :--- |
| **Core Rust workspace (13 crates)** | Lexer, parser, typechecker, IR, C11/WASM codegen, `vexil-kernel-1.2`, CLI, MCP, LSP | Zero external third-party crates; compiled with `RUSTFLAGS="-D warnings"`. Not formally verified in Lean 4 or Coq. |
| **`vexil-kernel-1.2` witness checker** | Outward-rounded interval arithmetic, Krawczyk, Lyapunov, and pure-Rust `BigInt` conservation & `1..=4` Sylvester PSD checks | Interval rules rely on IEEE-754 outward-rounded enclosure arithmetic in Rust (without FMA). High-assurance proofs should be cross-checked independently (e.g., `mpmath.iv` + Lean 4, as in `l4rp7/verified-science-proofs`). |
| **Optional `[S]`-tier Python sidecar** | 12 specialized numerical/statistical tools (`examples/vexil_sidecar_worker.py`) | Runs as an explicit local subprocess when invoked (30s timeout, 16 MiB stdout cap); inherits the local user's Python environment and OS permissions. |
| **Installer (`install.sh`)** | Downloads prebuilt release archives (`linux-musl`, `macos-arm64/x86_64`, `windows-x86_64`) | Enforces TLS 1.2+ and verifies SHA-256 checksums against the release `.sha256` file before extraction; falls back to `cargo install vexil_cli` if no archive matches. |

## 2. Assets & Threat Scenarios

### A. Untrusted `.vxl` Source or Witness JSON
- **Threat**: Crafted `.vxl` files, deeply nested expressions, or malformed witness JSON triggering panics, stack overflows, or unbounded allocation in `vexil check`, `vexil verify`, `vexil kernel-check`, or `vexild`.
- **Mitigation**: Pure safe Rust across core modules, explicit error diagnostics instead of `unwrap()` on user input, arbitrary-precision `BigInt` (capped at 10,000 decimal digits), bounded JSON recursion (`MAX_JSON_DEPTH = 64`), strict UTF-8 string validation, bounded interval DAG evaluation (`MAX_DAG_NODES = 4,096`) with finite-interval enforcement, and adversarial red-team/fuzz checks in CI.

### B. MCP Stdio Server (`vexil mcp`)
- **Threat**: Prompt-injected or malformed JSON-RPC tool calls from an LLM client attempting arbitrary command execution, path traversal, or memory exhaustion.
- **Mitigation**: `vexil mcp` runs locally over stdio (no remote server or network listener) and defaults to a bounded 2-tool scientific surface (`vexil_find` + `vexil_exec`) with strict JSON schema validation. Legacy compiler/IDE tools (`vexil_check`, `vexil_run`, `vexil_test`, etc.) are disabled by default and require opting in via `vexil mcp --full-tools`. Callers running untrusted prompts should still isolate the host process (e.g., container/VM) if `[S]`-tier sidecars or file-system stdlib functions are enabled.

### C. Preprint Tampering (`vexil preprint --check`)
- **Threat**: Prose edits (by a human or AI co-author) accidentally or maliciously altering certified numbers, hashes, or axiom counts inside a generated `.tex` / `.md` preprint.
- **Mitigation**:
  - **Standalone `vexil preprint --check <file>` (`inline_drift_check`)**: Detects accidental edits inside `% BEGIN VEXIL-VERIFIED` / `<!-- BEGIN VEXIL-VERIFIED -->` against the inline SHA-256 comment. Does **not** defend against an adversary who edits both a number and the inline comment.
  - **Cryptographic `vexil preprint --check <file> --witness <witness.json> [--source <.vxl>] [--lean <.lean>]` (`witness_verified`)**: Re-runs `vexil-kernel-1.2` on the witness and compares the recomputed sealed block hash against the file, rejecting forged inline hashes, duplicate `VEXIL-VERIFIED` markers, LaTeX `\iffalse`/`comment` hiding around sealed blocks, and Lean 4 soundness escapes (`sorryAx`, `private axiom`, `native_decide`, `unsafe`, `implemented_by`, `extern`, `ofReduceBool`, `trustCompiler`, char-literal string desync, and `s!"..."` interpolation hiding) with exit code `1`.

### D. Package Lockfile Integrity (`vexil.lock`)
- **Threat**: Tampered or drifted dependency artifacts in reproducible scientific runs.
- **Mitigation**: `vexil.lock` pins SHA-256 hashes verified before execution.

## 3. Explicit Non-Goals
- `vexil` is **not** a multi-tenant OS sandbox for arbitrary untrusted native binaries or C11 output compiled with a host C compiler.
- `vexil-kernel-1.2` is **not** a substitute for a formally verified proof assistant kernel (such as Lean 4) when formal peer-reviewed proof certificates are required.
- Solo-authored alpha status: `l4rp7/vexil` has not undergone an independent third-party cryptographic or formal security audit.

### External Provenance Receipt Ledger (`--receipt-log` & `--sign-key-env`)
- **Why:** `vexil preprint --check --witness` proves *consistency* between a manuscript and its witness, not *provenance* if the same agent has write access to both the `.tex` and `.json` files and re-runs the generator.
- **Mitigation:** Pass `--receipt-log <ledger.jsonl>` (stored outside the agent's write scope, e.g., CI artifact or read-only mount) and optionally `--sign-key-env <ENV_VAR>` (RFC 2104 HMAC-SHA256 verified in constant time). `vexil preprint --check ... --receipt-log <ledger.jsonl> --sign-key-env <ENV_VAR>` validates the full hash chain from `seq=1..N`, verifies every HMAC signature, and confirms the manuscript's `(witness_sha256, block_sha256)` pair was recorded by the key holder.
