# Vexil MCP Server Guide (`v4.4.2`)

`vexil mcp` runs a zero-dependency local Model Context Protocol (MCP) stdio server supporting both `Content-Length` framed and newline-delimited JSON-RPC 2.0 (negotiating `protocolVersion` `2025-06-18`, `2025-03-26`, or `2024-11-05`).

> **Alpha notice:** MCP tool schemas and catalog op names may evolve across minor releases.

## Quick Setup

Print the ready-to-paste config JSON:

```sh
vexil mcp --print-config
```

### Claude Code

```sh
claude mcp add vexil -- vexil mcp
```

Or in `.mcp.json`:

```json
{
  "mcpServers": {
    "vexil": {
      "command": "vexil",
      "args": ["mcp"]
    }
  }
}
```

### Cursor (`.cursor/mcp.json`)

```json
{
  "mcpServers": {
    "vexil": {
      "command": "vexil",
      "args": ["mcp"],
      "env": {
        "VEXIL_SIDECAR_PY": "python3"
      }
    }
  }
}
```

> `VEXIL_SIDECAR_PY` is optional; it is only needed if you invoke the 12 `[S]`-tier Python-backed catalog tools (the other 52 `[R]`-tier tools execute natively in pure Rust). Sidecar calls enforce a 30-second timeout and 16 MiB stdout cap.

## Default Mode: Bounded 2-Tool Scientific Surface

By default, `vexil mcp` exposes **only two tools** to keep agent context minimal and avoid exposing compiler/shell execution by default:

1. **`vexil_find`** (`required: ["query"]`, optional `k: integer`): Searches the **64-tool** scientific catalog (`52` native Rust + `12` optional Python sidecar, including `doc.preprint`) by keyword/domain and returns compact signatures, unit contracts, and negative scopes.
2. **`vexil_exec`** (`required: ["ir"]`, optional `dry_run: boolean`, optional `receipt_mode: "full" | "compact"`): Executes flat SSA-style lines (`r1 = op(args...)`), passes values across calls via `ref:r1` handles, and emits tamper-evident SHA-256 receipts (`receipt_mode: "compact"` minimizes token usage).

### Preprint Generation Inside MCP / `sci-exec`

Agents can generate a verified base-preprint scaffold (`.tex` or `.md`) directly from a witness JSON file:

```vexil
r1 = doc.preprint("proof.witness.v1.json", "tex")
```

After drafting prose outside `% BEGIN VEXIL-VERIFIED` / `<!-- BEGIN VEXIL-VERIFIED -->`, verify zero numerical drift via the CLI:

```sh
vexil preprint --check paper.tex --witness proof.witness.v1.json --source proof.vxl --lean proof.lean
```

## Pairing with `vexil-evo` (Optional Empirical Bio/Chem Companion)

To combine Vexil's verification, `@[blind]` holdouts, and `vexil preprint` with empirical hypothesis search and live arXiv/bioRxiv/OpenAlex contradiction feeds, run [`l4rp7/vexil-evo`](https://github.com/l4rp7/vexil-evo) alongside `vexil mcp`:

```json
{
  "mcpServers": {
    "vexil": {
      "command": "vexil",
      "args": ["mcp"]
    },
    "vexil-evo": {
      "command": "vexil-evo-mcp",
      "args": []
    }
  }
}
```

Surrogate receipts exported by `vexil-evo` are tagged `formal: "none"` and `"opaque_axiom": ["vexil-evo-surrogate"]` so empirical search results are never confused with formal kernel proofs.

## Opt-In Full Mode (`vexil mcp --full-tools`)

To also expose the 10 legacy `.vxl` compiler/IDE tools (12 tools total), start the server with `--full-tools` (note that `vexil_run` and `vexil_test` compile and execute `.vxl` programs locally):

| Tool | Purpose |
| :--- | :--- |
| `vexil_find` | Search the 64-tool scientific catalog (`52` native Rust + `12` optional Python sidecar) |
| `vexil_exec` | Execute scientific line IR with stateful `ref:` handles and SHA-256 receipts |
| `vexil_check` | Type-check & effect-check `.vxl` source, returning structured causal JSON diagnostics |
| `vexil_repair` | Compute and optionally apply verified byte-span patches for `.vxl` errors |
| `vexil_verify` | Run `vexil_verify` static interval contract checks on `.vxl` |
| `vexil_run` | Compile and run `.vxl` source (native C11 or WASI) |
| `vexil_test` | Execute `.vxl` `test` blocks |
| `vexil_fmt` | Format `.vxl` source canonically |
| `vexil_build_wasm` | Emit standalone `.wasm` or WASI binary |
| `vexil_ui` | Compile declarative UI layout to HTML/SVG |
| `vexil_doc` | Emit structured JSON documentation for a `.vxl` module |
| `vexil_grammar` | Export GBNF or Lark grammar for constrained decoding |
