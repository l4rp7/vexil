# Vexil Language Specification — v0.5

**Status**: v0.5 Normative Specification (13-crate zero-dependency pure-Rust workspace)  
**File Extension**: `.vxl`  
**Grammar Class**: Strict LL(1) statements + Pratt expressions (`0.00%` parse ambiguity; deterministic GBNF & Lark export via `vexil grammar`)

---

## 1. Lexicon & Tokenizer Alignment

Vexil's lexical grammar is certified so that core keywords, primitive types, and operators map to single tokens under `o200k_base` and `cl100k_base` BPE tokenizers.

### 1.1 Primitive Types

| Keyword | Semantics | Native C23 / WASM Mapping |
| :--- | :--- | :--- |
| `int` | Signed 64-bit integer | `int64_t` / `i64` |
| `uint` | Unsigned 64-bit integer | `uint64_t` / `i64` (unsigned ops) |
| `float` | IEEE-754 64-bit float | `double` / `f64` |
| `bool` | Boolean (`true`, `false`) | `bool` / `i32` |
| `str` | Immutable UTF-8 string slice | Length-prefixed slice |
| `void` | Unit / empty return | `void` / empty block type |

*Disallowed aliases*: `i32`, `i64`, `u64`, `f64`, `usize`, `string`.

### 1.2 Reserved Keywords & Syntax Punctuators
- **Declarations**: `mod`, `import`, `type`, `enum`, `fn`, `ui`, `tokens`, `test`, `let`, `mut`, `own`, `ref`, `new`
- **Control Flow**: `if`, `else`, `while`, `for`, `in`, `match`, `guard`, `return`, `fail`, `break`, `continue`
- **Contracts & Assertions**: `pre`, `post`, `assert`, `result`
- **Boolean Logic**: `and`, `or`, `not` (symbolic `&&`, `||`, `!` are rejected to avoid ambiguity with `T ! E` fallible types)
- **Generics & Termination**: Square brackets `[T]` for type parameters (never `<T>`); semicolons `;` terminate statements; braces `{ ... }` delimit blocks.

### 1.3 Canonical vs. `--wire` Format & Split Hashing
- **Canonical**: Tab-indented, human-diffable layout produced by `vexil fmt <file.vxl>`.
- **Wire Mode (`--wire`)**: Lossless, single-line token-compressed form produced by `vexil fmt <file.vxl> --wire` for minimal LLM context footprint.
- **Split AST Hashing**: Both canonical and `--wire` forms hash to identical split content digests (`sig_hash` for public signatures, `body_hash` for function bodies), inspectable via `vexil hash <file.vxl>`.

---

## 2. Algebraic Effect System

Functions are **pure by default**. Any side effect must be explicitly declared in an effect set `@[...]` immediately before `->`:

```vxl
fn measure_fetch(url: str) @[net, clock] -> Result[str, int] {
	let t0 = now_ms();
	// ...
	return Ok(url);
}
```

### 2.1 v0.5 Effect Lattice

| Effect | Capability Controlled | Builtins / Operations |
| :--- | :--- | :--- |
| `io` | Standard input/output and console diagnostics | `print(...)` |
| `net` | Network sockets, HTTP/RPC transport | Network I/O operations |
| `fs` | Filesystem reads, writes, metadata queries | File I/O operations |
| `dom` | Spatial UI rendering, atomic CSS/WASM patches, event handlers | `ui` reactive callbacks (`on_click`, `on_input`) |
| `rand` | Non-deterministic entropy / CSPRNG access | Random generation operations |
| `clock` | Monotonic/wall-clock timing and timers | `now_ms() -> int` |

*(Note: `alloc` and `ffi` remain recognized for low-level systems compatibility when targeting bare-metal/C23 FFI.)*

### 2.2 `@[clock]` and `now_ms()`
- `now_ms() -> int` returns the current monotonic/epoch timestamp in milliseconds as an `int` (`int64_t`).
- Calling `now_ms()` inside a pure function (or any function whose `@[...]` set omits `clock`) is a static effect violation; the causal oracle emits a root diagnostic with a `verified: true` byte-span patch adding `clock` to the caller's effect set.

### 2.3 Effect Subtyping & Enforcement
- Pure functions (`@[]`, omitted) may be called from any effectful context.
- Calling a callee with effect `e` from a caller whose `@[...]` set lacks `e` produces a causal root diagnostic with a `verified: true` byte-span patch inserting `e` into the caller's effect list.
- Effects compose via set union; no hidden ambient authority is permitted.

---

## 3. Zero-`'a` Lexical Ownership

Vexil eliminates explicit lifetime annotations (`'a`) through four lexical binding modes verified linearly within lexical scopes:

| Binding | Semantics | Rules |
| :--- | :--- | :--- |
| `let x = expr;` | Immutable value binding | Read-only after initialization; reassignment is a compile error. |
| `mut x = expr;` | Mutable value binding | Required before reassignment (`x = ...`) or in-place mutation. |
| `own x = val;` | Affine ownership move | Transfers ownership to `x`; subsequent use of `val` is statically rejected (use-after-move). |
| `ref r = val;` | Lexical shared borrow | Read-only borrow valid strictly within its enclosing block; cannot outlive `val` or alias active mutation. |

Structs are declared with `type` and instantiated explicitly with `new`:

```vxl
type Point { x: int; y: int; }
let origin = new Point { x: 0, y: 0 };
```

---

## 4. Collections & Iteration

### 4.1 `List[T]` and `for ..` Loops
`List[T]` is a bounds-checked growable sequence:
- **Literals**: `let xs: List[int] = [1, 2, 3];` and `mut acc: List[int] = [];`
- **Indexing & Length**: `len(xs)`, `xs[i]` (bounds-verified), plus `list_*` builtins (Section 6).
- **Half-Open & Inclusive Ranges**:
  - `for i in 0..n { ... }` iterates `0 <= i < n`.
  - `for i in 0..=n { ... }` iterates `0 <= i <= n`.
- **Collection Iteration**:
  - `for item in xs { ... }` (lexical shared borrow)
  - `for mut item in xs { ... }` (mutable iteration)

C-style `for (init; cond; step)` loops are forbidden.

### 4.2 `Map[K, V]`
`Map[K, V]` is a typed associative map with deterministic insertion-order iteration and safe `Option[V]` lookups (zero implicit null/panic indexing):
- **Keys**: `K` must be hashable and equality-comparable (`int`, `uint`, `str`, `bool`, or unit `enum`).
- **Construction & Builtins**:
  - `let m: Map[int, int] = map_new();`
  - `map_set(m, k, v)` — inserts or updates `k -> v`
  - `map_get(m, k) -> Option[V]` — safe lookup returning `Some(v)` or `None`
  - `map_has(m, k) -> bool` — membership test
  - `len(m) -> int` — number of entries
- **Iteration**: `for (k, v) in m { ... }` yields deterministic key-value pairs in insertion order.

---

## 5. Exhaustive `enum`, `match`, `Option[T]`, `Result[T, E]` & `?`

### 5.1 Algebraic `enum` and Exhaustive `match`
Tagged enums support unit variants and typed tuple payloads:

```vxl
enum Status {
	Pending,
	Active(int),
	Failed(str),
}
```

`match` expressions and statements are **strictly exhaustive**. Omitting any variant triggers root diagnostic `VXL-M001` with a machine-applicable `verified: true` patch inserting the missing match arms. A catch-all `_ => ...` arm is permitted only as the final arm (and disallowed on `#[strict]` enums).

### 5.2 Prelude `Option[T]` and `Result[T, E]`
`Option[T]` and `Result[T, E]` are first-class prelude algebraic types:

```vxl
enum Option[T] { Some(T), None }
enum Result[T, E] { Ok(T), Err(E) }
```

- **Constructors & Helpers**: `Some(v)`, `None`, `Ok(v)`, `Err(e)`, `is_some(opt)`, `is_none(opt)`, `is_ok(res)`, `is_err(res)`, `unwrap_or(val, fallback)`.
- **Fallible Shorthand**: `T ! E` is valid shorthand equivalent to `Result[T, E]`, where `return v;` wraps `Ok(v)` and `fail e;` returns `Err(e)`.
- **Postfix `?` Propagation**:
  - On `Result[T, E]` (or `T ! E`): unwraps `Ok(v)` or returns `Err(e)` early from a compatible `Result[_, E]` / `_ ! E` function.
  - On `Option[T]`: unwraps `Some(v)` or returns `None` early from a function returning `Option[_]`.
- **Guards**: `guard cond else return None;` or `guard cond else fail 1;` provide flat, single-indent early exits.

---

## 6. String, List & Clock Builtins (v0.5)

Vexil v0.5 provides a compact, tokenizer-aligned set of pure string and list builtins alongside `@[clock]` timing:

### 6.1 String Builtins (`str_*`, Pure)

| Builtin | Signature | Semantics |
| :--- | :--- | :--- |
| `str_len` | `(s: str) -> int` | Byte/character length of `s`. |
| `str_concat` | `(a: str, b: str) -> str` | Returns concatenation `a + b`. |
| `str_contains` | `(s: str, sub: str) -> bool` | True iff `sub` occurs within `s`. |
| `str_starts_with` | `(s: str, prefix: str) -> bool` | True iff `s` starts with `prefix`. |
| `str_ends_with` | `(s: str, suffix: str) -> bool` | True iff `s` ends with `suffix`. |
| `str_slice` | `(s: str, lo: int, hi: int) -> str` | Bounds-safe substring `[lo, hi)`. |
| `str_eq` | `(a: str, b: str) -> bool` | Exact UTF-8 equality check. |
| `str_trim` | `(s: str) -> str` | Strips leading and trailing ASCII whitespace. |

### 6.2 List Builtins (`list_*`, Pure)

| Builtin | Signature | Semantics |
| :--- | :--- | :--- |
| `list_len` | `(xs: List[T]) -> int` | Element count (equivalent to `len(xs)`). |
| `list_push` | `(xs: List[T], v: T) -> void` | Appends `v` to a mutable list. |
| `list_pop` | `(xs: List[T]) -> Option[T]` | Removes and returns the last element (`None` if empty). |
| `list_get` | `(xs: List[T], i: int) -> Option[T]` | Safe bounds-checked element lookup. |
| `list_slice` | `(xs: List[T], lo: int, hi: int) -> List[T]` | Returns sub-list slice `[lo, hi)`. |
| `list_concat` | `(a: List[T], b: List[T]) -> List[T]` | Returns a new list containing elements of `a` followed by `b`. |
| `list_contains` | `(xs: List[T], v: T) -> bool` | Linear membership test. |

### 6.3 Clock Builtin (`@[clock]`)

| Builtin | Signature | Semantics |
| :--- | :--- | :--- |
| `now_ms` | `() @[clock] -> int` | Returns current monotonic/epoch timestamp in milliseconds. |

---

## 7. Modules, `import`, Bundling & `vexil.lock` (`vexil_pkg`)

Multi-file Vexil projects compose modules via top-level `import` directives resolved by `vexil_pkg`:

```vxl
mod app;

import "./math_lib.vxl";
import "std/math";
```

- **Resolution Rules**:
  - Relative paths (`import "./helper.vxl";`) resolve relative to the importing file's directory.
  - Bare module names (`import "math_lib";`) resolve against the entry module directory or workspace module root.
  - Standard library paths (`import "std/<module>";`) resolve against the workspace `std/` directory.
- **Static Graph Verification**: `vexil_pkg` parses imports (ignoring line/block comments), builds a topological dependency order, detects circular imports, and reports missing modules with structured diagnostic codes.
- **Automatic CLI Integration**: `vexil check`, `test`, `verify`, `build`, and `run` transparently bundle imported modules before typechecking and codegen.
- **Explicit Bundling & Lockfile**:
  ```bash
  vexil bundle examples/multi_module/app.vxl --out app_bundled.vxl --lock vexil.lock
  ```
  Produces a single self-contained `.vxl` bundle and a deterministic JSON `vexil.lock` containing FNV-1a 64-bit content hashes for every resolved module and the combined bundle.

---

## 8. Standard Library (`std/` Modules)

The `std/` directory ships pure-Vexil, zero-dependency modules imported via `import "std/<name>"`:
- **`std/math`**: Pure integer/float arithmetic helpers (`abs`, `min`, `max`, `clamp`, `gcd`, `lcm`, `pow`).
- **`std/str`**: Higher-level string utilities built on `str_*` builtins.
- **`std/list`**: Collection utilities (sums, filters, folds, search helpers) built on `List[T]` and `list_*`.
- **`std/result`**: Convenience combinators for `Option[T]` and `Result[T, E]` pipelines.

All `std/` modules are pure by default (zero ambient effects), verified by `vexil check`/`test`, and hashed into `vexil.lock` upon bundling.

---

## 9. Contracts & 3-Tier Verification

Functions may attach executable and statically checkable contracts:

```vxl
fn safe_div(a: int, b: int) -> int pre(b != 0) post(result * b <= a) {
	return a / b;
}
```

`vexil verify` runs Vexil's 3-tier verification pipeline:
1. **Tier 1 (Static Interval Prover)**: Abstract interpretation over integer intervals proving division-by-zero freedom, list index bounds, and arithmetic `pre`/`post` invariants in milliseconds.
2. **Tier 2 (Symbolic Contract Solver)**: Path-sensitive relational constraint discharge for multi-variable invariants and branch guards.
3. **Tier 3 (Shrinking Property Fuzzer)**: Deterministic bounded property fuzzing that produces minimal failing counterexamples when static tiers are inconclusive.

Inline `test "name" { assert(...); }` blocks compile and execute natively via `vexil test <file.vxl>`.

---

## 10. Dual-Theme WCAG 2.2 AA Spatial UI IR (`vexil_ui`) & SVG Wireframes

Vexil's spatial UI subsystem compiles declarative layout trees into zero-cascade atomic CSS, flat numeric layout buffers, VLM-inspectable SVG spatial wireframes, and a 3-viewport (`mobile 375x812`, `tablet 768x1024`, `desktop 1440x900`) render-diff JSON oracle.

### 10.1 Design Tokens & Dual Light/Dark Themes
`tokens` blocks declare shared layout metrics alongside dedicated `tokens light` and `tokens dark` color palettes:

```vxl
tokens {
	gap_md: 16px
	pad_card: 16px
	radius_md: 12px
	text_xl: 20px
}

tokens light {
	bg_page: #F8FAFC
	bg_card: #FFFFFF
	fg_primary: #0F172A
	bg_accent: #1D4ED8
	fg_on_accent: #FFFFFF
}

tokens dark {
	bg_page: #0B0F19
	bg_card: #151B2B
	fg_primary: #F8FAFC
	bg_accent: #2563EB
	fg_on_accent: #FFFFFF
}
```

### 10.2 Spatial Primitives, Guardrails & SVG Wireframe Export
- **Containers**: `col`, `row`, `grid`, `box`, `stack` with explicit `bg`, `fg`, `pad`, `gap`, `w`, `h`, `radius`, `wrap`, and `layer` (`base`, `raised`, `sticky`, `overlay`, `toast`).
- **Leaves & Reactive Bindings**: `txt`, `btn`, `input`, `canvas` supporting `label`, `font_size`, `state`, `on_click`, and `on_input` (`@[dom]` callbacks).
- **Dual-Theme WCAG 2.2 AA Contrast (`VXL-UI-CONTRAST`)**: Every foreground/background pair is evaluated using exact WCAG 2.2 relative luminance contrast math (`(L1 + 0.05) / (L2 + 0.05) >= 4.50:1`) across **both** `light` and `dark` token sets.
- **Touch Target & Overflow Guardrails**: Interactive controls (`btn`, `input`) enforce minimum `44px` touch targets and zero horizontal overflow across all three viewports.
- **SVG Wireframes & Diff JSON**:
  ```bash
  vexil ui examples/dashboard_ui.vxl --svg-out /tmp/vexil_svg --diff-json
  ```
  Emits per-viewport SVG spatial wireframes (`mobile.svg`, `tablet.svg`, `desktop.svg`) annotated with solved `LayoutBox` coordinates and diagnostic overlays alongside root-cause collapsed render-diff JSON.

---

## 11. Interactive REPL & Live Oracle (`vexil repl` / `vexil_repl`)

`vexil repl` provides a zero-dependency interactive session backed by `vexil_repl::ReplSession`:
- **Pre-Commit Oracle Validation**: Every entered declaration (`fn`, `type`, `enum`, `let`) is validated via `vexil_typeck::check_with_speculative_patches` before committing to session state; invalid inputs are rolled back and emit structured `vexil.oracle.v1` JSON diagnostics with `verified: true` repair patches.
- **Bounded Expression Evaluation**: Top-level expressions evaluate deterministically under a fuel cap (`100,000` steps) against all committed session definitions.
- **REPL Meta-Commands**:
  - `:check` — Run the causal JSON oracle on the current session module
  - `:wire` — Format the current session in lossless single-line `--wire` mode
  - `:human` — Decompile the current session to annotated human-readable view
  - `:hash` — Display split AST content hashes (`sig_hash` / `body_hash`)
  - `:verify` — Run the 3-tier contract verifier on committed session functions
  - `:reset` — Clear session state
  - `:help` / `:quit` (`:q`) — Show help or exit the REPL

---

## 12. `vexild` LSP v0.4 (LSP 3.17 + Custom AI-Native RPCs)

`vexild` is Vexil's persistent Language Server Protocol 3.17 daemon (stdio JSON-RPC 2.0 with `Content-Length` framing). It indexes every open document by split content hashes (`sig_hash` / `body_hash`) for sub-5ms incremental body re-checks without invalidating downstream dependents.

### 12.1 Standard LSP 3.17 Methods
- **Lifecycle**: `initialize`, `initialized`, `shutdown`, `exit`
- **Document Sync**: `textDocument/didOpen`, `textDocument/didChange`, `textDocument/didClose` (publishing `textDocument/publishDiagnostics`)
- **Editor Intelligence**:
  - `textDocument/hover` — Type signatures, `@[...]` effect sets, and contract summaries
  - `textDocument/codeAction` — Surfaces `verified: true` compiler repair patches as `quickfix` actions
  - `textDocument/completion` — Keyword, builtin (`str_*`, `list_*`, `map_*`, `now_ms`), and in-scope symbol completions
  - `textDocument/documentSymbol` — Structured outline of functions, structs, enums, tests, and `ui` components
  - `textDocument/formatting` — Canonical tab-indented Vexil formatting

### 12.2 Custom `vexil/*` Agent RPC Methods

| Method | Request Params | Response Payload |
| :--- | :--- | :--- |
| `vexil/oracleCheck` | `{ "uri"?: string, "text"?: string }` | Stateless or buffer-backed `vexil.oracle.v1` JSON causal error graph (`roots`, `cascades_suppressed`, 3-line `slice`, and `verified: true` byte-span `patches`). |
| `vexil/symbolGraph` | `{ "uri"?: string }` | Compact module symbol graph containing function signatures, `@[...]` effect sets, `sig_hash`/`body_hash` digests, and call edges for minimal-token agent navigation. |
| `vexil/emitHuman` | `{ "uri"?: string, "text"?: string }` | Decompiles canonical or `--wire` `.vxl` source into annotated, human-readable prose/code view for PR review. |
