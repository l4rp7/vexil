---
name: vexil
description: Use Vexil v4.3.0 (`vexil mcp`, `vexil sci-find`, `vexil sci-exec`, `vexil kernel-check`, and `.vxl` compiler CLI) for verified scientific execution with SHA-256 receipts and zero-dependency Rust/C11/WASI compilation.
---
# Vexil (`v4.3.0`) Agent Workflow

## Core Scientific Loop (MCP or CLI)
1. **Discover tools on demand:** Call `vexil_find(query, k)` (or `vexil sci-find "<query>" --k 4`) before writing IR; inspect unit contracts and negative scopes (`not`).
2. **Execute with compact receipts:** Call `vexil_exec(ir, receipt_mode="compact")` (or `vexil sci-exec --receipt-mode compact '...'`), chaining intermediates with `ref:r1`.
3. **Respect TCB boundaries:** Native Rust tools (51/63) run deterministically in-process; Python sidecar tools (12/63) are flagged `"opaque_axiom"`. For formal claims, verify witnesses with `vexil kernel-check <witness.json> --source <file.vxl>` and cross-check with `mpmath.iv` + Lean 4.
4. **Bundle & lock:** Package reproducible runs with `vexil bundle` (SHA-256 `vexil.lock`) and `vexil wrap` / `vexil wrap-verify`.

## `.vxl` Compiler & LSP
- Check & self-repair: `vexil check --json <file.vxl>` and `vexil repair <file.vxl> --apply`.
- Compile native C11 (`-ffp-contract=off`) or WASI: `vexil build <file.vxl> --target native|c|cdylib|wasm|wasi`.
- Editor support: `vexild` (LSP 3.17 with completion, hover, go-to-definition, formatting, document symbols, diagnostics, and quick-fix code actions).
