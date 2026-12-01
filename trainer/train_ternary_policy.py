#!/usr/bin/env python3
"""Vexil 1.58-bit Ternary JEPA-IR & GBDT Compiler Policy Trainer.

Reproducible, pure-Python + NumPy training pipeline matching the exact IR feature
schema, 1.58-bit ternary ({-1, 0, +1}) latent encoder math, FNV-1a latent hash,
and fixed-point i32 GBDT pass selector in `crates/vexil_ir/src/lib.rs`.

Outputs (written into `trainer/`):
  - `weights_v03.rs`: drop-in zero-dependency Rust module with quantized i8 ternary
    weights, Q10 fixed-point GBDT trees, OOD gate, and bit-exact unit tests.
  - `TRAINING_REPORT.md`: measured training, held-out, sparsity, footprint, and
    bit-exact integer-only parity metrics.
"""

from __future__ import annotations

import math
import random
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

try:
    import numpy as np
except ImportError as exc:  # pragma: no cover
    raise SystemExit("NumPy is required to run train_ternary_policy.py") from exc


# ---------------------------------------------------------------------------
# Reproducibility & Architecture Constants (aligned with vexil_ir/src/lib.rs)
# ---------------------------------------------------------------------------
SEED = 20260301
FEATURE_DIM = 8
LATENT_DIM = 64
TOTAL_GBDT_FEATURES = LATENT_DIM + FEATURE_DIM  # 64 latent z + 8 raw clamped x = 72
FIXED_SCALE = 1024  # Q10 fixed-point scaling for GBDT leaf scores
OOD_L1_THRESHOLD = 6000
MAX_FOOTPRINT_BYTES = 46 * 1024  # 46 KB budget

FEATURE_NAMES = (
    "stmt_count",
    "loop_count",
    "branch_count",
    "call_count",
    "arith_count",
    "param_count",
    "effect_count",
    "is_recursive",
)

TRAINER_DIR = Path(__file__).resolve().parent
REPO_ROOT = TRAINER_DIR.parent
EXAMPLES_DIR = REPO_ROOT / "examples"


@dataclass(frozen=True)
class FnSample:
    name: str
    source: str
    archetype: str
    features: Tuple[int, int, int, int, int, int, int, int]
    inline_hint: int
    unroll_hint: int


# ---------------------------------------------------------------------------
# Compiler Optimization Cost Oracle (strictly semantics-preserving decisions)
# ---------------------------------------------------------------------------
def oracle_policy(feat: Sequence[int]) -> Tuple[int, int]:
    """Deterministic cost-benefit oracle for (inline_hint, unroll_hint).

    Models code-size vs call-overhead for inlining and ILP/arithmetic density vs
    register pressure/call bloat for loop unrolling, respecting Vexil's purity
    and recursion safety constraints.
    """
    stmt, loops, branches, calls, arith, params, effects, is_rec = feat

    # Inlining: never inline recursive or effectful functions; balance call
    # overhead saved against expanded code size and control-flow complexity.
    call_overhead_saved = 14 + 3 * params
    inline_size_cost = 2 * stmt + 9 * loops + 3 * branches + 4 * calls - arith
    inline_hint = int(
        is_rec == 0
        and effects == 0
        and stmt <= 20
        and call_overhead_saved >= inline_size_cost
    )

    # Loop unrolling: requires pure, non-recursive function with >= 1 loop,
    # sufficient arithmetic density relative to branches/calls, and bounded body.
    unroll_benefit = 6 + 3 * arith - 2 * calls - 3 * branches
    unroll_pressure = stmt + 4 * loops + 2 * params
    unroll_hint = int(
        loops >= 1
        and effects == 0
        and is_rec == 0
        and stmt <= 24
        and unroll_benefit >= 4
        and unroll_pressure <= 28
    )

    return inline_hint, unroll_hint


# ---------------------------------------------------------------------------
# Real `.vxl` Function Feature Extractor (matches vexil_ir::extract_features)
# ---------------------------------------------------------------------------
_CALL_KEYWORDS = {
    "if",
    "while",
    "for",
    "match",
    "guard",
    "return",
    "fail",
    "pre",
    "post",
    "fn",
    "new",
    "type",
    "enum",
    "let",
    "mut",
    "else",
    "in",
}

_BINOP_RE = re.compile(r"==|!=|<=|>=|[+\-*/%<>]")
_CALL_RE = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\(")
_FN_HEADER_RE = re.compile(
    r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*(?:@\[([^\]]*)\])?[^{]*\{"
)


def _strip_comments_and_strings(src: str) -> str:
    src = re.sub(r"//[^\n]*", "", src)
    src = re.sub(r'"(?:\\.|[^"\\])*"', '""', src)
    return src


def _extract_braced_block(src: str, open_brace_idx: int) -> Tuple[str, int]:
    depth = 0
    for idx in range(open_brace_idx, len(src)):
        ch = src[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return src[open_brace_idx + 1 : idx], idx + 1
    return src[open_brace_idx + 1 :], len(src)


def _count_arith_ops(expr_text: str) -> int:
    # Remove arrows `->`, `=>` and range `..` before counting binary ops.
    cleaned = expr_text.replace("->", "  ").replace("=>", "  ").replace("..", "  ")
    return len(_BINOP_RE.findall(cleaned))


def extract_vxl_file_profiles(vxl_path: Path) -> List[FnSample]:
    """Extract FnFeatures from all `fn` declarations in a `.vxl` source file."""
    raw = vxl_path.read_text(encoding="utf-8")
    cleaned = _strip_comments_and_strings(raw)
    samples: List[FnSample] = []

    for match in _FN_HEADER_RE.finditer(cleaned):
        fn_name = match.group(1)
        params_str = match.group(2).strip()
        effects_str = (match.group(3) or "").strip()

        param_count = len([p for p in params_str.split(",") if p.strip()]) if params_str else 0
        effect_count = len([e for e in effects_str.split(",") if e.strip()]) if effects_str else 0

        open_brace_idx = match.end() - 1
        body, _ = _extract_braced_block(cleaned, open_brace_idx)

        lines = [ln.strip() for ln in body.splitlines() if ln.strip()]
        stmt_count = 0
        loop_count = 0
        branch_count = 0
        call_count = 0
        arith_count = 0
        is_recursive = 0

        for ln in lines:
            if ln in ("{", "}", "};"):
                continue

            # Match arm header `Pattern => {` contributes to branch_count, not stmt_count
            if "=>" in ln and not ln.startswith(("let ", "mut ", "return ", "guard ")):
                branch_count += 1
                continue

            if ln.startswith("guard "):
                # Matches lib.rs: Guard counts itself (+1 stmt, +1 branch) plus else_stmt (+1 stmt)
                stmt_count += 2
                branch_count += 1
            elif ln.startswith("if "):
                stmt_count += 1
                branch_count += 1
            elif ln.startswith("while "):
                stmt_count += 1
                loop_count += 1
            elif ln.startswith("for "):
                stmt_count += 1
                loop_count += 1
            elif ln.startswith("match "):
                stmt_count += 1
            elif ln.endswith(";") or ln.startswith(("let ", "mut ", "return ", "fail ")):
                stmt_count += 1

            # Function calls
            for cm in _CALL_RE.finditer(ln):
                callee = cm.group(1)
                if callee not in _CALL_KEYWORDS:
                    call_count += 1
                    if callee == fn_name:
                        is_recursive = 1

            # Binary arithmetic / comparison operators (skip type annotations in `let x: T = ...`)
            expr_part = ln
            if (ln.startswith("let ") or ln.startswith("mut ")) and "=" in ln:
                expr_part = ln.split("=", 1)[1]
            arith_count += _count_arith_ops(expr_part)

        feat = (
            min(stmt_count, 127),
            min(loop_count, 127),
            min(branch_count, 127),
            min(call_count, 127),
            min(arith_count, 127),
            min(param_count, 127),
            min(effect_count, 127),
            is_recursive,
        )
        inline_hint, unroll_hint = oracle_policy(feat)

        if is_recursive:
            archetype = "recursive"
        elif loop_count > 0:
            archetype = "tight_loop" if call_count <= 1 else "memory_list_heavy"
        elif branch_count >= 2:
            archetype = "branch_heavy"
        elif "pre(" in match.group(0) or "post(" in match.group(0) or "guard " in body:
            archetype = "contract_heavy"
        else:
            archetype = "leaf_arithmetic"

        samples.append(
            FnSample(
                name=f"{vxl_path.stem}::{fn_name}",
                source=f"examples/{vxl_path.name}",
                archetype=archetype,
                features=feat,
                inline_hint=inline_hint,
                unroll_hint=unroll_hint,
            )
        )

    return samples


def load_example_profiles(examples_dir: Path) -> List[FnSample]:
    profiles: List[FnSample] = []
    if not examples_dir.exists():
        return profiles
    for vxl_path in sorted(examples_dir.glob("*.vxl")):
        profiles.extend(extract_vxl_file_profiles(vxl_path))
    return profiles


# ---------------------------------------------------------------------------
# Synthetic Benchmark Corpus Generator (240 diverse IR profiles across 6 families)
# ---------------------------------------------------------------------------
def generate_synthetic_corpus(seed: int = SEED, per_archetype: int = 40) -> List[FnSample]:
    rng = random.Random(seed)
    samples: List[FnSample] = []

    def add(arch: str, idx: int, feat: Tuple[int, ...]) -> None:
        clamped = (
            min(max(feat[0], 1), 127),
            min(max(feat[1], 0), 127),
            min(max(feat[2], 0), 127),
            min(max(feat[3], 0), 127),
            min(max(feat[4], 0), 127),
            min(max(feat[5], 0), 127),
            min(max(feat[6], 0), 127),
            1 if feat[7] else 0,
        )
        ih, uh = oracle_policy(clamped)
        samples.append(
            FnSample(
                name=f"synth::{arch}_{idx:02d}",
                source="synthetic",
                archetype=arch,
                features=clamped,
                inline_hint=ih,
                unroll_hint=uh,
            )
        )

    # 1. Recursive (self-recursive divide & conquer, tree walk, fib, ackermann)
    for i in range(per_archetype):
        stmt = rng.randint(4, 24)
        loops = rng.choice([0, 0, 0, 1])
        branches = rng.randint(1, 5)
        calls = rng.randint(1, 4)
        arith = rng.randint(2, 12)
        params = rng.randint(1, 4)
        effects = rng.choice([0, 0, 0, 1])
        add("recursive", i, (stmt, loops, branches, calls, arith, params, effects, 1))

    # 2. Tight-loop (dot product, saxpy, checksum, prefix sum, stencil)
    for i in range(per_archetype):
        stmt = rng.randint(4, 24)
        loops = rng.randint(1, 3)
        branches = rng.choice([0, 0, 1, 2])
        calls = rng.choice([0, 0, 0, 1])
        arith = rng.randint(2, 18)
        params = rng.randint(1, 5)
        effects = rng.choice([0, 0, 0, 0, 1])
        add("tight_loop", i, (stmt, loops, branches, calls, arith, params, effects, 0))

    # 3. Branch-heavy (enum matchers, state machines, token dispatchers)
    for i in range(per_archetype):
        stmt = rng.randint(4, 30)
        loops = rng.choice([0, 0, 0, 1])
        branches = rng.randint(2, 10)
        calls = rng.randint(0, 4)
        arith = rng.randint(0, 8)
        params = rng.randint(1, 4)
        effects = rng.choice([0, 0, 1])
        add("branch_heavy", i, (stmt, loops, branches, calls, arith, params, effects, 0))

    # 4. Leaf arithmetic (pure small math kernels, geometry, bit/hash mixers)
    for i in range(per_archetype):
        stmt = rng.randint(1, 12)
        loops = 0
        branches = rng.choice([0, 0, 1])
        calls = rng.choice([0, 0, 0, 1])
        arith = rng.randint(1, 14)
        params = rng.randint(1, 6)
        effects = 0
        add("leaf_arithmetic", i, (stmt, loops, branches, calls, arith, params, effects, 0))

    # 5. Memory / list-heavy (list traversal, map/filter/fold, struct builders)
    for i in range(per_archetype):
        stmt = rng.randint(4, 26)
        loops = rng.choice([0, 1, 1, 2])
        branches = rng.randint(0, 3)
        calls = rng.randint(1, 5)
        arith = rng.randint(1, 10)
        params = rng.randint(1, 4)
        effects = rng.choice([0, 0, 0, 1, 2])
        add("memory_list_heavy", i, (stmt, loops, branches, calls, arith, params, effects, 0))

    # 6. Contract-heavy (pre/post guarded validators, safe math, checked kernels)
    for i in range(per_archetype):
        stmt = rng.randint(2, 18)
        loops = rng.choice([0, 0, 1])
        branches = rng.randint(1, 4)
        calls = rng.randint(0, 3)
        arith = rng.randint(1, 12)
        params = rng.randint(1, 4)
        effects = rng.choice([0, 0, 0, 1])
        add("contract_heavy", i, (stmt, loops, branches, calls, arith, params, effects, 0))

    return samples


# ---------------------------------------------------------------------------
# Bit-Exact FNV-1a Hash & 1.58-bit Ternary JEPA-IR Encoder
# ---------------------------------------------------------------------------
def fnv1a_latent_hash(z: Sequence[int]) -> int:
    """Exact match to `latent_hash(z: &[i8; 64]) -> u64` in vexil_ir/src/lib.rs."""
    h = 0xCBF29CE484222325
    mask = (1 << 64) - 1
    for v in z:
        b = int(v) & 0xFF
        h ^= b
        h = (h * 0x100000001B3) & mask
    return h


def absmean_ternary_quantize(w_float: np.ndarray) -> np.ndarray:
    """BitNet b1.58 absmean quantization into {-1, 0, +1}."""
    gamma = float(np.mean(np.abs(w_float))) + 1e-8
    return np.clip(np.round(w_float / gamma), -1.0, 1.0)


def train_ternary_jepa_encoder(
    X_train: np.ndarray,
    y_train: np.ndarray,
    seed: int = SEED,
    epochs: int = 350,
    lr: float = 0.02,
    l1_sparsity: float = 0.0004,
) -> Tuple[np.ndarray, Dict[str, float]]:
    """Train 1.58-bit ternary (64 x 8) JEPA-IR encoder via STE absmean quantization.

    Combines:
      1. Masked-feature JEPA predictive loss (predict full latent from masked IR features)
      2. Multi-task binary cross-entropy loss on (inline_hint, unroll_hint)
      3. Variance preservation regularizer (prevents latent collapse)
      4. Mild L1 sparsity pressure for clean BitNet b1.58 zero density (~35-45%)
    """
    rng = np.random.default_rng(seed)
    n_samples = X_train.shape[0]
    x_f = X_train.astype(np.float64)
    y_f = y_train.astype(np.float64)

    # Latent weights (64, 8), JEPA predictor (64, 64), supervised readout (64, 2)
    W = rng.normal(0.0, 0.5, size=(LATENT_DIM, FEATURE_DIM))
    P = np.eye(LATENT_DIM, dtype=np.float64) * 0.5 + rng.normal(
        0.0, 0.05, size=(LATENT_DIM, LATENT_DIM)
    )
    H = rng.normal(0.0, 0.25, size=(LATENT_DIM, 2))
    b = np.zeros(2, dtype=np.float64)

    # Adam state for W, P, H, b
    params = [W, P, H, b]
    m_state = [np.zeros_like(p) for p in params]
    v_state = [np.zeros_like(p) for p in params]
    beta1, beta2, eps = 0.9, 0.999, 1e-8

    final_jepa_loss = 0.0
    final_sup_loss = 0.0

    for epoch in range(1, epochs + 1):
        # 1.58-bit absmean ternary quantization
        W_q = absmean_ternary_quantize(W)

        # Full-view forward pass (clamped to [-127, 127], matching i8 saturating matvec)
        pre_full = x_f @ W_q.T
        z_full = np.clip(pre_full, -127.0, 127.0)
        z_norm = z_full / 127.0

        # JEPA masked-view forward pass (mask 2 random IR features per sample)
        mask = np.ones_like(x_f)
        for i in range(n_samples):
            drop_cols = rng.choice(FEATURE_DIM, size=2, replace=False)
            mask[i, drop_cols] = 0.0
        x_masked = x_f * mask
        pre_ctx = x_masked @ W_q.T
        z_ctx = np.clip(pre_ctx, -127.0, 127.0)
        z_ctx_norm = z_ctx / 127.0

        # JEPA predictive loss: predict stop-grad z_norm from z_ctx_norm via P
        z_pred = z_ctx_norm @ P
        jepa_diff = z_pred - z_norm  # stop-grad on target z_norm
        jepa_loss = float(np.mean(jepa_diff ** 2))
        d_z_pred = (2.0 / (n_samples * LATENT_DIM)) * jepa_diff
        d_P = z_ctx_norm.T @ d_z_pred
        d_z_ctx_norm = d_z_pred @ P.T
        d_pre_ctx = (d_z_ctx_norm / 127.0) * ((pre_ctx > -127.0) & (pre_ctx < 127.0))
        d_W_jepa = d_pre_ctx.T @ x_masked

        # Supervised compiler policy alignment loss
        logits = np.clip(z_norm @ H + b, -20.0, 20.0)
        probs = 1.0 / (1.0 + np.exp(-logits))
        sup_loss = float(
            -np.mean(y_f * np.log(probs + 1e-9) + (1.0 - y_f) * np.log(1.0 - probs + 1e-9))
        )
        d_logits = (probs - y_f) / (n_samples * 2.0)
        d_H = z_norm.T @ d_logits
        d_b = np.sum(d_logits, axis=0)
        d_z_norm = d_logits @ H.T

        # Variance preservation term: encourage std(z_norm[:, j]) >= 0.15
        std = np.sqrt(np.var(z_norm, axis=0) + 1e-6)
        var_hinge = np.maximum(0.0, 0.15 - std)
        mean_z = np.mean(z_norm, axis=0, keepdims=True)
        d_var = -((var_hinge > 0.0).astype(np.float64) / (LATENT_DIM * n_samples)) * (
            (z_norm - mean_z) / std
        )
        d_z_norm_total = d_z_norm + 0.25 * d_var

        d_pre_full = (d_z_norm_total / 127.0) * ((pre_full > -127.0) & (pre_full < 127.0))
        d_W_sup = d_pre_full.T @ x_f

        # Straight-Through Estimator (STE) gradient onto latent float weights W
        d_W = 0.35 * d_W_jepa + 1.0 * d_W_sup + l1_sparsity * np.sign(W)

        grads = [d_W, d_P, d_H, d_b]
        for idx, (p, g) in enumerate(zip(params, grads)):
            m_state[idx] = beta1 * m_state[idx] + (1.0 - beta1) * g
            v_state[idx] = beta2 * v_state[idx] + (1.0 - beta2) * (g * g)
            m_hat = m_state[idx] / (1.0 - beta1 ** epoch)
            v_hat = v_state[idx] / (1.0 - beta2 ** epoch)
            p -= lr * m_hat / (np.sqrt(v_hat) + eps)

        np.clip(W, -1.5, 1.5, out=W)

        final_jepa_loss = jepa_loss
        final_sup_loss = sup_loss

    W_q_int8 = absmean_ternary_quantize(W).astype(np.int8)
    metrics = {
        "final_jepa_mse": final_jepa_loss,
        "final_sup_bce": final_sup_loss,
        "epochs": float(epochs),
    }
    return W_q_int8, metrics


def encode_ternary_int(X: np.ndarray, W_q: np.ndarray) -> np.ndarray:
    """Bit-exact integer-only 1.58-bit ternary encoder (zero floating-point ops)."""
    n = X.shape[0]
    Z = np.zeros((n, LATENT_DIM), dtype=np.int8)
    for i in range(n):
        x_row = [int(v) for v in X[i]]
        for row in range(LATENT_DIM):
            acc = 0
            w_row = W_q[row]
            for col in range(FEATURE_DIM):
                w = int(w_row[col])
                if w == 1:
                    acc += x_row[col]
                elif w == -1:
                    acc -= x_row[col]
            if acc > 127:
                acc = 127
            elif acc < -127:
                acc = -127
            Z[i, row] = acc
    return Z


def encode_ternary_float_quantized(X: np.ndarray, W_q: np.ndarray) -> np.ndarray:
    """Float64 quantized forward pass for parity verification against int8/int32."""
    pre = X.astype(np.float64) @ W_q.astype(np.float64).T
    return np.clip(pre, -127.0, 127.0)


# ---------------------------------------------------------------------------
# Lightweight Fixed-Point Q10 GBDT Policy Head (Pure NumPy)
# ---------------------------------------------------------------------------
@dataclass
class GbdtNode:
    feature_idx: int  # -1 for leaf
    threshold: int
    left: int  # -1 for leaf
    right: int  # -1 for leaf
    leaf_q10: int


@dataclass
class GbdtEnsemble:
    base_q10: int
    trees: List[List[GbdtNode]]


def _build_newton_tree(
    X: np.ndarray,
    g: np.ndarray,
    h: np.ndarray,
    max_depth: int,
    reg_lambda: float,
    min_child_weight: float,
    lr: float,
) -> List[GbdtNode]:
    nodes: List[GbdtNode] = []

    def fit_node(idxs: np.ndarray, depth: int) -> int:
        node_id = len(nodes)
        nodes.append(GbdtNode(-1, 0, -1, -1, 0))

        G = float(np.sum(g[idxs]))
        H = float(np.sum(h[idxs]))
        leaf_val = -G / (H + reg_lambda)

        if depth >= max_depth or len(idxs) < 4:
            nodes[node_id] = GbdtNode(-1, 0, -1, -1, int(round(lr * leaf_val * FIXED_SCALE)))
            return node_id

        parent_gain = (G * G) / (H + reg_lambda)
        best_gain = 1e-6
        best_feat = -1
        best_thresh = 0
        best_left_mask: Optional[np.ndarray] = None

        n_feats = X.shape[1]
        for f_idx in range(n_feats):
            vals = X[idxs, f_idx]
            uniq = np.unique(vals)
            if len(uniq) < 2:
                continue
            for t in uniq[:-1]:
                t_int = int(t)
                left_mask = vals <= t_int
                H_L = float(np.sum(h[idxs[left_mask]]))
                H_R = H - H_L
                if H_L < min_child_weight or H_R < min_child_weight:
                    continue
                G_L = float(np.sum(g[idxs[left_mask]]))
                G_R = G - G_L
                gain = 0.5 * (
                    (G_L * G_L) / (H_L + reg_lambda)
                    + (G_R * G_R) / (H_R + reg_lambda)
                    - parent_gain
                )
                if gain > best_gain:
                    best_gain = gain
                    best_feat = f_idx
                    best_thresh = t_int
                    best_left_mask = left_mask

        if best_feat == -1 or best_left_mask is None:
            nodes[node_id] = GbdtNode(-1, 0, -1, -1, int(round(lr * leaf_val * FIXED_SCALE)))
            return node_id

        left_id = fit_node(idxs[best_left_mask], depth + 1)
        right_id = fit_node(idxs[~best_left_mask], depth + 1)
        nodes[node_id] = GbdtNode(best_feat, best_thresh, left_id, right_id, 0)
        return node_id

    fit_node(np.arange(X.shape[0]), 0)
    return nodes


def eval_gbdt_int(ensemble: GbdtEnsemble, feat_row: Sequence[int]) -> int:
    """Bit-exact integer-only Q10 GBDT inference (zero floats)."""
    score = ensemble.base_q10
    for tree in ensemble.trees:
        idx = 0
        while True:
            node = tree[idx]
            if node.feature_idx < 0:
                score += node.leaf_q10
                break
            if int(feat_row[node.feature_idx]) <= node.threshold:
                idx = node.left
            else:
                idx = node.right
    return score


def eval_gbdt_float_quantized(ensemble: GbdtEnsemble, feat_row_f: Sequence[float]) -> float:
    """Float64 quantized GBDT inference for bit-exact parity verification."""
    score = ensemble.base_q10 / float(FIXED_SCALE)
    for tree in ensemble.trees:
        idx = 0
        while True:
            node = tree[idx]
            if node.feature_idx < 0:
                score += node.leaf_q10 / float(FIXED_SCALE)
                break
            if float(feat_row_f[node.feature_idx]) <= float(node.threshold):
                idx = node.left
            else:
                idx = node.right
    return score


def train_gbdt_binary(
    X: np.ndarray,
    y: np.ndarray,
    n_estimators: int = 16,
    max_depth: int = 3,
    lr: float = 0.35,
    reg_lambda: float = 1.0,
    min_child_weight: float = 0.5,
) -> GbdtEnsemble:
    """Train a lightweight binary-classification GBDT with exact Q10 leaf quantization."""
    pos_rate = float(np.clip(np.mean(y), 1e-4, 1.0 - 1e-4))
    base_raw = math.log(pos_rate / (1.0 - pos_rate))
    base_q10 = int(round(base_raw * FIXED_SCALE))

    raw_scores_q10 = np.full(X.shape[0], base_q10, dtype=np.int64)
    trees: List[List[GbdtNode]] = []

    for _ in range(n_estimators):
        logits = np.clip(raw_scores_q10.astype(np.float64) / FIXED_SCALE, -20.0, 20.0)
        probs = 1.0 / (1.0 + np.exp(-logits))
        g = probs - y.astype(np.float64)
        h = np.maximum(probs * (1.0 - probs), 1e-4)

        tree = _build_newton_tree(X, g, h, max_depth, reg_lambda, min_child_weight, lr)
        trees.append(tree)

        # Quantization-aware boosting update using exact Q10 leaf scores
        for i in range(X.shape[0]):
            idx = 0
            while True:
                node = tree[idx]
                if node.feature_idx < 0:
                    raw_scores_q10[i] += node.leaf_q10
                    break
                if int(X[i, node.feature_idx]) <= node.threshold:
                    idx = node.left
                else:
                    idx = node.right

    return GbdtEnsemble(base_q10=base_q10, trees=trees)


# ---------------------------------------------------------------------------
# Rust Module Exporter (`trainer/weights_v03.rs`)
# ---------------------------------------------------------------------------
def _format_tree_array(trees: List[List[GbdtNode]], prefix: str) -> Tuple[str, str]:
    defs: List[str] = []
    refs: List[str] = []
    for t_idx, tree in enumerate(trees):
        cname = f"{prefix}_TREE_{t_idx}"
        refs.append(f"&{cname}")
        rows = [
            f"    GbdtNode {{ feature_idx: {n.feature_idx}, threshold: {n.threshold}, "
            f"left: {n.left}, right: {n.right}, leaf_q10: {n.leaf_q10} }},"
            for n in tree
        ]
        defs.append(f"const {cname}: [GbdtNode; {len(tree)}] = [\n" + "\n".join(rows) + "\n];")
    table = (
        f"pub const {prefix}_TREES: [&[GbdtNode]; {len(trees)}] = [\n    "
        + ", ".join(refs)
        + ",\n];"
    )
    return "\n\n".join(defs), table


def export_rust_weights(
    out_path: Path,
    W_q: np.ndarray,
    inline_gbdt: GbdtEnsemble,
    unroll_gbdt: GbdtEnsemble,
    golden_cases: List[Tuple[str, Tuple[int, ...], int, int, int, int, int]],
) -> int:
    """Emit zero-dependency Rust module `weights_v03.rs` and return static weight bytes."""
    w_rows = []
    for row in W_q:
        vals = ", ".join(f"{int(v):2d}" for v in row)
        w_rows.append(f"    [{vals}],")
    w_block = "\n".join(w_rows)

    inline_defs, inline_table = _format_tree_array(inline_gbdt.trees, "INLINE")
    unroll_defs, unroll_table = _format_tree_array(unroll_gbdt.trees, "UNROLL")

    inline_nodes = sum(len(t) for t in inline_gbdt.trees)
    unroll_nodes = sum(len(t) for t in unroll_gbdt.trees)
    encoder_bytes_i8 = LATENT_DIM * FEATURE_DIM  # 512 bytes unpacked i8
    gbdt_bytes = (inline_nodes + unroll_nodes) * 16 + 8  # 16B per #[repr(C)] GbdtNode + 2 base i32s
    total_static_bytes = encoder_bytes_i8 + gbdt_bytes

    test_assertions = []
    for name, feat, lhash, i_hint, u_hint, i_score, u_score in golden_cases:
        feat_str = ", ".join(str(v) for v in feat)
        test_assertions.append(
            f"        // {name}\n"
            f"        let p = predict_policy_v03(&[{feat_str}]);\n"
            f"        assert_eq!(p.latent_hash, 0x{lhash:016x}u64);\n"
            f"        assert_eq!(p.inline_hint, {'true' if i_hint else 'false'});\n"
            f"        assert_eq!(p.unroll_hint, {'true' if u_hint else 'false'});\n"
            f"        assert_eq!(p.inline_score_q10, {i_score});\n"
            f"        assert_eq!(p.unroll_score_q10, {u_score});"
        )
    tests_body = "\n".join(test_assertions)

    rust_src = f"""//! Vexil v0.3 Trained 1.58-bit Ternary JEPA-IR & Fixed-Point Q10 GBDT Policy Weights.
//!
//! Auto-generated by `trainer/train_ternary_policy.py` (seed = {SEED}).
//! Zero dependencies, zero floating-point operations, bit-exact across x86_64/ARM64/WASM.
//! Static weight footprint: {total_static_bytes} bytes ({total_static_bytes / 1024.0:.2f} KB < 46 KB).

#![allow(dead_code)]

pub const FEATURE_DIM: usize = {FEATURE_DIM};
pub const LATENT_DIM: usize = {LATENT_DIM};
pub const TOTAL_GBDT_FEATURES: usize = {TOTAL_GBDT_FEATURES};
pub const FIXED_SCALE: i32 = {FIXED_SCALE};
pub const OOD_L1_THRESHOLD: i32 = {OOD_L1_THRESHOLD};
pub const STATIC_WEIGHT_BYTES: usize = {total_static_bytes};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GbdtNode {{
    pub feature_idx: i16,
    pub left: i16,
    pub right: i16,
    pub threshold: i32,
    pub leaf_q10: i32,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyPrediction {{
    pub latent_hash: u64,
    pub ood_fallback: bool,
    pub inline_hint: bool,
    pub unroll_hint: bool,
    pub inline_score_q10: i32,
    pub unroll_score_q10: i32,
}}

/// Trained 1.58-bit ternary ({{-1, 0, +1}}) JEPA-IR encoder weights [64 x 8].
pub const TERNARY_ENCODER_W: [[i8; FEATURE_DIM]; LATENT_DIM] = [
{w_block}
];

pub const INLINE_BASE_Q10: i32 = {inline_gbdt.base_q10};
pub const UNROLL_BASE_Q10: i32 = {unroll_gbdt.base_q10};

{inline_defs}

{inline_table}

{unroll_defs}

{unroll_table}

/// Bit-exact 1.58-bit ternary ({{-1, 0, +1}}) integer matvec encoder.
/// Maps clamped 8-dim IR feature vector -> 64-dim `i8` latent JEPA embedding with ZERO floats.
pub fn ternary_jepa_encode_v03(raw_features: &[i32; FEATURE_DIM]) -> [i8; LATENT_DIM] {{
    let x = [
        raw_features[0].clamp(0, 127),
        raw_features[1].clamp(0, 127),
        raw_features[2].clamp(0, 127),
        raw_features[3].clamp(0, 127),
        raw_features[4].clamp(0, 127),
        raw_features[5].clamp(0, 127),
        raw_features[6].clamp(0, 127),
        if raw_features[7] != 0 {{ 1 }} else {{ 0 }},
    ];
    let mut z = [0i8; LATENT_DIM];
    for row in 0..LATENT_DIM {{
        let mut acc: i32 = 0;
        let w_row = &TERNARY_ENCODER_W[row];
        for col in 0..FEATURE_DIM {{
            match w_row[col] {{
                1 => acc += x[col],
                -1 => acc -= x[col],
                _ => {{}}
            }}
        }}
        z[row] = acc.clamp(-127, 127) as i8;
    }}
    z
}}

/// FNV-1a 64-bit hash over the 64-dim `i8` latent embedding (matches `vexil_ir::latent_hash`).
pub fn latent_hash_v03(z: &[i8; LATENT_DIM]) -> u64 {{
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in z.iter() {{
        h ^= b as u8 as u64;
        h = h.wrapping_mul(0x100000001b3);
    }}
    h
}}

/// Pure-integer Q10 fixed-point GBDT ensemble evaluation.
pub fn eval_gbdt_q10(
    trees: &[&[GbdtNode]],
    base_q10: i32,
    features: &[i32; TOTAL_GBDT_FEATURES],
) -> i32 {{
    let mut score = base_q10;
    for tree in trees.iter() {{
        let mut idx: usize = 0;
        loop {{
            let node = tree[idx];
            if node.feature_idx < 0 {{
                score += node.leaf_q10;
                break;
            }}
            if features[node.feature_idx as usize] <= node.threshold {{
                idx = node.left as usize;
            }} else {{
                idx = node.right as usize;
            }}
        }}
    }}
    score
}}

/// Full bit-exact v0.3 compiler policy inference with L1-norm OOD fallback.
pub fn predict_policy_v03(raw_features: &[i32; FEATURE_DIM]) -> PolicyPrediction {{
    let x = [
        raw_features[0].clamp(0, 127),
        raw_features[1].clamp(0, 127),
        raw_features[2].clamp(0, 127),
        raw_features[3].clamp(0, 127),
        raw_features[4].clamp(0, 127),
        raw_features[5].clamp(0, 127),
        raw_features[6].clamp(0, 127),
        if raw_features[7] != 0 {{ 1 }} else {{ 0 }},
    ];
    let z = ternary_jepa_encode_v03(&x);
    let lhash = latent_hash_v03(&z);
    let l1_norm: i32 = z.iter().map(|&v| (v as i32).abs()).sum();
    if l1_norm > OOD_L1_THRESHOLD {{
        return PolicyPrediction {{
            latent_hash: lhash,
            ood_fallback: true,
            inline_hint: x[0] <= 8 && x[1] == 0 && x[7] == 0,
            unroll_hint: x[1] > 0 && x[4] <= 12,
            inline_score_q10: 0,
            unroll_score_q10: 0,
        }};
    }}

    let mut feat72 = [0i32; TOTAL_GBDT_FEATURES];
    for i in 0..LATENT_DIM {{
        feat72[i] = z[i] as i32;
    }}
    for j in 0..FEATURE_DIM {{
        feat72[LATENT_DIM + j] = x[j];
    }}

    let inline_score_q10 = eval_gbdt_q10(&INLINE_TREES, INLINE_BASE_Q10, &feat72);
    let unroll_score_q10 = eval_gbdt_q10(&UNROLL_TREES, UNROLL_BASE_Q10, &feat72);

    PolicyPrediction {{
        latent_hash: lhash,
        ood_fallback: false,
        inline_hint: inline_score_q10 > 0,
        unroll_hint: unroll_score_q10 > 0,
        inline_score_q10,
        unroll_score_q10,
    }}
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn weights_are_strictly_ternary_and_under_budget() {{
        for row in TERNARY_ENCODER_W.iter() {{
            for &w in row.iter() {{
                assert!(w == -1 || w == 0 || w == 1, "non-ternary weight: {{}}", w);
            }}
        }}
        assert!(STATIC_WEIGHT_BYTES < 46 * 1024);
        assert_eq!(core::mem::size_of::<GbdtNode>(), 16);
    }}

    #[test]
    fn golden_parity_matches_python_trainer() {{
{tests_body}
    }}
}}
"""
    out_path.write_text(rust_src, encoding="utf-8")
    return total_static_bytes


# ---------------------------------------------------------------------------
# Report Exporter (`trainer/TRAINING_REPORT.md`)
# ---------------------------------------------------------------------------
def write_training_report(
    out_path: Path,
    stats: Dict[str, object],
    example_rows: List[Dict[str, object]],
) -> None:
    ex_table_lines = [
        "| Function | Source | Features `[s,l,b,c,a,p,e,r]` | Oracle `(in, un)` | Predicted `(in, un)` | Latent Hash |",
        "| --- | --- | --- | :---: | :---: | --- |",
    ]
    for r in example_rows:
        ex_table_lines.append(
            f"| `{r['name']}` | `{r['source']}` | `{r['feat']}` | "
            f"`({r['o_in']}, {r['o_un']})` | `({r['p_in']}, {r['p_un']})` | `0x{r['hash']:016x}` |"
        )
    ex_table = "\n".join(ex_table_lines)

    md = f"""# Vexil v0.3 — 1.58-bit Ternary JEPA-IR & GBDT Policy Training Report

Generated deterministically by `trainer/train_ternary_policy.py` (`seed = {SEED}`).

## 1. Corpus Summary
- **Synthetic IR benchmark corpus:** {stats['n_synth']} functions across 6 archetypes (40 each: `recursive`, `tight_loop`, `branch_heavy`, `leaf_arithmetic`, `memory_list_heavy`, `contract_heavy`).
- **Real `.vxl` functions extracted from `examples/*.vxl`:** {stats['n_examples']} functions.
- **Total dataset:** {stats['n_total']} IR profiles (`{stats['n_train']}` train / `{stats['n_test']}` held-out test, stratified by archetype).

## 2. 1.58-bit Ternary JEPA-IR Encoder (`[64 x 8]` in `{{-1, 0, +1}}`)
- **Training method:** Straight-Through Estimator (STE) with BitNet b1.58 absmean quantization (`epochs = {int(stats['epochs'])}`).
- **Final JEPA masked-view MSE:** `{stats['jepa_mse']:.6f}`
- **Final auxiliary supervision BCE:** `{stats['sup_bce']:.6f}`
- **Ternary weight distribution:**
  - `-1`: {stats['cnt_neg']} ({stats['pct_neg']:.1f}%)
  - `0` (**sparsity**): **{stats['cnt_zero']} ({stats['sparsity_pct']:.2f}%)**
  - `+1`: {stats['cnt_pos']} ({stats['pct_pos']:.1f}%)

## 3. Held-Out Accuracy & Policy Metrics
| Metric | Train ({stats['n_train']}) | Held-Out Test ({stats['n_test']}) | Real `examples/*.vxl` ({stats['n_examples']}) |
| --- | ---: | ---: | ---: |
| `inline_hint` accuracy | {stats['train_inline_acc']:.2f}% | **{stats['test_inline_acc']:.2f}%** | {stats['ex_inline_acc']:.2f}% |
| `unroll_hint` accuracy | {stats['train_unroll_acc']:.2f}% | **{stats['test_unroll_acc']:.2f}%** | {stats['ex_unroll_acc']:.2f}% |
| Joint `(inline, unroll)` exact match | {stats['train_joint_acc']:.2f}% | **{stats['test_joint_acc']:.2f}%** | {stats['ex_joint_acc']:.2f}% |

## 4. Footprint & Bit-Exact Integer-Only Parity
- **Ternary encoder weights (`i8` unpacked `[64 x 8]`):** `{stats['encoder_bytes_i8']} bytes` (`{stats['encoder_bytes_2bit']} bytes` if 2-bit packed).
- **GBDT policy heads:** {stats['n_trees_per_head']} trees/head (max depth {stats['max_depth']}), `{stats['inline_nodes']}` inline nodes + `{stats['unroll_nodes']}` unroll nodes = `{stats['gbdt_bytes']} bytes` (`#[repr(C)]`, 16 bytes/node + 8 bytes base scores).
- **Total static Rust weight footprint (`weights_v03.rs`):** **`{stats['total_bytes']} bytes` ({stats['total_kb']:.2f} KB)** — strictly `< 46 KB` budget ({stats['budget_pct']:.2f}% of budget).
- **Bit-exact `int8`/`int32` vs float-quantized parity:**
  - Total profiles verified: `{stats['parity_checked']}` (all train + held-out + real examples)
  - Latent `z[64]` mismatches: **`{stats['z_mismatches']}`**
  - GBDT score & decision mismatches: **`{stats['gbdt_mismatches']}`**

## 5. Real `examples/*.vxl` Predictions
{ex_table}
"""
    out_path.write_text(md, encoding="utf-8")


# ---------------------------------------------------------------------------
# Main Pipeline
# ---------------------------------------------------------------------------
def main() -> int:
    synth_samples = generate_synthetic_corpus(seed=SEED, per_archetype=40)
    example_samples = load_example_profiles(EXAMPLES_DIR)

    # Stratified 75/25 split on synthetic corpus (fixed seed)
    rng = random.Random(SEED + 7)
    by_arch: Dict[str, List[FnSample]] = {}
    for s in synth_samples:
        by_arch.setdefault(s.archetype, []).append(s)

    train_samples: List[FnSample] = []
    test_samples: List[FnSample] = []
    for arch in sorted(by_arch.keys()):
        bucket = list(by_arch[arch])
        rng.shuffle(bucket)
        split = int(len(bucket) * 0.75)
        train_samples.extend(bucket[:split])
        test_samples.extend(bucket[split:])

    X_train = np.array([s.features for s in train_samples], dtype=np.int32)
    y_train = np.array([[s.inline_hint, s.unroll_hint] for s in train_samples], dtype=np.int32)

    X_test = np.array([s.features for s in test_samples], dtype=np.int32)
    y_test = np.array([[s.inline_hint, s.unroll_hint] for s in test_samples], dtype=np.int32)

    X_ex = np.array([s.features for s in example_samples], dtype=np.int32)
    y_ex = np.array([[s.inline_hint, s.unroll_hint] for s in example_samples], dtype=np.int32)

    # 1. Train 1.58-bit ternary JEPA-IR encoder
    W_q, enc_metrics = train_ternary_jepa_encoder(X_train, y_train, seed=SEED)

    # Verify ternary constraint
    unique_w = set(int(v) for v in np.unique(W_q))
    assert unique_w.issubset({-1, 0, 1}), f"Non-ternary weights found: {unique_w}"

    # Encode all splits using bit-exact integer-only matvec
    Z_train = encode_ternary_int(X_train, W_q)
    Z_test = encode_ternary_int(X_test, W_q)
    Z_ex = encode_ternary_int(X_ex, W_q)

    F_train = np.hstack([Z_train.astype(np.int32), X_train])
    F_test = np.hstack([Z_test.astype(np.int32), X_test])
    F_ex = np.hstack([Z_ex.astype(np.int32), X_ex])

    # 2. Train lightweight Q10 fixed-point GBDT policy heads
    n_trees = 16
    max_depth = 3
    inline_gbdt = train_gbdt_binary(F_train, y_train[:, 0], n_estimators=n_trees, max_depth=max_depth)
    unroll_gbdt = train_gbdt_binary(F_train, y_train[:, 1], n_estimators=n_trees, max_depth=max_depth)

    # 3. Evaluate accuracy on train, held-out test, and real examples
    def eval_split(F_mat: np.ndarray, y_mat: np.ndarray) -> Tuple[float, float, float]:
        if len(F_mat) == 0:
            return 100.0, 100.0, 100.0
        p_in = np.array([int(eval_gbdt_int(inline_gbdt, row) > 0) for row in F_mat], dtype=np.int32)
        p_un = np.array([int(eval_gbdt_int(unroll_gbdt, row) > 0) for row in F_mat], dtype=np.int32)
        in_acc = 100.0 * float(np.mean(p_in == y_mat[:, 0]))
        un_acc = 100.0 * float(np.mean(p_un == y_mat[:, 1]))
        jt_acc = 100.0 * float(np.mean((p_in == y_mat[:, 0]) & (p_un == y_mat[:, 1])))
        return in_acc, un_acc, jt_acc

    tr_in, tr_un, tr_jt = eval_split(F_train, y_train)
    te_in, te_un, te_jt = eval_split(F_test, y_test)
    ex_in, ex_un, ex_jt = eval_split(F_ex, y_ex)

    # 4. Bit-exact integer-only vs float-quantized parity check across ALL profiles
    all_X = np.vstack([X_train, X_test, X_ex]) if len(X_ex) else np.vstack([X_train, X_test])
    all_Z_int = encode_ternary_int(all_X, W_q)
    all_Z_flt = encode_ternary_float_quantized(all_X, W_q)

    z_mismatches = int(np.sum(all_Z_int.astype(np.float64) != all_Z_flt))
    gbdt_mismatches = 0
    for i in range(all_X.shape[0]):
        f_int = [int(v) for v in all_Z_int[i]] + [int(v) for v in all_X[i]]
        f_flt = [float(v) for v in all_Z_flt[i]] + [float(v) for v in all_X[i]]

        in_q10 = eval_gbdt_int(inline_gbdt, f_int)
        un_q10 = eval_gbdt_int(unroll_gbdt, f_int)
        in_f = eval_gbdt_float_quantized(inline_gbdt, f_flt)
        un_f = eval_gbdt_float_quantized(unroll_gbdt, f_flt)

        if abs(in_q10 / float(FIXED_SCALE) - in_f) > 1e-12 or (in_q10 > 0) != (in_f > 0.0):
            gbdt_mismatches += 1
        if abs(un_q10 / float(FIXED_SCALE) - un_f) > 1e-12 or (un_q10 > 0) != (un_f > 0.0):
            gbdt_mismatches += 1

    assert z_mismatches == 0, f"Latent parity mismatch: {z_mismatches}"
    assert gbdt_mismatches == 0, f"GBDT parity mismatch: {gbdt_mismatches}"

    # 5. Collect golden parity cases for Rust unit tests
    golden_samples = (example_samples[:5] if len(example_samples) >= 5 else example_samples) + test_samples[:3]
    golden_cases = []
    for s in golden_samples:
        x_arr = np.array([s.features], dtype=np.int32)
        z_row = encode_ternary_int(x_arr, W_q)[0]
        lhash = fnv1a_latent_hash(z_row)
        f72 = [int(v) for v in z_row] + list(s.features)
        i_sc = eval_gbdt_int(inline_gbdt, f72)
        u_sc = eval_gbdt_int(unroll_gbdt, f72)
        golden_cases.append((s.name, s.features, lhash, int(i_sc > 0), int(u_sc > 0), i_sc, u_sc))

    # 6. Export `weights_v03.rs`
    weights_path = TRAINER_DIR / "weights_v03.rs"
    total_bytes = export_rust_weights(weights_path, W_q, inline_gbdt, unroll_gbdt, golden_cases)
    assert total_bytes < MAX_FOOTPRINT_BYTES, f"Weight footprint {total_bytes}B exceeds 46KB budget"

    # 7. Compute sparsity & build example rows for `TRAINING_REPORT.md`
    total_w = int(W_q.size)
    cnt_neg = int(np.sum(W_q == -1))
    cnt_zero = int(np.sum(W_q == 0))
    cnt_pos = int(np.sum(W_q == 1))
    sparsity_pct = 100.0 * cnt_zero / total_w

    inline_nodes = sum(len(t) for t in inline_gbdt.trees)
    unroll_nodes = sum(len(t) for t in unroll_gbdt.trees)
    encoder_bytes_i8 = LATENT_DIM * FEATURE_DIM
    encoder_bytes_2bit = (LATENT_DIM * FEATURE_DIM) // 4
    gbdt_bytes = (inline_nodes + unroll_nodes) * 16 + 8

    example_rows = []
    for idx, s in enumerate(example_samples):
        z_row = Z_ex[idx]
        f72 = [int(v) for v in z_row] + list(s.features)
        p_in = int(eval_gbdt_int(inline_gbdt, f72) > 0)
        p_un = int(eval_gbdt_int(unroll_gbdt, f72) > 0)
        example_rows.append(
            {
                "name": s.name,
                "source": s.source,
                "feat": list(s.features),
                "o_in": s.inline_hint,
                "o_un": s.unroll_hint,
                "p_in": p_in,
                "p_un": p_un,
                "hash": fnv1a_latent_hash(z_row),
            }
        )

    stats = {
        "n_synth": len(synth_samples),
        "n_examples": len(example_samples),
        "n_total": len(synth_samples) + len(example_samples),
        "n_train": len(train_samples),
        "n_test": len(test_samples),
        "epochs": enc_metrics["epochs"],
        "jepa_mse": enc_metrics["final_jepa_mse"],
        "sup_bce": enc_metrics["final_sup_bce"],
        "cnt_neg": cnt_neg,
        "cnt_zero": cnt_zero,
        "cnt_pos": cnt_pos,
        "pct_neg": 100.0 * cnt_neg / total_w,
        "sparsity_pct": sparsity_pct,
        "pct_pos": 100.0 * cnt_pos / total_w,
        "train_inline_acc": tr_in,
        "train_unroll_acc": tr_un,
        "train_joint_acc": tr_jt,
        "test_inline_acc": te_in,
        "test_unroll_acc": te_un,
        "test_joint_acc": te_jt,
        "ex_inline_acc": ex_in,
        "ex_unroll_acc": ex_un,
        "ex_joint_acc": ex_jt,
        "n_trees_per_head": n_trees,
        "max_depth": max_depth,
        "inline_nodes": inline_nodes,
        "unroll_nodes": unroll_nodes,
        "encoder_bytes_i8": encoder_bytes_i8,
        "encoder_bytes_2bit": encoder_bytes_2bit,
        "gbdt_bytes": gbdt_bytes,
        "total_bytes": total_bytes,
        "total_kb": total_bytes / 1024.0,
        "budget_pct": 100.0 * total_bytes / MAX_FOOTPRINT_BYTES,
        "parity_checked": int(all_X.shape[0]),
        "z_mismatches": z_mismatches,
        "gbdt_mismatches": gbdt_mismatches,
    }

    report_path = TRAINER_DIR / "TRAINING_REPORT.md"
    write_training_report(report_path, stats, example_rows)

    print("=== Vexil v0.3 1.58-bit Ternary JEPA-IR & GBDT Policy Trainer ===")
    print(f"Corpus: {stats['n_synth']} synthetic + {stats['n_examples']} real examples = {stats['n_total']} total")
    print(f"Split: {stats['n_train']} train / {stats['n_test']} held-out test")
    print(f"Ternary sparsity: {sparsity_pct:.2f}% zeros ({cnt_neg} neg / {cnt_zero} zero / {cnt_pos} pos)")
    print(f"Held-out accuracy: inline={te_in:.2f}%, unroll={te_un:.2f}%, joint={te_jt:.2f}%")
    print(f"Real examples accuracy: inline={ex_in:.2f}%, unroll={ex_un:.2f}%, joint={ex_jt:.2f}%")
    print(f"Weight footprint: {total_bytes} bytes ({total_bytes / 1024.0:.2f} KB < 46 KB)")
    print(f"Integer-only parity: {all_X.shape[0]} checked, z_mismatches={z_mismatches}, gbdt_mismatches={gbdt_mismatches}")
    print(f"Exported: {weights_path}")
    print(f"Exported: {report_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
