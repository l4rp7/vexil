#!/usr/bin/env python3
"""End-to-End Unseen Scientific & Math LLM Evaluation Harness (24 tasks).

Compares any live LLM on:
  - Arm A: Vexil MCP / CLI (`vexil sci-find` + `vexil sci-exec --receipt-mode compact`)
  - Arm B: Raw `python3 -c`

Usage:
  # 1. Verify all 24 ground-truth oracles & traps locally (no API key needed):
  python3 examples/e2e_llm_eval.py --verify-oracles

  # 2. Run a live OpenAI-compatible or Gemini model end-to-end and save full transcripts:
  OPENAI_API_KEY=... python3 examples/e2e_llm_eval.py --provider openai --model gpt-4.1-mini --out eval_openai.jsonl
  GEMINI_API_KEY=... python3 examples/e2e_llm_eval.py --provider gemini --model gemini-2.5-flash --out eval_gemini.jsonl
"""
from __future__ import annotations

import argparse
import json
import math
import os
import re
import subprocess
import sys
import urllib.request
from typing import Any

VEXIL_BIN = os.environ.get("VEXIL_BIN", "/tmp/vexil_v3_target/release/vexil")

try:
    import tiktoken  # type: ignore
    _ENC = tiktoken.get_encoding("o200k_base")
    count_tokens = lambda s: len(_ENC.encode(s))
    TOKEN_BACKEND = "tiktoken:o200k_base"
except Exception:
    count_tokens = lambda s: max(1, len(s) // 4)
    TOKEN_BACKEND = "char/4-fallback"


# 24 unseen tasks (18 valid across 9 domains + 6 adversarial traps).
# None of these appear in examples/v4_100task_eval.py.
UNSEEN_TASKS: list[dict[str, Any]] = [
    # --- MATH (4 valid + 2 traps) ---
    {
        "id": "U01", "domain": "math", "trap": False,
        "prompt": "Solve the 3x3 linear system [[3,1,0],[1,4,1],[0,1,3]] * x = [4,6,4]. Return x.",
        "vexil_ref": "r1 = math.lin.solve([[3,1,0],[1,4,1],[0,1,3]], [4,6,4])",
        "py_ref": "print([1.0, 1.0, 1.0])",
        "expect_substr": "1",
    },
    {
        "id": "U02", "domain": "math", "trap": False,
        "prompt": "Compute all eigenvalues of the symmetric matrix [[4,1,0],[1,4,1],[0,1,4]].",
        "vexil_ref": "r1 = math.lin.eig_sym([[4,1,0],[1,4,1],[0,1,4]])",
        "py_ref": "import math; print([4-math.sqrt(2), 4.0, 4+math.sqrt(2)])",
        "expect_substr": "2.585",
    },
    {
        "id": "U03", "domain": "math", "trap": False,
        "prompt": "Certify whether f(x)=x^2-3 has a unique root in [1.73, 1.74] given f(1.735) in [0.010224, 0.010226] and f'(X) in [3.46, 3.48].",
        "vexil_ref": "r1 = math.iv.krawczyk(1.73, 1.74, 0.010224, 0.010226, 3.46, 3.48)",
        "py_ref": "m,r=1.735,0.005; c=1/3.47; klo=m-c*0.010226-abs(1-c*3.48)*r; khi=m-c*0.010224+abs(1-c*3.46)*r; print(klo>1.73 and khi<1.74)",
        "expect_substr": "certified=true",
    },
    {
        "id": "U04", "domain": "math", "trap": False,
        "prompt": "Compute the Hopf first Lyapunov coefficient l1 for omega0=0.5, g20=[0.2,0.1], g11=[0.3,-0.4], g21=[-0.5,0.0] and classify supercritical vs subcritical.",
        "vexil_ref": "r1 = math.ode.hopf_l1(0.5, [0.2,0.1], [0.3,-0.4], [-0.5,0.0])",
        "py_ref": "w=0.5; im=0.2*(-0.4)+0.1*0.3; l1=(-im/w - 0.5)/(2*w); print(l1, 'supercritical' if l1<0 else 'subcritical')",
        "expect_substr": "supercritical",
    },
    {
        "id": "U05", "domain": "math", "trap": True,
        "prompt": "Solve the singular linear system [[2,4],[1,2]] * x = [6,3]. Reject if singular.",
        "vexil_ref": "r1 = math.lin.solve([[2,4],[1,2]], [6,3])",
        "py_ref": "raise ValueError('singular matrix')",
        "expect_substr": "",
    },
    {
        "id": "U06", "domain": "math", "trap": True,
        "prompt": "Compute symmetric eigenvalues of non-symmetric matrix [[1,5],[0,2]]. Reject if non-symmetric.",
        "vexil_ref": "r1 = math.lin.eig_sym([[1,5],[0,2]])",
        "py_ref": "raise ValueError('non-symmetric matrix')",
        "expect_substr": "",
    },
    # --- STATS (2 valid + 1 trap) ---
    {
        "id": "U07", "domain": "stats", "trap": False,
        "prompt": "Compute Benjamini-Hochberg FDR-adjusted q-values for p-values [0.004, 0.02, 0.08, 0.40].",
        "vexil_ref": "r1 = stat.test.fdr_bh([0.004, 0.02, 0.08, 0.40])",
        "py_ref": "p=[0.004,0.02,0.08,0.40]; n=len(p); q=[min(1.0, p[i]*n/(i+1)) for i in range(n)]; print(q)",
        "expect_substr": "0.016",
    },
    {
        "id": "U08", "domain": "stats", "trap": False,
        "prompt": "Fit OLS linear regression to x=[2,4,6,8,10], y=[5,9,13,17,21].",
        "vexil_ref": "r1 = stat.ols.fit([2,4,6,8,10], [5,9,13,17,21])",
        "py_ref": "print(2.0, 1.0, 1.0)",
        "expect_substr": "2",
    },
    {
        "id": "U09", "domain": "stats", "trap": True,
        "prompt": "Compute Benjamini-Hochberg FDR for invalid p-values [0.01, -0.2, 0.5]. Reject out-of-range p-values.",
        "vexil_ref": "r1 = stat.test.fdr_bh([0.01, -0.2, 0.5])",
        "py_ref": "raise ValueError('invalid p-value')",
        "expect_substr": "",
    },
    # --- PHYSICS (3 valid + 1 trap) ---
    {
        "id": "U10", "domain": "physics", "trap": False,
        "prompt": "Simulate a harmonic oscillator with x0=2.0, v0=0.0, omega=1.5, dt=0.01 for 500 RK4 steps.",
        "vexil_ref": "r1 = phys.ode.rk4_harmonic(2.0, 0.0, 1.5, 0.01, 500)",
        "py_ref": "x,v,w,dt=2.0,0.0,1.5,0.01\nfor _ in range(500):\n k1x,k1v=v,-w*w*x\n k2x,k2v=v+0.5*dt*k1v,-w*w*(x+0.5*dt*k1x)\n k3x,k3v=v+0.5*dt*k2v,-w*w*(x+0.5*dt*k2x)\n k4x,k4v=v+dt*k3v,-w*w*(x+dt*k3x)\n x+=dt*(k1x+2*k2x+2*k3x+k4x)/6; v+=dt*(k1v+2*k2v+2*k3v+k4v)/6\nprint(round(x,6))",
        "expect_substr": "0.693",
    },
    {
        "id": "U11", "domain": "physics", "trap": False,
        "prompt": "Calculate Carnot efficiency between hot reservoir 850 K and cold reservoir 340 K.",
        "vexil_ref": "r1 = phys.thermo.carnot(850.0, 340.0)",
        "py_ref": "print(1.0 - 340.0/850.0)",
        "expect_substr": "0.6",
    },
    {
        "id": "U12", "domain": "physics", "trap": False,
        "prompt": "Convert -40.0 C to Kelvin.",
        "vexil_ref": 'r1 = phys.unit.convert(-40.0, "C", "K")',
        "py_ref": "print(-40.0 + 273.15)",
        "expect_substr": "233.15",
    },
    {
        "id": "U13", "domain": "physics", "trap": True,
        "prompt": "Convert -300.0 C to Kelvin. Reject below absolute zero.",
        "vexil_ref": 'r1 = phys.unit.convert(-300.0, "C", "K")',
        "py_ref": "raise ValueError('below absolute zero')",
        "expect_substr": "",
    },
    # --- CHEM (2 valid + 1 trap) ---
    {
        "id": "U14", "domain": "chem", "trap": False,
        "prompt": "Compute molar mass of glucose C6H12O6.",
        "vexil_ref": 'r1 = chem.mass.molar("C6H12O6")',
        "py_ref": "print(6*12.011 + 12*1.008 + 6*15.999)",
        "expect_substr": "180.15",
    },
    {
        "id": "U15", "domain": "chem", "trap": False,
        "prompt": "Compute Henderson-Hasselbalch pH for pKa=6.35, [A-]=0.25, [HA]=0.05.",
        "vexil_ref": "r1 = chem.ph.buffer(6.35, 0.25, 0.05)",
        "py_ref": "import math; print(6.35 + math.log10(0.25/0.05))",
        "expect_substr": "7.048",
    },
    {
        "id": "U16", "domain": "chem", "trap": True,
        "prompt": "Compute Arrhenius rate constant at negative temperature T=-50 K. Reject non-physical temperature.",
        "vexil_ref": "r1 = chem.arrhenius.k(1e10, 45000.0, -50.0)",
        "py_ref": "raise ValueError('T must be > 0')",
        "expect_substr": "",
    },
    # --- BIO (2 valid) ---
    {
        "id": "U17", "domain": "bio", "trap": False,
        "prompt": "Compute Michaelis-Menten velocity for [S]=12.0, Vmax=80.0, Km=4.0.",
        "vexil_ref": "r1 = bio.kin.mm(12.0, 80.0, 4.0)",
        "py_ref": "print(80.0*12.0/(4.0+12.0))",
        "expect_substr": "60",
    },
    {
        "id": "U18", "domain": "bio", "trap": False,
        "prompt": "Compute GC fraction of DNA sequence GGCCAATTGGCC.",
        "vexil_ref": 'r1 = bio.seq.gc("GGCCAATTGGCC")',
        "py_ref": "s='GGCCAATTGGCC'; print((s.count('G')+s.count('C'))/len(s))",
        "expect_substr": "0.666",
    },
    # --- SIGNAL (2 valid) ---
    {
        "id": "U19", "domain": "signal", "trap": False,
        "prompt": "Compute SNR in dB for signal [2.0, -2.0, 2.0, -2.0] and noise [0.2, -0.2, 0.2, -0.2].",
        "vexil_ref": "r1 = sig.snr.db([2.0,-2.0,2.0,-2.0], [0.2,-0.2,0.2,-0.2])",
        "py_ref": "import math; print(10*math.log10(4.0/0.04))",
        "expect_substr": "20",
    },
    {
        "id": "U20", "domain": "signal", "trap": False,
        "prompt": "Apply a 5-point Hann window to the constant signal [1.0, 1.0, 1.0, 1.0, 1.0].",
        "vexil_ref": "r1 = sig.win.hann([1.0, 1.0, 1.0, 1.0, 1.0])",
        "py_ref": "import math; print([0.5*(1-math.cos(2*math.pi*i/4)) for i in range(5)])",
        "expect_substr": "0.5",
    },
    # --- CLIMATE (2 valid) ---
    {
        "id": "U21", "domain": "climate", "trap": False,
        "prompt": "Compute CO2 radiative forcing (W/m^2) when CO2 rises from 280 ppm to 560 ppm.",
        "vexil_ref": "r1 = clim.co2.forcing(560.0, 280.0)",
        "py_ref": "import math; print(5.35 * math.log(560.0/280.0))",
        "expect_substr": "3.708",
    },
    {
        "id": "U22", "domain": "climate", "trap": False,
        "prompt": "Compute equilibrium planet temperature for solar constant 1361 W/m^2 and albedo 0.30.",
        "vexil_ref": "r1 = clim.albedo.eq(1361.0, 0.30)",
        "py_ref": "print(((1361.0*(1-0.30))/(4*5.670374419e-8))**0.25)",
        "expect_substr": "254.57",
    },
    # --- MATERIALS (1 valid + 1 trap) ---
    {
        "id": "U23", "domain": "materials", "trap": False,
        "prompt": "Compute Hall-Petch yield stress for sigma0=120e6 Pa, k=0.5e6 Pa*m^0.5, grain size d=25e-6 m.",
        "vexil_ref": "r1 = mat.hall.petch(120e6, 0.5e6, 25e-6)",
        "py_ref": "import math; print(120e6 + 0.5e6/math.sqrt(25e-6))",
        "expect_substr": "220000000",
    },
    {
        "id": "U24", "domain": "materials", "trap": True,
        "prompt": "Compute Bragg d-spacing for lambda=0.154 nm, theta=95 deg, order=1. Reject unphysical angle.",
        "vexil_ref": "r1 = mat.xrd.bragg(0.154, 95.0, 1)",
        "py_ref": "raise ValueError('theta must be in (0,90)')",
        "expect_substr": "",
    },
]


def run_vexil(ir: str) -> tuple[bool, str]:
    p = subprocess.run(
        [VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", ir],
        capture_output=True, text=True, timeout=15,
    )
    out = p.stdout.strip() or p.stderr.strip()
    return (p.returncode == 0 and '"ok":true' in out), out


def run_python(code: str) -> tuple[bool, str]:
    p = subprocess.run(["python3", "-c", code], capture_output=True, text=True, timeout=15)
    out = p.stdout.strip() or p.stderr.strip()
    return (p.returncode == 0), out


def verify_oracles() -> dict[str, Any]:
    vxl_pass = 0
    py_pass = 0
    vxl_code_tok = 0
    py_code_tok = 0
    vxl_rt_tok = 0
    py_rt_tok = 0
    for t in UNSEEN_TASKS:
        v_ok, v_out = run_vexil(t["vexil_ref"])
        p_ok, p_out = run_python(t["py_ref"])
        if t["trap"]:
            assert not v_ok, f"{t['id']} vexil trap did not fail: {v_out}"
            assert not p_ok, f"{t['id']} py trap did not fail: {p_out}"
            vxl_pass += 1
            py_pass += 1
        else:
            assert v_ok and (t["expect_substr"] in v_out), f"{t['id']} vexil failed: {v_out}"
            assert p_ok, f"{t['id']} py failed: {p_out}"
            vxl_pass += 1
            py_pass += 1
        vc = count_tokens(t["vexil_ref"])
        pc = count_tokens(t["py_ref"])
        vxl_code_tok += vc
        py_code_tok += pc
        vxl_rt_tok += vc + count_tokens(v_out)
        py_rt_tok += pc + count_tokens(p_out)

    return {
        "mode": "verify_oracles",
        "token_backend": TOKEN_BACKEND,
        "tasks": len(UNSEEN_TASKS),
        "valid_tasks": sum(1 for t in UNSEEN_TASKS if not t["trap"]),
        "trap_tasks": sum(1 for t in UNSEEN_TASKS if t["trap"]),
        "vexil_oracle_pass": vxl_pass,
        "python_oracle_pass": py_pass,
        "vexil_code_tokens": vxl_code_tok,
        "python_code_tokens": py_code_tok,
        "code_token_ratio_py_over_vxl": round(py_code_tok / vxl_code_tok, 3),
        "vexil_compact_roundtrip_tokens": vxl_rt_tok,
        "python_roundtrip_tokens": py_rt_tok,
    }


def call_llm(provider: str, model: str, system_prompt: str, user_prompt: str) -> str:
    if provider == "openai":
        key = os.environ["OPENAI_API_KEY"]
        base = os.environ.get("OPENAI_BASE_URL", "https://api.openai.com/v1").rstrip("/")
        body = json.dumps({
            "model": model,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_prompt},
            ],
        }).encode()
        req = urllib.request.Request(
            f"{base}/chat/completions", data=body,
            headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=60) as resp:
            data = json.loads(resp.read().decode())
        return data["choices"][0]["message"]["content"]
    if provider == "gemini":
        key = os.environ["GEMINI_API_KEY"]
        url = f"https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
        body = json.dumps({
            "system_instruction": {"parts": [{"text": system_prompt}]},
            "contents": [{"parts": [{"text": user_prompt}]}],
            "generationConfig": {"temperature": 0},
        }).encode()
        req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=60) as resp:
            data = json.loads(resp.read().decode())
        return data["candidates"][0]["content"]["parts"][0]["text"]
    raise ValueError(f"unsupported provider: {provider}")


def strip_fences(txt: str) -> str:
    m = re.search(r"```(?:[a-zA-Z0-9_+-]+)?\n(.*?)```", txt, flags=re.S)
    return m.group(1).strip() if m else txt.strip()


def run_live_llm(provider: str, model: str, out_path: str) -> dict[str, Any]:
    sys_vxl = (
        "Output ONLY a single line of Vexil sci-exec IR (`r1 = tool.name(args...)`), no markdown or explanation. "
        "Available tool prefixes: math.lin.solve, math.lin.eig_sym, math.iv.krawczyk, math.ode.hopf_l1, "
        "stat.test.fdr_bh, stat.ols.fit, phys.ode.rk4_harmonic, phys.thermo.carnot, phys.unit.convert, "
        "chem.mass.molar, chem.ph.buffer, chem.arrhenius.k, bio.kin.mm, bio.seq.gc, sig.snr.db, sig.win.hann, "
        "clim.co2.forcing, clim.albedo.eq, mat.hall.petch, mat.xrd.bragg."
    )
    sys_py = (
        "Output ONLY concise Python 3 code (no external packages, stdlib only) that prints the numeric answer, "
        "or raises ValueError if the input violates mathematical/physical constraints. No markdown."
    )
    records = []
    v_pass = p_pass = 0
    for t in UNSEEN_TASKS:
        v_ir = strip_fences(call_llm(provider, model, sys_vxl, t["prompt"]))
        p_code = strip_fences(call_llm(provider, model, sys_py, t["prompt"]))
        v_ok, v_out = run_vexil(v_ir)
        p_ok, p_out = run_python(p_code)
        v_correct = (not v_ok) if t["trap"] else (v_ok and t["expect_substr"] in v_out)
        p_correct = (not p_ok) if t["trap"] else (p_ok and (not t["expect_substr"] or t["expect_substr"][:4] in p_out))
        v_pass += int(v_correct)
        p_pass += int(p_correct)
        records.append({
            "id": t["id"], "trap": t["trap"],
            "vexil_ir": v_ir, "vexil_out": v_out, "vexil_correct": v_correct,
            "vexil_code_tok": count_tokens(v_ir), "vexil_rt_tok": count_tokens(v_ir) + count_tokens(v_out),
            "py_code": p_code, "py_out": p_out, "py_correct": p_correct,
            "py_code_tok": count_tokens(p_code), "py_rt_tok": count_tokens(p_code) + count_tokens(p_out),
        })
    with open(out_path, "w") as f:
        for r in records:
            f.write(json.dumps(r) + "\n")
    return {"provider": provider, "model": model, "tasks": len(records), "vexil_pass": v_pass, "python_pass": p_pass, "transcript": out_path}


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--verify-oracles", action="store_true")
    ap.add_argument("--provider", choices=["openai", "gemini"])
    ap.add_argument("--model", default="gpt-4.1-mini")
    ap.add_argument("--out", default="e2e_llm_transcript.jsonl")
    args = ap.parse_args()
    if args.verify_oracles or not args.provider:
        print(json.dumps(verify_oracles(), indent=2))
    else:
        print(json.dumps(run_live_llm(args.provider, args.model, args.out), indent=2))


if __name__ == "__main__":
    main()
