# Vexil Empirical Benchmark & Eval Report

- **Generated (UTC)**: `2026-12-11T14:08:51Z`
- **Platform**: `Linux 6.12.105+ (x86_64)` (`x86_64`)
- **Compiler**: `Vexil v1.0.0-rc1 — The Systems Language Built for AI Coding Agents` | **Rust**: `rustc 1.63.0` | **Node.js**: `v18.20.4`
- **Tokenizer Backend**: `o200k_base` (`tiktoken (0.14.0)`), `cl100k_base` (`tiktoken (0.14.0)`)

## 1. Token Efficiency Across 5 Real Tasks

### `o200k_base` Token Counts

| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |
| :--- | ---: | ---: | ---: | ---: | ---: |
| 1. Iterative Fibonacci w/ Contracts | 109 | **92** | 139 | 157 | 141 |
| 2. Euclidean GCD & Safe LCM | 151 | **128** | 204 | 227 | 204 |
| 3. 2D Struct Geometry & Metrics | 198 | **175** | 223 | 260 | 231 |
| 4. Fallible Error-Propagating Pipeline | 105 | **98** | 162 | 177 | 114 |
| 5. Primality & Prime Counter | 150 | **132** | 177 | 200 | 185 |
| **Total (5 Tasks)** | **713** | **625** | **905** | **1021** | **875** |

- **Vexil Canonical savings (`o200k_base`)**: **21.2%** vs Python, **30.2%** vs TypeScript, **18.5%** vs Rust.
- **Vexil `--wire` savings (`o200k_base`)**: **30.9%** vs Python, **38.8%** vs TypeScript, **28.6%** vs Rust (**12.3%** smaller than canonical).

### `cl100k_base` Token Counts

| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |
| :--- | ---: | ---: | ---: | ---: | ---: |
| 1. Iterative Fibonacci w/ Contracts | 109 | **92** | 138 | 157 | 141 |
| 2. Euclidean GCD & Safe LCM | 150 | **127** | 201 | 226 | 202 |
| 3. 2D Struct Geometry & Metrics | 197 | **173** | 223 | 259 | 231 |
| 4. Fallible Error-Propagating Pipeline | 105 | **97** | 162 | 177 | 114 |
| 5. Primality & Prime Counter | 150 | **131** | 176 | 200 | 185 |
| **Total (5 Tasks)** | **711** | **620** | **900** | **1019** | **873** |

- **Vexil Canonical savings (`cl100k_base`)**: **21.0%** vs Python, **30.2%** vs TypeScript, **18.6%** vs Rust.
- **Vexil `--wire` savings (`cl100k_base`)**: **31.1%** vs Python, **39.2%** vs TypeScript, **29.0%** vs Rust (**12.8%** smaller than canonical).

## 2. Live `vexil check --json` Latency (50 Runs)

| Target | Runs | Min (ms) | p50 (ms) | p95 (ms) | Max (ms) | Mean (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `examples/demo.vxl` | 50 | 0.843 | **0.887** | **1.084** | 1.314 | 0.921 |

## 3. Native C11 (`learned` vs. `deterministic`) vs. `rustc -O3`

Workload: `count_primes(150000)` (verified stdout across all 3 binaries: `13848`, 10 runs each).

| Backend | Compile (ms) | Binary Size (KB) | p50 Runtime (ms) | p95 Runtime (ms) | Mean (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Vexil C11 (`--opt-policy learned`) | 94.32 | 15.8 | **8.527** | 8.612 | 8.52 |
| Vexil C11 (`--opt-policy deterministic`) | 100.81 | 15.8 | **8.622** | 8.708 | 8.572 |
| `rustc -C opt-level=3` | 131.34 | 326.4 | **8.68** | 8.849 | 8.671 |

- **Speed ratio (`learned` / `rustc -O3`)**: `0.982x` (values <= 1.0x mean Vexil is faster or equal).
- **Binary size advantage**: Vexil native binary is **20.6x smaller** than `rustc -O3`.

## 4. Direct WASM & WASI Preview 1 Binary Size & Node.js V8 Execution

| WASM Module / Export | Compile (ms) | Binary Size (bytes) | V8 Instantiate (ms) | p50 Exec (ms) | p95 Exec (ms) | Verified Result |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `demo.wasm` (`fib(40)`) | 1.26 | **304** | 0.685 | 0.00018 | 0.00054 | `102334155` |
| `prime_bench.wasm` (`count_primes(150000)`) | 1.01 | **170** | 0.192 | 12.951 | 12.973 | `13848` |
| `v11_wasi.wasm` (`_start` + WASI `fd_write` strings) | 1.15 | **1357** | 1.759 | 0.0046 | 0.0084 | `Hello, Vexil #11` |

## 5. JSON Self-Repair Oracle vs. Raw `rustc` Error Output

| Diagnostic Source | Bytes | `o200k_base` Tokens | `cl100k_base` Tokens | Structure |
| :--- | ---: | ---: | ---: | :--- |
| Vexil Oracle (`--json`) | 983 | **350** | **341** | 3 roots, 8 cascades suppressed, 3 verified patches |
| Raw `rustc` stderr | 655 | 198 | 197 | 19 lines unstructured text |

- **Oracle vs. `rustc` note**: Vexil's JSON oracle reports all **3 multi-phase roots**, suppresses **8 cascading errors**, and embeds **3 machine-applicable `verified: true` byte-span patches** in a single pass (350 `o200k_base` / 341 `cl100k_base` tokens; delta vs. single-phase `rustc` abort: -76.8% `o200k_base`, -73.1% `cl100k_base`).

## 6. Agent Skill Prompt-Caching Token Budget (`skill/SKILL.md` v0.11)

| File | Bytes | Lines | `o200k_base` Tokens | `cl100k_base` Tokens | Target Window | Status |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: |
| `skill/SKILL.md` | 3636 | 33 | **1324** | **1314** | 1,050–1,750 | PASS |

## 7. Machine-Readable JSON Payload

```json
{
  "metadata": {
    "timestamp_utc": "2026-12-11T14:08:51Z",
    "platform": "Linux 6.12.105+ (x86_64)",
    "cpu": "x86_64",
    "vexil_version": "Vexil v1.0.0-rc1 \u2014 The Systems Language Built for AI Coding Agents",
    "rustc_version": "rustc 1.63.0",
    "node_version": "v18.20.4",
    "tokenizers": {
      "o200k_base": "tiktoken (0.14.0)",
      "cl100k_base": "tiktoken (0.14.0)"
    }
  },
  "tokens": {
    "tasks": [
      {
        "id": "t1_fibonacci",
        "name": "1. Iterative Fibonacci w/ Contracts",
        "o200k_base": {
          "vexil": 109,
          "vexil_wire": 92,
          "python": 139,
          "typescript": 157,
          "rust": 141
        },
        "cl100k_base": {
          "vexil": 109,
          "vexil_wire": 92,
          "python": 138,
          "typescript": 157,
          "rust": 141
        }
      },
      {
        "id": "t2_gcd_lcm",
        "name": "2. Euclidean GCD & Safe LCM",
        "o200k_base": {
          "vexil": 151,
          "vexil_wire": 128,
          "python": 204,
          "typescript": 227,
          "rust": 204
        },
        "cl100k_base": {
          "vexil": 150,
          "vexil_wire": 127,
          "python": 201,
          "typescript": 226,
          "rust": 202
        }
      },
      {
        "id": "t3_geometry",
        "name": "3. 2D Struct Geometry & Metrics",
        "o200k_base": {
          "vexil": 198,
          "vexil_wire": 175,
          "python": 223,
          "typescript": 260,
          "rust": 231
        },
        "cl100k_base": {
          "vexil": 197,
          "vexil_wire": 173,
          "python": 223,
          "typescript": 259,
          "rust": 231
        }
      },
      {
        "id": "t4_fallible_pipeline",
        "name": "4. Fallible Error-Propagating Pipeline",
        "o200k_base": {
          "vexil": 105,
          "vexil_wire": 98,
          "python": 162,
          "typescript": 177,
          "rust": 114
        },
        "cl100k_base": {
          "vexil": 105,
          "vexil_wire": 97,
          "python": 162,
          "typescript": 177,
          "rust": 114
        }
      },
      {
        "id": "t5_prime_counter",
        "name": "5. Primality & Prime Counter",
        "o200k_base": {
          "vexil": 150,
          "vexil_wire": 132,
          "python": 177,
          "typescript": 200,
          "rust": 185
        },
        "cl100k_base": {
          "vexil": 150,
          "vexil_wire": 131,
          "python": 176,
          "typescript": 200,
          "rust": 185
        }
      }
    ],
    "totals": {
      "o200k_base": {
        "vexil": 713,
        "vexil_wire": 625,
        "python": 905,
        "typescript": 1021,
        "rust": 875
      },
      "cl100k_base": {
        "vexil": 711,
        "vexil_wire": 620,
        "python": 900,
        "typescript": 1019,
        "rust": 873
      }
    },
    "savings": {
      "o200k_base": {
        "vexil_vs_python_pct": 21.2,
        "vexil_vs_typescript_pct": 30.2,
        "vexil_vs_rust_pct": 18.5,
        "wire_vs_python_pct": 30.9,
        "wire_vs_typescript_pct": 38.8,
        "wire_vs_rust_pct": 28.6,
        "wire_vs_canonical_pct": 12.3
      },
      "cl100k_base": {
        "vexil_vs_python_pct": 21.0,
        "vexil_vs_typescript_pct": 30.2,
        "vexil_vs_rust_pct": 18.6,
        "wire_vs_python_pct": 31.1,
        "wire_vs_typescript_pct": 39.2,
        "wire_vs_rust_pct": 29.0,
        "wire_vs_canonical_pct": 12.8
      }
    }
  },
  "check_latency": {
    "file": "examples/demo.vxl",
    "runs": 50,
    "min_ms": 0.843,
    "p50_ms": 0.887,
    "p95_ms": 1.084,
    "max_ms": 1.314,
    "mean_ms": 0.921
  },
  "native_runtime": {
    "workload": "count_primes(150000)",
    "verified_output": 13848,
    "runs": 10,
    "vexil_deterministic": {
      "compile_ms": 100.81,
      "binary_bytes": 16208,
      "p50_ms": 8.622,
      "p95_ms": 8.708,
      "mean_ms": 8.572
    },
    "vexil_learned": {
      "compile_ms": 94.32,
      "binary_bytes": 16216,
      "p50_ms": 8.527,
      "p95_ms": 8.612,
      "mean_ms": 8.52
    },
    "rustc_o3": {
      "compile_ms": 131.34,
      "binary_bytes": 334216,
      "p50_ms": 8.68,
      "p95_ms": 8.849,
      "mean_ms": 8.671
    },
    "learned_vs_rustc_ratio": 0.982,
    "learned_vs_det_ratio": 0.989
  },
  "wasm_runtime": {
    "fib_40": {
      "bytes": 304,
      "instantiate_ms": 0.685,
      "result": "102334155",
      "iters": 200,
      "p50_ms": 0.00018,
      "p95_ms": 0.00054,
      "compile_ms": 1.26
    },
    "count_primes": {
      "bytes": 170,
      "instantiate_ms": 0.192,
      "result": "13848",
      "iters": 10,
      "p50_ms": 12.951,
      "p95_ms": 12.973,
      "compile_ms": 1.01
    },
    "wasi_strings": {
      "bytes": 1357,
      "compile_ms": 1.15,
      "instantiate_ms": 1.759,
      "p50_ms": 0.0046,
      "p95_ms": 0.0084,
      "result": "Hello, Vexil #11",
      "iters": 100
    }
  },
  "oracle_comparison": {
    "vexil_oracle": {
      "file": "examples/broken_oracle_test.vxl",
      "bytes": 983,
      "o200k_base_tokens": 350,
      "cl100k_base_tokens": 341,
      "roots": 3,
      "cascades_suppressed": 8,
      "verified_patches": 3
    },
    "rustc_raw_stderr": {
      "bytes": 655,
      "o200k_base_tokens": 198,
      "cl100k_base_tokens": 197,
      "lines": 19
    },
    "token_reduction_o200k_pct": -76.8,
    "token_reduction_cl100k_pct": -73.1
  },
  "skill_budget": {
    "path": "skill/SKILL.md",
    "bytes": 3636,
    "lines": 33,
    "o200k_base_tokens": 1324,
    "cl100k_base_tokens": 1314,
    "target_range": [
      1050,
      1750
    ],
    "within_prompt_cache_budget": true
  }
}
```
