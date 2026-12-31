# Vexil Public Launch Posts (Zero-Hype, Fact-Checked)

All numbers below are measured live on `l4rp7/vexil` `v4.3.0` (`237/237` workspace tests, `0` warnings).

---

## 1. Show HN

**Title:** Show HN: Vexil – Zero-dep Rust MCP server & narrow proof-witness checker for AI scientific workflows

**Body:**
Hi HN — I built Vexil (`https://github.com/l4rp7/vexil`), a zero-dependency Rust CLI/compiler and stateful MCP server (`vexil_find` + `vexil_exec`) designed to give AI agents deterministic numerical kernels and cryptographic execution receipts.

What actually works today (`v4.3.0`):
- **51 native zero-dep Rust kernels + 12 opt-in Python sidecars** across math (`math.lin.solve`, `math.lin.eig_sym`, `math.iv.krawczyk`, `math.ode.hopf_l1`), physics, stats, chemistry, biology, signal processing, climate, and materials. Sidecars are explicitly tagged as `"opaque_axiom"`.
- **Speed**: On a 10,000-step RK4 harmonic oscillator (`phys.ode.rk4_harmonic`), `vexil sci-exec` runs in **1.29 ms** vs **15.73 ms** for `python3 -c` (**12.2× faster**); on 1M steps it runs in **11.49 ms** vs **8.16 ms** for standalone `rustc -O` (~3.3 ms CLI/receipt overhead).
- **Compact receipts**: `--receipt-mode compact` cuts round-trip JSON token overhead by **32.5%** (`7,584` -> `5,117` tokens across 100 tasks, vs `4,160` raw Python stdout) while preserving a 64-bit SHA-256 prefix; agent-emitted code tokens are **1.41× fewer** (`1,978` vs `2,789`).
- **Real case study**: We used `vexil-kernel-1.2` (`vexil kernel-check`) alongside 60-digit `mpmath.iv` interval arithmetic and Lean 4 (`0 sorry`) to certify a codimension-2 supercritical Bautin bifurcation in a Class 3 minimal zero-one chemical reaction network (`https://github.com/l4rp7/verified-science-proofs`).

What it is *not*:
- `vexil verify` is interval/sign abstract interpretation + boundary fuzzing, not a general SMT solver (`vexil-kernel-1.2` checks three specific proof-witness rules).
- Our 60-case repair suite and 100-task suite are author-written regression suites; I've included an open 24-task unseen LLM harness (`examples/e2e_llm_eval.py`) so anyone can run their own model head-to-head against Python.

60-second local demo: `bash examples/demo_60s.sh`. Feedback and critique welcome.

---

## 2. r/rust

**Title:** Vexil v4.3.0: Zero-external-crate Rust compiler, MCP/LSP server, SHA-256 lockfiles, and 51 scientific kernels (MSRV 1.63)

**Body:**
I've been building Vexil (`https://github.com/l4rp7/vexil`), a 13-crate workspace with **zero external crates** in core, MSRV `1.63.0`, `RUSTFLAGS="-D warnings"` clean, and `237/237` passing tests.

Highlights from a Rust engineering standpoint:
- Panic-free Pratt parser + poison-taint cascade suppression + speculative verified auto-fix patching (re-parses and re-typechecks candidate edits in-memory before marking `verified: true`).
- Inline-closure effect inheritance (`list_map`/`list_filter`/`list_reduce` lambdas inherit enclosing `allowed_effects`, rejecting `@[io]` leaks in pure functions).
- Dual native C11 + pure-Rust WASI Preview 1 backend with stdout/stderr parity tests.
- Pure-`std` FIPS 180-4 SHA-256 lockfiles (`vexil_pkg`) and a 2-tool stateful stdio MCP server (`vexil mcp`) with 51 native numerical kernels (including partial-pivoting linear solve, Jacobi symmetric eigenvalues, 1D interval Krawczyk certification, and Hopf $l_1$).

Happy to hear feedback on the zero-dep trade-off, C11/WASI codegen, or the narrow proof-witness kernel (`crates/vexil_verify/src/kernel.rs`).
