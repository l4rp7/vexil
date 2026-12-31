# Vexil (`.vxl`) — v4.4.0

> **Disambiguation:** This is **Vexil (`.vxl`)**, a zero-dependency Rust compiler & scientific verification MCP server (`l4rp7/vexil`)—not to be confused with `vexil-lang/vexil`, the binary schema definition language.

[![Crates.io](https://img.shields.io/crates/v/vexil_cli.svg)](https://crates.io/crates/vexil_cli) [![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.25121139.svg)](https://doi.org/10.5281/zenodo.25121139) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) [![Website](https://img.shields.io/badge/Showcase-GitHub%20Pages-58a6ff.svg)](https://l4rp7.github.io/vexil/)

**Drop-in verified scientific & numerical execution for AI coding agents, backed by a zero-dependency pure-Rust compiler (13 crates on `crates.io`).**

Instead of loading dozens of fragile tool schemas into an LLM context window or trusting unverified Python snippets, `vexil mcp` gives Claude Code, Cursor, and Codex **two core scientific tools** (`vexil_find` + `vexil_exec`) over a **64-tool catalog** (`52` native Rust kernels + `12` optional Python sidecar tools), returning compact, tamper-evident **SHA-256 execution receipts**.

---

## 30-Second Quickstart

### 1. Install (Prebuilt Binary or `cargo`)

```sh
# Linux (x86_64) & macOS (Apple Silicon; Intel falls back to cargo) — verifies SHA-256 before extracting
curl -fsSL https://raw.githubusercontent.com/l4rp7/vexil/main/install.sh | sh

# Or install from crates.io (13 zero-dependency Rust crates)
cargo install vexil_cli
```

### 2. Run a Verified Kernel & Tamper-Evident Bundle

```sh
# Search the 64-tool scientific catalog
vexil sci-find "krawczyk" --k 3

# Execute a native interval-arithmetic Krawczyk check with a compact SHA-256 receipt
vexil sci-exec --receipt-mode compact 'r = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)'

# Generate a tamper-evident arXiv-ready LaTeX/Markdown preprint from a verified witness
vexil preprint witness.json --source proof.vxl --format tex -o paper.tex
vexil preprint --check paper.tex   # verifies prose edits did not alter any certified number

# Package and verify a reproducible domain bundle
vexil wrap --domain math --bundle /tmp/demo_math --name demo-math
vexil wrap-verify /tmp/demo_math
```

Or run the full reproducible 60-second walkthrough: `bash examples/demo_60s.sh`.

### 3. Connect to Claude Code / Cursor / Codex (MCP)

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

See [`docs/MCP_GUIDE.md`](docs/MCP_GUIDE.md) for full Claude Code (`claude mcp add`), Cursor, optional Python sidecar (`VEXIL_SIDECAR_PY`), and legacy `.vxl` tool documentation.

---

### 4. What Vexil (`.vxl`) Code Looks Like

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

Every scientific workflow shipped in [`l4rp7/verified-science-proofs`](https://github.com/l4rp7/verified-science-proofs) is cross-checked across three independent stages (`vexil-kernel-1.2` + 60–65-digit `mpmath.iv` + Lean 4.33.1, 87 kernel rules across 7 domains):

1. **Saltzman–Maasch 3D Cubic-Feedback Paleoclimate Model** (`arXiv:2508.15206v2`) — Bautin bifurcation surface
2. **Low-Noise Depolarizing Channel Capacity** (`arXiv:2612.27233v1`) — thresholds & 5-qubit superadditivity
3. **Dissipatively Coupled Nonlinear Cavities EP Restoration** (`arXiv:2612.12342v1`) — non-Hermitian exceptional-point restoration
4. **Class 3 Minimal Zero-One CRN Bautin Bifurcation** (`arXiv:2612.45461`) — chemical reaction network bifurcation
5. **Albouy–Cabral–Santos (2012) Problem 14** — 1+6, 1+7, 1+8 central configurations (11 classes, 23 Lean 4 theorems)
6. **5-Bus Lossy Heterogeneous $K_5$ PV Power-Flow** — 10 pairwise-disjoint real-torus equilibria (5 Lean 4 theorems)

See [`REPRODUCE.md`](https://github.com/l4rp7/verified-science-proofs/blob/main/REPRODUCE.md) for zero-trust third-party reproduction commands and tamper tests.

---

## Trusted Computing Base & Rigor Scope

- **Outward-rounded interval/ball arithmetic:** `vexil-kernel-1.2` Krawczyk checks, `Arb/FLINT`, and `mpmath.iv` track mathematically rigorous real-number enclosures with guaranteed rounding bounds—not unverified `float64` approximations.
- **Explicit TCB trust levels:**
  - The **Lean 4 kernel** (`0 sorry`, `0` custom axioms) is the formally audited proof kernel.
  - The **Rust (`vexil-kernel-1.2`)** and **Python (`mpmath.iv`)** verifiers are independent cross-checked implementations; they are **not** themselves formally verified inside Lean 4.
- **Honest scope:** Vexil is independent, solo-authored software and research (not peer-reviewed or externally audited). Third-party reproduction, bug reports, and adversarial review are explicitly invited.
- **Catalog breakdown:** Of the 63 catalog tools, **51** execute natively in pure Rust and **12** delegate to an optional Python sidecar (marked `"opaque_axiom"` in receipts). `vexil-kernel-1.2` verifies narrow, well-defined interval/Krawczyk/Sylvester rules rather than acting as a general-purpose SMT solver.

---

## The `.vxl` Compiler, Backends & Tooling

Underneath the scientific MCP runtime sits a complete, **zero-dependency** pure-Rust compiler workspace (**13 crates on `crates.io`**, `0` external crates in core, MSRV `rustc 1.63.0`, `RUSTFLAGS="-D warnings"` clean):

| Component | Details |
| :--- | :--- |
| **Language & Type System** | Explicit algebraic effects (`@[io]`, `@[fs]`, `@[net]`, `@[clock]`, `@[async]`, `@[dom]`), `Option`/`Result`, lists, structs, causal JSON error diagnostics (`vexil check --json`) |
| **Native & WebAssembly Backends** | Portable C11 (`--target native|c|cdylib`, compiled with `-ffp-contract=off`) and standalone WebAssembly / WASI Preview 1 (`--target wasm|wasi`) |
| **Verification Kernel (`vexil_verify`)** | Frozen `vexil-kernel-1.2` symbolic AD + outward-rounded interval Krawczyk prover, `source_sha256` binding, and shrinking property fuzzer |
| **Bundler & Lockfiles (`vexil_pkg`)** | Multi-file `import` bundler with cryptographic SHA-256 `vexil.lock` lockfiles (`vexil bundle`) |
| **LSP 3.17 Daemon (`vexild`)** | `crates/vexil_lsp` supports **completion, hover, go-to-definition, formatting, document symbols, diagnostics, and quick-fix code actions** |
| **Speed Profile** | 10k-step RK4: `1.29 ms` vs Python 3 `15.73 ms` (`12.2x` faster); 1M-step RK4: `11.49 ms` vs standalone `rustc -O` `8.16 ms` |

### Published Crates (`vexil_cli v4.4.0` · 12 core crates `v4.3.0`)

`vexil_cli` · `vexil_lexer` · `vexil_parser` · `vexil_ast` · `vexil_typeck` · `vexil_ir` · `vexil_verify` · `vexil_codegen_c` · `vexil_codegen_wasm` · `vexil_pkg` · `vexil_lsp` · `vexil_repl` · `vexil_ui`

---

## Documentation & Links

- **MCP Integration Guide:** [`docs/MCP_GUIDE.md`](docs/MCP_GUIDE.md)
- **Language Specification & Tour:** [`docs/SPEC.md`](docs/SPEC.md) · [`docs/TOUR.md`](docs/TOUR.md)
- **Roadmap:** [`docs/ROADMAP.md`](docs/ROADMAP.md)
- **AI Agent Reference Card:** [`docs/VEXIL_AI_CARD.md`](docs/VEXIL_AI_CARD.md)
- **Citation & Permanent Archives:** [`CITATION.cff`](CITATION.cff) · [Zenodo DOI `10.5281/zenodo.25121139`](https://doi.org/10.5281/zenodo.25121139) · [Figshare Paper](https://doi.org/10.6084/m9.figshare.35306329)
- **License:** MIT ([`LICENSE`](LICENSE))
