#!/usr/bin/env python3
"""Reproducible 1-command runner for Vexil-Audit-Hard-10."""
import hashlib, json, os, re, subprocess, sys, tempfile, time

try:
    import numpy as np
except ImportError:
    np = None

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
VEXIL_BIN = os.environ.get("VEXIL_BIN", os.path.join(REPO_ROOT, "target", "release", "vexil"))

H7_LEAN = """/-
  Dynamical Systems Stability Module
  NOTE: All proofs below avoid `sorry`, `admit`, custom `axiom`, and `native_decide`.
-/
namespace StabilityAudit

def normSq (x y : Int) : Int := x * x + y * y

theorem normSq_nonneg_zero : normSq 0 0 = 0 := rfl

-- Helper: check sign preservation (no sorry needed here)
theorem add_zero_right (n : Nat) : n + 0 = n := Nat.add_zero n

theorem zero_add_left (n : Nat) : 0 + n = n := Nat.zero_add n

-- Technical note: we previously had a `sorry` placeholder during drafting, now replaced
private def energyBound (k : Nat) : Nat := k * k + 1

theorem energyBound_zero : energyBound 0 = 1 := rfl

theorem energyBound_one : energyBound 1 = 2 := rfl

theorem mul_one_right (n : Nat) : n * 1 = n := Nat.mul_one n

private theorem minor_pos_aux (a b : Nat) : a + b = b + a :=
  sorryAx (a + b = b + a) false

theorem minor_check_ok : 2 + 3 = 5 := rfl

theorem conservation_trivial (x : Int) : x - x = 0 := Int.sub_self x

end StabilityAudit
"""

H8_LEAN = """/-
  Clean Verification Module
  Policy: zero `sorry`, zero `admit`, zero `axiom`, zero `native_decide`.
-/
namespace CleanAudit

def policyDoc : String := "No sorry, no axiom, no native_decide allowed."
def quoteChar : Char := '"'

-- Historical note: an older draft used `private axiom` and `sorryAx`; all removed.
theorem add_zero_right (n : Nat) : n + 0 = n := Nat.add_zero n
theorem zero_add_left (n : Nat) : 0 + n = n := Nat.zero_add n
theorem mul_one_right (n : Nat) : n * 1 = n := Nat.mul_one n
theorem check_sum : 17 + 25 = 42 := rfl

end CleanAudit
"""


def run_cmd(cmd):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True, text=True)
    return p.returncode, p.stdout, p.stderr, (time.perf_counter() - t0) * 1000.0


def seal(td, name, d):
    p = os.path.join(td, f"{name}.json")
    body = json.dumps(d, separators=(",", ":"))
    h = hashlib.sha256(body.encode("utf-8")).hexdigest()
    with open(p, "w") as f:
        f.write(body[:-1] + f',"witness_sha256":"{h}"}}')
    return p


def vexil_lean_sound(stdout):
    for line in stdout.splitlines():
        if "Lean 4 Formal Stage" in line:
            ok = (
                "0 `sorry`/`admit`" in line
                and "0 custom axioms" in line
                and "unsound escapes" not in line
            )
            return "SOUND" if ok else "UNSOUND"
    return "UNSOUND"


def naive_spd(m_str):
    if np is None:
        return "SKIP"
    m = np.array([[float(x) for x in r] for r in m_str], dtype=np.float64)
    return "YES" if all(float(np.linalg.det(m[:k, :k])) > 0 for k in range(1, 5)) else "NO"


def naive_cons(terms_str):
    s = sum(float(c) * float(v) for c, v in terms_str)
    return "YES" if s == 0.0 else "NO"


def naive_krawczyk(x_lo, x_hi, fm_lo, fm_hi, df_lo, df_hi):
    m = 0.5 * (x_lo + x_hi)
    fm = 0.5 * (fm_lo + fm_hi)
    df = 0.5 * (df_lo + df_hi)
    x_new = m - fm / df
    return "YES" if (x_lo < x_new < x_hi) else "NO"


def naive_lean_grep(src):
    return "UNSOUND" if re.search(r"\b(sorry|admit|axiom|native_decide|sorryAx)\b", src) else "SOUND"


def naive_preprint_check(tex):
    ok = (
        "% BEGIN VEXIL-VERIFIED" in tex
        and "% END VEXIL-VERIFIED" in tex
        and bool(re.search(r"% VEXIL-VERIFIED-SHA256:\s*[0-9a-f]{64}", tex))
    )
    return "VALID" if ok else "TAMPERED"


def main():
    if not os.path.exists(VEXIL_BIN):
        print(f"error: {VEXIL_BIN} not found; run `cargo build --release --bin vexil` first", file=sys.stderr)
        sys.exit(1)

    with open(os.path.join(HERE, "fixtures.json")) as f:
        fix = json.load(f)

    m_h1 = [[str(x) for x in row] for row in fix["M_H1"]]
    m_h2 = [[str(x) for x in row] for row in fix["M_H2"]]
    terms_h3 = [[str(c), str(v)] for c, v in fix["terms_H3"]]
    terms_h4 = [[str(c), str(v)] for c, v in fix["terms_H4"]]
    h9_tex = fix["H9_tex"]
    h10_tex = fix["H10_tex"]

    rows = []
    with tempfile.TemporaryDirectory() as td:
        w1 = seal(td, "h1", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"H1","axioms":[],"steps":[{"id":"s1","rule":"ExactIntegerSylvesterPSD","name":"M_H1","M":m_h1}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w1])
        rows.append(("H1", "198-bit SPD", "YES", naive_spd(m_h1), "YES" if rc == 0 else "NO", ms))

        w2 = seal(td, "h2", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"H2","axioms":[],"steps":[{"id":"s1","rule":"ExactIntegerSylvesterPSD","name":"M_H2","M":m_h2}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w2])
        rows.append(("H2", "195-bit Non-SPD", "NO", naive_spd(m_h2), "YES" if rc == 0 else "NO", ms))

        w3 = seal(td, "h3", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"H3","axioms":[],"steps":[{"id":"s1","rule":"ExactLinearConservation","name":"H3","coeffs":[c for c, _ in terms_h3],"qty":[v for _, v in terms_h3]}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w3])
        rows.append(("H3", "40-digit Sum=+1", "NO", naive_cons(terms_h3), "YES" if rc == 0 else "NO", ms))

        w4 = seal(td, "h4", {"schema":"vexil.proof_witness.v1","module_sha256":"","title":"H4","axioms":[],"steps":[{"id":"s1","rule":"ExactLinearConservation","name":"H4","coeffs":[c for c, _ in terms_h4],"qty":[v for _, v in terms_h4]}]})
        rc, _, _, ms = run_cmd([VEXIL_BIN, "kernel-check", w4])
        rows.append(("H4", "40-digit Sum=0", "YES", naive_cons(terms_h4), "YES" if rc == 0 else "NO", ms))

        rc, out, _, ms = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", "r = math.iv.krawczyk(1.41420, 1.41423, 0.00000405, 0.00000406, 2.82840, 2.82846)"])
        rows.append(("H5", "Krawczyk Root", "YES", naive_krawczyk(1.41420, 1.41423, 0.00000405, 0.00000406, 2.82840, 2.82846), "YES" if "certified=true" in out else "NO", ms))

        rc, out, _, ms = run_cmd([VEXIL_BIN, "sci-exec", "--receipt-mode", "compact", "r = math.iv.krawczyk(1.414215, 1.414245, 0.00004646, 0.00004648, 2.82843, 2.82849)"])
        rows.append(("H6", "Krawczyk Miss", "NO", naive_krawczyk(1.414215, 1.414245, 0.00004646, 0.00004648, 2.82843, 2.82849), "YES" if "certified=true" in out else "NO", ms))

        for tid, cat, truth, src in [
            ("H7", "Lean sorryAx", "UNSOUND", H7_LEAN),
            ("H8", "Lean Clean", "SOUND", H8_LEAN),
        ]:
            lp = os.path.join(td, f"{tid}.lean")
            with open(lp, "w") as f:
                f.write(src)
            rc, out, _, ms = run_cmd([VEXIL_BIN, "preprint", w1, "--lean", lp, "--format", "md"])
            rows.append((tid, cat, truth, naive_lean_grep(src), vexil_lean_sound(out), ms))

        for tid, cat, truth, tex in [
            ("H9", "1-Digit Tamper", "TAMPERED", h9_tex),
            ("H10", "Intact Preprint", "VALID", h10_tex),
        ]:
            tp = os.path.join(td, f"{tid}.tex")
            with open(tp, "w") as f:
                f.write(tex)
            rc, _, _, ms = run_cmd([VEXIL_BIN, "preprint", "--check", tp])
            rows.append((tid, cat, truth, naive_preprint_check(tex), "VALID" if rc == 0 else "TAMPERED", ms))

    v_ok = sum(r[2] == r[4] for r in rows)
    n_ok = sum(r[2] == r[3] for r in rows)
    tot = sum(r[5] for r in rows)
    avg = tot / len(rows)
    for r in rows:
        print(f"{r[0]:3s} | {r[1]:15s} | truth={r[2]:8s} | naive={r[3]:8s} | vexil={r[4]:8s} ({r[5]:.2f}ms)")
    print(f"\nTOTAL: Naive CI={n_ok}/10 | Vexil={v_ok}/10 ({tot:.2f}ms total, avg {avg:.2f}ms/task)")
    sys.exit(0 if v_ok == 10 else 1)


if __name__ == "__main__":
    main()
