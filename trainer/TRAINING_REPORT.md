# Vexil v0.3 — 1.58-bit Ternary JEPA-IR & GBDT Policy Training Report

Generated deterministically by `trainer/train_ternary_policy.py` (`seed = 20260301`).

## 1. Corpus Summary
- **Synthetic IR benchmark corpus:** 240 functions across 6 archetypes (40 each: `recursive`, `tight_loop`, `branch_heavy`, `leaf_arithmetic`, `memory_list_heavy`, `contract_heavy`).
- **Real `.vxl` functions extracted from `examples/*.vxl`:** 11 functions.
- **Total dataset:** 251 IR profiles (`180` train / `60` held-out test, stratified by archetype).

## 2. 1.58-bit Ternary JEPA-IR Encoder (`[64 x 8]` in `{-1, 0, +1}`)
- **Training method:** Straight-Through Estimator (STE) with BitNet b1.58 absmean quantization (`epochs = 350`).
- **Final JEPA masked-view MSE:** `0.000516`
- **Final auxiliary supervision BCE:** `0.247313`
- **Ternary weight distribution:**
  - `-1`: 38 (7.4%)
  - `0` (**sparsity**): **417 (81.45%)**
  - `+1`: 57 (11.1%)

## 3. Held-Out Accuracy & Policy Metrics
| Metric | Train (180) | Held-Out Test (60) | Real `examples/*.vxl` (11) |
| --- | ---: | ---: | ---: |
| `inline_hint` accuracy | 100.00% | **91.67%** | 81.82% |
| `unroll_hint` accuracy | 99.44% | **93.33%** | 100.00% |
| Joint `(inline, unroll)` exact match | 99.44% | **86.67%** | 81.82% |

## 4. Footprint & Bit-Exact Integer-Only Parity
- **Ternary encoder weights (`i8` unpacked `[64 x 8]`):** `512 bytes` (`128 bytes` if 2-bit packed).
- **GBDT policy heads:** 16 trees/head (max depth 3), `142` inline nodes + `130` unroll nodes = `4360 bytes` (`#[repr(C)]`, 16 bytes/node + 8 bytes base scores).
- **Total static Rust weight footprint (`weights_v03.rs`):** **`4872 bytes` (4.76 KB)** — strictly `< 46 KB` budget (10.34% of budget).
- **Bit-exact `int8`/`int32` vs float-quantized parity:**
  - Total profiles verified: `251` (all train + held-out + real examples)
  - Latent `z[64]` mismatches: **`0`**
  - GBDT score & decision mismatches: **`0`**

## 5. Real `examples/*.vxl` Predictions
| Function | Source | Features `[s,l,b,c,a,p,e,r]` | Oracle `(in, un)` | Predicted `(in, un)` | Latent Hash |
| --- | --- | --- | :---: | :---: | --- |
| `broken_oracle_test::pure_calc` | `examples/broken_oracle_test.vxl` | `[6, 0, 0, 1, 4, 1, 0, 0]` | `(1, 0)` | `(1, 0)` | `0x0ab75d21acb154bb` |
| `buggy_contract::buggy_abs` | `examples/buggy_contract.vxl` | `[3, 0, 1, 0, 2, 1, 0, 0]` | `(1, 0)` | `(1, 0)` | `0xc67f78ad73dafbc0` |
| `demo::manhattan` | `examples/demo.vxl` | `[1, 0, 0, 0, 1, 1, 0, 0]` | `(1, 0)` | `(1, 0)` | `0xd7fd4852605944bb` |
| `demo::fib` | `examples/demo.vxl` | `[11, 1, 1, 0, 4, 1, 0, 0]` | `(0, 1)` | `(0, 1)` | `0xc567de029b396e51` |
| `demo::safe_div` | `examples/demo.vxl` | `[3, 0, 1, 0, 2, 2, 0, 0]` | `(1, 0)` | `(1, 0)` | `0x28baca0c95adb265` |
| `demo::compute_pipeline` | `examples/demo.vxl` | `[2, 0, 0, 2, 3, 1, 0, 0]` | `(1, 0)` | `(0, 0)` | `0x1a3a3c0b64fbd0e9` |
| `demo::main` | `examples/demo.vxl` | `[3, 0, 0, 4, 0, 0, 1, 0]` | `(0, 0)` | `(0, 0)` | `0x13d18777dc248e0c` |
| `v02_collections_match::color_weight` | `examples/v02_collections_match.vxl` | `[5, 0, 3, 0, 0, 1, 0, 0]` | `(0, 0)` | `(1, 0)` | `0xf8b09f0e2e4ebb06` |
| `v02_collections_match::sum_list` | `examples/v02_collections_match.vxl` | `[4, 1, 0, 1, 1, 1, 0, 0]` | `(0, 1)` | `(0, 1)` | `0x6165cd2bcbaffde9` |
| `v02_collections_match::palette_score` | `examples/v02_collections_match.vxl` | `[4, 1, 0, 2, 1, 1, 0, 0]` | `(0, 1)` | `(0, 1)` | `0x0459eef57838a7ac` |
| `v02_collections_match::main` | `examples/v02_collections_match.vxl` | `[5, 0, 0, 6, 0, 0, 1, 0]` | `(0, 0)` | `(0, 0)` | `0x56a4150274f905c6` |
