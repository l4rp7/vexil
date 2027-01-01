# Real-World Lean 4 Audit: 3,776 Files (16,169 Theorems) in 204 ms

Instead of testing `vexil`'s zero-dependency Lean 4 trust-escape auditor only on synthetic fixtures, we ran `vexil lean-audit <repo> --json` across four public, recognizable Lean 4 repositories (shallow-cloned at HEAD on 2027-01-01, median of 5 runs, no Lean/Lake toolchain required).

![Real-World Lean 4 Audit](vexil_real_lean_audit.png)

## Results (Median of 5 Runs)

| Repository | `.lean` Files | Theorems | Vexil Clean | `sorry` Files | Custom Axioms | Trust Escapes (`native_decide` etc.) | Naive `grep` False Alarms Cut | Median Scan Time |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `google-deepmind/formal-conjectures` | 3,192 | 14,627 | 363 | 2,823 | 1 | 90 (27 files) | **-9** | **175.5 ms** |
| `yangky11/miniF2F-lean4` | 492 | 488 | 4 | 488 | 0 | 0 | 0 | **5.4 ms** |
| `teorth/pfr` (Terence Tao) | 73 | 904 | 72 | 1 | 0 | 0 | **-1** | **18.9 ms** |
| `AlexKontorovich/PrimeNumberTheoremAnd` | 19 | 150 | 19 | 0 | 0 | 0 | **-1** | **4.1 ms** |
| **Total** | **3,776** | **16,169** | **458** | **3,312** | **1** | **90 (27 files)** | **-11** | **203.8 ms** |

Notes on findings:
- In `google-deepmind/formal-conjectures`, the 27 escape files are genuine `native_decide` usages (e.g. `ErdosProblems/313.lean`, `387.lean`, `389.lean`, `686.lean`, `GreensOpenProblems/39.lean`, and OEIS computational checks), and the 1 `axiom` file is the deliberate linter test fixture `FormalConjecturesTest/Util/Linters/StubLinter.lean:39`.
- In `teorth/pfr`, the 1 flagged file is `PFRPalomar/Challenge.lean` (6 open challenge `sorry`s); all 72 core PFR proof files are clean.
- In `PrimeNumberTheoremAnd`, naive `grep` threw a false alarm on line 18 (`/-! The axiom checks live in this file... -/`); `vexil lean-audit` cleared all 19 files in 4.1 ms.

## Two Real Bugs We Found & Fixed in Vexil's Own Auditor

Testing on real repos immediately exposed two false positives in our own `audit_lean_source` scanner, both now fixed with regression tests in `crates/vexil_cli/src/preprint.rs`:
1. **`teorth/pfr` (`PFR/ForMathlib/Entropy/RuzsaSetDist.lean:126`):** `aesop (add unsafe Set.sub_mem_sub, simp not_or)` uses `unsafe` as an `aesop` tactic priority modifier, not a Lean `unsafe def` compiler escape. Fixed by ignoring `add unsafe` / `erase unsafe` tactic priorities while still flagging declaration-level `unsafe`.
2. **`google-deepmind/formal-conjectures` (`FormalConjecturesUtil/Linters/StubLinter.lean:65`):** Splitting tokens on `.` turned the qualified syntax-kind ``Lean.Parser.Command.axiom`` into a standalone `axiom` token. Fixed by keeping `.` attached during tokenization while still catching qualified escapes like `Lean.ofReduceBool` and `Lean.trustCompiler`.

## What Static Auditing Still Cannot Catch (Honest Limits)

`vexil lean-audit` is a fast, zero-dependency lexical/token gate (204 ms for 3,776 files without installing Lean or building Mathlib). It does **not** replace Lean 4's kernel:
- A custom metaprogram/macro that synthesizes `sorryAx` or `ofReduceBool` dynamically at elaboration time without naming it in source will bypass any static scanner and requires `#print axioms` inside `lean`.
- It does not type-check theorem statements or verify that a file compiles.

## Reproduce in One Command

```bash
cargo build --release --bin vexil
./target/release/vexil lean-audit path/to/lean-repo --json --strict
```
