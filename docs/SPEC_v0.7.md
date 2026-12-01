# Vexil Language Specification — v0.7

**Status**: v0.7 Normative Specification (13 zero-dependency pure-Rust crates; `rustc 1.63.0`, `RUSTFLAGS="-D warnings"`)
**Author**: Shlok Bendkule (`l4rp7`, ORCID `0009-0004-8376-4387`)
**File Extension**: `.vxl`
**Grammar Class**: Strict LL(1) statements + Pratt expressions (`0.00%` parse ambiguity; deterministic GBNF & Lark export via `vexil grammar`)

## 1. Lexicon & Primitive Types
- Primitives (1-token BPE): `int` (`int64_t`), `uint` (`uint64_t`), `float` (`double`), `bool`, `str`, `void`.
- Generics use `[T]` (`List[int]`, `Map[str, int]`, `Option[T]`, `Result[T, E]`, `Channel[T]`, `Task[T]`).
- Boolean ops: `and`, `or`, `not`. Zero-`'a` ownership: `let`, `mut`, `own`, `ref`. Structs: `type Foo { ... }` / `new Foo { ... }`.

## 2. Algebraic Effect System (`@[...]`)
Functions are pure by default. Declare effects before `->` (or trailing after `-> T`):
- `@[io]`: `print(val)`
- `@[clock]`: `now_ms() -> int`
- `@[fs]`: `fs_read(path)`, `fs_write(path, data)`, `fs_exists(path)`
- `@[net]`: `http_get(url) -> Result[str, str]`, `http_post(url, body) -> Result[str, str]`, `http_mock_register(url, body) -> int` (plus pure `http_status(resp) -> int`)
- `@[async]`: Structured concurrency + bounded `Channel[T]` (`chan_new`, `chan_send`, `chan_recv`, `chan_len`, `chan_close`, `spawn_task`, `join_task`).
- `@[dom]`: Spatial UI callbacks (`on_click`, `on_input`).

## 3. Diagnostics (`VXL-*`) & Speculative Patch Oracle
- `VXL-E001`: Missing effect annotation (`@[io]`, `@[fs]`, `@[clock]`, `@[net]`) with `verified: true` byte-span patch.
- `VXL-C001`: Concurrency primitive used without `@[async]` (with `verified: true` byte-span patch).
- `VXL-C002`: Channel/Task protocol or structured concurrency violation (unjoined `Task[T]`, double-join, send-on-closed channel, payload type mismatch).
- `VXL-M001`: Non-exhaustive `match`. `VXL-R001`/`VXL-R002`: `?` propagation errors. `VXL-O001`/`VXL-O002`: Ownership errors. `VXL-UI-*`: Dual-theme WCAG 2.2 AA spatial UI checks.

## 4. Pure-Vexil Standard Library (`std/`)
7 zero-dependency modules: `std/math.vxl`, `std/algo.vxl`, `std/result.vxl`, `std/str.vxl`, `std/collections.vxl`, `std/json.vxl` (recursive-descent JSON parser/query), `std/http.vxl` (`@[net]` HTTP helpers).

## 5. IR, 1.58-Bit Ternary Policy & Backends
- `vexil_ir`: Trained 4.76 KB 1.58-bit ternary JEPA-IR + Q10 GBDT policy (`81.45%` sparsity, `0` integer-parity mismatches, `L1 > 6000` deterministic fallback).
- `vexil_codegen_c`: C11/C23 native codegen with `-pthread` POSIX channels/tasks and POSIX TCP + deterministic mock HTTP runtime.
- `vexil_codegen_wasm`: Direct pure-Rust WASM 2.0 binary emitter.
- Self-hosting milestone: `examples/v07_selfhost_lexer.vxl` (Vexil-in-Vexil mini lexer).
