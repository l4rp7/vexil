# Vexil Language Specification — v0.3

**Status**: v0.3 Normative Draft (builds on shipped v0.2 compiler crates)  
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
- **Declarations**: `mod`, `type`, `enum`, `fn`, `ui`, `tokens`, `test`, `let`, `mut`, `own`, `ref`, `new`
- **Control Flow**: `if`, `else`, `while`, `for`, `in`, `match`, `guard`, `return`, `fail`, `break`, `continue`
- **Contracts & Assertions**: `pre`, `post`, `assert`, `result`
- **Boolean Logic**: `and`, `or`, `not` (symbolic `&&`, `||`, `!` are rejected to avoid ambiguity with `T ! E` fallible types)
- **Generics & Termination**: Square brackets `[T]` for type parameters (never `<T>`); semicolons `;` terminate statements; braces `{ ... }` delimit blocks.

### 1.3 Canonical vs. `--wire` Format
- **Canonical**: Tab-indented, human-diffable layout produced by `vexil fmt <file.vxl>`.
- **Wire Mode (`--wire`)**: Lossless, single-line token-compressed form produced by `vexil fmt <file.vxl> --wire` for minimal LLM context footprint. Both forms hash to identical split AST digests (`sig_hash`, `body_hash`).

---

## 2. Algebraic Effect System

Functions are **pure by default**. Any side effect must be explicitly declared in an effect set `@[...]` immediately before `->`:

```vxl
fn fetch_config(url: str) @[net, fs, clock] -> Result[str, int] { ... }
```

### 2.1 v0.3 Effect Lattice

| Effect | Capability Controlled |
| :--- | :--- |
| `io` | Standard input/output (`print`, console diagnostics) |
| `net` | Network sockets, HTTP/RPC transport |
| `fs` | Filesystem reads, writes, metadata queries |
| `dom` | Spatial UI rendering, DOM/WASM patch streams, event handlers |
| `rand` | Non-deterministic entropy / CSPRNG access |
| `clock` | Wall-clock time, monotonic timers, sleeping |

*(Note: `alloc` and `ffi` remain recognized for low-level v0.2 systems compatibility when targeting bare-metal/C23 FFI.)*

### 2.2 Effect Subtyping & Enforcement
- Pure functions (`@[]`, omitted) may be called from any effectful context.
- Calling a callee with effect `e` from a caller whose `@[...]` set lacks `e` produces a causal root diagnostic with a `verified: true` byte-span patch inserting `e` into the caller's effect list.
- Effects compose via set union; no hidden ambient authority is permitted.

---

## 3. Zero-`'a` Lexical Ownership

Vexil eliminates explicit lifetime annotations (`'a`) through four lexical binding modes verified linearly within lexical scopes:

| Binding | Semantics | Rules |
| :--- | :--- | :--- |
| `let x = expr;` | Immutable value binding | Read-only after initialization; reassignment is a compile error. |
| `mut x = expr;` | Mutable value binding | Required before reassignment (`x = ...`) or in-place mutation (`xs.push(...)`). |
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
- **Operations**: `len(xs)` / `xs.len()`, `xs[i]` (bounds-verified), `xs.get(i) -> Option[T]`, `xs.push(v)`, `xs.pop() -> Option[T]`, `xs.slice(lo, hi)`.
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
- **Construction**: `mut m: Map[str, int] = Map::new();` or literal `let cfg: Map[str, int] = { "retries": 3, "timeout": 500 };`
- **Operations**:
  - `m.insert(k, v) -> Option[V]`
  - `m.get(k) -> Option[V]`
  - `m.remove(k) -> Option[V]`
  - `m.contains(k) -> bool`
  - `len(m)` / `m.len() -> int`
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

### 5.2 Standard `Option[T]` and `Result[T, E]`
Vexil v0.3 promotes `Option[T]` and `Result[T, E]` as first-class prelude algebraic types:

```vxl
enum Option[T] { Some(T), None }
enum Result[T, E] { Ok(T), Err(E) }
```

- **Fallible Shorthand**: `T ! E` remains valid shorthand equivalent to `Result[T, E]`, where `return v;` wraps `Ok(v)` and `fail e;` returns `Err(e)`.
- **Postfix `?` Propagation**:
  - On `Result[T, E]` (or `T ! E`): unwraps `Ok(v)` or returns `Err(e)` early from a compatible `Result[_, E]` / `_ ! E` function.
  - On `Option[T]`: unwraps `Some(v)` or returns `None` early from a function returning `Option[_]`.
- **Guards**: `guard cond else return None;` or `guard cond else fail 1;` provide flat, single-indent early exits.

---

## 6. Contracts & 3-Tier Verification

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

---

## 7. Spatial UI IR (`vexil_ui`) & Dual Light/Dark WCAG 2.2 AA

Vexil's spatial UI subsystem compiles declarative layout trees into zero-cascade atomic CSS, flat numeric layout buffers, and a 3-viewport (`mobile 375x812`, `tablet 768x1024`, `desktop 1440x900`) render-diff JSON oracle (`vexil ui <file.vxl> --diff-json`).

### 7.1 Design Tokens & Dual Light/Dark Themes
In v0.3, `tokens` blocks support dual `light` and `dark` color palettes alongside shared spacing/sizing tokens:

```vxl
tokens {
	light {
		bg_page: #F8FAFC
		bg_card: #FFFFFF
		fg_primary: #0F172A
		bg_accent: #1D4ED8
		fg_on_accent: #FFFFFF
	}
	dark {
		bg_page: #0B0F19
		bg_card: #151B2B
		fg_primary: #F8FAFC
		bg_accent: #2563EB
		fg_on_accent: #FFFFFF
	}
	gap_md: 16px
	pad_card: 20px
}
```

### 7.2 Spatial Primitives & Compile-Time Guardrails
- **Containers**: `col`, `row`, `grid`, `box`, `stack` with explicit `bg`, `fg`, `pad`, `gap`, `w`, `h`, `layer` (`base`, `raised`, `overlay`, `toast`).
- **Interactive & Content Leaves**: `txt`, `btn`, `input`, `canvas` bound to explicit state handles and `@[dom]` callbacks.
- **Dual-Theme WCAG 2.2 AA Verification (`VXL-UI-CONTRAST`)**: Every foreground/background pair is evaluated using exact WCAG 2.2 relative luminance contrast math (`(L1 + 0.05) / (L2 + 0.05) >= 4.50:1` for normal text) across **both** `light` and `dark` token sets. Any failing pair fails compilation with exact computed contrast ratios and a suggested accessible color token patch.
- **Touch Target & Overflow Guardrails**: Interactive controls (`btn`, `input`) enforce minimum `44px` touch targets and zero horizontal overflow across all three viewports.

---

## 8. `vexild` LSP 3.17 & Custom AI-Native Methods

`vexild` is Vexil's persistent Language Server Protocol 3.17 daemon (stdio JSON-RPC 2.0 with `Content-Length` framing). It indexes every module by split content hashes (`sig_hash` for public signatures, `body_hash` for function bodies) to achieve sub-5ms incremental body re-checks without invalidating downstream dependents.

### 8.1 Standard LSP 3.17 Methods
- Lifecycle: `initialize`, `initialized`, `shutdown`, `exit`
- Document Sync: `textDocument/didOpen`, `textDocument/didChange`, `textDocument/didClose` (publishing `textDocument/publishDiagnostics`)
- Editor Intelligence: `textDocument/hover`, `textDocument/codeAction` (surfacing `verified: true` compiler patches as quick fixes)

### 8.2 Custom `vexil/*` Agent RPC Methods

| Method | Request Params | Response Payload |
| :--- | :--- | :--- |
| `vexil/oracleCheck` | `{ "uri"?: string, "text"?: string }` | Stateless or buffer-backed `vexil.oracle.v1` JSON causal error graph (`roots`, `cascades_suppressed`, 3-line `slice`, and `verified: true` byte-span `patches`). |
| `vexil/symbolGraph` | `{ "uri"?: string }` | Compact module symbol graph containing function signatures, `@[...]` effect sets, `sig_hash`/`body_hash` digests, and call edges for minimal-token agent navigation. |
| `vexil/emitHuman` | `{ "uri"?: string, "text"?: string }` | Decompiles canonical or `--wire` `.vxl` source into annotated, human-readable prose/code view for PR review. |
