# Vexil v4.0.0 Release Notes

**Release Date:** 2026-12-30 · **Zero external Rust crates** · **MSRV:** `rustc 1.63.0`

Vexil v4.0.0 extends the pure-Rust compiler and agent oracle into a **stateful scientific platform** built around compact agent interaction, dimensional/statistical rigor, and reproducible verification bundles.

## Highlights

- **2-Tool Stateful MCP Runtime (`vexil_find` + `vexil_exec`)**
  - Replaces large multi-tool prompt overhead with on-demand discovery (`vexil_find`) and persistent flat-IR execution (`vexil_exec`).
  - SSA registers and `ref:rN` handles keep large arrays and intermediate objects inside `SessionStore` with LRU eviction and content-addressed node caching.
  - Supports `dry_run` planning, typo-tolerant repair hints, and deterministic SHA-256 receipts (`receipt_sha256`).
- **4-Axis Orthogonal `Evidence` Model**
  - Tracks `FormalAxis`, `NumericAxis`, `EmpiricalAxis`, and `ReproAxis` independently with monotone-meet `join` semantics.
  - Adds `OpaqueAxiom` attestation checks and `BlindHoldoutGuard` commitment/re-entry protection to guard against unverified claims and holdout leakage.
- **100% Executable Scientific Catalog (47 Native Rust + 12 Live Python Sidecars)**
  - Catalog spans 60 domain tools across Statistics, Physics, Materials/XRD, Chemistry/Stoichiometry, Biology/Sequences, Signal/FFT, Climate, and Pre-Pixel Visualization.
  - Ships **47 native zero-dependency Rust tools** directly in the Vexil runtime plus **12 live `[S]`-tier Python sidecar tools** (`stat.boot.ci`, `stat.mcmc.nuts`, `phys.fem.poisson`, `phys.quantum.tdse`, `chem.rdkit.desc`, `chem.dft.sp`, `bio.fold.rna`, `sig.stft.spec`, `clim.netcdf.slice`, `mat.md.lammps`, `viz.geo.choropleth`, `viz.mol.render`) routed through `SidecarPool` with golden-input canary checks, optional `VEXIL_SIDECAR_LOCK_SHA256` pinning, and explicit `"opaque_axiom"` evidence tags — **100% of the 60-entry scientific catalog is live and executable**.
- **Pre-Pixel Visualization Audit (`viz.check.prepixel` / `viz.plot.*` / `viz.svg.*`)**
  - Verifies bar zero-baselines, colormap monotonicity (flagging rainbow/`jet`), finite bounds, and layout metadata *before* pixel rendering, paired with SVG generation (`viz.plot.scatter_ci`, `viz.svg.scatter`, `viz.svg.hist`).
- **Reproducible Packaging (`vexil wrap --bundle`)**
  - Bundles executed IR, session inputs, and hash-sealed SHA-256 receipts into self-contained artifacts (`vexil wrap-verify` for tamper detection).

## Benchmarks (100-Task Live Eval)

| Metric (100-task live eval, `tiktoken:o200k_base`) | Arm C (`vexil sci-exec`) | Arm B+ (real `python3 -c`) | Delta / Ratio (paired bootstrap `B=2000, seed=42`) |
|---|---:|---:|---|
| Valid scientific tasks (8 domains) | **70 / 70** | 70 / 70 | Parity (`0` failures) |
| Domain traps caught (0 unknown-tool) | **30 / 30** | 30 / 30 | Parity (domain-guarded) |
| Agent-emitted code tokens | **1,978** | 2,789 | **1.41x fewer** (`-8.11`/task, 95% CI `[-11.81, -4.77]`) |
| Round-trip tokens (incl. SHA-256 JSON receipt) | 7,581 | 4,153 | `+34.28`/task (95% CI `[+29.23, +39.63]`; receipt overhead) |

## Upgrade & Verification

- Check the compact agent reference: [`VEXIL_AI_CARD.md`](VEXIL_AI_CARD.md).
- Verify build & workspace suite: `RUSTFLAGS="-D warnings" cargo test --workspace`.
- Try the CLI directly:
  ```bash
  vexil sci-find "bragg"
  vexil sci-exec 'r1 = phys.unit.convert(1.5, "km", "m")'
  vexil sci-exec 'r1 = viz.check.prepixel(0.0, 10.0, "viridis")'
  vexil sci-exec 'r1 = stat.boot.ci([1.0, 2.0, 3.0, 4.0], 200)'
  vexil wrap --bundle
  ```
