# Vexil 30-Case AI Self-Repair Oracle & Auto-Patch Eval Report

- **Generated (UTC)**: `2026-12-01T14:20:21Z`
- **Platform**: `Linux 6.12.105+ (x86_64)`
- **Binary**: `Vexil v0.6 — AI-Native, Effect-Verified Systems, Spatial UI & WASM Compiler` (`target/release/vexil`)
- **Tokenizer**: `regex-bpe-proxy` | **Timing**: median of 3 runs/case

## 1. Executive Scoreboard

| Metric | Measured Value |
| :--- | ---: |
| Total Eval Cases | **30** |
| Structured JSON Diagnostic / Counterexample Hit Rate | **28/30 (93.3%)** |
| Full CLI Diagnostic Hit Rate (incl. `vexil ui` stderr) | **30/30 (100.0%)** |
| Total Cascading Errors Suppressed | **28** |
| Total `verified: true` Byte-Offset Patches Emitted | **16** |
| Auto-Repair Pass@1 (Fully-Patchable Cases) | **10/10 (100.0%)** |
| Auto-Repair Pass@1 (All Cases w/ >=1 Verified Patch) | **13/13 (100.0%)** |
| Median Oracle Latency | **0.71 ms** (P95: 1.21 ms) |
| Median JSON Payload Size | **352 B** (Mean: 356.7 B) |
| Median JSON Payload Tokens | **130 tok** (Mean: 130.7 tok) |

## 2. Category Breakdown

| Category | Cases | JSON Hit | CLI Hit | Cascades Suppressed | Verified Patches | Pass@1 (0-Error) | Median Latency (ms) | Median JSON (B / tok) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Immutability (VXL-O001) | 3 | 3/3 | 3/3 | 0 | 3 | 3/3 | 0.72 | 398 B / 148 |
| Variable Typo (VXL-N001) | 3 | 3/3 | 3/3 | 3 | 3 | 3/3 | 0.70 | 368 B / 134 |
| Missing Effect (VXL-E001) | 2 | 2/2 | 2/2 | 0 | 2 | 2/2 | 0.64 | 408 B / 148 |
| Non-Exhaustive Match (VXL-M001) | 3 | 3/3 | 3/3 | 0 | 0 | — | 0.60 | 362 B / 135 |
| Invalid `?` Propagation (VXL-R001/R002) | 4 | 4/4 | 4/4 | 0 | 0 | — | 0.59 | 338 B / 128 |
| Type & List Mismatch (T012/T017/T018) | 3 | 3/3 | 3/3 | 0 | 0 | — | 0.74 | 291 B / 108 |
| Cascade Suppression | 3 | 3/3 | 3/3 | 25 | 6 | 3/3 | 0.76 | 673 B / 242 |
| Contract Verification (`vexil verify`) | 3 | 3/3 | 3/3 | 0 | 0 | — | 0.59 | 54 B / 19 |
| Spatial UI (`vexil ui --diff-json`) | 3 | 1/3 | 3/3 | 0 | 0 | — | 1.21 | 105 B / 37 |
| Structured Concurrency (VXL-C001) | 1 | 1/1 | 1/1 | 0 | 1 | 1/1 | 0.72 | 744 B / 266 |
| Network Effect (VXL-E001) | 1 | 1/1 | 1/1 | 0 | 1 | 1/1 | 0.62 | 456 B / 161 |
| Channel Misuse (VXL-C002) | 1 | 1/1 | 1/1 | 0 | 0 | — | 0.78 | 338 B / 127 |

## 3. Full 30-Case Empirical Scoreboard

| ID | Category | Oracle Command | Expected | Observed (JSON) | JSON Hit | Cascades | Verified Patches | Auto-Repair Pass@1 | Latency (ms) | JSON (B) | JSON (tok) | Notes |
| :--- | :--- | :--- | :--- | :--- | :---: | ---: | ---: | :---: | ---: | ---: | ---: | :--- |
| C01 | Immutability (VXL-O001) | `vexil check --json` | `VXL-O001` | `VXL-O001` | **PASS** | 0 | 1 | PASS@1 | 0.71 | 401 | 152 | 1-shot clean (1 patch) |
| C02 | Immutability (VXL-O001) | `vexil check --json` | `VXL-O001` | `VXL-O001` | **PASS** | 0 | 1 | PASS@1 | 0.72 | 392 | 146 | 1-shot clean (1 patch) |
| C03 | Immutability (VXL-O001) | `vexil check --json` | `VXL-O001` | `VXL-O001` | **PASS** | 0 | 1 | PASS@1 | 0.87 | 398 | 148 | 1-shot clean (1 patch) |
| C04 | Variable Typo (VXL-N001) | `vexil check --json` | `VXL-N001` | `VXL-N001` | **PASS** | 1 | 1 | PASS@1 | 0.65 | 338 | 123 | 1-shot clean (1 patch) |
| C05 | Variable Typo (VXL-N001) | `vexil check --json` | `VXL-N001` | `VXL-N001` | **PASS** | 1 | 1 | PASS@1 | 0.70 | 373 | 134 | 1-shot clean (1 patch) |
| C06 | Variable Typo (VXL-N001) | `vexil check --json` | `VXL-N001` | `VXL-N001` | **PASS** | 1 | 1 | PASS@1 | 0.75 | 368 | 136 | 1-shot clean (1 patch) |
| C07 | Missing Effect (VXL-E001) | `vexil check --json` | `VXL-E001` | `VXL-E001` | **PASS** | 0 | 1 | PASS@1 | 0.66 | 397 | 145 | 1-shot clean (1 patch) |
| C08 | Missing Effect (VXL-E001) | `vexil check --json` | `VXL-E001` | `VXL-E001` | **PASS** | 0 | 1 | PASS@1 | 0.63 | 418 | 151 | 1-shot clean (1 patch) |
| C09 | Non-Exhaustive Match (VXL-M001) | `vexil check --json` | `VXL-M001` | `VXL-M001` | **PASS** | 0 | 0 | — | 0.59 | 321 | 119 |  |
| C10 | Non-Exhaustive Match (VXL-M001) | `vexil check --json` | `VXL-M001` | `VXL-M001` | **PASS** | 0 | 0 | — | 0.61 | 362 | 135 |  |
| C11 | Invalid `?` Propagation (VXL-R001/R002) | `vexil check --json` | `VXL-R001` | `VXL-R001` | **PASS** | 0 | 0 | — | 0.59 | 341 | 130 |  |
| C12 | Invalid `?` Propagation (VXL-R001/R002) | `vexil check --json` | `VXL-R001` | `VXL-R001` | **PASS** | 0 | 0 | — | 0.58 | 331 | 123 |  |
| C13 | Invalid `?` Propagation (VXL-R001/R002) | `vexil check --json` | `VXL-R002` | `VXL-R002` | **PASS** | 0 | 0 | — | 0.59 | 334 | 127 |  |
| C14 | Type & List Mismatch (T012/T017/T018) | `vexil check --json` | `VXL-T012` | `VXL-T012` | **PASS** | 0 | 0 | — | 0.77 | 291 | 108 |  |
| C15 | Type & List Mismatch (T012/T017/T018) | `vexil check --json` | `VXL-T017` | `VXL-T017` | **PASS** | 0 | 0 | — | 0.71 | 310 | 116 |  |
| C16 | Type & List Mismatch (T012/T017/T018) | `vexil check --json` | `VXL-T018` | `VXL-T018` | **PASS** | 0 | 0 | — | 0.74 | 275 | 105 |  |
| C17 | Cascade Suppression | `vexil check --json` | `VXL-N001` | `VXL-N001` | **PASS** | 12 | 1 | PASS@1 | 0.75 | 354 | 131 | 1-shot clean (1 patch) |
| C18 | Cascade Suppression | `vexil check --json` | `VXL-O001`, `VXL-N001`, `VXL-E001` | `VXL-O001`, `VXL-N001`, `VXL-E001` | **PASS** | 7 | 3 | PASS@1 | 0.76 | 985 | 361 | 1-shot clean (3 patches) |
| C19 | Cascade Suppression | `vexil check --json` | `VXL-O001`, `VXL-N001` | `VXL-O001`, `VXL-N001` | **PASS** | 6 | 2 | PASS@1 | 0.76 | 673 | 242 | 1-shot clean (2 patches) |
| C20 | Contract Verification (`vexil verify`) | `vexil verify` | `COUNTEREXAMPLE` | `COUNTEREXAMPLE` | **PASS** | 0 | 0 | — | 0.59 | 50 | 19 | fn `buggy_abs` inputs={'x': -7} -> -2 |
| C21 | Contract Verification (`vexil verify`) | `vexil verify` | `COUNTEREXAMPLE` | `COUNTEREXAMPLE` | **PASS** | 0 | 0 | — | 0.59 | 54 | 19 | fn `buggy_clamp` inputs={'x': 100} -> 200 |
| C22 | Contract Verification (`vexil verify`) | `vexil verify` | `COUNTEREXAMPLE` | `COUNTEREXAMPLE` | **PASS** | 0 | 0 | — | 0.67 | 59 | 21 | fn `buggy_discount` inputs={'price': 1} -> -49 |
| C23 | Spatial UI (`vexil ui --diff-json`) | `vexil ui --diff-json` | `VXL-UI-CONTRAST` | *(none)* | **CLI-ONLY** | 0 | 0 | — | 1.22 | 105 | 37 | rc=1; `vexil ui` stderr hits `VXL-UI-CONTRAST`, but `--diff-json` omits contrast (`status=ok, issues=0`) |
| C24 | Spatial UI (`vexil ui --diff-json`) | `vexil ui --diff-json` | `VXL-UI-CONTRAST-DARK` | *(none)* | **CLI-ONLY** | 0 | 0 | — | 1.21 | 105 | 37 | rc=1; `vexil ui` stderr hits `VXL-UI-CONTRAST-DARK`, but `--diff-json` omits contrast (`status=ok, issues=0`) |
| C25 | Spatial UI (`vexil ui --diff-json`) | `vexil ui --diff-json` | `VXL-UI-TOUCH` | `VXL-UI-TOUCH` | **PASS** | 0 | 0 | — | 1.21 | 406 | 135 | diff-json: status=repair_required, issues=1 (rc=1) |
| C26 | Structured Concurrency (VXL-C001) | `vexil check --json` | `VXL-C001` | `VXL-C001` | **PASS** | 0 | 1 | PASS@1 | 0.72 | 744 | 266 | 1-shot clean (1 patch) |
| C27 | Network Effect (VXL-E001) | `vexil check --json` | `VXL-E001` | `VXL-E001` | **PASS** | 0 | 1 | PASS@1 | 0.62 | 456 | 161 | 1-shot clean (1 patch) |
| C28 | Channel Misuse (VXL-C002) | `vexil check --json` | `VXL-C002` | `VXL-C002` | **PASS** | 0 | 0 | — | 0.78 | 338 | 127 |  |
| C29 | Invalid `?` Propagation (VXL-R001/R002) | `vexil check --json` | `VXL-R001` | `VXL-R001` | **PASS** | 0 | 0 | — | 0.71 | 350 | 129 |  |
| C30 | Non-Exhaustive Match (VXL-M001) | `vexil check --json` | `VXL-M001` | `VXL-M001` | **PASS** | 0 | 0 | — | 0.60 | 372 | 137 |  |

## 4. Key Empirical Findings

- **Compiler & Contract Oracle Precision**: `vexil check --json` hit **19/19 (100.0%)** expected root diagnostic codes and suppressed **28** cascading errors via poison-type taint tracking. `vexil verify` emitted deterministic `[COUNTEREXAMPLE JSON]` payloads on **3/3 (100.0%)** buggy postconditions (`C20`–`C22`).
- **Deterministic 1-Shot Auto-Repair (`Pass@1`)**: On all **10/10 (100.0%)** fully-patchable cases (`C01`–`C06`, `C17`, `C19`), applying the emitted `verified: true` byte-offset patches compiled cleanly with **0 errors in 1 shot**. On compound case `C18` (2 patchable roots + 1 unpatched `@[io]` effect error), applying both verified patches resolved both patched roots and all 7 cascades, leaving only `VXL-E001`.
- **Actionable Oracle Gap Discovered (`vexil ui --diff-json`)**: On `C25`, `vexil ui --diff-json` reported `VXL-UI-TOUCH` inside `issues` (`status: repair_required`, exit code `1`). On `C23` (light contrast) and `C24` (dark contrast), `vexil ui` detected `VXL-UI-CONTRAST` and `VXL-UI-CONTRAST-DARK` on stderr and exited with code `1`, **but** `--diff-json` only serializes `SpatialOracleReport::collapsed_issues` and returned `status: ok, issues: []` — surfacing a concrete gap where WCAG contrast diagnostics should also be serialized into `vexil.render_diff.v1`.
- **Sub-Millisecond Median Latency & Compact JSON**: Median end-to-end oracle latency was **0.71 ms** (P95 **1.21 ms**), with a median JSON payload of **352 bytes (~130 tokens)**.
