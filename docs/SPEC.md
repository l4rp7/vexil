# Vexil Language Specification — v4.4.0

> **Note:** This is Vexil (`.vxl`), a zero-dependency Rust compiler & scientific MCP server (`l4rp7/vexil`)—not to be confused with `vexil-lang/vexil`, the binary schema definition language.


**Status**: v4.4.0 Normative Specification (13 zero-dependency pure-Rust crates; `rustc 1.63.0`, `RUSTFLAGS="-D warnings"`)  
**Author**: Shlok Bendkule (`l4rp7`, ORCID `0009-0004-8376-4387`)  
**File Extension**: `.vxl`  
**Manifest**: `vexil.toml`  
**Grammar Class**: Strict LL(1) statements + Pratt expressions (`0.00%` parse ambiguity; deterministic GBNF & Lark export via `vexil grammar`)

---

## 1. Lexical Structure & Tokenizer Alignment

Vexil is designed for both human readability and 1-token BPE alignment (`cl100k_base` / `o200k_base`):

- **Comments**: `// single-line` and `/* block */` comments.
- **Literals**:
  - `int`: 64-bit signed integer (`int64_t`), including full `i64::MIN` (`-9223372036854775808`) and `i64::MAX` (`9223372036854775807`).
  - `uint`: 64-bit unsigned integer (`uint64_t`).
  - `float`: IEEE 754 `f64` (`double`), supported in both native C11 and WASM/WASI backends.
  - `bool`: `true` | `false`.
  - `str`: UTF-8 string literal with escapes (`\n`, `\r`, `\t`, `\"`, `\\`, `\0`).
- **Keywords**: `fn`, `let`, `mut`, `own`, `ref`, `type`, `enum`, `new`, `if`, `else`, `while`, `for`, `in`, `match`, `return`, `break`, `continue`, `guard`, `fail`, `import`, `mod`, `test`, `pre`, `post`, `and`, `or`, `not`, `true`, `false`, `ui`, `tokens`, `assert`, `assert_eq`.
- **Canonical Formatting**: `vexil fmt` (and `--check`, `--wire`) formats `.vxl` modules deterministically, preserving `import`, `test`, `pre`/`post`, `break`/`continue`, `for in`, `if`-expressions, and string escapes.

---

## 2. Type System, Control Flow & Ownership

### 2.1 Primitive & Generic Types
- **Primitives**: `int`, `uint`, `float`, `bool`, `str`, `void`.
- **Generics** (square brackets `[T]`):
  - `List[T]` (homogeneous dynamic array; empty `[]` inferred from context; `len`, `list_push`, `list_pop -> Option[T]`, polymorphic `list_sum`/`list_min`/`list_max` for `List[int]` & `List[float]`, `for item in xs`)
  - `Map[K, V]` (`map_new()`, `map_set`, `map_get -> Option[V]`, `map_has`, `map_remove -> Option[V]`, `map_keys -> List[K]`, `len`)
  - `Option[T]` (`Some(v)`, `None`, exhaustive `match`, `is_some`, `is_none`, `unwrap_or`)
  - `Result[T, E]` (`Ok(v)`, `Err(e)`, exhaustive `match`, `is_ok`, `is_err`, `unwrap_or`, postfix `?`)
  - `Channel[T]`, `Task[T]` (`@[async]`)
- **User-Defined Types**:
  - Structs: `type Point { x: float; y: float; }` -> `new Point { x: 1.0, y: 2.0 }`.
  - Enums (ADTs): `enum Shape { Circle(int), Rect(int, int), Empty }` with exhaustive `match`.

### 2.2 Control Flow
- `if cond { ... } else if cond2 { ... } else { ... }` works both as a statement and as a typed value expression (`ExprKind::IfExpr`).
- `while cond { ... }`, `for i in lo..hi { ... }`, and `for item in list { ... }` (`VXL-T020` on non-`List` iterable).
- `break;` and `continue;` target the nearest enclosing loop (`VXL-T023` if used outside a loop).
- Exhaustive `match` supports user enums, `Option[T]` (`Some(x)` / `None`), `Result[T, E]` (`Ok(v)` / `Err(e)`), wildcards `_`, and both `{ ... }` block arms and single-statement arms (`Pattern => stmt;`).

### 2.3 Zero-Lifetime Ownership
- `let x = expr;` — immutable binding (`VXL-O001` on reassignment).
- `mut y = expr;` — mutable binding.
- `own z = v;` — move ownership (`VXL-O002` on use-after-move).
- `ref r = v;` — scoped borrow.

---

## 3. Algebraic Effect System (`@[...]`)

Functions are **pure by default**. Side effects must be declared before `->` (or trailing after `-> T`):

| Effect | Primitives & Capabilities | Diagnostic on Omission |
| :--- | :--- | :--- |
| `@[io]` | `print`, `println`, `eprint`, `eprintln`, `arg_count`, `arg_get`, `env_get`, `read_line` | `VXL-E001` |
| `@[clock]` | `now_ms() -> int` | `VXL-E001` |
| `@[fs]` | `fs_read(path) -> Result[str, str]`, `fs_write(path, data) -> Result[int, str]`, `fs_append(path, data) -> Result[int, str]`, `fs_exists(path) -> bool` | `VXL-E001` |
| `@[net]` | `http_get(url)`, `http_post(url, body)`, `http_mock_register(url, body)` (plus pure `http_status(resp)`) | `VXL-E001` |
| `@[async]` | `chan_new`, `chan_send`, `chan_recv`, `chan_len`, `chan_close`, `spawn_task`, `join_task` | `VXL-C001` / `VXL-C002` |
| `@[dom]` | Spatial UI interactive callbacks (`on_click`, `on_input`) | `VXL-E001` |

### Closure Effect Soundness
- Lambdas (`|x| expr`) are **not** arbitrary escaping first-class closures: the typechecker restricts them strictly to inline arguments of `list_map`, `list_filter`, and `list_reduce` (`crates/vexil_typeck/src/lib.rs`).
- Each inline lambda body is checked against the enclosing function's `allowed_effects` set, so calling an effectful builtin (e.g. `@[io]`) inside a lambda within a pure function is statically rejected.

Pure string & parsing builtins include `str_len`, `str_concat`, `str_eq`, `str_contains`, `str_slice`, `str_split`, `str_join`, `str_replace`, `str_trim`, `str_starts_with`, `str_ends_with`, `str_to_int`, `str_to_float`, `int_to_str`, `int_to_float`, `float_to_int`, `float_to_str`, `json_escape`, `json_kv_str`, and `json_kv_int`.

---

## 4. Static Checks, Fuzzing & Proof-Witness Kernel (`vexil verify` & `vexil kernel-check`)

- Functions may declare `pre(<bool_expr>)` and `post(<bool_expr>)` contracts (with `result` bound in `post`).
- `vexil verify` runs:
  1. **Tier 1 (Static Interval / Sign Abstract Interpretation)**: Proves division/modulo safety (`b != 0`) and flags potential division-by-zero (`VXL-V001`).
  2. **Tier 2 (Contract Extraction)**: Checks `pre`/`post` clauses over bounded arithmetic.
  3. **Tier 3 (Boundary Fuzzing — testing, not proof)**: Tests `i64::MIN`, `i64::MAX`, `0`, `-1`, `1`, and `pre`-filtered inputs using overflow-safe arithmetic (`saturating_neg`, `checked_div`/`checked_rem`), emitting concrete JSON counterexamples when a contract fails.
  4. **Narrow Proof-Witness Checker (`vexil kernel-check`, `vexil-kernel-1.2`)**: Independently verifies cryptographic `vexil.proof_witness.v1` JSON witnesses for `ExactLinearConservation`, `KrawczykRootWitness`, and `ExactIntegerSylvesterPSD` (not a general SMT solver).

---

## 5. Diagnostics & Self-Repair Oracle (`vexil.oracle.v1`)

`vexil check <file> --json` emits RFC 8259 JSON (`schema: "vexil.oracle.v1"`) containing:
- Exact byte-span (`span_start`, `span_end`) and line/column locations.
- Stable diagnostic codes (`VXL-P*`, `VXL-T*`, `VXL-N*`, `VXL-E001`, `VXL-C001`, `VXL-C002`, `VXL-M001`, `VXL-O001`, `VXL-O002`, `VXL-R001`, `VXL-R002`, `VXL-UI-*`).
- **Speculative Verified Patches**: Each candidate patch (including immutability fixes, identifier/callee typo repairs, and missing `@[...]` effects) is re-parsed and re-typechecked in-memory; only patches that eliminate the target error without introducing new errors are marked `"verified": true`.
- **Spatial UI Render-Diff Oracle (`vexil ui --diff-json`)**: Serializes both 3-viewport spatial layout collisions (`VXL-UI-TOUCH`, `VXL-UI-OVERLAP`, `VXL-UI-OVERFLOW`) and WCAG 2.2 AA contrast/token/layer diagnostics (`VXL-UI-CONTRAST`, `VXL-UI-CONTRAST-DARK`, `VXL-UI-LAYER`, `VXL-UI-TOKEN`).

---

## 6. Backends & Tooling

### 6.1 Native C11 Backend (`vexil_ir` + `vexil_codegen_c`)
- Lowered through `vexil_ir` (with `--opt-policy deterministic` as default and `--opt-policy learned` as an experimental heuristic).
- `vexil build <file> --target c [-o out.c]` emits standalone portable C11 (`-std=gnu11 -Wall -Wextra -Werror` clean under GCC and Clang, ASan/UBSan/LSan clean with tracked allocator cleanup), with `--native` opt-in for `-march=native` and `-pthread` for `@[async]`.

### 6.2 WebAssembly & WASI Preview 1 (`vexil_codegen_wasm`)
- `--target wasm`: Pure-Rust zero-dependency WASM binary emitter supporting `i64`, `f64`, `bool`, `str`, structs, `List[T]` (12-byte `{data_ptr, len, cap}` header with bounds-checked OOB trapping, `list_push`/`list_pop`/`list_sum`/`list_min`/`list_max`, `for in`), `Option[T]`/`Result[T, E]` (16-byte tagged linear-memory layout with `match` & `?`), `if`-expressions, `break`/`continue`, `str_trim`/`str_starts_with`/`str_ends_with`/`str_to_int`, and `__vexil_alloc` with `memory.grow`.
- `--target wasi`: Emits WASI Preview 1 (`wasi_snapshot_preview1.fd_write`, `proc_exit`, exported `memory`, `_start`) with byte-for-byte stdout/stderr/exit parity against native C11.

### 6.3 CLI, Manifest (`vexil.toml`), MCP & LSP
- **Project Manifest**: `vexil new <name>` creates `vexil.toml` (`edition = "v1.0"`). Running `vexil check`, `build`, `run`, `test`, or `verify` inside a project directory auto-discovers `vexil.toml`.
- **Argument Forwarding**: `vexil run app.vxl [--target native|wasi] -- arg1 arg2` forwards runtime arguments cleanly to `arg_count()`/`arg_get()`.
- **MCP Server (`vexil mcp`)**: Zero-dependency RFC 8259 JSON-RPC 2.0 stdio server (supports NDJSON and `Content-Length` framing) exposing 2 scientific tools by default (`vexil_find`, `vexil_exec`), or 12 tools with `--full-tools`: `vexil_check`, `vexil_run`, `vexil_test`, `vexil_verify`, `vexil_fmt`, `vexil_build_wasm`, `vexil_ui`, `vexil_grammar`.
- **LSP Daemon (`vexild` / `vexil lsp`)**: LSP 3.17 server supporting `initialize`, `didOpen`, `didChange`, `didSave`, `didClose`, `hover`, `completion`, `definition`, `documentSymbol`, `formatting`, `codeAction` (Oracle quick fixes), and `vexil/oracleCheck`.

---

## 7. Pure-Vexil Standard Library (`std/`)

7 zero-dependency modules in `std/`:
- `std/math.vxl`, `std/algo.vxl`, `std/result.vxl`, `std/str.vxl`, `std/collections.vxl`, `std/json.vxl`, `std/http.vxl`.

## What's New in v4.3.0 & VexilReel

- **Pure Float Math Builtins (`[G01]`)**: `sin`, `cos`, `sqrt`, `floor`, `ceil`, `fabs`, `fmin`, `fmax`, and `pow` across Typeck, REPL, C11 (`<math.h>` + `-lm`), and **zero-import Browser WASM** (MVP `f64.*` opcodes + pure-WASM 13th-order Horner `sin`/`cos`).
- **Zero-Copy Linear-Memory RGBA Framebuffer & Binary I/O (`[G02]`)**: `fb_alloc`, `fb_set_px`, `fb_get_px`, `fb_write_ppm`, and `fs_write_bytes` — matching HTML5 Canvas `ImageData` `[R,G,B,A]` byte order (`0xAABBGGRR`) in both Native C11 and Browser WASM (with `fb < 128 || idx < 0` trap guards).
- **Mockable Effects & Typeck Hardening (`[G03]`)**: `clock_mock_set(ms)` (`@[clock]`) and `fs_mock_register(path, data)` (`@[fs]`) for deterministic offline testing, plus `VXL-T024` recursion depth guard.
- **Polymorphic WebAssembly 1.0 Stack Validator (`[G04]`)**: Full operand-stack type-checking, control-frame height/polymorphism (`br`, `br_if`, `else`, `end`, `select`, `return`, `unreachable`), and OOM-safe LEB128 bounds validation.
- **VexilReel Flagship Showcase (`examples/vexilreel/`)**:
  - `vexilreel_wasm.vxl` -> **2,698-byte (2.63 KB) zero-import Browser WASM** driving an offline HTML5 `<canvas>` player (`examples/vexilreel/vexilreel_player.html`) at **245.9 FPS** (`320×180`, Node 18 V8).
  - `vexilreel_native.vxl` -> **Native C11 `-O3`** rendering 30 binary PPM P6 frames in **93 ms (322.6 FPS)** + 1.0s 22.05 kHz PCM WAV in **2 ms**, ASan+UBSan clean, bit-identical Frame-0 center pixel (`4294868385`).
  - `reel_kernel.vxl` -> **8/8 pure-`int` safety contracts statically proven** (`vexil.proof_cert.v1`, `cert_hash: 22aa7e364e726f02`). Float shader/WAV loops are runtime-checked.
