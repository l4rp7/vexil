# Vexil (`.vxl`) Language Tour

**Author:** Shlok Bendkule · **Edition:** `v1.0.0`

Vexil is an AI-native systems programming language designed for **LL(1) zero-ambiguity syntax**, **token-efficient source representation**, **static effect & ownership safety**, **sub-millisecond self-repair diagnostics**, and **portable native C11 + WebAssembly/WASI compilation**.

---

## 1. Hello World & Explicit Effects

Every function with side effects declares them in `@[...]`. Pure functions omit effects and are statically enforced to perform zero I/O, filesystem, network, or clock operations.

```vexil
mod hello;

fn main() @[io] -> int {
	let who = unwrap_or(arg_get(1), "Vexil");
	println(str_concat("Hello from ", who));
	return 0;
}
```

Available effects: `io`, `fs`, `net`, `clock`, `async`, `dom`, `alloc`, `ffi`.

---

## 2. Bindings, Mutability, Control Flow & Types

Bindings are immutable by default (`let`). Reassignment requires `mut`, and move semantics use `own`. Conditional `if`/`else if`/`else` works as an expression, and loops support `for i in lo..hi`, `for item in list`, `break;`, and `continue;`.

```vexil
fn sum_positive(xs: List[float]) -> float {
	mut total = 0.0;
	for x in xs {
		if x < 0.0 {
			continue;
		}
		total = total + x;
	}
	return if total > 100.0 { 100.0 } else { total };
}
```

Primitive types: `int` (`i64`), `uint` (`u64`), `float` (`f64`), `bool`, `str`, `void`.  
Composite types: `List[T]`, `Map[K, V]`, `Option[T]`, `Result[T, E]`, `Channel[T]`, `Task[T]`, user `type` (structs) and `enum`.

---

## 3. Structs, Enums & Exhaustive Pattern Matching

```vexil
type Point {
	x: float;
	y: float;
}

enum Status {
	Ready,
	Busy,
	Failed,
}

fn describe(s: Status) -> str {
	match s {
		Status::Ready => return "ready";
		Status::Busy => return "busy";
		Status::Failed => return "failed";
	}
}
```

---

## 4. Error Handling (`Option`, `Result`, `match`, `?`)

Use `Some(v)` / `None`, `Ok(v)` / `Err(msg)`, exhaustive `match`, and postfix `?` for zero-boilerplate propagation:

```vexil
fn parse_positive(raw: str) -> Result[int, str] {
	let n = str_to_int(str_trim(raw))?;
	if n <= 0 {
		return Err("expected positive integer");
	}
	return Ok(n);
}

fn handle(raw: str) -> int {
	match parse_positive(raw) {
		Ok(v) => return v;
		Err(_) => return -1;
	}
}
```

---

## 5. Formal Contracts (`pre` / `post`) & Inline Tests

Attach static/property-verified contracts directly to pure integer functions and write inline `test` blocks:

```vexil
fn clamp_pos(x: int) -> int pre(x > 0) post(result >= 1) {
	return x;
}

test "clamp_pos preserves positive" {
	assert(clamp_pos(5) == 5);
}
```

Verify contracts with `vexil verify file.vxl` and run inline tests with `vexil test`.

---

## 6. Native C11, WebAssembly & WASI

- **Native C11:** `vexil build` / `vexil run app.vxl -- arg1 arg2` (portable C11 by default; pass `--native` for `-march=native`, or `--target c -o app.c` to inspect emitted C11).
- **Standalone WASM:** `vexil build app.vxl --target wasm -o app.wasm` (zero imports, `i64` fat-pointer strings, `f64` floats, linear-memory structs, `List[T]`, `Option[T]`, `Result[T, E]`).
- **WASI Preview 1 CLI:** `vexil build app.vxl --target wasi -o app.wasm` or `vexil run app.vxl --target wasi` (emits `_start`, `fd_write` stdout/stderr, and `proc_exit` with exact C11 parity).

---

## 7. Project Manifest (`vexil.toml`)

Inside any `vexil new my_app` directory, `vexil check`, `vexil build`, `vexil run`, `vexil test`, and `vexil verify` automatically discover `vexil.toml` without needing a file path argument.

---

## 8. Spatial UI (`vexil ui`)

Compile declarative `tokens` and `ui` blocks into deduplicated atomic CSS, reactive HTML/JS, and 3-viewport WCAG 2.2 AA layout + contrast diagnostics (`vexil ui card.vxl --diff-json`).
