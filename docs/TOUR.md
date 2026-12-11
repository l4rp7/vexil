# Vexil (`.vxl`) Language Tour

**Author:** Shlok Bendkule · **Edition:** `v1.0.0-rc1`

Vexil is an AI-native systems programming language designed for **LL(1) zero-ambiguity syntax**, **token-efficient source representation**, **static effect & ownership safety**, **sub-millisecond self-repair diagnostics**, and **portable native C11 + WebAssembly/WASI compilation**.

---

## 1. Hello World & Explicit Effects

Every function with side effects declares them in `@[...]`. Pure functions omit effects and are statically enforced to perform zero I/O, filesystem, network, or clock operations.

```vexil
@[io]
fn main() -> int {
    println("Hello from Vexil!");
    return 0;
}
```

Available effects: `io`, `fs`, `net`, `clock`, `async`, `alloc`, `ffi`.

---

## 2. Bindings, Mutability & Types

Bindings are immutable by default (`let`). Reassignment requires `mut`, and move semantics use `own`.

```vexil
fn compute(n: int) -> float {
    let base: int = 10;
    mut total = base + n;
    total = total * 2;
    let ratio: float = int_to_float(total) / 3.0;
    return ratio;
}
```

Primitive types: `int` (`i64`), `float` (`f64`), `bool`, `str`, `void`.
Composite types: `List[T]`, `Map[str, T]`, `Option[T]`, `Result[T, str]`, `Channel[T]`, `Task[T]`, user `struct` and `enum`.

---

## 3. Structs, Enums & Pattern Matching

```vexil
struct Point {
    x: float,
    y: float,
}

enum Status {
    Ok,
    Busy,
    Failed,
}

fn describe(s: Status) -> str {
    match s {
        Status::Ok => { return "ready"; },
        Status::Busy => { return "busy"; },
        _ => { return "failed"; },
    }
}
```

---

## 4. Error Handling (`Option`, `Result`, `?`)

Use `Some(v)` / `None`, `Ok(v)` / `Err(msg)`, and postfix `?` for zero-boilerplate propagation:

```vexil
fn safe_div(a: int, b: int) -> Result[int, str] {
    if b == 0 {
        return Err("division by zero");
    }
    return Ok(a / b);
}

fn pipeline(x: int) -> Result[int, str] {
    let q = safe_div(100, x)?;
    return Ok(q + 1);
}
```

---

## 5. Formal Contracts (`pre` / `post`) & Testing

Attach static/property-verified contracts directly to pure integer functions and write inline `test` blocks:

```vexil
fn clamp_pos(x: int) -> int
    pre x > 0
    post result >= 1
{
    return x;
}

test "clamp_pos preserves positive" {
    assert(clamp_pos(5) == 5);
}
```

Verify contracts with `vexil verify file.vxl` and run inline tests with `vexil test`.

---

## 6. Native C11, WebAssembly & WASI

- **Native C11:** `vexil build` / `vexil run` (portable C11 by default; pass `--native` for `-march=native`).
- **Standalone WASM:** `vexil build app.vxl --target wasm -o app.wasm` (zero imports, `i64` fat-pointer strings, `f64` floats, linear-memory structs).
- **WASI Preview 1 CLI:** `vexil build app.vxl --target wasi -o app.wasm` (emits `_start`, `fd_write` stdout/stderr, and `proc_exit`).

---

## 7. Project Manifest (`vexil.toml`)

Inside any `vexil new my_app` directory, `vexil check`, `vexil build`, `vexil run`, and `vexil test` automatically discover `vexil.toml` without needing a file path argument.

---

## 8. Spatial UI (`vexil ui`)

Compile declarative `tokens` and `ui` blocks into deduplicated atomic CSS, reactive HTML/JS, and 3-viewport WCAG 2.2 AA layout diagnostics (`vexil ui card.vxl --diff-json`).
