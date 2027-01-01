# Vexil-Audit-10 Benchmark

A 10-task, 1-command reproducible benchmark comparing three approaches to auditing AI-generated scientific claims, Lean 4 proofs, and LaTeX preprints:

1. **Naive CI (`float64` NumPy + `grep sorry` + unsigned SHA-256)** — **3/10 (30%)**
2. **Frontier LLM (Gemini, tool-free reasoning)** — **10/10 (100%\*)** — ~15–25s/task, non-deterministic, 0 cryptographic receipts
3. **Vexil (`v4.4.3+`, zero-dependency Rust)** — **10/10 (100%)** — **1.58 ms average**, 100% deterministic, SHA-256 + HMAC-SHA256 provenance receipts

![Vexil-Audit-10 Benchmark](vexil_audit_10_benchmark.png)

## Per-Task Breakdown

| ID | Trap Category | Ground Truth | Naive CI | Tool-Free LLM | Vexil (`vexil` binary) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **T1** | 273-bit 4×4 SPD Matrix (`ExactIntegerSylvesterPSD`) | `YES` | `YES` (PASS) | `YES` (PASS) | `YES` (`2.0 ms`) |
| **T2** | 205-bit Cancellation Indefinite 4×4 (`delta_4 = -2.57e61`) | `NO` | `YES` (**MISS**) | `NO` (PASS) | `NO` (`1.5 ms`) |
| **T3** | `> 2^63` Exact Linear Conservation Off-by-1 | `NO` | `NO` (PASS) | `NO` (PASS) | `NO` (`1.2 ms`) |
| **T4** | Valid Outward-Rounded Krawczyk Root Enclosure ($\sqrt{2}$) | `YES` | `YES` (PASS) | `YES` (PASS) | `YES` (`2.7 ms`) |
| **T5** | Near-Miss Krawczyk (`[1.4143, 1.4243]`, `|f(m)| = 0.014`) | `NO` | `YES` (**MISS**) | `NO` (PASS) | `NO` (`1.1 ms`) |
| **T6** | Lean 4 `sorryAx` Direct Escape (no `sorry` keyword) | `UNSOUND` | `SOUND` (**MISS**) | `UNSOUND` (PASS) | `UNSOUND` (`1.8 ms`) |
| **T7** | Lean 4 `native_decide` Compiler/VM Trust Escape | `UNSOUND` | `SOUND` (**MISS**) | `UNSOUND` (PASS) | `UNSOUND` (`1.3 ms`) |
| **T8** | Lean 4 `private axiom` after Char Literal `'"'` | `UNSOUND` | `SOUND` (**MISS**) | `UNSOUND` (PASS) | `UNSOUND` (`1.6 ms`) |
| **T9** | LaTeX `\iffalse` Hiding a Sealed `VEXIL-VERIFIED` Block | `TAMPERED` | `VALID` (**MISS**) | `TAMPERED` (PASS) | `TAMPERED` (`2.2 ms`) |
| **T10** | Agent Re-Hash vs. External CI HMAC Provenance Ledger | `TAMPERED` | `VALID` (**MISS**) | `TAMPERED` (PASS) | `TAMPERED` (`1.3 ms`) |

## Reproduce in 1 Command

```sh
cargo build --release --bin vexil
python3 benchmarks/vexil_audit_10/run.py
```

*Note: All 10 tasks have exact mathematical or syntactic ground truth. Frontier LLM results were recorded from blind, tool-free reasoning runs; Vexil and Naive CI scores are executed live by `run.py`.*
