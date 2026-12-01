# Vexil Empirical Benchmark & Eval Report

- **Generated (UTC)**: `2026-11-30T23:18:00Z`
- **Platform**: `Linux 6.12.105+ (x86_64)` (`x86_64`)
- **Compiler**: `Vexil v0.2 — AI-Native, Effect-Verified Systems, Spatial UI & WASM Compiler` | **Rust**: `rustc 1.63.0` | **Node.js**: `v18.20.4`
- **Tokenizer Backend**: `o200k_base` (`exact-regex-bpe-proxy`), `cl100k_base` (`exact-regex-bpe-proxy`)

## 1. Token Efficiency Across 5 Real Tasks

### `o200k_base` Token Counts

| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |
| :--- | ---: | ---: | ---: | ---: | ---: |
| 1. Iterative Fibonacci w/ Contracts | 104 | **84** | 138 | 154 | 140 |
| 2. Euclidean GCD & Safe LCM | 145 | **117** | 200 | 220 | 201 |
| 3. 2D Struct Geometry & Metrics | 194 | **163** | 218 | 254 | 231 |
| 4. Fallible Error-Propagating Pipeline | 104 | **89** | 162 | 177 | 114 |
| 5. Primality & Prime Counter | 143 | **122** | 176 | 196 | 183 |
| **Total (5 Tasks)** | **690** | **575** | **894** | **1001** | **869** |

- **Vexil Canonical savings (`o200k_base`)**: **22.8%** vs Python, **31.1%** vs TypeScript, **20.6%** vs Rust.
- **Vexil `--wire` savings (`o200k_base`)**: **35.7%** vs Python, **42.6%** vs TypeScript, **33.8%** vs Rust (**16.7%** smaller than canonical).

### `cl100k_base` Token Counts

| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |
| :--- | ---: | ---: | ---: | ---: | ---: |
| 1. Iterative Fibonacci w/ Contracts | 105 | **85** | 146 | 160 | 151 |
| 2. Euclidean GCD & Safe LCM | 147 | **118** | 207 | 230 | 214 |
| 3. 2D Struct Geometry & Metrics | 198 | **165** | 220 | 260 | 238 |
| 4. Fallible Error-Propagating Pipeline | 106 | **89** | 166 | 179 | 118 |
| 5. Primality & Prime Counter | 144 | **123** | 185 | 202 | 196 |
| **Total (5 Tasks)** | **700** | **580** | **924** | **1031** | **917** |

- **Vexil Canonical savings (`cl100k_base`)**: **24.2%** vs Python, **32.1%** vs TypeScript, **23.7%** vs Rust.
- **Vexil `--wire` savings (`cl100k_base`)**: **37.2%** vs Python, **43.7%** vs TypeScript, **36.8%** vs Rust (**17.1%** smaller than canonical).

## 2. Live `vexil check --json` Latency (50 Runs)

| Target | Runs | Min (ms) | p50 (ms) | p95 (ms) | Max (ms) | Mean (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `examples/demo.vxl` | 50 | 0.627 | **0.734** | **1.101** | 1.461 | 0.78 |

## 3. Native C23 (`learned` vs. `deterministic`) vs. `rustc -O3`

Workload: `count_primes(150000)` (verified stdout across all 3 binaries: `13848`, 10 runs each).

| Backend | Compile (ms) | Binary Size (KB) | p50 Runtime (ms) | p95 Runtime (ms) | Mean (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Vexil C23 (`--opt-policy learned`) | 91.19 | 15.7 | **8.418** | 8.483 | 8.424 |
| Vexil C23 (`--opt-policy deterministic`) | 96.1 | 15.7 | **8.474** | 8.604 | 8.47 |
| `rustc -C opt-level=3` | 153.81 | 326.4 | **8.812** | 8.886 | 8.812 |

- **Speed ratio (`learned` / `rustc -O3`)**: `0.955x` (values <= 1.0x mean Vexil is faster or equal).
- **Binary size advantage**: Vexil native binary is **20.8x smaller** than `rustc -O3`.

## 4. Direct WASM 2.0 Binary Size & Node.js V8 Execution

| WASM Module / Export | Compile (ms) | Binary Size (bytes) | V8 Instantiate (ms) | p50 Exec (ms) | p95 Exec (ms) | Verified Result |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `demo.wasm` (`fib(40)`) | 1.29 | **104** | 0.271 | 0.00023 | 0.00048 | `102334155` |
| `prime_bench.wasm` (`count_primes(150000)`) | 0.92 | **175** | 0.178 | 13.108 | 13.288 | `13848` |

## 5. JSON Self-Repair Oracle vs. Raw `rustc` Error Output

| Diagnostic Source | Bytes | `o200k_base` Tokens | `cl100k_base` Tokens | Structure |
| :--- | ---: | ---: | ---: | :--- |
| Vexil Oracle (`--json`) | 885 | **272** | **283** | 3 roots, 7 cascades suppressed, 2 verified patches |
| Raw `rustc` stderr | 699 | 202 | 213 | 19 lines unstructured text |

- **Oracle vs. `rustc` note**: Vexil's JSON oracle reports all **3 multi-phase roots**, suppresses **7 cascading errors**, and embeds **2 machine-applicable `verified: true` byte-span patches** in a single pass (272 `o200k_base` / 283 `cl100k_base` tokens; delta vs. single-phase `rustc` abort: -34.7% `o200k_base`, -32.9% `cl100k_base`).

## 6. Agent Skill Prompt-Caching Token Budget (`skill/SKILL.md` v0.2)

| File | Bytes | Lines | `o200k_base` Tokens | `cl100k_base` Tokens | Target Window | Status |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: |
| `skill/SKILL.md` | 4921 | 88 | **1404** | **1450** | 1,050–1,750 | PASS |

## 7. Machine-Readable JSON Payload

```json
{
  "metadata": {
    "timestamp_utc": "2026-11-30T23:18:00Z",
    "platform": "Linux 6.12.105+ (x86_64)",
    "cpu": "x86_64",
    "vexil_version": "Vexil v0.2 \u2014 AI-Native, Effect-Verified Systems, Spatial UI & WASM Compiler",
    "rustc_version": "rustc 1.63.0",
    "node_version": "v18.20.4",
    "tokenizers": {
      "o200k_base": "exact-regex-bpe-proxy",
      "cl100k_base": "exact-regex-bpe-proxy"
    }
  },
  "tokens": {
    "tasks": [
      {
        "id": "t1_fibonacci",
        "name": "1. Iterative Fibonacci w/ Contracts",
        "o200k_base": {
          "vexil": 104,
          "vexil_wire": 84,
          "python": 138,
          "typescript": 154,
          "rust": 140
        },
        "cl100k_base": {
          "vexil": 105,
          "vexil_wire": 85,
          "python": 146,
          "typescript": 160,
          "rust": 151
        }
      },
      {
        "id": "t2_gcd_lcm",
        "name": "2. Euclidean GCD & Safe LCM",
        "o200k_base": {
          "vexil": 145,
          "vexil_wire": 117,
          "python": 200,
          "typescript": 220,
          "rust": 201
        },
        "cl100k_base": {
          "vexil": 147,
          "vexil_wire": 118,
          "python": 207,
          "typescript": 230,
          "rust": 214
        }
      },
      {
        "id": "t3_geometry",
        "name": "3. 2D Struct Geometry & Metrics",
        "o200k_base": {
          "vexil": 194,
          "vexil_wire": 163,
          "python": 218,
          "typescript": 254,
          "rust": 231
        },
        "cl100k_base": {
          "vexil": 198,
          "vexil_wire": 165,
          "python": 220,
          "typescript": 260,
          "rust": 238
        }
      },
      {
        "id": "t4_fallible_pipeline",
        "name": "4. Fallible Error-Propagating Pipeline",
        "o200k_base": {
          "vexil": 104,
          "vexil_wire": 89,
          "python": 162,
          "typescript": 177,
          "rust": 114
        },
        "cl100k_base": {
          "vexil": 106,
          "vexil_wire": 89,
          "python": 166,
          "typescript": 179,
          "rust": 118
        }
      },
      {
        "id": "t5_prime_counter",
        "name": "5. Primality & Prime Counter",
        "o200k_base": {
          "vexil": 143,
          "vexil_wire": 122,
          "python": 176,
          "typescript": 196,
          "rust": 183
        },
        "cl100k_base": {
          "vexil": 144,
          "vexil_wire": 123,
          "python": 185,
          "typescript": 202,
          "rust": 196
        }
      }
    ],
    "totals": {
      "o200k_base": {
        "vexil": 690,
        "vexil_wire": 575,
        "python": 894,
        "typescript": 1001,
        "rust": 869
      },
      "cl100k_base": {
        "vexil": 700,
        "vexil_wire": 580,
        "python": 924,
        "typescript": 1031,
        "rust": 917
      }
    },
    "savings": {
      "o200k_base": {
        "vexil_vs_python_pct": 22.8,
        "vexil_vs_typescript_pct": 31.1,
        "vexil_vs_rust_pct": 20.6,
        "wire_vs_python_pct": 35.7,
        "wire_vs_typescript_pct": 42.6,
        "wire_vs_rust_pct": 33.8,
        "wire_vs_canonical_pct": 16.7
      },
      "cl100k_base": {
        "vexil_vs_python_pct": 24.2,
        "vexil_vs_typescript_pct": 32.1,
        "vexil_vs_rust_pct": 23.7,
        "wire_vs_python_pct": 37.2,
        "wire_vs_typescript_pct": 43.7,
        "wire_vs_rust_pct": 36.8,
        "wire_vs_canonical_pct": 17.1
      }
    }
  },
  "check_latency": {
    "file": "examples/demo.vxl",
    "runs": 50,
    "min_ms": 0.627,
    "p50_ms": 0.734,
    "p95_ms": 1.101,
    "max_ms": 1.461,
    "mean_ms": 0.78
  },
  "native_runtime": {
    "workload": "count_primes(150000)",
    "verified_output": 13848,
    "runs": 10,
    "vexil_deterministic": {
      "compile_ms": 96.1,
      "binary_bytes": 16072,
      "p50_ms": 8.474,
      "p95_ms": 8.604,
      "mean_ms": 8.47
    },
    "vexil_learned": {
      "compile_ms": 91.19,
      "binary_bytes": 16072,
      "p50_ms": 8.418,
      "p95_ms": 8.483,
      "mean_ms": 8.424
    },
    "rustc_o3": {
      "compile_ms": 153.81,
      "binary_bytes": 334216,
      "p50_ms": 8.812,
      "p95_ms": 8.886,
      "mean_ms": 8.812
    },
    "learned_vs_rustc_ratio": 0.955,
    "learned_vs_det_ratio": 0.993
  },
  "wasm_runtime": {
    "fib_40": {
      "bytes": 104,
      "instantiate_ms": 0.271,
      "result": "102334155",
      "iters": 200,
      "p50_ms": 0.00023,
      "p95_ms": 0.00048,
      "compile_ms": 1.29
    },
    "count_primes": {
      "bytes": 175,
      "instantiate_ms": 0.178,
      "result": "13848",
      "iters": 10,
      "p50_ms": 13.108,
      "p95_ms": 13.288,
      "compile_ms": 0.92
    }
  },
  "oracle_comparison": {
    "vexil_oracle": {
      "file": "examples/broken_oracle_test.vxl",
      "bytes": 885,
      "o200k_base_tokens": 272,
      "cl100k_base_tokens": 283,
      "roots": 3,
      "cascades_suppressed": 7,
      "verified_patches": 2
    },
    "rustc_raw_stderr": {
      "bytes": 699,
      "o200k_base_tokens": 202,
      "cl100k_base_tokens": 213,
      "lines": 19
    },
    "token_reduction_o200k_pct": -34.7,
    "token_reduction_cl100k_pct": -32.9
  },
  "skill_budget": {
    "path": "skill/SKILL.md",
    "bytes": 4921,
    "lines": 88,
    "o200k_base_tokens": 1404,
    "cl100k_base_tokens": 1450,
    "target_range": [
      1050,
      1750
    ],
    "within_prompt_cache_budget": true
  }
}
```
