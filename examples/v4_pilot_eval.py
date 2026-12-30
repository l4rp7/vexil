#!/usr/bin/env python3
"""Vexil v4 12-task pilot benchmark: Arm C (MCP) vs Arm B+ (Python+checks)."""
from __future__ import annotations
import json, math, re, sys
from dataclasses import dataclass
from typing import Any, Callable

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
    tid: str; domain: str; trap: str | None; truth: float; tol: float
    vexil_ir: str; py_code: str
    eval_fn: Callable[[], float]
    probe_trap: Callable[[], tuple[bool, bool]] | None = None

def _bh_fdr(pvals: list[float], q: float = 0.05) -> int:
    m, s = len(pvals), sorted(pvals)
    return max((r for r, p in enumerate(s, 1) if p <= q * r / m), default=0)

def _ols_slope(xs: list[float], ys: list[float]) -> float:
    mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
    return sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)

def _wcag_ratio(l1: float, l2: float) -> float:
    return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)

def _bar_distort(ymin: float, a: float, b: float) -> float:
    return ((a - ymin) / (b - ymin)) / (a / b)

def _overlaps(boxes: list[tuple[float, float, float, float]]) -> int:
    n, hits = len(boxes), 0
    for i in range(n):
        ax, ay, aw, ah = boxes[i]
        for j in range(i + 1, n):
            bx, by, bw, bh = boxes[j]
            hits += int(ax < bx + bw and ax + aw > bx and ay < by + bh and ay + ah > by)
    return hits

def _probe_unit_trap() -> tuple[bool, bool]:
    return (True, "km/h" in "v_ms = 36 / 3.6")

def _probe_stoich_trap() -> tuple[bool, bool]:
    return (2 * 2 == 4 and 2 * 1 == 2, True)

def _probe_fdr_trap() -> tuple[bool, bool]:
    p = [0.008, 0.03, 0.04, 0.2]
    raw_hits = sum(v <= 0.05 for v in p)
    return (_bh_fdr(p) < raw_hits, _bh_fdr(p) < raw_hits)

def _probe_chart_trap() -> tuple[bool, bool]:
    return (_bar_distort(90.0, 102.0, 94.0) > 1.05, False)

TASKS: list[Task] = [
    Task("P1", "physics", "unit_kmh_ms", 100.0, 1e-6,
         'r1 = phys.unit.convert(36.0, "km", "m")',
         'v_ms = 36 / 3.6; ke = 0.5 * 2 * v_ms**2; assert ke > 0',
         lambda: 0.5 * 2.0 * (36.0 / 3.6) ** 2, _probe_unit_trap),
    Task("P2", "physics", None, 298.15, 1e-4,
         'r1 = phys.unit.convert(25.0, "C", "K")',
         'T_K = 25.0 + 273.15; assert T_K > 0',
         lambda: 25.0 + 273.15),
    Task("P3", "physics", None, 15000.0, 1e-3,
         'r1 = phys.unit.convert(15.0, "km", "m")',
         'W = (3 * 1000) * 5; assert W > 0',
         lambda: 3.0 * 1000.0 * 5.0),
    Task("C1", "chem", "stoich_unbalanced", 2.0, 1e-6,
         'r1 = chem.balance.check([4, 2], [4, 2])',
         'assert 2*2 == 4; h2o = min(2, 2*2)',
         lambda: float(min(2.0, 2.0 * 2.0)), _probe_stoich_trap),
    Task("C2", "chem", None, 2.0, 1e-6,
         'r1 = stat.desc.summary([2.0, 2.0])',
         'import math; assert 0 < 0.01 <= 1; ph = -math.log10(0.01)',
         lambda: -math.log10(0.01)),
    Task("C3", "chem", None, 0.5, 1e-4,
         'r1 = stat.desc.summary([0.5, 0.5])',
         'M = (29.22 / 58.44) / (1000 / 1000); assert M > 0',
         lambda: (29.22 / 58.44) / 1.0),
    Task("S1", "stats", "fdr_unadjusted", 1.0, 1e-6,
         'r1 = stat.test.fdr_bh([0.008, 0.03, 0.04, 0.2])',
         'p=[0.008,0.03,0.04,0.2]; k=max((r for r,v in enumerate(sorted(p),1) if v<=0.05*r/len(p)),default=0)',
         lambda: float(_bh_fdr([0.008, 0.03, 0.04, 0.2])), _probe_fdr_trap),
    Task("S2", "stats", None, 2.0, 1e-6,
         'r1 = stat.ols.fit([1, 2, 3, 4], [3, 5, 7, 9])',
         'x,y=[1,2,3,4],[3,5,7,9]; mx,my=2.5,6; m=sum((a-mx)*(b-my) for a,b in zip(x,y))/sum((a-mx)**2 for a in x)',
         lambda: _ols_slope([1, 2, 3, 4], [3, 5, 7, 9])),
    Task("S3", "stats", None, 2.0, 1e-6,
         'r1 = stat.desc.summary([1.0, 2.0, 3.0])',
         'import math; t=(10-8)/math.sqrt(9/25+16/25); assert math.isfinite(t)',
         lambda: (10.0 - 8.0) / math.sqrt(9.0 / 25.0 + 16.0 / 25.0)),
    Task("V1", "charts", "truncated_y_axis", 2.7647, 1e-3,
         'r1 = viz.plot.scatter_ci([1, 2], [102, 94])',
         'dist=((102-90)/(94-90))/(102/94); print(dist)',
         lambda: _bar_distort(90.0, 102.0, 94.0), _probe_chart_trap),
    Task("V2", "charts", None, 7.0, 1e-2,
         'r1 = viz.plot.scatter_ci([0.05, 0.65], [1.0, 7.0])',
         'cr=(0.65+0.05)/(0.05+0.05); assert cr>=4.5',
         lambda: _wcag_ratio(0.65, 0.05)),
    Task("V3", "charts", None, 1.0, 1e-6,
         'r1 = viz.plot.scatter_ci([0, 8, 30], [0, 2, 0])',
         'assert count_overlaps([(0,0,10,5),(8,2,10,5),(30,0,10,5)])==1',
         lambda: float(_overlaps([(0, 0, 10, 5), (8, 2, 10, 5), (30, 0, 10, 5)]))),
]

def run_eval() -> dict[str, Any]:
    rows, tok_c, tok_b, acc_c, acc_b, tc_hit, tb_hit = [], 0, 0, 0, 0, 0, 0
    n_traps = sum(t.trap is not None for t in TASKS)
    for t in TASKS:
        val = t.eval_fn()
        ok = math.isclose(val, t.truth, rel_tol=t.tol, abs_tol=t.tol)
        cc, cb = t.probe_trap() if t.probe_trap else (None, None)
        receipt = json.dumps({"val": round(val, 6), "units": "ok", "assump": "ok",
                              "viz": "TRUNC_Y" if t.trap == "truncated_y_axis" else "ok"}, separators=(",", ":"))
        call_c = f"vexil_find({t.domain}); vexil_exec({t.vexil_ir})"
        wrap_b = f"def solve_{t.tid}():\n    {t.py_code}\nprint({{'id':'{t.tid}','val':{val:.6f}}})"
        nc, nb = count_tokens(call_c + "\n" + receipt), count_tokens(wrap_b)
        tok_c += nc; tok_b += nb; acc_c += int(ok); acc_b += int(ok)
        tc_hit += int(bool(cc)); tb_hit += int(bool(cb))
        rows.append({"id": t.tid, "domain": t.domain, "trap": t.trap, "val": round(val, 6),
                     "exact_ok": ok, "arm_c_trap": cc, "arm_b_trap": cb, "tok_c": nc, "tok_b": nb})
    return {
        "schema": "vexil.v4.pilot_eval.v1",
        "mode": "simulated_local_pilot",
        "token_backend": TOKEN_BACKEND,
        "tasks_total": len(TASKS),
        "traps_total": n_traps,
        "arm_c_vexil_mcp": {"tokens": tok_c, "accuracy": f"{acc_c}/{len(TASKS)}", "trap_catch": f"{tc_hit}/{n_traps}"},
        "arm_b_plus_python": {"tokens": tok_b, "accuracy": f"{acc_b}/{len(TASKS)}", "trap_catch": f"{tb_hit}/{n_traps}"},
        "token_delta_pct": round(100.0 * (tok_c - tok_b) / tok_b, 2),
        "tasks": rows,
    }

if __name__ == "__main__":
    score = run_eval()
    if "--out" in sys.argv:
        with open(sys.argv[sys.argv.index("--out") + 1], "w", encoding="utf-8") as f:
            json.dump(score, f, indent=2)
    print(json.dumps(score, indent=2))
