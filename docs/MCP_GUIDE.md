# Vexil MCP Server Guide (`v4.3.1`)

`vexil mcp` runs a zero-dependency Model Context Protocol (MCP) stdio server supporting both `Content-Length` framed and newline-delimited JSON-RPC 2.0 (negotiating `protocolVersion` `2025-03-26` or `2024-11-05`).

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

> `VEXIL_SIDECAR_PY` is optional; it is only needed if you invoke the 12 Python-backed catalog tools (the other 51 tools execute natively in pure Rust).

## Core Scientific Workflow (2-Tool Interface)

1. **`vexil_find`** (`required: ["query"]`, optional `k: integer`): Searches the 63-tool scientific catalog by keyword/domain and returns compact signatures, unit contracts, and negative scopes.
2. **`vexil_exec`** (`required: ["ir"]`, optional `dry_run: boolean`, optional `receipt_mode: "full" | "compact"`): Executes flat SSA-style lines (`r1 = op(args...)`), passes values across calls via `ref:r1` handles, and emits tamper-evident SHA-256 receipts (`receipt_mode: "compact"` minimizes token usage).

## All Exposed MCP Tools

In addition to the two primary v4 scientific tools, `vexil mcp` exposes legacy `.vxl` language tooling on the same server (12 tools total):

| Tool | Purpose |
| :--- | :--- |
| `vexil_find` | Search the 63-tool scientific catalog (`51` native Rust + `12` optional Python sidecar) |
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
