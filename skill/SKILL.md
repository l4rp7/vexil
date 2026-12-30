---
name: vexil-lang
description: Write, verify, bundle, format, serve, and compile Vexil v2.1.0 (.vxl) programs using the 13-crate zero-dependency compiler, pure-Vexil std/ library, 100% Pass@1 causal JSON oracle, RFC 8259 MCP server (vexil mcp), @[io]/@[async]/@[net]/@[fs]/@[clock] effects, native C11 & WASM/WASI backends, dual-theme spatial UI IR, REPL, and vexild LSP 3.17.
---

# Vexil v2.1.0 (.vxl) Agent Skill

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

## What's New in v2.1.0 & VexilReel

- **Pure Float Math Builtins (`[G01]`)**: `sin`, `cos`, `sqrt`, `floor`, `ceil`, `fabs`, `fmin`, `fmax`, and `pow` across Typeck, REPL, C11 (`<math.h>` + `-lm`), and **zero-import Browser WASM** (MVP `f64.*` opcodes + pure-WASM 13th-order Horner `sin`/`cos`).
- **Zero-Copy Linear-Memory RGBA Framebuffer & Binary I/O (`[G02]`)**: `fb_alloc`, `fb_set_px`, `fb_get_px`, `fb_write_ppm`, and `fs_write_bytes` — matching HTML5 Canvas `ImageData` `[R,G,B,A]` byte order (`0xAABBGGRR`) in both Native C11 and Browser WASM (with `fb < 128 || idx < 0` trap guards).
- **Mockable Effects & Typeck Hardening (`[G03]`)**: `clock_mock_set(ms)` (`@[clock]`) and `fs_mock_register(path, data)` (`@[fs]`) for deterministic offline testing, plus `VXL-T024` recursion depth guard.
- **Polymorphic WebAssembly 1.0 Stack Validator (`[G04]`)**: Full operand-stack type-checking, control-frame height/polymorphism (`br`, `br_if`, `else`, `end`, `select`, `return`, `unreachable`), and OOM-safe LEB128 bounds validation.
- **VexilReel Flagship Showcase (`examples/vexilreel/`)**:
  - `vexilreel_wasm.vxl` -> **2,698-byte (2.63 KB) zero-import Browser WASM** driving an offline HTML5 `<canvas>` player (`examples/vexilreel/vexilreel_player.html`) at **245.9 FPS** (`320×180`, Node 18 V8).
  - `vexilreel_native.vxl` -> **Native C11 `-O3`** rendering 30 binary PPM P6 frames in **93 ms (322.6 FPS)** + 1.0s 22.05 kHz PCM WAV in **2 ms**, ASan+UBSan clean, bit-identical Frame-0 center pixel (`4294868385`).
  - `reel_kernel.vxl` -> **8/8 pure-`int` safety contracts statically proven** (`vexil.proof_cert.v1`, `cert_hash: 22aa7e364e726f02`). Float shader/WAV loops are runtime-checked.
  - See `docs/LAUNCH_PLAYBOOK.md` for Show HN, X, and MCP distribution steps.
