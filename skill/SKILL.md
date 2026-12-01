---
name: vexil-lang
description: Write, verify, bundle, format, serve, and compile Vexil v0.7 (.vxl) programs using the 13-crate compiler, pure-Vexil std/ library, causal JSON oracle, @[async]/@[net]/@[fs]/@[clock] effects, dual-theme spatial UI IR, REPL, and vexild LSP.
---

# Vexil v0.7 (.vxl) Agent Skill

Vexil is a tokenizer-aligned, effect-verified systems, WASM 2.0, and spatial-UI language (`0.00%` LL(1)+Pratt ambiguity, 1-token BPE keywords).

## 1. Lexicon, Ownership & Types
- **Primitives (1-token BPE)**: `int`, `uint`, `float`, `bool`, `str`, `void`. Never `i32`/`i64`/`usize`/`string`.
- **Syntax**: `;` ends statements; `{ ... }` delimits blocks; generics use `[T]` (`List[int]`, `Map[str, int]`, `Channel[int]`, `Task[int]`). Boolean ops: `and`, `or`, `not`.
- **Zero-`'a` Ownership**: `let x = 1;` (immutable; `VXL-O001`), `mut y = 2;` (mutable), `own z = v;` (move; `VXL-O002`), `ref r = v;` (borrow).
- **Structs**: `type Point { x: int; y: int; }` -> `new Point { x: 1, y: 2 }`.

## 2. Algebraic Effects (`@[...]`)
Pure by default. Declare effects before `->` (or after `-> T`). Missing effects emit `VXL-E001` (or `VXL-C001` for `@[async]`) with `verified: true` patches.
- `@[io]`: `print(val)`
- `@[clock]`: `now_ms() -> int`
- `@[fs]`: `fs_read(path) -> Result[str, str]`, `fs_write(path, data) -> Result[int, str]`, `fs_exists(path) -> bool`
- `@[net]`: `http_get(url) -> Result[str, str]`, `http_post(url, body) -> Result[str, str]`, `http_mock_register(url, body) -> int` (plus pure `http_status(resp) -> int`)
- `@[async]`: `Channel[T]` (`chan_new(cap)`, `chan_send(ch, v)`, `chan_recv(ch) -> Option[T]`, `chan_len(ch)`, `chan_close(ch)`), `Task[T]` (`spawn_task(worker_fn, arg)`, `join_task(t)`). Unjoined tasks or invalid channel ops emit `VXL-C002`.

## 3. Collections, Builtins, `Option`/`Result`/`?` & `match`
- `List[T]` & `for i in 0..n`: `len`, `list_push`, `list_sum`, `list_min`, `list_max`.
- `str` & JSON builtins (pure): `str_len`, `str_concat`, `str_eq`, `str_contains`, `str_slice(s, lo, hi)`, `int_to_str(n)`, `json_escape`, `json_kv_str`, `json_kv_int`.
- `Map[K, V]`: `map_new()`, `map_set`, `map_get -> Option[V]`, `map_has`, `len`.
- Exhaustive `enum` & `match` (`VXL-M001`). Prelude `Some`/`None`, `Ok`/`Err`, `is_some`/`is_none`/`is_ok`/`is_err`/`unwrap_or`, postfix `?` (`VXL-R001`/`VXL-R002`).

## 4. Pure-Vexil `std/` Modules & CLI
- `std/math.vxl`, `std/algo.vxl`, `std/result.vxl`, `std/str.vxl`, `std/collections.vxl`, `std/json.vxl` (`json_validate`, `json_has_key`, `json_get_str`, `json_get_int`, `json_array_len`, `json_build_obj2`), `std/http.vxl` (`http_ok_get`, `http_ok_post`).
- CLI: `vexil check <f.vxl> --json`, `vexil verify`, `vexil test`, `vexil build --target native|wasm`, `vexil ui`, `vexil bundle`, `vexil-repl`, `vexild`.
