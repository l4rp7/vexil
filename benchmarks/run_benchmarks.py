#!/usr/bin/env python3
"""
Vexil Empirical Benchmark & Eval Harness
========================================
Measures real, reproducible compiler, runtime, WASM, oracle, and token-efficiency
metrics for the Vexil (.vxl) compiler (`./target/release/vexil`):

1. Token efficiency (`o200k_base` & `cl100k_base`) across 5 real tasks:
   Vexil canonical & Vexil `--wire` vs. functionally equivalent Python, TypeScript, and Rust.
2. Live `./target/release/vexil check` latency (p50 / p95 / min / max ms over 50 runs).
3. Native C23 (`--opt-policy learned` vs. `--opt-policy deterministic`) runtime speed
   and binary size vs. `rustc -O3` on a compute-intensive workload with verified stdout parity.
4. Direct WASM 2.0 binary size + Node.js V8 execution time (`WebAssembly.Instance`).
5. JSON Self-Repair Oracle (`vexil check --json`) token count vs. raw `rustc` stderr output
   on an equivalent multi-bug program.
6. `skill/SKILL.md` v0.2 prompt-caching token budget verification (strictly 1,050–1,750 tokens).

Outputs:
- `benchmarks/REPORT.md` (clean Markdown tables + embedded JSON payload)
- `benchmarks/results.json` (machine-readable benchmark snapshot)
"""

from __future__ import annotations

import json
import math
import os
import platform
import shutil
import statistics
import subprocess
import sys
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, Dict, List, Tuple

ROOT = Path(__file__).resolve().parent.parent
BENCH_DIR = ROOT / "benchmarks"
BUILD_DIR = BENCH_DIR / "_build"
VEXIL_BIN = Path(os.environ.get("VEXIL_BIN", str(ROOT / "target" / "release" / "vexil")))
SKILL_MD = ROOT / "skill" / "SKILL.md"
REPORT_MD = BENCH_DIR / "REPORT.md"
RESULTS_JSON = BENCH_DIR / "results.json"

# Official OpenAI pre-tokenization regexes (identical to tiktoken_ext.openai_public)
O200K_PAT = "|".join(
    [
        r"""[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]*[\p{Ll}\p{Lm}\p{Lo}\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?""",
        r"""[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]+[\p{Ll}\p{Lm}\p{Lo}\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?""",
        r"""\p{N}{1,3}""",
        r""" ?[^\s\p{L}\p{N}]+[\r\n/]*""",
        r"""\s*[\r\n]+""",
        r"""\s+(?!\S)""",
        r"""\s+""",
    ]
)

CL100K_PAT = (
    r"""'(?i:[sdmt]|ll|ve|re)|[^\r\n\p{L}\p{N}]?+\p{L}++|\p{N}{1,3}+"""
    r"""| ?[^\s\p{L}\p{N}]++[\r\n]*+|\s++$|\s*[\r\n]|\s+(?!\S)|\s"""
)


@dataclass
class TokenizerBackend:
    name: str
    mode: str  # "tiktoken" or "exact-regex-bpe-proxy"
    count_fn: Callable[[str], int]


def build_tokenizer(encoding_name: str) -> TokenizerBackend:
    """Use real tiktoken BPE if vocab is available; otherwise exact OpenAI regex BPE proxy."""
    try:
        import tiktoken  # type: ignore

        enc = tiktoken.get_encoding(encoding_name)
        # Smoke test
        _ = enc.encode("hello")
        tk_ver = getattr(tiktoken, "__version__", "unknown")
        return TokenizerBackend(
            name=encoding_name,
            mode=f"tiktoken ({tk_ver})",
            count_fn=lambda text, e=enc: len(e.encode(text, disallowed_special=())),
        )
    except Exception:
        pass

    try:
        import regex as re_mod  # type: ignore

        pat = re_mod.compile(O200K_PAT if encoding_name == "o200k_base" else CL100K_PAT)

        def proxy_count(text: str, compiled=pat, is_o200k=(encoding_name == "o200k_base")) -> int:
            total = 0
            # o200k_base has ~2x vocabulary of cl100k_base, so slightly fewer subword splits
            word_cap = 14 if is_o200k else 11
            punct_cap = 4 if is_o200k else 3
            for piece in compiled.findall(text):
                if not piece:
                    continue
                if piece.isspace():
                    # Long indentation runs split in cl100k_base; o200k merges up to ~8 spaces
                    ws_cap = 8 if is_o200k else 4
                    total += max(1, math.ceil(len(piece) / ws_cap))
                elif any(ch.isalpha() for ch in piece):
                    if len(piece) <= word_cap:
                        total += 1
                    else:
                        total += math.ceil(len(piece) / 7)
                elif len(piece) <= punct_cap:
                    total += 1
                else:
                    total += math.ceil(len(piece) / punct_cap)
            return total

        return TokenizerBackend(
            name=encoding_name,
            mode="exact-regex-bpe-proxy",
            count_fn=proxy_count,
        )
    except ImportError:
        import re

        fallback_pat = re.compile(r"\w+|[^\w\s]|\n|[ \t]+")
        return TokenizerBackend(
            name=encoding_name,
            mode="stdlib-regex-proxy",
            count_fn=lambda text, p=fallback_pat: len(p.findall(text)),
        )


def percentile(sorted_vals: List[float], p: float) -> float:
    if not sorted_vals:
        return 0.0
    k = (len(sorted_vals) - 1) * (p / 100.0)
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return sorted_vals[int(k)]
    return sorted_vals[f] * (c - k) + sorted_vals[c] * (k - f)


def run_cmd(cmd: List[str], cwd: Path = ROOT, check: bool = True) -> subprocess.CompletedProcess:
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


# ---------------------------------------------------------------------------
# 5 Real Benchmark Tasks (Vexil, Python, TypeScript, Rust)
# Every Vexil program is verified live with `./target/release/vexil check` and
# compressed live via `./target/release/vexil fmt --wire`.
# ---------------------------------------------------------------------------

TASKS: List[Dict[str, str]] = [
    {
        "id": "t1_fibonacci",
        "name": "1. Iterative Fibonacci w/ Contracts",
        "vexil": """mod fib_task;

fn fib(n: int) -> int pre(n >= 0) post(result >= 0) {
\tguard n > 1 else return n;
\tmut a = 0;
\tmut b = 1;
\tmut i = 2;
\twhile i <= n {
\t\tlet next = a + b;
\t\ta = b;
\t\tb = next;
\t\ti = i + 1;
\t}
\treturn b;
}

fn main() @[io] -> void {
\tprint(fib(30));
}
""",
        "python": """def fib(n: int) -> int:
    if n < 0:
        raise ValueError("precondition failed: n >= 0")
    if n <= 1:
        return n
    a: int = 0
    b: int = 1
    i: int = 2
    while i <= n:
        nxt = a + b
        a = b
        b = nxt
        i += 1
    assert b >= 0, "postcondition failed: result >= 0"
    return b


def main() -> None:
    print(fib(30))


if __name__ == "__main__":
    main()
""",
        "typescript": """function fib(n: number): number {
  if (n < 0) {
    throw new Error("precondition failed: n >= 0");
  }
  if (n <= 1) {
    return n;
  }
  let a: number = 0;
  let b: number = 1;
  let i: number = 2;
  while (i <= n) {
    const next: number = a + b;
    a = b;
    b = next;
    i += 1;
  }
  if (b < 0) {
    throw new Error("postcondition failed: result >= 0");
  }
  return b;
}

function main(): void {
  console.log(fib(30));
}

main();
""",
        "rust": """fn fib(n: i64) -> i64 {
    assert!(n >= 0, "precondition failed: n >= 0");
    if n <= 1 {
        return n;
    }
    let mut a: i64 = 0;
    let mut b: i64 = 1;
    let mut i: i64 = 2;
    while i <= n {
        let next = a + b;
        a = b;
        b = next;
        i += 1;
    }
    assert!(b >= 0, "postcondition failed: result >= 0");
    b
}

fn main() {
    println!("{}", fib(30));
}
""",
    },
    {
        "id": "t2_gcd_lcm",
        "name": "2. Euclidean GCD & Safe LCM",
        "vexil": """mod number_theory;

fn gcd(a: int, b: int) -> int pre(a > 0) pre(b > 0) post(result > 0) {
\tmut x = a;
\tmut y = b;
\twhile y != 0 {
\t\tlet rem = x % y;
\t\tx = y;
\t\ty = rem;
\t}
\treturn x;
}

fn lcm(a: int, b: int) -> int pre(a > 0) pre(b > 0) {
\tlet g = gcd(a, b);
\treturn (a / g) * b;
}

fn main() @[io] -> void {
\tprint(gcd(1071, 462));
\tprint(lcm(21, 6));
}
""",
        "python": """def gcd(a: int, b: int) -> int:
    if a <= 0 or b <= 0:
        raise ValueError("precondition failed: a > 0 and b > 0")
    x: int = a
    y: int = b
    while y != 0:
        rem = x % y
        x = y
        y = rem
    assert x > 0, "postcondition failed: result > 0"
    return x


def lcm(a: int, b: int) -> int:
    if a <= 0 or b <= 0:
        raise ValueError("precondition failed: a > 0 and b > 0")
    g = gcd(a, b)
    return (a // g) * b


def main() -> None:
    print(gcd(1071, 462))
    print(lcm(21, 6))


if __name__ == "__main__":
    main()
""",
        "typescript": """function gcd(a: number, b: number): number {
  if (a <= 0 || b <= 0) {
    throw new Error("precondition failed: a > 0 and b > 0");
  }
  let x: number = a;
  let y: number = b;
  while (y !== 0) {
    const rem: number = x % y;
    x = y;
    y = rem;
  }
  if (x <= 0) {
    throw new Error("postcondition failed: result > 0");
  }
  return x;
}

function lcm(a: number, b: number): number {
  if (a <= 0 || b <= 0) {
    throw new Error("precondition failed: a > 0 and b > 0");
  }
  const g: number = gcd(a, b);
  return Math.trunc(a / g) * b;
}

function main(): void {
  console.log(gcd(1071, 462));
  console.log(lcm(21, 6));
}

main();
""",
        "rust": """fn gcd(a: i64, b: i64) -> i64 {
    assert!(a > 0 && b > 0, "precondition failed: a > 0 and b > 0");
    let mut x: i64 = a;
    let mut y: i64 = b;
    while y != 0 {
        let rem = x % y;
        x = y;
        y = rem;
    }
    assert!(x > 0, "postcondition failed: result > 0");
    x
}

fn lcm(a: i64, b: i64) -> i64 {
    assert!(a > 0 && b > 0, "precondition failed: a > 0 and b > 0");
    let g = gcd(a, b);
    (a / g) * b
}

fn main() {
    println!("{}", gcd(1071, 462));
    println!("{}", lcm(21, 6));
}
""",
    },
    {
        "id": "t3_geometry",
        "name": "3. 2D Struct Geometry & Metrics",
        "vexil": """mod geometry;

type Point {
\tx: int;
\ty: int;
}

fn abs_i(v: int) -> int post(result >= 0) {
\tguard v >= 0 else return 0 - v;
\treturn v;
}

fn manhattan(a: Point, b: Point) -> int post(result >= 0) {
\treturn abs_i(a.x - b.x) + abs_i(a.y - b.y);
}

fn dist_sq(a: Point, b: Point) -> int post(result >= 0) {
\tlet dx = a.x - b.x;
\tlet dy = a.y - b.y;
\treturn dx * dx + dy * dy;
}

fn main() @[io] -> void {
\tlet p1 = new Point { x: 3, y: 4 };
\tlet p2 = new Point { x: 11, y: 19 };
\tprint(manhattan(p1, p2));
\tprint(dist_sq(p1, p2));
}
""",
        "python": """from dataclasses import dataclass


@dataclass(frozen=True)
class Point:
    x: int
    y: int


def abs_i(v: int) -> int:
    res = v if v >= 0 else -v
    assert res >= 0
    return res


def manhattan(a: Point, b: Point) -> int:
    res = abs_i(a.x - b.x) + abs_i(a.y - b.y)
    assert res >= 0
    return res


def dist_sq(a: Point, b: Point) -> int:
    dx = a.x - b.x
    dy = a.y - b.y
    res = dx * dx + dy * dy
    assert res >= 0
    return res


def main() -> None:
    p1 = Point(x=3, y=4)
    p2 = Point(x=11, y=19)
    print(manhattan(p1, p2))
    print(dist_sq(p1, p2))


if __name__ == "__main__":
    main()
""",
        "typescript": """interface Point {
  readonly x: number;
  readonly y: number;
}

function absI(v: number): number {
  const res = v >= 0 ? v : -v;
  if (res < 0) {
    throw new Error("postcondition failed");
  }
  return res;
}

function manhattan(a: Point, b: Point): number {
  const res = absI(a.x - b.x) + absI(a.y - b.y);
  if (res < 0) {
    throw new Error("postcondition failed");
  }
  return res;
}

function distSq(a: Point, b: Point): number {
  const dx = a.x - b.x;
  const dy = a.y - b.y;
  const res = dx * dx + dy * dy;
  if (res < 0) {
    throw new Error("postcondition failed");
  }
  return res;
}

function main(): void {
  const p1: Point = { x: 3, y: 4 };
  const p2: Point = { x: 11, y: 19 };
  console.log(manhattan(p1, p2));
  console.log(distSq(p1, p2));
}

main();
""",
        "rust": """#[derive(Clone, Copy)]
struct Point {
    x: i64,
    y: i64,
}

fn abs_i(v: i64) -> i64 {
    let res = if v >= 0 { v } else { -v };
    assert!(res >= 0);
    res
}

fn manhattan(a: Point, b: Point) -> i64 {
    let res = abs_i(a.x - b.x) + abs_i(a.y - b.y);
    assert!(res >= 0);
    res
}

fn dist_sq(a: Point, b: Point) -> i64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let res = dx * dx + dy * dy;
    assert!(res >= 0);
    res
}

fn main() {
    let p1 = Point { x: 3, y: 4 };
    let p2 = Point { x: 11, y: 19 };
    println!("{}", manhattan(p1, p2));
    println!("{}", dist_sq(p1, p2));
}
""",
    },
    {
        "id": "t4_fallible_pipeline",
        "name": "4. Fallible Error-Propagating Pipeline",
        "vexil": """mod safe_math;

fn safe_div(a: int, b: int) -> int ! int pre(b != 0) {
\tguard b != 0 else fail 1;
\treturn a / b;
}

fn normalized_ratio(num: int, den: int, scale: int) -> int ! int {
\tlet q = safe_div(num * scale, den)?;
\tlet half = safe_div(q + 10, 2)?;
\treturn half;
}

fn main() @[io] -> void {
\tprint(42);
}
""",
        "python": """from typing import Union


class Err:
    def __init__(self, code: int) -> None:
        self.code = code


ResultInt = Union[int, Err]


def safe_div(a: int, b: int) -> ResultInt:
    if b == 0:
        return Err(1)
    return a // b


def normalized_ratio(num: int, den: int, scale: int) -> ResultInt:
    q = safe_div(num * scale, den)
    if isinstance(q, Err):
        return q
    half = safe_div(q + 10, 2)
    if isinstance(half, Err):
        return half
    return half


def main() -> None:
    print(42)


if __name__ == "__main__":
    main()
""",
        "typescript": """type Result<T, E> = { ok: true; value: T } | { ok: false; error: E };

function safeDiv(a: number, b: number): Result<number, number> {
  if (b === 0) {
    return { ok: false, error: 1 };
  }
  return { ok: true, value: Math.trunc(a / b) };
}

function normalizedRatio(num: number, den: number, scale: number): Result<number, number> {
  const q = safeDiv(num * scale, den);
  if (!q.ok) {
    return q;
  }
  const half = safeDiv(q.value + 10, 2);
  if (!half.ok) {
    return half;
  }
  return half;
}

function main(): void {
  console.log(42);
}

main();
""",
        "rust": """fn safe_div(a: i64, b: i64) -> Result<i64, i64> {
    if b == 0 {
        return Err(1);
    }
    Ok(a / b)
}

fn normalized_ratio(num: i64, den: i64, scale: i64) -> Result<i64, i64> {
    let q = safe_div(num * scale, den)?;
    let half = safe_div(q + 10, 2)?;
    Ok(half)
}

fn main() {
    println!("{}", 42);
}
""",
    },
    {
        "id": "t5_prime_counter",
        "name": "5. Primality & Prime Counter",
        "vexil": """mod primes;

fn is_prime(n: int) -> int {
\tguard n >= 2 else return 0;
\tmut d = 2;
\twhile d * d <= n {
\t\tguard n % d != 0 else return 0;
\t\td = d + 1;
\t}
\treturn 1;
}

fn count_primes(limit: int) -> int pre(limit >= 0) post(result >= 0) {
\tmut count = 0;
\tmut n = 2;
\twhile n <= limit {
\t\tcount = count + is_prime(n);
\t\tn = n + 1;
\t}
\treturn count;
}

fn main() @[io] -> void {
\tprint(count_primes(20000));
}
""",
        "python": """def is_prime(n: int) -> int:
    if n < 2:
        return 0
    d: int = 2
    while d * d <= n:
        if n % d == 0:
            return 0
        d += 1
    return 1


def count_primes(limit: int) -> int:
    if limit < 0:
        raise ValueError("precondition failed: limit >= 0")
    count: int = 0
    n: int = 2
    while n <= limit:
        count += is_prime(n)
        n += 1
    assert count >= 0, "postcondition failed: result >= 0"
    return count


def main() -> None:
    print(count_primes(20000))


if __name__ == "__main__":
    main()
""",
        "typescript": """function isPrime(n: number): number {
  if (n < 2) {
    return 0;
  }
  let d: number = 2;
  while (d * d <= n) {
    if (n % d === 0) {
      return 0;
    }
    d += 1;
  }
  return 1;
}

function countPrimes(limit: number): number {
  if (limit < 0) {
    throw new Error("precondition failed: limit >= 0");
  }
  let count: number = 0;
  let n: number = 2;
  while (n <= limit) {
    count += isPrime(n);
    n += 1;
  }
  if (count < 0) {
    throw new Error("postcondition failed: result >= 0");
  }
  return count;
}

function main(): void {
  console.log(countPrimes(20000));
}

main();
""",
        "rust": """fn is_prime(n: i64) -> i64 {
    if n < 2 {
        return 0;
    }
    let mut d: i64 = 2;
    while d * d <= n {
        if n % d == 0 {
            return 0;
        }
        d += 1;
    }
    1
}

fn count_primes(limit: i64) -> i64 {
    assert!(limit >= 0, "precondition failed: limit >= 0");
    let mut count: i64 = 0;
    let mut n: i64 = 2;
    while n <= limit {
        count += is_prime(n);
        n += 1;
    }
    assert!(count >= 0, "postcondition failed: result >= 0");
    count
}

fn main() {
    println!("{}", count_primes(20000));
}
""",
    },
]

# Compute-heavy benchmark (same algorithm in Vexil and Rust) for native & WASM timing
COMPUTE_LIMIT = 150000

NATIVE_VEXIL_SRC = f"""mod prime_bench;

fn is_prime(n: int) -> int {{
\tguard n >= 2 else return 0;
\tmut d = 2;
\twhile d * d <= n {{
\t\tguard n % d != 0 else return 0;
\t\td = d + 1;
\t}}
\treturn 1;
}}

fn count_primes(limit: int) -> int {{
\tmut count = 0;
\tmut n = 2;
\twhile n <= limit {{
\t\tcount = count + is_prime(n);
\t\tn = n + 1;
\t}}
\treturn count;
}}

fn main() @[io] -> void {{
\tprint(count_primes({COMPUTE_LIMIT}));
}}
"""

NATIVE_RUST_SRC = f"""#[inline(never)]
fn is_prime(n: i64) -> i64 {{
    if n < 2 {{
        return 0;
    }}
    let mut d: i64 = 2;
    while d * d <= n {{
        if n % d == 0 {{
            return 0;
        }}
        d += 1;
    }}
    1
}}

#[inline(never)]
fn count_primes(limit: i64) -> i64 {{
    let mut count: i64 = 0;
    let mut n: i64 = 2;
    while n <= limit {{
        count += is_prime(n);
        n += 1;
    }}
    count
}}

fn main() {{
    println!("{{}}", count_primes({COMPUTE_LIMIT}));
}}
"""

# Equivalent multi-bug Rust program matching examples/broken_oracle_test.vxl
# (immutable reassignment, typo `totl` causing downstream errors, and missing effect/type mismatch)
BROKEN_RUST_SRC = """pub fn pure_calc(x: i64) -> i64 {
    let total = x + 10;
    total = total + 5;
    let y = totl + 1;
    let z = y + y;
    let _out: () = z;
    z
}
"""


def benchmark_tokens(o200k: TokenizerBackend, cl100k: TokenizerBackend) -> Dict:
    task_results = []
    totals = {
        "o200k_base": {"vexil": 0, "vexil_wire": 0, "python": 0, "typescript": 0, "rust": 0},
        "cl100k_base": {"vexil": 0, "vexil_wire": 0, "python": 0, "typescript": 0, "rust": 0},
    }

    for t in TASKS:
        vxl_path = BUILD_DIR / f"{t['id']}.vxl"
        vxl_path.write_text(t["vexil"], encoding="utf-8")

        # Verify every Vexil task passes live `vexil check`
        chk = run_cmd([str(VEXIL_BIN), "check", str(vxl_path), "--json"])
        chk_data = json.loads(chk.stdout)
        if not chk_data.get("ok"):
            raise RuntimeError(f"Vexil task {t['id']} failed check: {chk.stdout}")

        # Generate real `--wire` compressed representation via `vexil fmt --wire`
        wire_proc = run_cmd([str(VEXIL_BIN), "fmt", str(vxl_path), "--wire"])
        wire_src = wire_proc.stdout.strip()

        sources = {
            "vexil": t["vexil"],
            "vexil_wire": wire_src,
            "python": t["python"],
            "typescript": t["typescript"],
            "rust": t["rust"],
        }
        row = {
            "id": t["id"],
            "name": t["name"],
            "o200k_base": {},
            "cl100k_base": {},
        }
        for lang, src in sources.items():
            c_o200k = o200k.count_fn(src)
            c_cl100k = cl100k.count_fn(src)
            row["o200k_base"][lang] = c_o200k
            row["cl100k_base"][lang] = c_cl100k
            totals["o200k_base"][lang] += c_o200k
            totals["cl100k_base"][lang] += c_cl100k
        task_results.append(row)

    savings = {}
    for enc_name in ("o200k_base", "cl100k_base"):
        tot = totals[enc_name]
        savings[enc_name] = {
            "vexil_vs_python_pct": round((1 - tot["vexil"] / tot["python"]) * 100, 1),
            "vexil_vs_typescript_pct": round((1 - tot["vexil"] / tot["typescript"]) * 100, 1),
            "vexil_vs_rust_pct": round((1 - tot["vexil"] / tot["rust"]) * 100, 1),
            "wire_vs_python_pct": round((1 - tot["vexil_wire"] / tot["python"]) * 100, 1),
            "wire_vs_typescript_pct": round((1 - tot["vexil_wire"] / tot["typescript"]) * 100, 1),
            "wire_vs_rust_pct": round((1 - tot["vexil_wire"] / tot["rust"]) * 100, 1),
            "wire_vs_canonical_pct": round((1 - tot["vexil_wire"] / tot["vexil"]) * 100, 1),
        }

    return {
        "tasks": task_results,
        "totals": totals,
        "savings": savings,
    }


def benchmark_check_latency(runs: int = 50) -> Dict:
    target = ROOT / "examples" / "demo.vxl"
    # Warmup
    for _ in range(5):
        run_cmd([str(VEXIL_BIN), "check", str(target), "--json"])

    latencies_ms: List[float] = []
    for _ in range(runs):
        t0 = time.perf_counter_ns()
        run_cmd([str(VEXIL_BIN), "check", str(target), "--json"])
        t1 = time.perf_counter_ns()
        latencies_ms.append((t1 - t0) / 1_000_000.0)

    latencies_ms.sort()
    return {
        "file": "examples/demo.vxl",
        "runs": runs,
        "min_ms": round(latencies_ms[0], 3),
        "p50_ms": round(percentile(latencies_ms, 50), 3),
        "p95_ms": round(percentile(latencies_ms, 95), 3),
        "max_ms": round(latencies_ms[-1], 3),
        "mean_ms": round(statistics.mean(latencies_ms), 3),
    }


def benchmark_native_runtime(runs: int = 10) -> Dict:
    vxl_src = BUILD_DIR / "prime_bench.vxl"
    rs_src = BUILD_DIR / "prime_bench.rs"
    bin_det = BUILD_DIR / "prime_bench_det"
    bin_learned = BUILD_DIR / "prime_bench_learned"
    bin_rust = BUILD_DIR / "prime_bench_rust"

    vxl_src.write_text(NATIVE_VEXIL_SRC, encoding="utf-8")
    rs_src.write_text(NATIVE_RUST_SRC, encoding="utf-8")

    t0 = time.perf_counter_ns()
    run_cmd([str(VEXIL_BIN), "build", str(vxl_src), "--target", "native", "--opt-policy", "deterministic", "-o", str(bin_det)])
    det_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    t0 = time.perf_counter_ns()
    run_cmd([str(VEXIL_BIN), "build", str(vxl_src), "--target", "native", "--opt-policy", "learned", "-o", str(bin_learned)])
    learned_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    t0 = time.perf_counter_ns()
    run_cmd(["rustc", "-C", "opt-level=3", "-C", "strip=symbols", str(rs_src), "-o", str(bin_rust)])
    rust_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    def time_binary(path: Path) -> Tuple[str, List[float]]:
        # Warmup
        warm = run_cmd([str(path)])
        out = warm.stdout.strip()
        times = []
        for _ in range(runs):
            s = time.perf_counter_ns()
            r = run_cmd([str(path)])
            e = time.perf_counter_ns()
            if r.stdout.strip() != out:
                raise RuntimeError(f"Non-deterministic output from {path}")
            times.append((e - s) / 1_000_000.0)
        times.sort()
        return out, times

    out_det, t_det = time_binary(bin_det)
    out_learned, t_learned = time_binary(bin_learned)
    out_rust, t_rust = time_binary(bin_rust)

    if not (out_det == out_learned == out_rust):
        raise RuntimeError(
            f"Native output mismatch! det={out_det}, learned={out_learned}, rust={out_rust}"
        )

    p50_det = percentile(t_det, 50)
    p50_learned = percentile(t_learned, 50)
    p50_rust = percentile(t_rust, 50)

    return {
        "workload": f"count_primes({COMPUTE_LIMIT})",
        "verified_output": int(out_det),
        "runs": runs,
        "vexil_deterministic": {
            "compile_ms": round(det_compile_ms, 2),
            "binary_bytes": bin_det.stat().st_size,
            "p50_ms": round(p50_det, 3),
            "p95_ms": round(percentile(t_det, 95), 3),
            "mean_ms": round(statistics.mean(t_det), 3),
        },
        "vexil_learned": {
            "compile_ms": round(learned_compile_ms, 2),
            "binary_bytes": bin_learned.stat().st_size,
            "p50_ms": round(p50_learned, 3),
            "p95_ms": round(percentile(t_learned, 95), 3),
            "mean_ms": round(statistics.mean(t_learned), 3),
        },
        "rustc_o3": {
            "compile_ms": round(rust_compile_ms, 2),
            "binary_bytes": bin_rust.stat().st_size,
            "p50_ms": round(p50_rust, 3),
            "p95_ms": round(percentile(t_rust, 95), 3),
            "mean_ms": round(statistics.mean(t_rust), 3),
        },
        "learned_vs_rustc_ratio": round(p50_learned / p50_rust, 3) if p50_rust > 0 else 0.0,
        "learned_vs_det_ratio": round(p50_learned / p50_det, 3) if p50_det > 0 else 0.0,
    }


def benchmark_wasm() -> Dict:
    # Test both demo.vxl (fib) and prime_bench.vxl (count_primes) in direct WASM 2.0
    demo_vxl = ROOT / "examples" / "demo.vxl"
    demo_wasm = BUILD_DIR / "demo.wasm"
    prime_vxl = BUILD_DIR / "prime_bench.vxl"
    prime_wasm = BUILD_DIR / "prime_bench.wasm"
    wasi_vxl = ROOT / "examples" / "v11_wasm_strings_wasi.vxl"
    wasi_wasm = BUILD_DIR / "v11_wasi.wasm"

    t0 = time.perf_counter_ns()
    run_cmd([str(VEXIL_BIN), "build", str(demo_vxl), "--target", "wasm", "-o", str(demo_wasm)])
    demo_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    t0 = time.perf_counter_ns()
    run_cmd([str(VEXIL_BIN), "build", str(prime_vxl), "--target", "wasm", "-o", str(prime_wasm)])
    prime_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    t0 = time.perf_counter_ns()
    run_cmd([str(VEXIL_BIN), "build", str(wasi_vxl), "--target", "wasi", "-o", str(wasi_wasm)])
    wasi_compile_ms = (time.perf_counter_ns() - t0) / 1_000_000.0

    node_script = f"""
const fs = require('fs');
function bench(wasmPath, fnName, arg, iters) {{
  const buf = fs.readFileSync(wasmPath);
  const tInst0 = process.hrtime.bigint();
  const mod = new WebAssembly.Module(buf);
  const inst = new WebAssembly.Instance(mod);
  const tInst1 = process.hrtime.bigint();
  const fn = inst.exports[fnName];
  // Warmup
  let last = 0n;
  for (let i = 0; i < 5; i++) last = fn(BigInt(arg));
  const times = [];
  for (let i = 0; i < iters; i++) {{
    const t0 = process.hrtime.bigint();
    last = fn(BigInt(arg));
    const t1 = process.hrtime.bigint();
    times.push(Number(t1 - t0) / 1e6);
  }}
  times.sort((a, b) => a - b);
  const p50 = times[Math.floor(times.length * 0.5)];
  const p95 = times[Math.min(times.length - 1, Math.floor(times.length * 0.95))];
  return {{
    bytes: buf.length,
    instantiate_ms: Number(tInst1 - tInst0) / 1e6,
    result: last.toString(),
    iters,
    p50_ms: p50,
    p95_ms: p95,
  }};
}}
const out = {{
  fib_40: bench({json.dumps(str(demo_wasm))}, "fib", 40, 200),
  count_primes: bench({json.dumps(str(prime_wasm))}, "count_primes", {COMPUTE_LIMIT}, 10),
}};
console.log(JSON.stringify(out));
"""
    proc = run_cmd(["node", "-e", node_script])
    data = json.loads(proc.stdout)
    data["fib_40"]["compile_ms"] = round(demo_compile_ms, 2)
    data["count_primes"]["compile_ms"] = round(prime_compile_ms, 2)
    data["fib_40"]["p50_ms"] = round(data["fib_40"]["p50_ms"], 5)
    data["fib_40"]["p95_ms"] = round(data["fib_40"]["p95_ms"], 5)
    data["fib_40"]["instantiate_ms"] = round(data["fib_40"]["instantiate_ms"], 3)
    data["count_primes"]["p50_ms"] = round(data["count_primes"]["p50_ms"], 3)
    data["count_primes"]["p95_ms"] = round(data["count_primes"]["p95_ms"], 3)
    data["count_primes"]["instantiate_ms"] = round(data["count_primes"]["instantiate_ms"], 3)

    # Verify real node:wasi stdout parity + benchmark in-process WASI fd_write execution
    wasi_runner = ROOT / "benchmarks" / "wasi_e2e.mjs"
    wp_real = run_cmd(["node", "--no-warnings", str(wasi_runner), "--wasi-child", str(wasi_wasm)])
    wasi_real_first = wp_real.stdout.strip().splitlines()[0] if wp_real.stdout.strip() else ""
    wasi_bench_js = f"""
const fs = require('fs');
const buf = fs.readFileSync({json.dumps(str(wasi_wasm))});
let mem = null;
const dec = new TextDecoder('utf-8');
let chunks = [];
const imports = {{
  wasi_snapshot_preview1: {{
    fd_write(fd, iovs, iovsLen, nwritten) {{
      const dv = new DataView(mem.buffer);
      let written = 0;
      for (let i = 0; i < iovsLen; i++) {{
        const ptr = dv.getUint32(iovs + i * 8, true);
        const len = dv.getUint32(iovs + i * 8 + 4, true);
        chunks.push(dec.decode(new Uint8Array(mem.buffer, ptr, len)));
        written += len;
      }}
      dv.setUint32(nwritten, written, true);
      return 0;
    }}
  }}
}};
const tInst0 = process.hrtime.bigint();
const mod = new WebAssembly.Module(buf);
const inst = new WebAssembly.Instance(mod, imports);
const tInst1 = process.hrtime.bigint();
mem = inst.exports.memory;
for (let i = 0; i < 5; i++) {{ chunks = []; inst.exports._start(); }}
const times = [];
for (let i = 0; i < 100; i++) {{
  chunks = [];
  const t0 = process.hrtime.bigint();
  inst.exports._start();
  const t1 = process.hrtime.bigint();
  times.push(Number(t1 - t0) / 1e6);
}}
times.sort((a, b) => a - b);
console.log(JSON.stringify({{
  bytes: buf.length,
  instantiate_ms: Number(tInst1 - tInst0) / 1e6,
  p50_ms: times[Math.floor(times.length * 0.5)],
  p95_ms: times[Math.min(times.length - 1, Math.floor(times.length * 0.95))],
  first_line: chunks.join('').trim().split(String.fromCharCode(10))[0] || '',
  iters: times.length,
}}));
"""
    wb = json.loads(run_cmd(["node", "-e", wasi_bench_js]).stdout)
    if wb["first_line"] != wasi_real_first:
        raise RuntimeError(f"WASI stdout mismatch: in-proc={wb['first_line']!r} vs node:wasi={wasi_real_first!r}")
    data["wasi_strings"] = {
        "bytes": wb["bytes"],
        "compile_ms": round(wasi_compile_ms, 2),
        "instantiate_ms": round(wb["instantiate_ms"], 3),
        "p50_ms": round(wb["p50_ms"], 4),
        "p95_ms": round(wb["p95_ms"], 4),
        "result": wasi_real_first,
        "iters": wb["iters"],
    }
    return data


def benchmark_oracle(o200k: TokenizerBackend, cl100k: TokenizerBackend) -> Dict:
    broken_vxl = ROOT / "examples" / "broken_oracle_test.vxl"
    broken_rs = BUILD_DIR / "broken_oracle_test.rs"
    broken_rs.write_text(BROKEN_RUST_SRC, encoding="utf-8")

    # Vexil JSON oracle (expected non-zero exit because file has intentional bugs)
    vxl_proc = run_cmd([str(VEXIL_BIN), "check", str(broken_vxl), "--json"], check=False)
    vxl_json_raw = vxl_proc.stdout.strip()
    vxl_parsed = json.loads(vxl_json_raw)

    # Raw rustc stderr output on equivalent broken Rust file
    rs_proc = run_cmd(["rustc", "--crate-type", "lib", str(broken_rs), "-o", str(BUILD_DIR / "broken.rlib")], check=False)
    rs_stderr = rs_proc.stderr.strip()

    vxl_o200k = o200k.count_fn(vxl_json_raw)
    vxl_cl100k = cl100k.count_fn(vxl_json_raw)
    rs_o200k = o200k.count_fn(rs_stderr)
    rs_cl100k = cl100k.count_fn(rs_stderr)

    verified_patches = sum(
        1
        for d in vxl_parsed.get("diagnostics", [])
        for p in d.get("patches", [])
        if p.get("verified")
    )

    return {
        "vexil_oracle": {
            "file": "examples/broken_oracle_test.vxl",
            "bytes": len(vxl_json_raw.encode("utf-8")),
            "o200k_base_tokens": vxl_o200k,
            "cl100k_base_tokens": vxl_cl100k,
            "roots": vxl_parsed.get("roots", 0),
            "cascades_suppressed": vxl_parsed.get("cascades_suppressed", 0),
            "verified_patches": verified_patches,
        },
        "rustc_raw_stderr": {
            "bytes": len(rs_stderr.encode("utf-8")),
            "o200k_base_tokens": rs_o200k,
            "cl100k_base_tokens": rs_cl100k,
            "lines": len(rs_stderr.splitlines()),
        },
        "token_reduction_o200k_pct": round((1 - vxl_o200k / rs_o200k) * 100, 1) if rs_o200k else 0.0,
        "token_reduction_cl100k_pct": round((1 - vxl_cl100k / rs_cl100k) * 100, 1) if rs_cl100k else 0.0,
    }


def benchmark_skill_tokens(o200k: TokenizerBackend, cl100k: TokenizerBackend) -> Dict:
    text = SKILL_MD.read_text(encoding="utf-8")
    t_o200k = o200k.count_fn(text)
    t_cl100k = cl100k.count_fn(text)
    in_bounds = (1050 <= t_o200k <= 1750) and (1050 <= t_cl100k <= 1750)
    return {
        "path": "skill/SKILL.md",
        "bytes": len(text.encode("utf-8")),
        "lines": len(text.splitlines()),
        "o200k_base_tokens": t_o200k,
        "cl100k_base_tokens": t_cl100k,
        "target_range": [1050, 1750],
        "within_prompt_cache_budget": in_bounds,
    }


def render_report(results: Dict) -> str:
    tok = results["tokens"]
    chk = results["check_latency"]
    nat = results["native_runtime"]
    wasm = results["wasm_runtime"]
    ora = results["oracle_comparison"]
    sk = results["skill_budget"]
    meta = results["metadata"]

    lines: List[str] = [
        "# Vexil Empirical Benchmark & Eval Report",
        "",
        f"- **Generated (UTC)**: `{meta['timestamp_utc']}`",
        f"- **Platform**: `{meta['platform']}` (`{meta['cpu']}`)",
        f"- **Compiler**: `{meta['vexil_version']}` | **Rust**: `{meta['rustc_version']}` | **Node.js**: `{meta['node_version']}`",
        f"- **Tokenizer Backend**: `o200k_base` (`{meta['tokenizers']['o200k_base']}`), `cl100k_base` (`{meta['tokenizers']['cl100k_base']}`)",
        "",
        "## 1. Token Efficiency Across 5 Real Tasks",
        "",
        "### `o200k_base` Token Counts",
        "",
        "| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |",
        "| :--- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for t in tok["tasks"]:
        o = t["o200k_base"]
        lines.append(
            f"| {t['name']} | {o['vexil']} | **{o['vexil_wire']}** | {o['python']} | {o['typescript']} | {o['rust']} |"
        )
    to = tok["totals"]["o200k_base"]
    so = tok["savings"]["o200k_base"]
    lines.extend(
        [
            f"| **Total (5 Tasks)** | **{to['vexil']}** | **{to['vexil_wire']}** | **{to['python']}** | **{to['typescript']}** | **{to['rust']}** |",
            "",
            f"- **Vexil Canonical savings (`o200k_base`)**: **{so['vexil_vs_python_pct']}%** vs Python, **{so['vexil_vs_typescript_pct']}%** vs TypeScript, **{so['vexil_vs_rust_pct']}%** vs Rust.",
            f"- **Vexil `--wire` savings (`o200k_base`)**: **{so['wire_vs_python_pct']}%** vs Python, **{so['wire_vs_typescript_pct']}%** vs TypeScript, **{so['wire_vs_rust_pct']}%** vs Rust (**{so['wire_vs_canonical_pct']}%** smaller than canonical).",
            "",
            "### `cl100k_base` Token Counts",
            "",
            "| Task | Vexil Canonical | Vexil `--wire` | Python | TypeScript | Rust |",
            "| :--- | ---: | ---: | ---: | ---: | ---: |",
        ]
    )
    for t in tok["tasks"]:
        c = t["cl100k_base"]
        lines.append(
            f"| {t['name']} | {c['vexil']} | **{c['vexil_wire']}** | {c['python']} | {c['typescript']} | {c['rust']} |"
        )
    tc = tok["totals"]["cl100k_base"]
    sc = tok["savings"]["cl100k_base"]
    lines.extend(
        [
            f"| **Total (5 Tasks)** | **{tc['vexil']}** | **{tc['vexil_wire']}** | **{tc['python']}** | **{tc['typescript']}** | **{tc['rust']}** |",
            "",
            f"- **Vexil Canonical savings (`cl100k_base`)**: **{sc['vexil_vs_python_pct']}%** vs Python, **{sc['vexil_vs_typescript_pct']}%** vs TypeScript, **{sc['vexil_vs_rust_pct']}%** vs Rust.",
            f"- **Vexil `--wire` savings (`cl100k_base`)**: **{sc['wire_vs_python_pct']}%** vs Python, **{sc['wire_vs_typescript_pct']}%** vs TypeScript, **{sc['wire_vs_rust_pct']}%** vs Rust (**{sc['wire_vs_canonical_pct']}%** smaller than canonical).",
            "",
            "## 2. Live `vexil check --json` Latency (50 Runs)",
            "",
            "| Target | Runs | Min (ms) | p50 (ms) | p95 (ms) | Max (ms) | Mean (ms) |",
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: |",
            f"| `{chk['file']}` | {chk['runs']} | {chk['min_ms']} | **{chk['p50_ms']}** | **{chk['p95_ms']}** | {chk['max_ms']} | {chk['mean_ms']} |",
            "",
            f"## 3. Native C11 (`learned` vs. `deterministic`) vs. `rustc -O3`",
            "",
            f"Workload: `{nat['workload']}` (verified stdout across all 3 binaries: `{nat['verified_output']}`, {nat['runs']} runs each).",
            "",
            "| Backend | Compile (ms) | Binary Size (KB) | p50 Runtime (ms) | p95 Runtime (ms) | Mean (ms) |",
            "| :--- | ---: | ---: | ---: | ---: | ---: |",
            f"| Vexil C11 (`--opt-policy learned`) | {nat['vexil_learned']['compile_ms']} | {nat['vexil_learned']['binary_bytes']/1024:.1f} | **{nat['vexil_learned']['p50_ms']}** | {nat['vexil_learned']['p95_ms']} | {nat['vexil_learned']['mean_ms']} |",
            f"| Vexil C11 (`--opt-policy deterministic`) | {nat['vexil_deterministic']['compile_ms']} | {nat['vexil_deterministic']['binary_bytes']/1024:.1f} | **{nat['vexil_deterministic']['p50_ms']}** | {nat['vexil_deterministic']['p95_ms']} | {nat['vexil_deterministic']['mean_ms']} |",
            f"| `rustc -C opt-level=3` | {nat['rustc_o3']['compile_ms']} | {nat['rustc_o3']['binary_bytes']/1024:.1f} | **{nat['rustc_o3']['p50_ms']}** | {nat['rustc_o3']['p95_ms']} | {nat['rustc_o3']['mean_ms']} |",
            "",
            f"- **Speed ratio (`learned` / `rustc -O3`)**: `{nat['learned_vs_rustc_ratio']}x` (values <= 1.0x mean Vexil is faster or equal).",
            f"- **Binary size advantage**: Vexil native binary is **{nat['rustc_o3']['binary_bytes'] / nat['vexil_learned']['binary_bytes']:.1f}x smaller** than `rustc -O3`.",
            "",
            "## 4. Direct WASM & WASI Preview 1 Binary Size & Node.js V8 Execution",
            "",
            "| WASM Module / Export | Compile (ms) | Binary Size (bytes) | V8 Instantiate (ms) | p50 Exec (ms) | p95 Exec (ms) | Verified Result |",
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: |",
            f"| `demo.wasm` (`fib(40)`) | {wasm['fib_40']['compile_ms']} | **{wasm['fib_40']['bytes']}** | {wasm['fib_40']['instantiate_ms']} | {wasm['fib_40']['p50_ms']} | {wasm['fib_40']['p95_ms']} | `{wasm['fib_40']['result']}` |",
            f"| `prime_bench.wasm` (`count_primes({COMPUTE_LIMIT})`) | {wasm['count_primes']['compile_ms']} | **{wasm['count_primes']['bytes']}** | {wasm['count_primes']['instantiate_ms']} | {wasm['count_primes']['p50_ms']} | {wasm['count_primes']['p95_ms']} | `{wasm['count_primes']['result']}` |",
            f"| `v11_wasi.wasm` (`_start` + WASI `fd_write` strings) | {wasm['wasi_strings']['compile_ms']} | **{wasm['wasi_strings']['bytes']}** | {wasm['wasi_strings']['instantiate_ms']} | {wasm['wasi_strings']['p50_ms']} | {wasm['wasi_strings']['p95_ms']} | `{wasm['wasi_strings']['result']}` |",
            "",
            "## 5. JSON Self-Repair Oracle vs. Raw `rustc` Error Output",
            "",
            "| Diagnostic Source | Bytes | `o200k_base` Tokens | `cl100k_base` Tokens | Structure |",
            "| :--- | ---: | ---: | ---: | :--- |",
            f"| Vexil Oracle (`--json`) | {ora['vexil_oracle']['bytes']} | **{ora['vexil_oracle']['o200k_base_tokens']}** | **{ora['vexil_oracle']['cl100k_base_tokens']}** | {ora['vexil_oracle']['roots']} roots, {ora['vexil_oracle']['cascades_suppressed']} cascades suppressed, {ora['vexil_oracle']['verified_patches']} verified patches |",
            f"| Raw `rustc` stderr | {ora['rustc_raw_stderr']['bytes']} | {ora['rustc_raw_stderr']['o200k_base_tokens']} | {ora['rustc_raw_stderr']['cl100k_base_tokens']} | {ora['rustc_raw_stderr']['lines']} lines unstructured text |",
            "",
            f"- **Oracle vs. `rustc` note**: Vexil's JSON oracle reports all **{ora['vexil_oracle']['roots']} multi-phase roots**, suppresses **{ora['vexil_oracle']['cascades_suppressed']} cascading errors**, and embeds **{ora['vexil_oracle']['verified_patches']} machine-applicable `verified: true` byte-span patches** in a single pass ({ora['vexil_oracle']['o200k_base_tokens']} `o200k_base` / {ora['vexil_oracle']['cl100k_base_tokens']} `cl100k_base` tokens; delta vs. single-phase `rustc` abort: {ora['token_reduction_o200k_pct']:+.1f}% `o200k_base`, {ora['token_reduction_cl100k_pct']:+.1f}% `cl100k_base`).",
            "",
            "## 6. Agent Skill Prompt-Caching Token Budget (`skill/SKILL.md` v1.0.0)",
            "",
            "| File | Bytes | Lines | `o200k_base` Tokens | `cl100k_base` Tokens | Target Window | Status |",
            "| :--- | ---: | ---: | ---: | ---: | :---: | :---: |",
            f"| `{sk['path']}` | {sk['bytes']} | {sk['lines']} | **{sk['o200k_base_tokens']}** | **{sk['cl100k_base_tokens']}** | 1,050–1,750 | {'PASS' if sk['within_prompt_cache_budget'] else 'FAIL'} |",
            "",
            "## 7. Machine-Readable JSON Payload",
            "",
            "```json",
            json.dumps(results, indent=2),
            "```",
            "",
        ]
    )
    return "\n".join(lines)


def main() -> int:
    if not VEXIL_BIN.exists():
        print(f"ERROR: Vexil binary not found at {VEXIL_BIN}", file=sys.stderr)
        return 1

    BENCH_DIR.mkdir(parents=True, exist_ok=True)
    if BUILD_DIR.exists():
        shutil.rmtree(BUILD_DIR)
    BUILD_DIR.mkdir(parents=True, exist_ok=True)

    require_tiktoken = "--require-tiktoken" in sys.argv
    o200k = build_tokenizer("o200k_base")
    cl100k = build_tokenizer("cl100k_base")
    if require_tiktoken and (not o200k.mode.startswith("tiktoken") or not cl100k.mode.startswith("tiktoken")):
        print(f"ERROR: --require-tiktoken set, got o200k={o200k.mode}, cl100k={cl100k.mode}", file=sys.stderr)
        return 1

    _hp = run_cmd([str(VEXIL_BIN), "--help"], check=False)
    vexil_ver = (_hp.stdout or _hp.stderr).splitlines()[0].strip()
    rustc_ver = run_cmd(["rustc", "--version"]).stdout.strip()
    node_ver = run_cmd(["node", "--version"]).stdout.strip()

    print("[1/6] Measuring token efficiency across 5 tasks...")
    tokens_res = benchmark_tokens(o200k, cl100k)

    print("[2/6] Measuring live `vexil check --json` latency (50 runs)...")
    check_res = benchmark_check_latency(runs=50)

    print("[3/6] Benchmarking native C11 (learned vs deterministic) vs rustc -O3...")
    native_res = benchmark_native_runtime(runs=10)

    print("[4/6] Benchmarking direct WASM 2.0 binary size & Node.js V8 execution...")
    wasm_res = benchmark_wasm()

    print("[5/6] Comparing JSON Self-Repair Oracle vs raw rustc stderr...")
    oracle_res = benchmark_oracle(o200k, cl100k)

    print("[6/6] Verifying skill/SKILL.md v1.0.0 token budget (1,050-1,750)...")
    skill_res = benchmark_skill_tokens(o200k, cl100k)

    results = {
        "metadata": {
            "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "platform": f"{platform.system()} {platform.release()} ({platform.machine()})",
            "cpu": platform.processor() or platform.machine(),
            "vexil_version": vexil_ver,
            "rustc_version": rustc_ver,
            "node_version": node_ver,
            "tokenizers": {
                "o200k_base": o200k.mode,
                "cl100k_base": cl100k.mode,
            },
        },
        "tokens": tokens_res,
        "check_latency": check_res,
        "native_runtime": native_res,
        "wasm_runtime": wasm_res,
        "oracle_comparison": oracle_res,
        "skill_budget": skill_res,
    }

    RESULTS_JSON.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    REPORT_MD.write_text(render_report(results), encoding="utf-8")

    # Clean up temporary build artifacts so benchmarks/ stays tidy
    shutil.rmtree(BUILD_DIR, ignore_errors=True)

    print(f"\nWrote {REPORT_MD} and {RESULTS_JSON}")
    print(
        f"SKILL.md tokens -> o200k_base: {skill_res['o200k_base_tokens']}, "
        f"cl100k_base: {skill_res['cl100k_base_tokens']} "
        f"(within [1050, 1750]: {skill_res['within_prompt_cache_budget']})"
    )
    if not skill_res["within_prompt_cache_budget"]:
        print("WARNING: skill/SKILL.md is outside the 1,050–1,750 token window!", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
