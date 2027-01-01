# Vexil Roadmap & Alpha Governance (`v4.4+`)

> **Alpha Status:** Vexil is early-stage, solo-authored software. Language syntax (`.vxl`), stdlib APIs, CLI flags, and MCP tool signatures are not yet frozen at 1.0 and may change between minor versions.

## Current Baseline (`v4.4.3`)
- **Core Compiler & Runtime**: 13 zero-external-crate Rust workspace crates (`MSRV 1.63.0`, `RUSTFLAGS="-D warnings"` clean, `244/244` tests passing).
- **Scientific Catalog**: 52 native `[R]`-tier Rust kernels + 12 `[S]`-tier Python sidecars (30s timeout, 16 MiB cap) = **64 executable tools** (`--receipt-mode full|compact`), including `doc.preprint`.
- **Verification (`vexil-kernel-1.2`)**: Tier 1 interval/sign div-by-zero checks, Tier 3 boundary fuzzing, arbitrary-precision `BigInt` exact linear conservation & `1×1`–`4×4` Sylvester PSD, and outward-rounded interval Krawczyk / Lyapunov witness verification.
- **Preprint Scaffold (`vexil preprint`)**: ArXiv-ready LaTeX/Markdown base preprints with sealed `VEXIL-VERIFIED` blocks, comment-aware Lean 4 `sorry`/`admit` auditing, and `--check --witness` cryptographic verification.
- **Release Distribution**: Prebuilt binaries for static Linux (`x86_64-unknown-linux-musl`), macOS (`arm64` + `x86_64`), and Windows (`x86_64`), plus 13 crates on `crates.io`.
- **External Proof Portfolio**: `https://github.com/l4rp7/verified-science-proofs` (12 domains, 151 kernel rules).

## Known Missing Capabilities (Not Yet Built)
- No dependent type system, interactive tactic engine, totality/termination checker, or Mathlib-scale library (use Lean 4 alongside Vexil for formal proof obligations).
- `ExactIntegerSylvesterPSD` is currently limited to `1×1`–`4×4` symmetric integer matrices.
- No package registry or multi-tenant OS sandbox for native `.vxl` execution.
- `doc.preprint` in `sci-exec` currently accepts `(witness_path, format)` without optional `source`/`lean`/`author`/`orcid` overrides (available via CLI `vexil preprint`).

## `v4.4+` Feature-Freeze Governance
To prevent version/feature inflation and keep maintenance disciplined:
1. **No speculative tool sprawl**: New `[R]`-tier kernels are added **only** when demanded by a real proof run or an external user issue.
2. **Evidence-first releases**: Every minor release ships with reproducible regression tests and zero-warning CI verification.
3. **External LLM benchmarks**: Prioritize publishing raw JSONL transcripts from independent third-party models on `examples/e2e_llm_eval.py` over expanding self-authored suites.
4. **Distribution hygiene**: Keep release archives paired with `.sha256` checksums and keep all 13 workspace crates synchronized in version for clean `crates.io` releases via `scripts/publish_crates.sh`.
