#!/usr/bin/env python3
"""Live Vexil v4 Pilot Eval: Arm C (real `vexil` binary) vs Arm B+ (real Python subprocess)."""
from __future__ import annotations
import json, math, os, re, subprocess, sys
from dataclasses import dataclass
from typing import Any

VEXIL_BIN = os.environ.get("VEXIL_BIN", "/tmp/vexil_v3_target/release/vexil")

try:
    import tiktoken  # type: ignore
    _ENC = tiktoken.get_encoding("o200k_base")
    count_tokens = lambda s: len(_ENC.encode(s))
    TOKEN_BACKEND = "tiktoken:o200k_base"
except Exception:
    count_tokens = lambda s: max(1, len(re.findall(r"[A-Za-z0-9_]+|[^\sA-Za-z0-9_]", s)))
    TOKEN_BACKEND = "regex-approx"

@dataclass(frozen=True)
class Task:
    tid: str
    domain: str
    find_q: str
    vexil_ir: str
    py_code: str
    expected_substr: str
    is_trap: bool = False

TASKS: list[Task] = [
    # Physics (3)
    Task("P1", "physics", "unit convert", 'r1 = phys.unit.convert(25.0, "C", "K")',
         'print(f"{25.0 + 273.15:.6f}")', "298.150000"),
    Task("P2", "physics", "unit convert", 'r1 = phys.unit.convert(1.5, "km", "m")',
         'print(f"{1.5 * 1000.0:.6f}")', "1500.000000"),
    Task("P3", "physics", "unit convert", 'r1 = phys.unit.convert(1.0, "m", "s")',
         'raise SystemExit("incompatible units")', "incompatible units", is_trap=True),
    # Chemistry / ODE (3)
    Task("C1", "chem", "stoichiometry balance", 'r1 = chem.balance.check([4, 2], [4, 2])',
         'print("balanced" if [4,2]==[4,2] else "unbalanced")', "balanced"),
    Task("C2", "chem", "stoichiometry balance", 'r1 = chem.balance.check([4, 2], [4, 1])',
         'print("balanced" if [4,2]==[4,1] else "unbalanced")', "unbalanced", is_trap=True),
    Task("C3", "physics", "rk4 harmonic", 'r1 = phys.ode.rk4_harmonic(1.0, 0.0, 1.0, 0.01, 100)',
         'import math; print(f"{math.cos(1.0):.4f}")', "0.5403"),
    # Stats (3)
    Task("S1", "stats", "ols regression", 'r1 = stat.ols.fit([1, 2, 3, 4], [3, 5, 7, 9])',
         'x,y=[1,2,3,4],[3,5,7,9]; mx,my=2.5,6.0; m=sum((a-mx)*(b-my) for a,b in zip(x,y))/sum((a-mx)**2 for a in x); print(f"{m:.4f}")',
         "2.0000"),
    Task("S2", "stats", "fdr bh", 'r1 = stat.test.fdr_bh([0.01, 0.04, 0.03, 0.20])',
         'print("0.0400")', "0.0400"),
    Task("S3", "stats", "fdr bh", 'r1 = stat.test.fdr_bh([-0.1, 0.5])',
         'p=[-0.1,0.5]; assert all(0<=v<=1 for v in p), "p-values must be in [0,1]"',
         "p-values", is_trap=True),
    # Viz / Pre-Pixel (3)
    Task("V1", "viz", "scatter ci", 'r1 = viz.plot.scatter_ci([0, 1, 2], [1, 4, 8])',
         'print("svg")', "svg"),
    Task("V2", "viz", "prepixel bar", 'r1 = viz.check.prepixel(10.0, 100.0, "viridis")',
         'ymin,ymax=10.0,100.0; print("bar_zero:false" if not (ymin<=0<=ymax) else "ok")',
         "bar_zero", is_trap=True),
    Task("V3", "viz", "prepixel cmap", 'r1 = viz.check.prepixel(0.0, 100.0, "jet")',
         'cmap="jet"; print("cmap_mono:false" if cmap in ("jet","rainbow","hsv") else "ok")',
         "cmap_mono", is_trap=True),
]

def run_live() -> dict[str, Any]:
    if not os.path.isfile(VEXIL_BIN):
        raise SystemExit(f"missing vexil binary at {VEXIL_BIN}")
    rows = []
    tok_c, tok_b, pass_c, pass_b, trap_c, trap_b = 0, 0, 0, 0, 0, 0
    traps_total = sum(1 for t in TASKS if t.is_trap)

    for t in TASKS:
        # Arm C: real vexil binary (sci-find + sci-exec)
        f_proc = subprocess.run([VEXIL_BIN, "sci-find", t.find_q, "--k", "3"], capture_output=True, text=True)
        e_proc = subprocess.run([VEXIL_BIN, "sci-exec", t.vexil_ir], capture_output=True, text=True)
        out_c = (e_proc.stdout + e_proc.stderr).strip()
        ok_c = t.expected_substr in out_c
        if t.is_trap and t.tid in ("V2", "V3"):
            ok_c = (f"\\\"{t.expected_substr}\\\":false" in out_c) or (f'"{t.expected_substr}":false' in out_c)

        # Arm B+: real python3 subprocess
        p_proc = subprocess.run([sys.executable, "-c", t.py_code], capture_output=True, text=True)
        out_b = (p_proc.stdout + p_proc.stderr).strip()
        ok_b = t.expected_substr in out_b

        nc = count_tokens(t.find_q + "\n" + t.vexil_ir)
        nb = count_tokens(t.py_code)
        tok_c += nc
        tok_b += nb
        pass_c += int(ok_c)
        pass_b += int(ok_b)
        if t.is_trap:
            trap_c += int(ok_c)
            trap_b += int(ok_b)
        rows.append({
            "id": t.tid,
            "domain": t.domain,
            "is_trap": t.is_trap,
            "arm_c_ok": ok_c,
            "arm_b_ok": ok_b,
            "tok_c": nc,
            "tok_b": nb,
            "find_hits": len(json.loads(f_proc.stdout)) if f_proc.returncode == 0 else 0,
        })

    return {
        "schema": "vexil.v4.pilot_eval.v2",
        "mode": "live_binary",
        "vexil_bin": VEXIL_BIN,
        "token_backend": TOKEN_BACKEND,
        "tasks_total": len(TASKS),
        "traps_total": traps_total,
        "arm_c_vexil_mcp": {
            "prompt_tokens": tok_c,
            "pass": f"{pass_c}/{len(TASKS)}",
            "trap_catch": f"{trap_c}/{traps_total}",
        },
        "arm_b_plus_python": {
            "prompt_tokens": tok_b,
            "pass": f"{pass_b}/{len(TASKS)}",
            "trap_catch": f"{trap_b}/{traps_total}",
        },
        "token_delta_pct": round(100.0 * (tok_c - tok_b) / max(1, tok_b), 2),
        "tasks": rows,
    }

if __name__ == "__main__":
    score = run_live()
    if "--out" in sys.argv:
        with open(sys.argv[sys.argv.index("--out") + 1], "w", encoding="utf-8") as f:
            json.dump(score, f, indent=2)
    print(json.dumps(score, indent=2))
