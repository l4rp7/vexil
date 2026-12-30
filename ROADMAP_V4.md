# Vexil v4 Roadmap: Unified Verifiable Scientific Language & 137-Tool Ecosystem

> **Status**: Hardened 3-Wave Architecture Plan (Base: `v3.2.1` / `vexil-kernel-1.2`, 0 external Rust crates in `vexilc`, MSRV `rustc 1.63.0`, 190/190 tests passing).

## 1. Multi-Axis Scientific Verification & TCB Firewall

Instead of a linear 1D `T0..T4` hierarchy (which conflates mathematical precision, statistical inference, reproducibility, and physical model adequacy), every Vexil scientific output carries an orthogonal **4-Axis `Evidence` Product**:

```text
Evidence {
  formal:      None < Checked < Proven              // exact algebra, SI/affine units, Lean 4 / AD Krawczyk
  numeric:     None < TolBanded < OutwardBound      // residual bounds, interval/affine enclosures, determinism
  empirical:   None < Sampled < Controlled < Blinded // stats, power, BH-FDR, blinded holdout + controls
  repro:       None < Seeded < Locked < BitExact    // lockfile/env/dataset SHA-256 & replay class
  assumptions: Set<AssumptionId>                    // contagious union across every pipeline stage
  axioms:      Set<SignedOpaqueAxiom>               // Ed25519-signed external verifier attestations
}
```

- **Contagious Propagation**: Componentwise `min` on axes + union `∪` on `assumptions` and `axioms`; canonical SHA-256 `receipt_hash` over `(ast, inputs, outputs, evidence)`. Single "verified" badges are banned.
- **Frozen Kernel TCB**: `vexil-kernel-1.2` stays pure T0 (zero I/O, zero `unsafe` FFI). External verifiers emit Ed25519-signed `OpaqueAxiom(axis, in_hash, out_hash, verifier_hash)` attestations against a pinned trust root; unsigned verifiers cap at `Unverified`.
- **Anti-P-Hacking `@[blind]` Holdouts**: External holdout oracle/KMS enforces per-`(dataset_hash, signer)` read budgets logged to an append-only Merkle transparency log, with oracle-injected label-permuted negative controls.
- **Pluggable Domain Packs (`std/sci/<domain>`)**: Content-addressed `pack.vxl.json` manifests binding Vexil `law` hooks onto 4 strictly monotonic stages (`on_typecheck < on_ir < on_runtime < on_artifact`). Interdisciplinary pipelines use namespaced tags (`chem::conc`), explicit IR-scoped `bridge` adapters, load-time cycle rejection, and `Fail > Unknown > Pass` verdict merge with signed `waive(law_id, witness)`.

## 2. Core Primitives, Split Zero-Copy ABI & 0-Dep Boundary

- **4 Batch-Hoisted Core Primitives**: `Unit { exp:[i8;7], scale, offset }`, `AxisMeta { Time|Crs|Ensemble|Strand, ref_id, coords }`, `TypedGraph` (CSR/CSC), `OntologyTag { ns, term }`. Inner buffers remain contiguous IEEE-754 for SIMD/BLAS/CUDA.
- **Split In-Process vs. Cross-Process ABI**:
  - In-process / WASM: `VxlHandle` wrapping `ArrowArray` / `DLTensor` / CSR + hoisted `VxlMeta` + `release` callback.
  - Cross-process sidecars: Serializable `VxlDesc` over Unix domain sockets + `memfd_create`/`SCM_RIGHTS` (`mmap` read-only) for CPU Arrow/CSR and `cudaIpcMemHandle_t`/DMA-BUF FDs + explicit `lease_release` RPC for GPU.
- **0-Dep `rustc 1.63.0` Boundary**: `vexilc` stays 0-dep compile-time/IR/text-SVG + length-prefixed framing; Arrow IPC Flatbuffers (`vexil-sidecar-ipc`) and WASM host + PNG/Typst rendering (`vexil-runner`) live in optional companion workspace binaries.

## 3. 2-Tool Stateful MCP & AI Token/Reasoning Compression

- **`vexil_find(q, k, io)`**: Returns top-`k` tools with inline compact signatures, SI unit contracts, and explicit `neg_scope` (~90 tokens).
- **`vexil_exec(sid, dag_or_ir, out, dry_run?)`**: Stateful byte-capped LRU `ref:` handle bus (`drop_refs`), accepts JSON DAG or flat line IR (`r1 = op(...)`) for 4B–30B local models, content-hashed node caching (resume on failure), bounded `branch`/`iter`, inline unit/evidence gating, and single-shot `patch` diffs.

## 4. 137-Tool Taxonomy & `vexil-tool-v1` Sidecar Protocol

- **3 Execution Tiers**: `[N]` 0-dep native Vexil/C11 (closed-form, exact integer, bounded `<=4x4` ops), `[W]` WASM sandbox (`vexil-runner`), `[S]` persistent Unix-socket/SHM IPC sidecar pools keyed by `lock_sha256` with pinned BLAS/CUDA determinism flags, golden-input canary checks, and `vexil wrap --bundle` (Apptainer `.sif` / `conda-pack` for air-gapped HPC).
- **Flagship `vexil-viz-ir`**: 0-dep declarative scenegraph IR + hybrid auto-raster binning (>50k pts) + `<100`-token verification manifest (`ok`, `stage:"ir|post"`, `overlaps`, `clipped`, `aspect_err`, `cvd_min_de`, `unit_ok`, `log_safe`, `bar_zero`, `cmap_mono`, `facet_sync`, `oob_pts`, `occ_max`, `alpha_eff`, `bbox_drift_px`, `sha`) + pluggable SVG/Typst/Cairo backends.

## 5. Anti-Goodharting Eval & 3-Phase Build Schedule

- **Eval Gate**: Compare Arm A (CoT), Arm B (raw Python), **Arm B+** (Python + Pint/SciPy/RDKit/Biopython/statsmodels), and Arm C (Vexil 2-tool MCP) on >=100 tasks (>=50% externally sourced held-out) across frontier + 4B–30B local models. Gate: paired bootstrap 95% CI > 0 on pass@1 and trap-catch, all-in tokens <= 0.70× Arm B+ (frontier) / <= 1.0× (4B–30B).
- **Phase 1 (Weeks 1–6, `v4.0-alpha`)**:
  - W1: 4-axis `Evidence` + `OpaqueAxiom` + `@[blind]` in `vexil_verify`.
  - W2: 2-tool stateful MCP (`vexil_find` + `vexil_exec` + `ref:` LRU bus + flat line IR) in `vexil_cli`.
  - W3: 12 native high-signal `[N]` scientific primitives + 4-stage `pack.vxl.json` runner.
  - W4: `vexil-viz-ir` + `<100`-tok pre-pixel verifier + clean 0-dep SVG emitter.
  - W5: Pilot 3-arm/B+ eval harness + ~200-tok LLM grammar card.
  - W6: Stabilization, full test suite, local tag `v4.0.0-alpha.1` (Python-subset transpiler deferred to W7+).
- **Phase 2 (Months 2–4, `v4.1`)**: `vexil-sidecar-ipc`, `vexil-runner` (WASM host), `vexil wrap --bundle`, 100+ wrapped tools across 5+ domains, full 100-task blind Arm C vs. Arm B+ gate.
- **Phase 3 (Months 5–12, `v4.2`)**: `VxlDesc` GPU zero-copy leases, Typst/Cairo 600-DPI pipeline (`stage:"post"`), external KMS/Merkle `@[blind]` oracle, community Domain Pack registry.
