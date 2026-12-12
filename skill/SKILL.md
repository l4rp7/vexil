---
name: vexil-lang
description: Write, verify, bundle, format, serve, and compile Vexil v1.0.0 (.vxl) programs using the 13-crate zero-dependency compiler, pure-Vexil std/ library, 100% Pass@1 causal JSON oracle, RFC 8259 MCP server (vexil mcp), @[io]/@[async]/@[net]/@[fs]/@[clock] effects, native C11 & WASM/WASI backends, dual-theme spatial UI IR, REPL, and vexild LSP 3.17.
---

# Vexil v1.0.0 (.vxl) Agent Skill

Vexil is a tokenizer-aligned, effect-verified systems, WebAssembly/WASI, and spatial-UI language (`0.00%` LL(1)+Pratt ambiguity, 1-token BPE keywords).

## 1. Lexicon, Ownership, Control Flow & Types
- **Primitives (1-token BPE)**: `int` (`i64`), `uint`, `float` (`f64`), `bool`, `str`, `void`. Never `i32`/`i64`/`usize`/`string`.
- **Syntax**: `;` ends statements; `{ ... }` delimits blocks; generics use `[T]` (`List[int]`, `Map[str, float]`, `Channel[str]`, `Task[int]`). Boolean ops: `and`, `or`, `not`.
- **Zero-`'a` Ownership**: `let x = 1;` (immutable; `VXL-O001`), `mut y = 2;` (mutable), `own z = v;` (move; `VXL-O002`), `ref r = v;` (borrow).
- **Control Flow**: `if cond { a } else if cond2 { b } else { c }` (statement & value expression), `while cond { ... }`, `for i in 0..n { ... }`, `for item in list { ... }`, `break;`, `continue;` (`VXL-T023` outside loops).
- **Structs & Enums**: `type Point { x: float; y: float; }` -> `new Point { x: 1.0, y: 2.0 }`. `enum` + exhaustive `match` (`VXL-M001`) with single-statement or `{ ... }` arms.

## 2. Algebraic Effects (`@[...]`)
Pure by default. Declare effects before `->` (or trailing after `-> T`). Missing effects emit `VXL-E001` (or `VXL-C001` for `@[async]`) with `verified: true` patches.
- `@[io]`: `print(v)`, `println(s: str)`, `eprint(v)`, `eprintln(s: str)`, `arg_count() -> int`, `arg_get(i: int) -> Option[str]`, `env_get(name: str) -> Option[str]`, `read_line() -> Option[str]`
- `@[clock]`: `now_ms() -> int`
- `@[fs]`: `fs_read(path) -> Result[str, str]`, `fs_write(path, data) -> Result[int, str]`, `fs_append(path, data) -> Result[int, str]`, `fs_exists(path) -> bool`
- `@[net]`: `http_get(url) -> Result[str, str]`, `http_post(url, body) -> Result[str, str]`, `http_mock_register(url, body) -> int` (plus pure `http_status(resp) -> int`)
- `@[async]`: `Channel[T]` (`chan_new(cap)`, `chan_send(ch, v)`, `chan_recv(ch) -> Option[T]`, `chan_len(ch)`, `chan_close(ch)`), `Task[T]` (`spawn_task(worker_fn, arg)`, `join_task(t)`). Unjoined tasks or invalid channel ops emit `VXL-C002`.

## 3. Collections, Strings, `Option`/`Result`/`?` & `match`
- **`List[T]`**: `len`, `list_push(xs, v)`, `list_pop(xs) -> Option[T]`, polymorphic `list_sum`/`list_min`/`list_max` (`List[int]` & `List[float]`), `for item in xs`.
- **`Map[K, V]`**: `map_new()`, `map_set(m, k, v)`, `map_get(m, k) -> Option[V]`, `map_has(m, k)`, `map_remove(m, k) -> Option[V]`, `map_keys(m) -> List[K]`, `len(m)`.
- **`str` & Conversions (pure)**: `str_len`, `str_concat`, `str_eq`, `str_contains`, `str_slice(s, lo, hi)`, `str_split(s, delim) -> List[str]`, `str_join(xs, sep) -> str`, `str_replace(s, from, to) -> str`, `str_trim(s) -> str`, `str_starts_with(s, pre) -> bool`, `str_ends_with(s, suf) -> bool`, `str_to_int(s) -> Result[int, str]`, `str_to_float(s) -> Result[float, str]`, `int_to_str`, `int_to_float`, `float_to_int`, `float_to_str`, plus C11 `json_escape`, `json_kv_str`, `json_kv_int`.
- **`Option`/`Result` & `match`**: `Some(v)`/`None`, `Ok(v)`/`Err(e)`, exhaustive `match` on `Option[T]` & `Result[T, E]` (`Some(x) => ...`, `None => ...`, `Ok(v) => ...`, `Err(e) => ...`), `is_some`/`is_none`/`is_ok`/`is_err`/`unwrap_or`, postfix `?` (`VXL-R001`/`VXL-R002`).

## 4. Pure-Vexil `std/`, Backends, CLI, MCP & LSP
- `std/math.vxl`, `std/algo.vxl`, `std/result.vxl`, `std/str.vxl`, `std/collections.vxl`, `std/json.vxl`, `std/http.vxl`.
- **Native C11 & WASM/WASI**: `--target c` emits portable C11; `--target wasm` emits zero-import `.wasm` (`i64`, `f64`, `bool`, `str`, structs, `List[T]`, `Option[T]`, `Result[T, E]`, `break`/`continue`, `for in`, `if`-expr, `match`, `__vexil_alloc` + `memory.grow`); `--target wasi` emits WASI Preview 1 (`fd_write`, `proc_exit`, `_start`) with byte-for-byte native C11 parity.
- **CLI, Manifest, MCP & LSP**: `vexil new <name>` creates `vexil.toml` (`edition = "v1.0"`). Forward app CLI args via `vexil run app.vxl [--target wasi] -- arg1 arg2`. `vexil ui --diff-json` includes spatial & WCAG contrast diagnostics (`VXL-UI-CONTRAST*`). `vexil mcp` serves 8 RFC 8259 tools; `vexild` / `vexil lsp` serves LSP 3.17.
