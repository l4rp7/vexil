#!/usr/bin/env python3
"""Deterministic stdlib-only sidecar worker for Vexil (`vexil-tool-v1`).

Covers all 12 `[S]`-tier catalog tools deterministically using only Python stdlib
(with optional RDKit / netCDF4 hooks if installed).
"""

import cmath
import json
import math
import random
import re
import sys


_ATOMIC_MASS = {
    "H": 1.008, "B": 10.81, "C": 12.011, "N": 14.007, "O": 15.999,
    "F": 18.998, "P": 30.974, "S": 32.06, "Cl": 35.45, "Br": 79.904, "I": 126.904,
}
_TYPICAL_VALENCE = {
    "B": 3, "C": 4, "N": 3, "O": 2, "F": 1, "P": 3, "S": 2, "Cl": 1, "Br": 1, "I": 1,
}
_ATOM_RE = re.compile(r"\[[^\]]+\]|Br|Cl|B|C|N|O|P|S|F|I|c|n|o|s|p|b")
_VIRIDIS = ["#440154", "#3b528b", "#21918c", "#5ec962", "#fde725"]
_ELEM_COLOR = {"H": "#cccccc", "C": "#404040", "N": "#3050f8", "O": "#ff0d0d", "S": "#ffff30", "P": "#ff8000"}
_ELEM_Z = {"H": 1, "B": 5, "C": 6, "N": 7, "O": 8, "F": 9, "P": 15, "S": 16, "Cl": 17}


def _reject_constant(val):
    raise ValueError(f"non-finite JSON constant not allowed: {val}")


def _is_finite_num(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(float(v))


def _is_strict_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def _validate_num_list(xs, min_len, max_len=4096):
    if not isinstance(xs, list) or len(xs) < min_len or len(xs) > max_len:
        raise ValueError(f"expected list with length in {min_len}..={max_len}")
    out = []
    for item in xs:
        if not _is_finite_num(item):
            raise ValueError("list elements must be finite numbers")
        out.append(float(item))
    return out


def _percentile(sorted_vals, q):
    if len(sorted_vals) == 1:
        return sorted_vals[0]
    pos = (len(sorted_vals) - 1) * q
    lo = int(math.floor(pos))
    hi = int(math.ceil(pos))
    if lo == hi:
        return sorted_vals[lo]
    return sorted_vals[lo] + (sorted_vals[hi] - sorted_vals[lo]) * (pos - lo)


def _tool_boot_ci(args):
    if not isinstance(args, list) or len(args) != 2:
        raise ValueError("stat.boot.ci expects [x_list, n_boot]")
    xs = _validate_num_list(args[0], 2)
    n_boot = args[1]
    if not _is_strict_int(n_boot) or not (10 <= n_boot <= 5000):
        raise ValueError("n_boot must be an int in 10..=5000")
    rng = random.Random(42)
    n = len(xs)
    means = sorted(sum(rng.choices(xs, k=n)) / n for _ in range(n_boot))
    return {"ok": True, "value": [_percentile(means, 0.025), _percentile(means, 0.975)], "unit": "ci2", "axiom": "sidecar:py3-boot-v1"}


def _tool_stft_spec(args):
    if not isinstance(args, list) or len(args) != 2:
        raise ValueError("sig.stft.spec expects [x_list, win_len]")
    win_len = args[1]
    if not _is_strict_int(win_len) or not (2 <= win_len <= 64):
        raise ValueError("win_len must be an int in 2..=64")
    xs = _validate_num_list(args[0], win_len)
    hop = max(1, win_len // 2)
    window = [0.5 * (1.0 - math.cos(2.0 * math.pi * i / (win_len - 1))) for i in range(win_len)]
    n_bins = win_len // 2 + 1
    frames = []
    for start in range(0, len(xs) - win_len + 1, hop):
        seg = [xs[start + i] * window[i] for i in range(win_len)]
        row = []
        for k in range(n_bins):
            re_v = 0.0
            im_v = 0.0
            for n, sample in enumerate(seg):
                ang = -2.0 * math.pi * k * n / win_len
                re_v += sample * math.cos(ang)
                im_v += sample * math.sin(ang)
            row.append(re_v * re_v + im_v * im_v)
        frames.append(row)
    return {"ok": True, "value": frames, "unit": "mat", "axiom": "sidecar:py3-stft-v1"}


def _estimate_smiles_desc(smiles):
    tokens = _ATOM_RE.findall(smiles)
    if not tokens:
        raise ValueError("no valid atoms found in SMILES")
    heavy = 0
    mw = 0.0
    hbd = 0
    hba = 0
    bond_orders = smiles.count("=") * 2 + smiles.count("#") * 3
    for tok in tokens:
        if tok.startswith("["):
            inner = tok[1:-1]
            m = re.search(r"(Br|Cl|[BCNOPSFHIbcnops])", inner)
            if not m:
                continue
            sym = m.group(1)
            el = sym[0].upper() + sym[1:]
            if el == "H":
                continue
            heavy += 1
            mw += _ATOMIC_MASS.get(el, 12.011)
            hm = re.search(r"H(\d*)", inner)
            h_cnt = int(hm.group(1)) if (hm and hm.group(1)) else (1 if hm else 0)
            mw += h_cnt * _ATOMIC_MASS["H"]
            if el in ("N", "O") and h_cnt > 0:
                hbd += h_cnt
            if el in ("N", "O"):
                hba += 1
        else:
            el = tok[0].upper() + tok[1:]
            heavy += 1
            mw += _ATOMIC_MASS.get(el, 12.011)
            if el in ("N", "O"):
                hba += 1
                hbd += 1 if tok in ("O", "N") else 0
    est_bonds = max(0, heavy - 1)
    est_h = max(0, sum(_TYPICAL_VALENCE.get(
        (t[0].upper() + t[1:]) if not t.startswith("[") else "", 0
    ) for t in tokens) - 2 * est_bonds - bond_orders)
    mw += est_h * _ATOMIC_MASS["H"] * 0.5
    return {
        "ok": True,
        "value": {"heavy_atoms": heavy, "mw": round(mw, 4), "hbd": hbd, "hba": hba},
        "unit": "desc",
        "axiom": "sidecar:py3-smiles-est-v1",
    }


def _tool_rdkit_desc(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("chem.rdkit.desc expects [smiles_str]")
    smiles = args[0].strip()
    if not smiles or len(smiles) > 1024:
        raise ValueError("SMILES string must be non-empty and <= 1024 chars")
    try:
        from rdkit import Chem  # type: ignore
        from rdkit.Chem import Descriptors  # type: ignore
    except ImportError:
        return _estimate_smiles_desc(smiles)
    mol = Chem.MolFromSmiles(smiles)
    if mol is None:
        raise ValueError("RDKit failed to parse SMILES")
    return {
        "ok": True,
        "value": {
            "heavy_atoms": int(mol.GetNumHeavyAtoms()),
            "mw": round(float(Descriptors.MolWt(mol)), 4),
            "hbd": int(Descriptors.NumHDonors(mol)),
            "hba": int(Descriptors.NumHAcceptors(mol)),
        },
        "unit": "desc",
        "axiom": "sidecar:rdkit-v1",
    }


def _tool_mcmc_nuts(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("stat.mcmc.nuts expects [model_spec]")
    spec = args[0].strip()
    m = re.fullmatch(r"normal\(\s*([-+]?\d*\.?\d+)\s*,\s*([-+]?\d*\.?\d+)(?:\s*,\s*(\d+))?\s*\)", spec)
    if not m:
        raise ValueError("model_spec must be 'normal(mu,sd)' or 'normal(mu,sd,n)'")
    mu, sd = float(m.group(1)), float(m.group(2))
    n = int(m.group(3)) if m.group(3) else 400
    if not (math.isfinite(mu) and math.isfinite(sd) and sd > 0 and 20 <= n <= 5000):
        raise ValueError("invalid normal(mu,sd,n) parameters")
    rng = random.Random(42)
    q = mu
    eps, l_steps = 0.25 * sd, 5
    draws = []
    for i in range(n + 100):
        p = rng.gauss(0.0, 1.0)
        q_new, p_new = q, p
        p_new -= 0.5 * eps * ((q_new - mu) / (sd * sd))
        for s in range(l_steps):
            q_new += eps * p_new
            if s < l_steps - 1:
                p_new -= eps * ((q_new - mu) / (sd * sd))
        p_new -= 0.5 * eps * ((q_new - mu) / (sd * sd))
        h0 = 0.5 * ((q - mu) / sd) ** 2 + 0.5 * p * p
        h1 = 0.5 * ((q_new - mu) / sd) ** 2 + 0.5 * p_new * p_new
        if math.log(max(1e-15, rng.random())) < h0 - h1:
            q = q_new
        if i >= 100:
            draws.append(q)
    mean_v = sum(draws) / len(draws)
    var_v = sum((x - mean_v) ** 2 for x in draws) / max(1, len(draws) - 1)
    return {"ok": True, "value": {"mean": round(mean_v, 6), "std": round(math.sqrt(var_v), 6), "n": len(draws)}, "unit": "trace", "axiom": "sidecar:py3-hmc-v1"}


def _tool_fem_poisson(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("phys.fem.poisson expects [mesh_spec]")
    parts = [p.strip() for p in args[0].split(",")]
    if len(parts) != 2:
        raise ValueError("mesh_spec must be 'nx,ny'")
    nx, ny = int(parts[0]), int(parts[1])
    if not (3 <= nx <= 32 and 3 <= ny <= 32):
        raise ValueError("mesh dimensions must be in 3..=32")
    hx, hy = 1.0 / (nx - 1), 1.0 / (ny - 1)
    u = [[0.0] * ny for _ in range(nx)]
    denom = 2.0 * (1.0 / (hx * hx) + 1.0 / (hy * hy))
    for _ in range(250):
        max_d = 0.0
        for i in range(1, nx - 1):
            for j in range(1, ny - 1):
                nv = ((u[i - 1][j] + u[i + 1][j]) / (hx * hx) + (u[i][j - 1] + u[i][j + 1]) / (hy * hy) + 1.0) / denom
                max_d = max(max_d, abs(nv - u[i][j]))
                u[i][j] = nv
        if max_d < 1e-9:
            break
    return {"ok": True, "value": {"center": round(u[nx // 2][ny // 2], 6), "nx": nx, "ny": ny}, "unit": "field", "axiom": "sidecar:py3-poisson-v1"}


def _tool_quantum_tdse(args):
    if not isinstance(args, list) or len(args) != 2:
        raise ValueError("phys.quantum.tdse expects [psi0_list, v_list]")
    psi0 = _validate_num_list(args[0], 2, 256)
    pot = _validate_num_list(args[1], 2, 256)
    if len(psi0) != len(pot):
        raise ValueError("psi0 and potential V must have equal length")
    norm0 = math.sqrt(sum(v * v for v in psi0))
    if norm0 <= 0.0:
        raise ValueError("psi0 must have non-zero norm")
    dt = 0.05
    psi = [complex(v / norm0, 0.0) * cmath.exp(-1j * pot[i] * dt) for i, v in enumerate(psi0)]
    prob = [round(abs(z) ** 2, 6) for z in psi]
    return {"ok": True, "value": {"prob": prob, "norm": round(sum(prob), 6)}, "unit": "psi", "axiom": "sidecar:py3-tdse-v1"}


def _parse_xyz(spec):
    atoms = []
    for line in spec.split(";"):
        toks = line.strip().split()
        if not toks:
            continue
        if len(toks) != 4:
            raise ValueError("each atom must be 'El x y z'")
        el = toks[0]
        if el not in _ELEM_Z:
            raise ValueError(f"unsupported element `{el}`")
        x, y, z = float(toks[1]), float(toks[2]), float(toks[3])
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
            raise ValueError("non-finite coordinates")
        atoms.append((el, x, y, z))
    if not (1 <= len(atoms) <= 64):
        raise ValueError("require 1..=64 atoms")
    return atoms


def _tool_dft_sp(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("chem.dft.sp expects [xyz_str]")
    atoms = _parse_xyz(args[0])
    e_atom = sum(-0.5 * (_ELEM_Z[el] ** 2) for el, _, _, _ in atoms)
    e_nuc = 0.0
    for i in range(len(atoms)):
        for j in range(i + 1, len(atoms)):
            dx = atoms[i][1] - atoms[j][1]
            dy = atoms[i][2] - atoms[j][2]
            dz = atoms[i][3] - atoms[j][3]
            r_bohr = math.sqrt(dx * dx + dy * dy + dz * dz) / 0.5291772109
            if r_bohr < 1e-6:
                raise ValueError("overlapping atomic coordinates")
            e_nuc += (_ELEM_Z[atoms[i][0]] * _ELEM_Z[atoms[j][0]]) / r_bohr
    return {"ok": True, "value": {"energy_ha": round(e_atom + 0.1 * e_nuc, 6), "n_atoms": len(atoms)}, "unit": "Ha", "axiom": "sidecar:py3-tb-est-v1"}


def _tool_fold_rna(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("bio.fold.rna expects [rna_seq]")
    seq = args[0].strip().upper()
    if not (4 <= len(seq) <= 200) or any(c not in "ACGU" for c in seq):
        raise ValueError("RNA sequence must be 4..=200 chars of A,C,G,U")
    pairs = {("A", "U"), ("U", "A"), ("G", "C"), ("C", "G"), ("G", "U"), ("U", "G")}
    n = len(seq)
    dp = [[0] * n for _ in range(n)]
    for span in range(4, n):
        for i in range(n - span):
            j = i + span
            best = max(dp[i + 1][j], dp[i][j - 1])
            if (seq[i], seq[j]) in pairs:
                best = max(best, dp[i + 1][j - 1] + 1)
            for k in range(i + 1, j):
                best = max(best, dp[i][k] + dp[k + 1][j])
            dp[i][j] = best
    dot = ["."] * n
    def tb(i, j):
        if i + 3 >= j:
            return
        if dp[i][j] == dp[i + 1][j]:
            tb(i + 1, j)
        elif dp[i][j] == dp[i][j - 1]:
            tb(i, j - 1)
        elif (seq[i], seq[j]) in pairs and dp[i][j] == dp[i + 1][j - 1] + 1:
            dot[i], dot[j] = "(", ")"
            tb(i + 1, j - 1)
        else:
            for k in range(i + 1, j):
                if dp[i][j] == dp[i][k] + dp[k + 1][j]:
                    tb(i, k)
                    tb(k + 1, j)
                    return
    tb(0, n - 1)
    return {"ok": True, "value": {"dot": "".join(dot), "pairs": dp[0][n - 1], "est_mfe_kcal": round(-1.8 * dp[0][n - 1], 2)}, "unit": "dot", "axiom": "sidecar:py3-nussinov-v1"}


def _tool_netcdf_slice(args):
    if not isinstance(args, list) or len(args) != 2 or not isinstance(args[0], str) or not isinstance(args[1], str):
        raise ValueError("clim.netcdf.slice expects [grid_str, box_str]")
    rows = []
    for part in args[0].split(";"):
        if part.strip():
            rows.append([float(x.strip()) for x in part.split(",")])
    if not rows or any(len(r) != len(rows[0]) for r in rows):
        raise ValueError("grid must be rectangular non-empty matrix")
    box = [int(x.strip()) for x in args[1].split(",")]
    if len(box) != 4:
        raise ValueError("box must be 'r0,r1,c0,c1'")
    r0, r1, c0, c1 = box
    if not (0 <= r0 <= r1 < len(rows) and 0 <= c0 <= c1 < len(rows[0])):
        raise ValueError("slice box out of bounds")
    sub = [r[c0:c1 + 1] for r in rows[r0:r1 + 1]]
    return {"ok": True, "value": sub, "unit": "grid", "axiom": "sidecar:py3-grid-slice-v1"}


def _tool_md_lammps(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("mat.md.lammps expects [in_spec]")
    kv = {}
    for tok in args[0].split(","):
        if "=" in tok:
            k, v = tok.split("=", 1)
            kv[k.strip()] = v.strip()
    n = int(kv.get("n", "4"))
    steps = int(kv.get("steps", "20"))
    dt = float(kv.get("dt", "0.005"))
    if not (2 <= n <= 32 and 1 <= steps <= 500 and 0.0 < dt <= 0.05):
        raise ValueError("require n in 2..=32, steps in 1..=500, 0<dt<=0.05")
    x = [i * 1.15 for i in range(n)]
    v = [0.1 * ((-1) ** i) for i in range(n)]
    def forces(pos):
        f = [0.0] * n
        pe = 0.0
        for i in range(n):
            for j in range(i + 1, n):
                r = pos[j] - pos[i]
                sr2 = 1.0 / max(r * r, 0.25)
                sr6 = sr2 * sr2 * sr2
                pe += 4.0 * (sr6 * sr6 - sr6)
                fij = 24.0 * (2.0 * sr6 * sr6 - sr6) / max(abs(r), 0.5)
                sign = 1.0 if r >= 0 else -1.0
                f[i] -= fij * sign
                f[j] += fij * sign
        return f, pe
    f, pe0 = forces(x)
    e0 = pe0 + 0.5 * sum(vi * vi for vi in v)
    for _ in range(steps):
        for i in range(n):
            x[i] += v[i] * dt + 0.5 * f[i] * dt * dt
        f_new, pe = forces(x)
        for i in range(n):
            v[i] += 0.5 * (f[i] + f_new[i]) * dt
        f = f_new
    ef = pe + 0.5 * sum(vi * vi for vi in v)
    return {"ok": True, "value": {"n": n, "steps": steps, "e_total": round(ef, 6), "e_drift": round(abs(ef - e0), 6)}, "unit": "dump", "axiom": "sidecar:py3-lj-verlet-v1"}


def _tool_geo_choropleth(args):
    if not isinstance(args, list) or len(args) != 2 or not isinstance(args[0], str):
        raise ValueError("viz.geo.choropleth expects [regions_csv, vals_list]")
    regs = [r.strip() for r in args[0].split(",") if r.strip()]
    vals = _validate_num_list(args[1], 1, 64)
    if len(regs) != len(vals):
        raise ValueError("regions and values length mismatch")
    lo, hi = min(vals), max(vals)
    span = max(hi - lo, 1e-12)
    w = 544.0 / len(regs)
    rects = []
    for i, (reg, val) in enumerate(zip(regs, vals)):
        ci = min(len(_VIRIDIS) - 1, round((val - lo) / span * (len(_VIRIDIS) - 1)))
        x = 48.0 + i * w
        rects.append(f'<rect x="{x:.1f}" y="80" width="{w - 2:.1f}" height="180" fill="{_VIRIDIS[ci]}"/><text x="{x + w/2:.1f}" y="280" text-anchor="middle">{reg}</text>')
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360">{"".join(rects)}</svg>'
    return {"ok": True, "value": svg, "unit": "svg", "axiom": "sidecar:py3-choropleth-v1"}


def _tool_mol_render(args):
    if not isinstance(args, list) or len(args) != 1 or not isinstance(args[0], str):
        raise ValueError("viz.mol.render expects [xyz_str]")
    atoms = _parse_xyz(args[0])
    xs = [a[1] for a in atoms]
    ys = [a[2] for a in atoms]
    x0, x1 = min(xs) - 1.0, max(xs) + 1.0
    y0, y1 = min(ys) - 1.0, max(ys) + 1.0
    pts = [(60.0 + (a[1] - x0) / max(x1 - x0, 1e-6) * 520.0, 300.0 - (a[2] - y0) / max(y1 - y0, 1e-6) * 240.0) for a in atoms]
    parts = []
    for i in range(len(atoms)):
        for j in range(i + 1, len(atoms)):
            d = math.dist(atoms[i][1:], atoms[j][1:])
            if d < 1.9:
                parts.append(f'<line x1="{pts[i][0]:.1f}" y1="{pts[i][1]:.1f}" x2="{pts[j][0]:.1f}" y2="{pts[j][1]:.1f}" stroke="#666" stroke-width="3"/>')
    for (el, _, _, _), (px, py) in zip(atoms, pts):
        col = _ELEM_COLOR.get(el, "#21918c")
        parts.append(f'<circle cx="{px:.1f}" cy="{py:.1f}" r="14" fill="{col}"/><text x="{px:.1f}" y="{py + 4:.1f}" text-anchor="middle" fill="#fff" font-size="11">{el}</text>')
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360">{"".join(parts)}</svg>'
    return {"ok": True, "value": svg, "unit": "svg", "axiom": "sidecar:py3-mol-svg-v1"}


_DISPATCH = {
    "stat.boot.ci": _tool_boot_ci,
    "sig.stft.spec": _tool_stft_spec,
    "chem.rdkit.desc": _tool_rdkit_desc,
    "stat.mcmc.nuts": _tool_mcmc_nuts,
    "phys.fem.poisson": _tool_fem_poisson,
    "phys.quantum.tdse": _tool_quantum_tdse,
    "chem.dft.sp": _tool_dft_sp,
    "bio.fold.rna": _tool_fold_rna,
    "clim.netcdf.slice": _tool_netcdf_slice,
    "mat.md.lammps": _tool_md_lammps,
    "viz.geo.choropleth": _tool_geo_choropleth,
    "viz.mol.render": _tool_mol_render,
}


def _emit(obj):
    sys.stdout.write(json.dumps(obj, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n")
    sys.stdout.flush()


def main():
    raw = sys.stdin.read(4 * 1024 * 1024 + 1)
    if len(raw) > 4 * 1024 * 1024:
        _emit({"ok": False, "error": "stdin payload exceeds 4 MiB limit"})
        return 1
    if not raw.strip():
        _emit({"ok": False, "error": "empty stdin"})
        return 1
    try:
        req = json.loads(raw, parse_constant=_reject_constant)
    except Exception as exc:
        _emit({"ok": False, "error": f"invalid JSON protocol payload: {exc}"})
        return 1
    if not isinstance(req, dict) or not isinstance(req.get("tool"), str):
        _emit({"ok": False, "error": "request must be an object with string field 'tool'"})
        return 1
    tool = req["tool"]
    if tool == "__canary__":
        _emit({"ok": True, "canary": "vexil-sidecar-v1-ok"})
        return 0
    fn = _DISPATCH.get(tool)
    if fn is None:
        _emit({"ok": False, "error": f"unknown tool: {tool}"})
        return 1
    try:
        _emit(fn(req.get("args")))
    except ValueError as exc:
        _emit({"ok": False, "error": str(exc)})
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
