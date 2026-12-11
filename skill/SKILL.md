---
name: vexil-lang
description: Write, verify, bundle, format, serve, and compile Vexil v1.0.0-rc1 (.vxl) programs using the 13-crate compiler, pure-Vexil std/ library, causal JSON oracle, RFC 8259 MCP server (vexil mcp), @[io]/@[async]/@[net]/@[fs]/@[clock] effects, native C11 & WASM/WASI backends, dual-theme spatial UI IR, REPL, and vexild LSP 3.17.
---

# Vexil v1.0.0-rc1 (.vxl) Agent Skill

Vexil is a tokenizer-aligned, effect-verified systems, WebAssembly/WASI, and spatial-UI language (`0.00%` LL(1)+Pratt ambiguity, 1-token BPE keywords).

## 1. Lexicon, Ownership & Types
- **Primitives (1-token BPE)**: `int`, `uint`, `float` (`f64`), `bool`, `str`, `void`. Never `i32`/`i64`/`usize`/`string`.
- **Syntax**: `;` ends statements; `{ ... }` delimits blocks; generics use `[T]` (`List[int]`, `Map[str, int]`, `Channel[int]`, `Task[int]`). Boolean ops: `and`, `or`, `not`.
- **Zero-`'a` Ownership**: `let x = 1;` (immutable; `VXL-O001`), `mut y = 2;` (mutable), `own z = v;` (move; `VXL-O002`), `ref r = v;` (borrow).
- **Structs & Enums**: `type Point { x: float; y: float; }` -> `new Point { x: 1.0, y: 2.0 }`. `enum` + exhaustive `match`.

## 2. Algebraic Effects (`@[...]`)
Pure by default. Declare effects before `->` (or trailing after `-> T`). Missing effects emit `VXL-E001` (or `VXL-C001` for `@[async]`) with `verified: true` patches.
- `@[io]`: `print(v)`, `println(s: str)`, `eprint(v)`, `eprintln(s: str)`
- `@[clock]`: `now_ms() -> int`
- `@[fs]`: `fs_read(path) -> Result[str, str]`, `fs_write(path, data) -> Result[int, str]`, `fs_exists(path) -> bool`
- `@[net]`: `http_get(url) -> Result[str, str]`, `http_post(url, body) -> Result[str, str]`, `http_mock_register(url, body) -> int` (plus pure `http_status(resp) -> int`)
- `@[async]`: `Channel[T]` (`chan_new(cap)`, `chan_send(ch, v)`, `chan_recv(ch) -> Option[T]`, `chan_len(ch)`, `chan_close(ch)`), `Task[T]` (`spawn_task(worker_fn, arg)`, `join_task(t)`). Unjoined tasks or invalid channel ops emit `VXL-C002`.

## 3. Collections, Builtins, `Option`/`Result`/`?` & `match`
- `List[T]` & `for i in 0..n`: `len`, `list_push`, `list_sum`, `list_min`, `list_max`.
- `str` & float/JSON builtins (pure, C11 + WASM/WASI): `str_len`, `str_concat`, `str_eq`, `str_contains`, `str_slice(s, lo, hi)`, `int_to_str(n)`, `int_to_float(n)`, `float_to_int(x)`, `float_to_str(x)`, plus C11 `json_escape`, `json_kv_str`, `json_kv_int`.
- `Map[K, V]`: `map_new()`, `map_set`, `map_get -> Option[V]`, `map_has`, `len`.
- Exhaustive `enum` & `match` (`VXL-M001`). Prelude `Some`/`None`, `Ok`/`Err`, `is_some`/`is_none`/`is_ok`/`is_err`/`unwrap_or`, postfix `?` (`VXL-R001`/`VXL-R002`).

## 4. Pure-Vexil `std/`, Backends, Manifest, MCP & LSP
- `std/math.vxl`, `std/algo.vxl`, `std/result.vxl`, `std/str.vxl`, `std/collections.vxl`, `std/json.vxl` (`json_validate`, `json_has_key`, `json_get_str`, `json_get_int`, `json_array_len`, `json_build_obj2`), `std/http.vxl` (`http_ok_get`, `http_ok_post`).
- **WASM / WASI**: `--target wasm` emits zero-import `.wasm` (`i64`, `f64`, `bool`, `str`, structs in linear memory, `__vexil_alloc` with `memory.grow`). `--target wasi` emits WASI Preview 1 (`fd_write` stdout/stderr, `proc_exit`, `_start`) with byte-for-byte native C11 parity; `vexil run --target wasi` executes directly.
- **CLI, Manifest & MCP**: `vexil new <name>` creates `vexil.toml` (`edition = "v1.0"`). `check`/`build`/`run`/`test`/`verify` auto-detect `vexil.toml`. `vexil mcp` serves 8 RFC 8259 tools (`vexil_check`, `vexil_run`, `vexil_test`, `vexil_verify`, `vexil_fmt`, `vexil_build_wasm`, `vexil_ui`, `vexil_grammar`); `vexild` / `vexil lsp` serves LSP 3.17.
