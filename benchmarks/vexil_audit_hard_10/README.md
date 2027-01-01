# Vexil-Audit-Hard-10

Balanced 50/50 adversarial scientific verification benchmark (`H1–H10`) built to eliminate factorable shortcuts: unstructured 20-digit coprime 4×4 matrices differing by 1 in the 21st digit, 40-digit coprime 5-term conservation sums, razor-thin outward-rounded Krawczyk enclosures, comment/string-laced Lean 4 modules vs. buried `sorryAx`, and real 80-line `vexil preprint` LaTeX certificates with a single flipped digit vs. an intact control.

![Vexil-Audit-Hard-10 Benchmark](vexil_audit_hard_10_benchmark.png)

## Summary Results

| Verifier | Pass Rate | Failure Modes | Total Time |
| :--- | :--- | :--- | :--- |
| **Naive CI** (`numpy.float64` + regex `grep` + marker-only SHA) | **6/10 (60%)** | Fails H1 (198-bit SPD), H4 (40-digit sum=0), H8 (Lean comments/strings), H9 (1-digit tamper) | — |
| **Blind Tool-Free Frontier LLM** (isolated, no external tools) | **8/10 (80%)** | **2 silent false positives**: approved non-PSD matrix H2 (`delta_4 < 0`, 195-bit) and tampered LaTeX preprint H9 | — |
| **Vexil v4.4.3** (zero-dependency Rust release binary) | **10/10 (100%)** | 0 errors | **17.3 ms** (~1.73 ms/task) |

## One-Command Reproduction

```bash
cargo build --release --bin vexil
python3 benchmarks/vexil_audit_hard_10/run.py
```
