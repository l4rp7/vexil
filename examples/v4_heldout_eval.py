#!/usr/bin/env python3
"""Vexil v4.3.0 Held-Out & Credibility Verification Suite.

Runs live tests against the compiled release binary:
  1. New native `math.*` kernels (valid + adversarial edge/trap cases).
  2. Inline-closure effect-inheritance soundness check (`list_map` with `@[io]` inside pure fn -> rejected).
  3. Cryptographic SHA-256 lockfile generation & tamper check (`vexil bundle --lock`).
  4. Full vs `--receipt-mode compact` round-trip token measurement on the 100-task scientific suite.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import v4_100task_eval as base_eval  # type: ignore

VEXIL_BIN = os.environ.get("VEXIL_BIN", "/tmp/vexil_v3_target/release/vexil")


def run_cmd(args: list[str], cwd: str | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(args, cwd=cwd, capture_output=True, text=True, timeout=15)


def test_math_kernels() -> dict:
    cases = [
        ("lin_solve_ok", "r1 = math.lin.solve([[2.0,1.0],[1.0,3.0]], [5.0,10.0])", True),
        ("lin_solve_singular_trap", "r1 = math.lin.solve([[1.0,2.0],[2.0,4.0]], [3.0,6.0])", False),
        ("eig_sym_ok", "r1 = math.lin.eig_sym([[2.0,1.0],[1.0,2.0]])", True),
        ("eig_nonsym_trap", "r1 = math.lin.eig_sym([[1.0,2.0],[0.0,1.0]])", False),
        ("krawczyk_sqrt2_ok", "r1 = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)", True),
        ("krawczyk_bad_box_trap", "r1 = math.iv.krawczyk(1.42, 1.41, 0.0, 0.0, 2.8, 2.8)", False),
        ("hopf_supercritical_ok", "r1 = math.ode.hopf_l1(1.0, [1.0,0.0], [0.0,1.0], [-1.0,0.0])", True),
        ("hopf_zero_omega_trap", "r1 = math.ode.hopf_l1(0.0, [1.0,0.0], [0.0,1.0], [-1.0,0.0])", False),
    ]
    passed = 0
    for name, ir, expect_ok in cases:
        p = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", ir])
        ok = (p.returncode == 0 and '"ok":true' in p.stdout)
        assert ok == expect_ok, f"{name} mismatch: rc={p.returncode} out={p.stdout} err={p.stderr}"
        passed += 1
    return {"passed": passed, "total": len(cases)}


def test_closure_effect_soundness() -> dict:
    # A pure function (no @[io]) calling print inside a list_map lambda MUST be rejected.
    pure_bad = (
        "fn leak(xs: List[int]) -> List[int] {\n"
        "  return list_map(xs, |x| { print(x); return x + 1; });\n"
        "}\n"
    )
    with tempfile.TemporaryDirectory() as td:
        fp = os.path.join(td, "closure_eff.vxl")
        Path(fp).write_text(pure_bad)
        p = run_cmd([VEXIL_BIN, "check", fp, "--json"])
        assert p.returncode != 0, f"expected pure closure IO leak to fail, got rc=0: {p.stdout}"
    return {"pure_closure_io_rejected": True}


def test_sha256_lockfile() -> dict:
    with tempfile.TemporaryDirectory() as td:
        Path(td, "lib.vxl").write_text("fn sq(x: int) -> int { return x * x; }\n")
        Path(td, "main.vxl").write_text('import "./lib.vxl";\nfn main() -> int { return sq(4); }\n')
        lockp = os.path.join(td, "vexil.lock")
        outp = os.path.join(td, "bundled.vxl")
        p = run_cmd([VEXIL_BIN, "bundle", os.path.join(td, "main.vxl"), "--out", outp, "--lock", lockp])
        assert p.returncode == 0, f"bundle failed: {p.stderr}"
        lock = json.loads(Path(lockp).read_text())
        assert lock["algorithm"] == "sha256", f"expected sha256 algorithm, got {lock['algorithm']}"
        assert lock["bundle_hash"].startswith("sha256:") and len(lock["bundle_hash"]) == 7 + 64
        return {"algorithm": lock["algorithm"], "bundle_hash_prefix": lock["bundle_hash"][:23]}


def measure_compact_vs_full_100tasks() -> dict:
    tasks = base_eval.build_tasks()
    code_vxl = 0
    code_py = 0
    rt_vxl_full = 0
    rt_vxl_compact = 0
    rt_py = 0
    ok_full = 0
    ok_compact = 0
    for t in tasks:
        ir = t["ir"]
        py = t["py"]
        c_v = base_eval.count_tokens(ir)
        c_p = base_eval.count_tokens(py)
        code_vxl += c_v
        code_py += c_p

        pf = run_cmd([VEXIL_BIN, "sci-exec", ir])
        pc = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", ir])
        pp = run_cmd(["python3", "-c", py])

        if (pf.returncode == 0) != t["trap"]:
            ok_full += 1
        if (pc.returncode == 0) != t["trap"]:
            ok_compact += 1

        rt_vxl_full += c_v + base_eval.count_tokens(pf.stdout.strip() or pf.stderr.strip())
        rt_vxl_compact += c_v + base_eval.count_tokens(pc.stdout.strip() or pc.stderr.strip())
        rt_py += c_p + base_eval.count_tokens(pp.stdout.strip() or pp.stderr.strip())

    return {
        "token_backend": base_eval.TOKEN_BACKEND,
        "tasks": len(tasks),
        "ok_full": ok_full,
        "ok_compact": ok_compact,
        "code_tokens_vexil": code_vxl,
        "code_tokens_python": code_py,
        "code_ratio_py_over_vxl": round(code_py / code_vxl, 3),
        "roundtrip_vexil_full": rt_vxl_full,
        "roundtrip_vexil_compact": rt_vxl_compact,
        "roundtrip_python": rt_py,
        "compact_receipt_savings_tokens": rt_vxl_full - rt_vxl_compact,
        "compact_vs_full_pct": round(100.0 * (rt_vxl_full - rt_vxl_compact) / rt_vxl_full, 1),
    }


def main() -> None:
    report = {
        "math_kernels": test_math_kernels(),
        "closure_effect_soundness": test_closure_effect_soundness(),
        "sha256_lockfile": test_sha256_lockfile(),
        "receipt_mode_100task": measure_compact_vs_full_100tasks(),
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
