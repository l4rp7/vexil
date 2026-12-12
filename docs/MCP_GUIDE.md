# Vexil MCP & AI Agent Integration Guide

**Author:** Shlok Bendkule · **Release:** `v1.0.0` · **Protocol:** JSON-RPC 2.0 (NDJSON & `Content-Length` stdio)

Vexil ships a zero-dependency **Model Context Protocol (MCP)** server (`vexil mcp`) and a sub-millisecond **Self-Repair Oracle** (`vexil check --json`) built specifically for AI coding agents.

---

## 1. Starting the MCP Server

```bash
vexil mcp
```

The server accepts both newline-delimited JSON-RPC (`\n`) and LSP-style `Content-Length: N\r\n\r\n` frames on `stdin` and writes responses to `stdout`.

### Claude Code / Cursor / Windsurf / Codex Config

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

---

## 2. Available MCP Tools (8 Tools)

| Tool | Inputs | Purpose |
| :--- | :--- | :--- |
| `vexil_check` | `code` (or `path`) | Sub-millisecond parse, type/effect check, cascade suppression, and speculatively verified byte-span self-repair patches (`vexil.oracle.v1`). |
| `vexil_run` | `code` (or `path`) | Compiles Vexil to portable native C11 and executes it, returning exit code, stdout, and stderr. |
| `vexil_test` | `code` (or `path`) | Compiles and executes all `test "..."` blocks natively and returns pass/fail output. |
| `vexil_verify` | `code` (or `path`) | Runs static interval abstract interpretation + boundary/shrinking property fuzzer on `pre`/`post` contracts. |
| `vexil_fmt` | `code`, `wire` (optional) | Formats Vexil source into canonical LL(1) style (or compact `--wire` representation). |
| `vexil_build_wasm` | `code`, `target` (`wasm` \| `wasi`) | Compiles Vexil to a validated WebAssembly / WASI Preview 1 binary and reports byte size and exports. |
| `vexil_ui` | `code` | Compiles `tokens`/`ui` blocks, runs WCAG 2.2 AA contrast + 3-viewport spatial layout checks, and returns HTML/CSS/render-diff JSON. |
| `vexil_grammar` | `format` (`gbnf` \| `lark`) | Exports deterministic constrained-decoding grammars for `llama.cpp` (`gbnf`) or `vLLM`/`Outlines` (`lark`). |

---

## 3. Self-Repair Oracle Loop

1. Agent calls `vexil_check` (or `vexil check file.vxl --json`).
2. Oracle returns root causes (`roots`), suppressed cascades (`cascades_suppressed`), and verified byte-span patches (`patch: { start, end, replacement, verified: true }`).
3. Agent applies the patch cleanly in 1 shot and re-checks.

See `benchmarks/ORACLE_EVAL_REPORT.md` for live 60-case Pass@1 and latency metrics.
