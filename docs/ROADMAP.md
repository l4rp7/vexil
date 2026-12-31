# Vexil Roadmap & Feature-Freeze Governance (`v4.4+`)

## Current Baseline (`v4.4.2`)
- **Core Compiler & Runtime**: 13 zero-external-crate Rust workspace crates (`MSRV 1.63.0`, `RUSTFLAGS="-D warnings"` clean, `237/237` tests PASS).
- **Scientific Catalog**: 51 native `[R]`-tier Rust kernels + 12 `[S]`-tier Python sidecars = **63 unique executable tools** (`--receipt-mode full|compact`).
- **Verification**: Tier 1 interval/sign div-by-zero checks, Tier 3 boundary fuzzing, and frozen `vexil-kernel-1.2` narrow witness checker.
- **External Proof Portfolio**: `https://github.com/l4rp7/verified-science-proofs`.

## `v4.4+` Feature-Freeze Policy
To prevent version/feature inflation and keep maintenance disciplined:
1. **No speculative tool sprawl**: New `[R]`-tier kernels are added **only** when demanded by a real proof run (like `math.*` from Run #3 / Q-016) or an external user issue.
2. **Evidence-first releases**: Every minor release must ship with a reproducible regression test and updated numbers in `examples/v4_heldout_eval.py` or `examples/e2e_llm_eval.py`.
3. **External LLM benchmarks**: Prioritize publishing raw JSONL transcripts from independent third-party models on `examples/e2e_llm_eval.py` over expanding self-authored suites.
4. **Distribution hygiene**: Keep release archives paired with `SHA256SUMS.txt` and keep all 13 workspace crates synchronized in version for clean `crates.io` releases via `scripts/publish_crates.sh`.
