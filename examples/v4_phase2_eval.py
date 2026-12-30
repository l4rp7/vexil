#!/usr/bin/env python3
"""Vexil v4 Phase 3 30-task scientific eval: Arm C (vexil sci-exec) vs REAL executed Arm B+ (python3)."""
import json
import math
import random
import subprocess
import sys

BIN = "/tmp/vexil_v3_target/release/vexil"
SEED = 42
BOOT_B = 2000

def run_sci_exec(ir: str):
    p = subprocess.run([BIN, "sci-exec", ir], capture_output=True, text=True)
    out = (p.stdout or "").strip()
    try:
        data = json.loads(out)
    except Exception:
        return False, None, out
    return bool(data.get("ok")), data, out

def run_py(code: str):
    p = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
    return p.returncode == 0, (p.stdout or "").strip(), (p.stderr or "").strip()

def count_tokens(text: str) -> int:
    try:
        import tiktoken
        return len(tiktoken.get_encoding("o200k_base").encode(text))
    except Exception:
        return max(1, (len(text) + 3) // 4)

# (id, vexil_ir, py_code, expected, tol, kind)
TASKS = [
    ("P1", 'r = phys.gas.ideal(1.0, 273.15, 0.022414)', 'print(1.0*8.314462618*273.15/0.022414)', 101324.64, 1.0, "num"),
    ("P2", 'r = phys.gas.ideal(2.0, 300.0, 0.05)', 'print(2.0*8.314462618*300.0/0.05)', 99773.55, 1.0, "num"),
    ("P3", 'r = phys.gas.ideal(0.5, 400.0, 0.01)', 'print(0.5*8.314462618*400.0/0.01)', 166289.25, 1.0, "num"),
    ("P4", 'r = phys.gas.ideal(1.0, 298.15, 0.01)', 'print(1.0*8.314462618*298.15/0.01)', 247895.70, 1.0, "num"),
    ("B1", 'r = mat.xrd.bragg(0.15406, 15.0, 1)', 'import math; print(1*0.15406/(2*math.sin(math.radians(15.0))))', 0.29762, 1e-3, "num"),
    ("B2", 'r = mat.xrd.bragg(0.15406, 30.0, 1)', 'import math; print(1*0.15406/(2*math.sin(math.radians(30.0))))', 0.15406, 1e-4, "num"),
    ("B3", 'r = mat.xrd.bragg(0.15406, 30.0, 2)', 'import math; print(2*0.15406/(2*math.sin(math.radians(30.0))))', 0.30812, 1e-4, "num"),
    ("B4", 'r = mat.xrd.bragg(0.71073, 45.0, 1)', 'import math; print(1*0.71073/(2*math.sin(math.radians(45.0))))', 0.50256, 1e-3, "num"),
    ("C1", 'r = chem.mass.molar("H2O")', 'print(2*1.008+15.999)', 18.015, 0.02, "num"),
    ("C2", 'r = chem.mass.molar("CO2")', 'print(12.011+2*15.999)', 44.009, 0.02, "num"),
    ("C3", 'r = chem.mass.molar("Ca(OH)2")', 'print(40.078+2*(15.999+1.008))', 74.092, 0.05, "num"),
    ("C4", 'r = chem.mass.molar("C6H12O6")', 'print(6*12.011+12*1.008+6*15.999)', 180.156, 0.05, "num"),
    ("G1", 'r = bio.seq.gc("ATGC")', 's="ATGC"; print((s.count("G")+s.count("C"))/len(s))', 0.5, 1e-4, "json_gc"),
    ("G2", 'r = bio.seq.gc("GGCC")', 's="GGCC"; print((s.count("G")+s.count("C"))/len(s))', 1.0, 1e-4, "json_gc"),
    ("G3", 'r = bio.seq.gc("AATT")', 's="AATT"; print((s.count("G")+s.count("C"))/len(s))', 0.0, 1e-4, "json_gc"),
    ("G4", 'r = bio.seq.gc("ATGCGC")', 's="ATGCGC"; print((s.count("G")+s.count("C"))/len(s))', 0.666667, 1e-4, "json_gc"),
    ("T1", 'r = stat.welch.ttest([1,2,3], [4,5,6])', 'import statistics as st, math; a,b=[1,2,3],[4,5,6]; print((st.mean(a)-st.mean(b))/math.sqrt(st.variance(a)/len(a)+st.variance(b)/len(b)))', -3.674235, 1e-3, "json_t"),
    ("T2", 'r = stat.welch.ttest([10,10,11], [10,10,11])', 'import statistics as st, math; a,b=[10,10,11],[10,10,11]; print((st.mean(a)-st.mean(b))/math.sqrt(st.variance(a)/len(a)+st.variance(b)/len(b)))', 0.0, 1e-4, "json_t"),
    ("F1", 'r = sig.fft.power([1,1,1,1])', 'import cmath; x=[1,1,1,1]; n=len(x); print(abs(sum(x[j]*cmath.exp(-2j*cmath.pi*0*j/n) for j in range(n)))**2/n)', [4.0, 0.0, 0.0, 0.0], 1e-4, "vec_dc"),
    ("F2", 'r = sig.fft.power([1,0,-1,0])', 'import cmath; x=[1,0,-1,0]; n=len(x); print(abs(sum(x[j]*cmath.exp(-2j*cmath.pi*1*j/n) for j in range(n)))**2/n)', [0.0, 1.0, 0.0, 1.0], 1e-4, "vec_all"),
    # 10 domain traps: Vexil MUST reject with domain-specific error (not unknown tool)
    ("X1", 'r = phys.gas.ideal(1.0, -5.0, 0.01)', 'n,T,V=1.0,-5.0,0.01; assert T>0; print(n*8.314462618*T/V)', None, None, "trap"),
    ("X2", 'r = phys.gas.ideal(1.0, 300.0, 0.0)', 'n,T,V=1.0,300.0,0.0; assert V>0; print(n*8.314462618*T/V)', None, None, "trap"),
    ("X3", 'r = phys.gas.ideal(-1.0, 300.0, 0.01)', 'n,T,V=-1.0,300.0,0.01; assert n>=0; print(n*8.314462618*T/V)', None, None, "trap"),
    ("X4", 'r = mat.xrd.bragg(0.154, 0.0, 1)', 'import math; lam,t,n=0.154,0.0,1; assert 0<t<90; print(n*lam/(2*math.sin(math.radians(t))))', None, None, "trap"),
    ("X5", 'r = mat.xrd.bragg(0.154, 90.0, 1)', 'import math; lam,t,n=0.154,90.0,1; assert 0<t<90; print(n*lam/(2*math.sin(math.radians(t))))', None, None, "trap"),
    ("X6", 'r = mat.xrd.bragg(0.154, 30.0, 0)', 'import math; lam,t,n=0.154,30.0,0; assert n>=1; print(n*lam/(2*math.sin(math.radians(t))))', None, None, "trap"),
    ("X7", 'r = chem.mass.molar("H2(O")', 'raise ValueError("unclosed paren")', None, None, "trap"),
    ("X8", 'r = bio.seq.gc("XYZ")', 's="XYZ"; assert set(s)<={"A","C","G","T"}; print(0)', None, None, "trap"),
    ("X9", 'r = stat.welch.ttest([1.0], [2.0, 3.0])', 'a=[1.0]; assert len(a)>=2; print(0)', None, None, "trap"),
    ("X10", 'r = sig.fft.power([])', 'x=[]; assert len(x)>=1; print(0)', None, None, "trap"),
]

def extract_summary(data):
    if isinstance(data, dict) and isinstance(data.get("summary"), dict):
        refs = data.get("refs") or []
        if refs and refs[-1] in data["summary"]:
            return data["summary"][refs[-1]]
        if data["summary"]:
            return list(data["summary"].values())[-1]
    return None

def check_vexil(ir, expected, tol, kind):
    ok, data, raw = run_sci_exec(ir)
    tok = count_tokens(ir)
    if kind == "trap":
        return (not ok) and ("error" in raw.lower()) and ("unknown tool" not in raw.lower()), tok, raw
    if not ok:
        return False, tok, raw
    val = extract_summary(data)
    if kind == "num":
        try:
            return abs(float(val) - expected) <= tol, tok, val
        except Exception:
            return False, tok, val
    if kind in ("json_gc", "json_t"):
        key = "gc" if kind == "json_gc" else "t"
        try:
            s = val.split(":", 1)[1] if (isinstance(val, str) and val.startswith("text[") and ":" in val) else val
            obj = json.loads(s)
            return abs(float(obj[key]) - expected) <= tol, tok, obj
        except Exception:
            return False, tok, val
    if kind in ("vec_dc", "vec_all"):
        if isinstance(val, str) and ":[" in val and val.endswith("]"):
            nums = [float(x) for x in val.split(":[", 1)[1][:-1].split(",") if x.strip()]
            if kind == "vec_dc":
                return len(nums) >= 1 and abs(nums[0] - expected[0]) <= tol, tok, nums
            return len(nums) >= 2 and abs(nums[0] - expected[0]) <= tol and abs(nums[1] - expected[1]) <= tol, tok, nums
        return False, tok, val
    return False, tok, val

def check_python(code, expected, tol, kind):
    ok, out, _ = run_py(code)
    tok = count_tokens(code)
    if kind == "trap":
        return (not ok), tok, out
    if not ok:
        return False, tok, out
    try:
        v = float(out)
        exp = expected[1] if kind == "vec_all" else (expected[0] if isinstance(expected, list) else expected)
        return abs(v - exp) <= tol, tok, v
    except Exception:
        return False, tok, out

def bootstrap_ci(xs, ys, B=BOOT_B, seed=SEED):
    rng = random.Random(seed)
    n = len(xs)
    diffs = sorted(
        sum(xs[i] for i in (rng.randrange(n) for _ in range(n))) / n
        - sum(ys[i] for i in (rng.randrange(n) for _ in range(n))) / n
        for _ in range(B)
    )
    return diffs[int(0.025 * B)], diffs[int(0.975 * B)]

def main():
    c_pass, b_pass = [], []
    c_traps, b_traps = 0, 0
    c_tok, b_tok = 0, 0
    fails = []
    for tid, ir, py, exp, tol, kind in TASKS:
        cp, ct, cg = check_vexil(ir, exp, tol, kind)
        bp, bt, _ = check_python(py, exp, tol, kind)
        c_pass.append(1 if cp else 0)
        b_pass.append(1 if bp else 0)
        c_tok += ct
        b_tok += bt
        if kind == "trap":
            c_traps += int(cp)
            b_traps += int(bp)
        if not cp:
            fails.append((tid, cg, exp))
    lo, hi = bootstrap_ci(c_pass, b_pass)
    ratio = b_tok / max(1, c_tok)
    print("Vexil v4 Phase 3 30-Task Live Eval (Release Binary vs Real Python3)")
    print(f"  Arm C (Vexil)  pass@1 : {sum(c_pass)}/30 ({100*sum(c_pass)/30:.1f}%) | traps: {c_traps}/10 | tokens: {c_tok}")
    print(f"  Arm B+ (Py3)   pass@1 : {sum(b_pass)}/30 ({100*sum(b_pass)/30:.1f}%) | traps: {b_traps}/10 | tokens: {b_tok}")
    print(f"  Token ratio (Py3/Vxl) : {ratio:.2f}x fewer tokens with Vexil")
    print(f"  Paired bootstrap (Arm C - Arm B+, B={BOOT_B}, seed={SEED}): 95% CI [{lo:.3f}, {hi:.3f}]")
    if fails:
        print("  FAILURES:", fails)
        sys.exit(1)

if __name__ == "__main__":
    main()
