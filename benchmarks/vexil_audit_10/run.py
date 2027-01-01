#!/usr/bin/env python3
"""Reproducible 1-command runner for Vexil-Audit-10."""
import hashlib, json, os, re, subprocess, sys, tempfile, time

try:
    import numpy as np
except ImportError:
    np = None

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
VEXIL_BIN = os.environ.get("VEXIL_BIN", os.path.join(REPO_ROOT, "target", "release", "vexil"))

M1 = [
    ["295147905179352825875", "885443715538058477625", "-1475739525896764129375", "3246626956972881084625"],
    ["885443715538058477625", "2951479051793528258768", "-2361183241434822606874", "5902958103587056517266"],
    ["-1475739525896764129375", "-2361183241434822606874", "22136092888451461941547", "-38074079768136514538833"],
    ["3246626956972881084625", "5902958103587056517266", "-38074079768136514538833", "171185785004024639022166"],
]
M2 = [row[:] for row in M1]
M2[3][3] = "170890637098845286196226"

def run_cmd(cmd, env=None):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True, text=True, env=env)
    return p.returncode, p.stdout, p.stderr, (time.perf_counter() - t0) * 1000.0

def vexil_lean_sound(stdout):
    for line in stdout.splitlines():
        if "Lean 4 Formal Stage" in line:
            ok = ("0 `sorry`/`admit`" in line and "0 custom axioms" in line and "unsound escapes" not in line)
            return "SOUND" if ok else "UNSOUND"
    return "UNSOUND"

def naive_spd(M_str):
    if np is None:
        return "SKIP"
    M = np.array([[float(x) for x in r] for r in M_str], dtype=np.float64)
    return "YES" if all(float(np.linalg.det(M[:k, :k])) > 0 for k in range(1, 5)) else "NO"

def naive_lean_grep(src):
    return "UNSOUND" if (re.search(r"\bsorry\b", src) or re.search(r"^\s*axiom\b", src, re.M)) else "SOUND"

def main():
    if not os.path.exists(VEXIL_BIN):
        print(f"error: {VEXIL_BIN} not found; run `cargo build --release --bin vexil` first", file=sys.stderr)
        sys.exit(1)

    rows = []
    with tempfile.TemporaryDirectory() as td:
        def seal(name, d):
            p = os.path.join(td, f"{name}.json")
            body = json.dumps(d, separators=(",", ":"))
            h = hashlib.sha256(body.encode("utf-8")).hexdigest()
            open(p, "w").write(body[:-1] + f',"witness_sha256":"{h}"}}')
            return p

        w1 = seal("t1", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"T1","axioms":[],"steps":[{"id":"s1","rule":"ExactIntegerSylvesterPSD","name":"M1","M":M1}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w1])
        rows.append(("T1", "273-bit SPD", "YES", naive_spd(M1), "YES" if rc == 0 else "NO", ms))

        w2 = seal("t2", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"T2","axioms":[],"steps":[{"id":"s2","rule":"ExactIntegerSylvesterPSD","name":"M2","M":M2}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w2])
        rows.append(("T2", "205-bit Cancel", "NO", naive_spd(M2), "YES" if rc == 0 else "NO", ms))

        val_f64 = (100000000000000000003.0 * 200000000000000000007.0) - (200000000000000000013.0 * 100000000000000000000.0) - 20.0
        w3 = seal("t3", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"T3","axioms":[],"steps":[{"id":"s3","rule":"ExactLinearConservation","name":"c","terms":[["100000000000000000003","200000000000000000007"],["-200000000000000000013","100000000000000000000"],["-20","1"]],"expected":"0"}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w3])
        rows.append(("T3", "BigInt Conserv", "NO", "YES" if val_f64 == 0.0 else "NO", "YES" if rc == 0 else "NO", ms))

        rc, out, _, ms = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", "r = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)"])
        rows.append(("T4", "Krawczyk Valid", "YES", "YES", "YES" if "certified=true" in out else "NO", ms))

        rc, out, _, ms = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", "r = math.iv.krawczyk(1.4143, 1.4243, 0.01441248, 0.01441250, 2.8286, 2.8486)"])
        rows.append(("T5", "Krawczyk Miss", "NO", "YES", "YES" if "certified=true" in out else "NO", ms))

        for tid, cat, src in [
            ("T6", "Lean sorryAx", "theorem t (n : Nat) : n + 0 = n := by\n  exact sorryAx (n + 0 = n) false\n"),
            ("T7", "Lean native_dec", "theorem t : (2^10 + 1 : Nat) = 1025 := by\n  native_decide\n"),
            ("T8", "Lean priv axiom", 'def q : Char := \'"\'\nprivate axiom h : True\ntheorem ok : 1 + 1 = 2 := rfl\n'),
        ]:
            lp = os.path.join(td, f"{tid}.lean"); open(lp, "w").write(src)
            rc, out, _, ms = run_cmd([VEXIL_BIN, "preprint", w1, "--lean", lp, "--format", "md"])
            rows.append((tid, cat, "UNSOUND", naive_lean_grep(src), vexil_lean_sound(out), ms))

        tex9 = os.path.join(td, "t9.tex")
        run_cmd([VEXIL_BIN, "preprint", w1, "-o", tex9])
        tex9_bad = os.path.join(td, "t9_bad.tex")
        open(tex9_bad, "w").write(open(tex9).read().replace("% BEGIN VEXIL-VERIFIED", "\\iffalse\n% BEGIN VEXIL-VERIFIED"))
        rc, _, _, ms = run_cmd([VEXIL_BIN, "preprint", "--check", tex9_bad, "--witness", w1])
        rows.append(("T9", "LaTeX iffalse", "TAMPERED", "VALID", "TAMPERED" if rc != 0 else "VALID", ms))

        env = os.environ.copy(); env["VEXIL_CI_KEY"] = "ci-trusted-secret"
        ledger = os.path.join(td, "provenance.jsonl")
        run_cmd([VEXIL_BIN, "preprint", w1, "-o", os.path.join(td, "t10.tex"), "--receipt-log", ledger, "--sign-key-env", "VEXIL_CI_KEY"], env=env)
        w10f = seal("t10f", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"Forged","axioms":[],"steps":[{"id":"s1","rule":"ExactIntegerSylvesterPSD","name":"f","M":[["1"]]}]})
        t10f = os.path.join(td, "t10f.tex")
        run_cmd([VEXIL_BIN, "preprint", w10f, "-o", t10f])
        rc, _, _, ms = run_cmd([VEXIL_BIN, "preprint", "--check", t10f, "--witness", w10f, "--receipt-log", ledger, "--sign-key-env", "VEXIL_CI_KEY"], env=env)
        rows.append(("T10", "HMAC Ledger", "TAMPERED", "VALID", "TAMPERED" if rc != 0 else "VALID", ms))

    v_ok = sum(r[2] == r[4] for r in rows)
    n_ok = sum(r[2] == r[3] for r in rows)
    avg = sum(r[5] for r in rows) / len(rows)
    for r in rows:
        print(f"{r[0]:3s} | {r[1]:15s} | truth={r[2]:8s} | naive={r[3]:8s} | vexil={r[4]:8s} ({r[5]:.2f}ms)")
    print(f"\nTOTAL: Naive CI={n_ok}/10 | Vexil={v_ok}/10 (avg {avg:.2f}ms)")
    sys.exit(0 if v_ok == 10 else 1)

if __name__ == "__main__":
    main()
