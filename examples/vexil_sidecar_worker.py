#!/usr/bin/env python3
"""Deterministic stdlib-only sidecar worker for Vexil (`vexil-tool-v1`)."""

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
    lo = _percentile(means, 0.025)
    hi = _percentile(means, 0.975)
    return {"ok": True, "value": [lo, hi], "unit": "ci2", "axiom": "sidecar:py3-boot-v1"}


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


_DISPATCH = {
    "stat.boot.ci": _tool_boot_ci,
    "sig.stft.spec": _tool_stft_spec,
    "chem.rdkit.desc": _tool_rdkit_desc,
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
