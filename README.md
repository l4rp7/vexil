# Vexil (`.vxl`) — v4.4.5

**Zero-dependency Rust compiler & scientific verification MCP server for AI agents (13 crates on `crates.io`, C11 + WASI backends, exact `BigInt` kernel).**

[![Crates.io](https://img.shields.io/crates/v/vexil_cli.svg)](https://crates.io/crates/vexil_cli) [![Official MCP Registry](https://img.shields.io/badge/MCP%20Registry-io.github.l4rp7%2Fvexil-2563eb.svg)](https://registry.modelcontextprotocol.io/v0.1/servers?search=vexil) [![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.25121139.svg)](https://doi.org/10.5281/zenodo.25121139) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) [![Website](https://img.shields.io/badge/Showcase-GitHub%20Pages-58a6ff.svg)](https://l4rp7.github.io/vexil/) [![Indexed on TensorBlock MCP Index](https://mcp-index.tensorblock.co/v1/servers/github-l4rp7-vexil-ee72a0a5/badge.svg)](https://www.tensorblock.co/mcp/servers/github-l4rp7-vexil-ee72a0a5)

*Not to be confused with `vexil-lang/vexil` (the binary schema language). See [Stability, Limitations & Trusted Computing Base](#stability-limitations--trusted-computing-base) for scope and trust boundaries.*

Instead of loading dozens of fragile tool schemas into an LLM context window or trusting unverified Python snippets, `vexil mcp` exposes **two bounded scientific tools by default** (`vexil_find` + `vexil_exec`) over a **64-tool catalog** (`52` native Rust kernels + `12` optional Python sidecar tools), returning compact, tamper-evident **SHA-256 execution receipts**.

```sh
# 1. Verify an outward-rounded Krawczyk root enclosure with a compact SHA-256 receipt
$ vexil sci-exec --receipt-mode compact 'r = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)'
{"ok":true,"r":{"r":"text[72]:certified=true,k=[1.414196077739,1.414231484099],contraction=3.533569e-3"},"h":"03fb65b1c4c15058"}

# 2. Catch mutability, typo, and undeclared @[io] effect errors with zero-cascade diagnostics
$ vexil check examples/broken_oracle_test.vxl
error[VXL-O001]: cannot assign to immutable binding `total` (declared at L4:2 with `let`; use `mut total`)
error[VXL-N001]: undefined variable `totl` (help: replace `totl` with `total`)
error[VXL-E001]: function `print` requires effect `@[io]` which is not declared in caller
note: 8 cascading error(s) suppressed by CEG
```
---

## Real-World Lean 4 Audit & Benchmarks

`vexil lean-audit` scans **3,776 real `.lean` files (16,169 theorems)** across `google-deepmind/formal-conjectures`, Terence Tao's `teorth/pfr`, Kontorovich & Tao's `PrimeNumberTheoremAnd`, and `yangky11/miniF2F-lean4` in **204 ms** (zero dependencies, no Lean/Lake install required)—catching **90 `native_decide` escapes** and eliminating **11 naive `grep` false alarms**.

```sh
vexil lean-audit path/to/lean-repo --json --strict
```

![Real-World Lean 4 Audit](benchmarks/real_world_lean_audit/vexil_real_lean_audit.png)

- **Lab notebook & honest limits (including 2 real bugs caught & fixed in our own scanner):** [benchmarks/real_world_lean_audit/README.md](benchmarks/real_world_lean_audit/README.md)
- **Adversarial verification benchmark (`Vexil-Audit-Hard-10`):** Naive CI **6/10**, Blind Frontier LLM **8/10** (2 silent false positives), Vexil **10/10** in **17.3 ms** — [benchmarks/vexil_audit_hard_10/README.md](benchmarks/vexil_audit_hard_10/README.md)

---

## 30-Second Quickstart

### 1. Install (Prebuilt Binary or `cargo`)

```sh
# Linux (x86_64 static musl, zero glibc dependency) & macOS (Apple Silicon + Intel) — verifies SHA-256 before extracting
curl -fsSL https://raw.githubusercontent.com/l4rp7/vexil/main/install.sh | sh

# Or install from crates.io (13 zero-dependency Rust crates)
cargo install vexil_cli
```

> **Updates & Privacy:** Vexil never phones home or checks for updates in the background. When you want to update a prebuilt binary, run `vexil self-update --check` or `vexil self-update` explicitly (verifies GitHub Release `.sha256` checksums fail-closed before replacing the binary).

Prebuilt Windows (`x86_64`), macOS (`arm64` + `x86_64`), and static Linux (`x86_64-musl`) archives with `.sha256` checksums are attached to every [GitHub Release](https://github.com/l4rp7/vexil/releases).

### 2. Run a Verified Kernel & Tamper-Evident Bundle

```sh
# Search the 64-tool scientific catalog
vexil sci-find "krawczyk" --k 3

# Execute a native interval-arithmetic Krawczyk check with a compact SHA-256 receipt
vexil sci-exec --receipt-mode compact 'r = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)'

# Package and verify a reproducible domain bundle
vexil wrap --domain math --bundle /tmp/demo_math --name demo-math
vexil wrap-verify /tmp/demo_math
```

Or run the full reproducible 60-second walkthrough: `bash examples/demo_60s.sh`.

### 3. Verified Base-Preprint Workflow (`vexil preprint`)

Humans rarely audit thousands of lines of agent-generated code directly. `vexil preprint` turns a kernel-verified witness (`.json`, plus optional `.vxl` source and `.lean` formal proof) into an arXiv-ready **base preprint scaffold** (`.tex` or `.md`) designed for human or AI co-authoring:

```sh
# 1. Generate a base preprint scaffold with a sealed VEXIL-VERIFIED certificate block
vexil preprint witness.json --source proof.vxl --lean proof.lean --format tex -o paper.tex

# 2. Expand the HUMAN/AI-EDITABLE sections (Abstract, Introduction, Proof Narrative, References)
#    following the embedded `% BEGIN AGENT-DRAFT-GUIDE` instructions—leaving `% BEGIN VEXIL-VERIFIED` untouched.

# 3. Verify before publishing:
#    (a) Cryptographic check (RECOMMENDED — re-runs vexil-kernel-1.2 on the witness; catches forged hashes):
vexil preprint --check paper.tex --witness witness.json --source proof.vxl --lean proof.lean

#    (b) Standalone drift check (accidental-edit detection only; does NOT defend against editing both a number and the inline hash):
vexil preprint --check paper.tex
```

Inside `vexil sci-exec` / `vexil mcp`, agents can also call `doc.preprint(witness_path, "tex")` to generate a base scaffold directly.

### 4. Connect to Claude Code / Cursor / Codex (MCP)

Print a ready-to-paste stdio MCP config:

```sh
vexil mcp --print-config
```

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

By default, `vexil mcp` exposes **only** `vexil_find` and `vexil_exec`. To also expose the 10 legacy `.vxl` compiler/IDE tools (`vexil_check`, `vexil_run`, `vexil_test`, etc.), opt in explicitly with `vexil mcp --full-tools`. See [`docs/MCP_GUIDE.md`](docs/MCP_GUIDE.md) for Claude Code, Cursor, and optional Python sidecar (`VEXIL_SIDECAR_PY`) setup.

#### Optional Empirical Companion Plugin (`vexil-evo`)

For noisy empirical biology, chemistry, or black-box optimization problems where pure formal proofs do not apply, pair `vexil mcp` with the optional [`l4rp7/vexil-evo`](https://github.com/l4rp7/vexil-evo) MCP companion (`vexil-evo-mcp`). `vexil-evo` runs K-Oracle Randomized Prior Networks, active falsification, and live arXiv/bioRxiv/OpenAlex contradiction feeds, exporting SHA-256 `vexil.empirical_evidence.v1` receipts honestly tagged `"opaque_axiom": ["vexil-evo-surrogate"]` (`formal: "none"`).

---

### 5. What Vexil (`.vxl`) Code Looks Like

```vxl
// Explicit algebraic effects (@[io]) + precondition contract + fallible return (! int)
fn safe_div(a: int, b: int) -> int ! int pre(b > 0) {
    guard b > 0 else fail 1;
    return a / b;
}

fn main() @[io] -> void {
    let r = safe_div(42, 6);
    println("ok");
}
```

## Verified Proof-of-Work (`verified-science-proofs`)

Every scientific workflow shipped in [`l4rp7/verified-science-proofs`](https://github.com/l4rp7/verified-science-proofs) is cross-checked across three independent stages (`vexil-kernel-1.2` + 60–65-digit `mpmath.iv` + Lean 4.33.1, 151 kernel rules across **12 domains**):

1. **Saltzman–Maasch 3D Cubic-Feedback Paleoclimate Model** (`arXiv:2508.15206v2`) — Bautin bifurcation surface
2. **Low-Noise Depolarizing Channel Capacity** (`arXiv:2612.27233v1`) — thresholds & 5-qubit superadditivity
3. **Dissipatively Coupled Nonlinear Cavities EP Restoration** (`arXiv:2612.12342v1`) — non-Hermitian exceptional-point restoration
4. **Class 3 Minimal Zero-One CRN Bautin Bifurcation** (`arXiv:2612.45461`) — chemical reaction network bifurcation
5. **Albouy–Cabral–Santos (2012) Problem 14** — 1+6, 1+7, 1+8 central configurations (11 classes, 23 Lean 4 theorems)
6. **5-Bus Lossy Heterogeneous $K_5$ PV Power-Flow** — 10 pairwise-disjoint real-torus equilibria (5 Lean 4 theorems)
7. **SIRS Cubic Codimension-3 Hopf Bifurcation** — epidemic endemic equilibrium & Hopf criticality (17 Lean 4 theorems)
8. **Continuous-Time Carrasco Conjecture Counterexample** (`arXiv:2612.40107v1`) — nonlinear Lur'e control & BigInt 4×4 Lyapunov PSD (15 Lean 4 theorems)
9. **Open Anisotropic Quantum Rabi Model + TRK $A^2$ Tricritical Point** (`arXiv:2601.09414v3`) — quantum optics & exact silver-ratio tricriticality (10 Lean 4 theorems)
10. **Odd-Elastic von Mises Truss Critical Exceptional Point** (`arXiv:2508.16107v2`) — mechanical metamaterials, codim-3 CEP & dual-regime Lyapunov PSD (17 Lean 4 theorems)
11. **FitzHugh–Nagumo Codim-3 Hopf–Bautin Bifurcation** — computational neuroscience, focal values $l_1, l_2$ & Lyapunov stability (14 Lean 4 theorems)
12. **Non-Reciprocal Swift–Hohenberg $O(2)$ Tricritical Bistability** — active matter patterns, traveling-wave Hopf & Lyapunov stability (15 Lean 4 theorems)

See [`REPRODUCE.md`](https://github.com/l4rp7/verified-science-proofs/blob/main/REPRODUCE.md) for zero-trust third-party reproduction commands and tamper tests.

---

## Stability, Limitations & Trusted Computing Base

### Component Stability
| Surface | Status | Guarantee |
| :--- | :--- | :--- |
| **`vexil-kernel-1.2` witness schema & 5 deterministic rules** | **Stable** | Backward-compatible across `v4.4.x` (verified on all 12 domains in `verified-science-proofs`) |
| **`vexil mcp` default 2-tool stdio protocol (`vexil_find`, `vexil_exec`) & `vexil preprint --check --witness`** | **Stable** | Wire format & cryptographic seal verification preserved across `v4.4.x` |
| **`.vxl` language syntax, stdlib modules & `--full-tools` IDE flags** | **Evolving** | Active development; minor versions may refine syntax and stdlib APIs |

### Known Limitations
- **Not a dependent-type theorem prover (not a Lean 4 replacement):** Vexil has **no dependent types**, **no interactive tactic engine**, **no totality/termination checker**, and **no Mathlib-scale math library**. For formal, peer-reviewed mathematical proofs, pair Vexil with Lean 4 (as in `l4rp7/verified-science-proofs`).
- **Narrow verification kernel, not a general SMT solver:** `vexil-kernel-1.2` checks 5 narrow deterministic witness rules (`ExactLinearConservation`, `LyapunovContractionWitness`, `IntervalEnclosureWitness`, `ExactIntegerSylvesterPSD`, `KrawczykRootWitness`). `ExactIntegerSylvesterPSD` supports `1×1`–`4×4` symmetric integer matrices (with arbitrary-precision `BigInt` arithmetic as of `v4.4.2`).
- **Small ecosystem & host requirements:** The `.vxl` standard library is intentionally compact, there is no package registry yet, and `--target native` requires a local C11 compiler (`cc`/`gcc`/`clang`).
- **Not an OS sandbox:** Executing compiled native `.vxl` programs (`vexil_run` under `--full-tools`) or invoking optional `[S]`-tier Python sidecar tools inherits local user permissions; isolate untrusted workloads in a VM or container (see [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md)).

### Trusted Computing Base (TCB) & Rigor Scope
- **Outward-rounded interval arithmetic:** `vexil-kernel-1.2` interval/Krawczyk checks track outward-rounded IEEE-754 bounds (compiled without FMA) rather than unchecked `float64` approximations.
- **Explicit TCB trust levels:**
  - The **Lean 4 kernel** (`0 sorry`, `0` custom axioms in `verified-science-proofs`) is the formally audited proof kernel.
  - The **Rust (`vexil-kernel-1.2`)** and **Python (`mpmath.iv`)** verifiers are independent cross-checked implementations; they are **not** themselves formally verified inside Lean 4.
- **Preprint verification scope:** `vexil preprint` generates a **base scaffold** whose sealed block is bound to the witness. Standalone `vexil preprint --check <file>` only checks accidental drift against the inline SHA-256 comment (`inline_drift_check`); pass `--witness <witness.json>` for cryptographic re-verification against `vexil-kernel-1.2` (`witness_verified`).
- **Catalog breakdown:** Of the **64** catalog tools, **52** execute natively in pure Rust (`[R]`-tier) and **12** delegate to an optional Python sidecar (`[S]`-tier, bounded by a 30s timeout and 16 MiB output cap, marked `"opaque_axiom"` in receipts).
- **Honest scope:** Vexil is independent, solo-authored software and research (not peer-reviewed or externally audited). Third-party reproduction, bug reports, and adversarial review are explicitly invited.

---

## The `.vxl` Compiler, Backends & Tooling

Underneath the scientific MCP runtime sits a **zero-dependency** pure-Rust compiler workspace (**13 crates on `crates.io`**, `0` external crates in core, MSRV `rustc 1.63.0`, `RUSTFLAGS="-D warnings"` clean, `244/244` workspace tests passing):

| Component | Details |
| :--- | :--- |
| **Language & Type System** | Explicit algebraic effects (`@[io]`, `@[fs]`, `@[net]`, `@[clock]`, `@[async]`, `@[dom]`), `Option`/`Result`, lists, structs, causal JSON error diagnostics (`vexil check --json`) |
| **Native & WebAssembly Backends** | Portable C11 (`--target native|c|cdylib`, compiled with `-ffp-contract=off`) and standalone WebAssembly / WASI Preview 1 (`--target wasm|wasi`) |
| **Verification Kernel (`vexil_verify`)** | `vexil-kernel-1.2`: arbitrary-precision `BigInt` conservation & `1..=4` Sylvester PSD, symbolic AD + outward-rounded interval Krawczyk prover, `source_sha256` binding, and shrinking property fuzzer |
| **Bundler & Lockfiles (`vexil_pkg`)** | Multi-file `import` bundler with cryptographic SHA-256 `vexil.lock` lockfiles (`vexil bundle`) |
| **LSP 3.17 Daemon (`vexild`)** | `crates/vexil_lsp` supports **completion, hover, go-to-definition, formatting, document symbols, diagnostics, and quick-fix code actions** |
| **Speed Profile** | 10k-step RK4: `1.29 ms` vs Python 3 `15.73 ms` (`12.2x` faster); 1M-step RK4: `11.49 ms` vs standalone `rustc -O` `8.16 ms` |

### Published Workspace Crates (13 Crates, Zero External Dependencies)

`vexil_cli` · `vexil_lexer` · `vexil_parser` · `vexil_ast` · `vexil_typeck` · `vexil_ir` · `vexil_verify` · `vexil_codegen_c` · `vexil_codegen_wasm` · `vexil_pkg` · `vexil_lsp` · `vexil_repl` · `vexil_ui`

---

## Documentation & Links

- **MCP Integration Guide:** [`docs/MCP_GUIDE.md`](docs/MCP_GUIDE.md)
- **Threat Model & Trust Boundaries:** [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md)
- **Language Specification & Tour:** [`docs/SPEC.md`](docs/SPEC.md) · [`docs/TOUR.md`](docs/TOUR.md)
- **Roadmap & Governance:** [`docs/ROADMAP.md`](docs/ROADMAP.md)
- **AI Agent Reference Card:** [`docs/VEXIL_AI_CARD.md`](docs/VEXIL_AI_CARD.md)
- **Citation & Permanent Archives:** [`CITATION.cff`](CITATION.cff) · [Zenodo DOI `10.5281/zenodo.25121139`](https://doi.org/10.5281/zenodo.25121139) · [Figshare Paper](https://doi.org/10.6084/m9.figshare.35306329)
- **License:** MIT ([`LICENSE`](LICENSE))
