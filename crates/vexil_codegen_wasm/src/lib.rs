//! Direct pure-Rust WebAssembly binary emitter for Vexil (`.vxl`) — v1.0.0-rc1.
//!
//! Supports:
//! - `int` (`i64`), `float` (`f64`), `bool` (`i32`), `str` (linear-memory fat pointer
//!   `(len << 32) | ptr`), structs & nested structs (8-byte-aligned linear-memory records
//!   passed/returned as `i32` pointers), unit enums (`i32` discriminants + `match`), and `void`.
//! - Zero-import standalone `.wasm` modules for browser / Node.js V8 (`--target wasm`),
//!   with automatic linear memory + static data segment + hardened bump allocator (`__vexil_alloc`)
//!   when strings or structs are used.
//! - WASI Preview 1 (`wasi_snapshot_preview1.fd_write`, conditional `proc_exit`, exported `memory`,
//!   exported `_start`) for `@[io]` programs and `main() -> int` exit codes (`--target wasi`, or
//!   auto-selected under `--target wasm` when a module has no pure non-`main` functions).
//! - Builtins with C11 parity: `str_len`/`len`, `str_concat`, `str_eq` (and `==`/`!=`),
//!   `str_contains`, `str_slice` (O(1) zero-copy), `int_to_str` (including `i64::MIN`),
//!   `int_to_float`, `float_to_int` (saturating `i64.trunc_sat_f64_s`), `float_to_str`,
//!   `println`, `print`, `eprintln`, `eprint`, `assert` (stderr `"VEXIL ASSERTION FAILED\n"` +
//!   `proc_exit(1)` under WASI), and `exit`.
//! - Built-in pure-Rust structural binary validator (`validate_wasm_binary`) invoked automatically
//!   on every emitted module.

use std::collections::{HashMap, HashSet};
use vexil_ast::*;

/// WebAssembly emission target mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WasmTarget {
    /// Zero-import standalone WASM module for pure `int`/`float`/`bool`/`str`/struct/enum functions.
    /// Automatically falls back to WASI if no pure non-`main` functions exist and `@[io]`/`main` is present.
    Standalone,
    /// WASI Preview 1 (`wasi_snapshot_preview1`) module exporting `memory`, `_start`, and `@[io]` functions.
    Wasi,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WasmVal {
    I64,
    F64,
    I32,
    Str,         // Lowered to WASM i64 fat pointer: low 32 bits = ptr, high 32 bits = len
    Struct(u32), // Lowered to WASM i32 pointer to 8-byte-aligned linear-memory record
    Enum(u32),   // Lowered to WASM i32 discriminant (0..N-1)
    Void,
}

impl WasmVal {
    fn byte(self) -> u8 {
        match self {
            WasmVal::I64 | WasmVal::Str => 0x7e,                      // i64
            WasmVal::F64 => 0x7c,                                     // f64
            WasmVal::I32 | WasmVal::Struct(_) | WasmVal::Enum(_) => 0x7f, // i32
            WasmVal::Void => 0x40,                                    // empty block type
        }
    }
}

#[derive(Clone, Debug)]
struct FieldLayout {
    name: String,
    val: WasmVal,
    offset: u32,
}

#[derive(Clone, Debug)]
struct StructLayout {
    fields: Vec<FieldLayout>,
    total_size: u32,
}

impl StructLayout {
    fn field(&self, name: &str) -> Option<&FieldLayout> {
        self.fields.iter().find(|f| f.name == name)
    }
}

#[derive(Clone, Debug)]
struct EnumLayout {
    variants: Vec<String>,
}

impl EnumLayout {
    fn variant_index(&self, name: &str) -> Option<i32> {
        self.variants.iter().position(|v| v == name).map(|i| i as i32)
    }
}

#[derive(Default, Debug)]
struct TypeTables {
    structs: Vec<StructLayout>,
    struct_by_name: HashMap<String, u32>,
    enums: Vec<EnumLayout>,
    enum_by_name: HashMap<String, u32>,
}

impl TypeTables {
    fn build(m: &Module) -> Self {
        let mut tables = TypeTables::default();

        // 1. Register unit enums
        for ed in &m.enums {
            let id = tables.enums.len() as u32;
            tables.enum_by_name.insert(ed.name.clone(), id);
            tables.enums.push(EnumLayout {
                variants: ed.variants.clone(),
            });
        }

        // 2. Fixed-point filter of WASM-compatible structs (all fields resolve to supported WasmVals)
        let mut candidate_names: HashSet<String> =
            m.structs.iter().map(|s| s.name.clone()).collect();
        loop {
            let mut next_names: HashSet<String> = HashSet::new();
            for sd in &m.structs {
                if !candidate_names.contains(&sd.name) {
                    continue;
                }
                let ok = sd.fields.iter().all(|f| match &f.ty {
                    TypeExpr::Int | TypeExpr::Float | TypeExpr::Bool | TypeExpr::Str => true,
                    TypeExpr::Named(n, args) if args.is_empty() => {
                        candidate_names.contains(n) || tables.enum_by_name.contains_key(n)
                    }
                    _ => false,
                });
                if ok {
                    next_names.insert(sd.name.clone());
                }
            }
            if next_names.len() == candidate_names.len() {
                break;
            }
            candidate_names = next_names;
        }

        // Assign dense struct IDs in declaration order
        for sd in &m.structs {
            if candidate_names.contains(&sd.name) {
                let id = tables.struct_by_name.len() as u32;
                tables.struct_by_name.insert(sd.name.clone(), id);
            }
        }

        // Compute deterministic 8-byte-aligned slot layouts
        for sd in &m.structs {
            if !tables.struct_by_name.contains_key(&sd.name) {
                continue;
            }
            let mut fields = Vec::with_capacity(sd.fields.len());
            for (idx, f) in sd.fields.iter().enumerate() {
                let val = wasm_param_ty(&f.ty, &tables).expect("verified struct field type");
                fields.push(FieldLayout {
                    name: f.name.clone(),
                    val,
                    offset: (idx as u32) * 8,
                });
            }
            let total_size = ((fields.len() as u32) * 8).max(8);
            tables.structs.push(StructLayout { fields, total_size });
        }

        tables
    }

    fn struct_id(&self, name: &str) -> Option<u32> {
        self.struct_by_name.get(name).copied()
    }

    fn enum_id(&self, name: &str) -> Option<u32> {
        self.enum_by_name.get(name).copied()
    }

    fn lookup_enum_variant(&self, enum_name: &str, variant: &str) -> Option<(u32, i32)> {
        let eid = self.enum_id(enum_name)?;
        let tag = self.enums[eid as usize].variant_index(variant)?;
        Some((eid, tag))
    }
}

fn wasm_param_ty(ty: &TypeExpr, tables: &TypeTables) -> Option<WasmVal> {
    match ty {
        TypeExpr::Int => Some(WasmVal::I64),
        TypeExpr::Float => Some(WasmVal::F64),
        TypeExpr::Bool => Some(WasmVal::I32),
        TypeExpr::Str => Some(WasmVal::Str),
        TypeExpr::Named(name, args) if args.is_empty() => {
            if let Some(sid) = tables.struct_id(name) {
                Some(WasmVal::Struct(sid))
            } else if let Some(eid) = tables.enum_id(name) {
                Some(WasmVal::Enum(eid))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn wasm_ret_ty(ty: &TypeExpr, tables: &TypeTables) -> Option<WasmVal> {
    match ty {
        TypeExpr::Void => Some(WasmVal::Void),
        other => wasm_param_ty(other, tables),
    }
}

// ============================================================================
// LEB128 & Low-Level Encoding Helpers
// ============================================================================

fn encode_u32_leb(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn encode_i32_sleb(mut v: i32, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn encode_i64_sleb(mut v: i64, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn push_section(id: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    encode_u32_leb(payload.len() as u32, out);
    out.extend_from_slice(payload);
}

fn push_name(name: &str, out: &mut Vec<u8>) {
    encode_u32_leb(name.len() as u32, out);
    out.extend_from_slice(name.as_bytes());
}

fn emit_i32_const(v: i32, out: &mut Vec<u8>) {
    out.push(0x41);
    encode_i32_sleb(v, out);
}

fn emit_i64_const(v: i64, out: &mut Vec<u8>) {
    out.push(0x42);
    encode_i64_sleb(v, out);
}

fn emit_f64_const(v: f64, out: &mut Vec<u8>) {
    out.push(0x44);
    out.extend_from_slice(&v.to_bits().to_le_bytes());
}

fn emit_local_get(idx: u32, out: &mut Vec<u8>) {
    out.push(0x20);
    encode_u32_leb(idx, out);
}

fn emit_local_set(idx: u32, out: &mut Vec<u8>) {
    out.push(0x21);
    encode_u32_leb(idx, out);
}

fn emit_call(idx: u32, out: &mut Vec<u8>) {
    out.push(0x10);
    encode_u32_leb(idx, out);
}

fn emit_memarg(align: u32, offset: u32, out: &mut Vec<u8>) {
    encode_u32_leb(align, out);
    encode_u32_leb(offset, out);
}

fn emit_default_val(v: WasmVal, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::Str => emit_i64_const(0, out),
        WasmVal::F64 => emit_f64_const(0.0, out),
        WasmVal::I32 | WasmVal::Struct(_) | WasmVal::Enum(_) => emit_i32_const(0, out),
        WasmVal::Void => {}
    }
}

fn emit_field_load(v: WasmVal, offset: u32, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::Str => {
            out.push(0x29); // i64.load
            emit_memarg(3, offset, out);
        }
        WasmVal::F64 => {
            out.push(0x2b); // f64.load
            emit_memarg(3, offset, out);
        }
        WasmVal::I32 | WasmVal::Struct(_) | WasmVal::Enum(_) => {
            out.push(0x28); // i32.load (align=2, never 3!)
            emit_memarg(2, offset, out);
        }
        WasmVal::Void => {}
    }
}

fn emit_field_store(v: WasmVal, offset: u32, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::Str => {
            out.push(0x37); // i64.store
            emit_memarg(3, offset, out);
        }
        WasmVal::F64 => {
            out.push(0x39); // f64.store
            emit_memarg(3, offset, out);
        }
        WasmVal::I32 | WasmVal::Struct(_) | WasmVal::Enum(_) => {
            out.push(0x36); // i32.store (align=2, never 3!)
            emit_memarg(2, offset, out);
        }
        WasmVal::Void => {}
    }
}

fn pack_static_str(ptr: u32, len: u32) -> i64 {
    (((len as u64) << 32) | (ptr as u64)) as i64
}

/// Deduplicated WASM function type table.
#[derive(Default)]
struct TypeTable {
    entries: Vec<(Vec<u8>, Vec<u8>)>,
}

impl TypeTable {
    fn intern(&mut self, params: Vec<u8>, results: Vec<u8>) -> u32 {
        for (i, (p, r)) in self.entries.iter().enumerate() {
            if *p == params && *r == results {
                return i as u32;
            }
        }
        let idx = self.entries.len() as u32;
        self.entries.push((params, results));
        idx
    }

    fn encode(&self) -> Vec<u8> {
        let mut sec = Vec::new();
        encode_u32_leb(self.entries.len() as u32, &mut sec);
        for (p, r) in &self.entries {
            sec.push(0x60);
            encode_u32_leb(p.len() as u32, &mut sec);
            sec.extend_from_slice(p);
            encode_u32_leb(r.len() as u32, &mut sec);
            sec.extend_from_slice(r);
        }
        sec
    }
}

/// Static linear-memory string interner.
/// Layout:
/// - `0..16`: WASI iovec (`0..8`: iov[0], `8..16`: iov[1])
/// - `16..20`: WASI `nwritten` (`u32`)
/// - `20..32`: reserved padding
/// - `32..64`: reverse decimal formatting scratchpad (`int_to_str` / `float_to_str` integer digits)
/// - `64..128`: `float_to_str` full output scratchpad
/// - `128`: static `"\n"` byte (`NEWLINE_ADDR = 128`)
/// - `129..`: deduplicated UTF-8 string literals
struct StringPool {
    bytes: Vec<u8>,
    offsets: HashMap<String, (u32, u32)>,
}

const STATIC_DATA_BASE: u32 = 128;
const NEWLINE_ADDR: u32 = STATIC_DATA_BASE;
const ASSERT_FAIL_MSG: &str = "VEXIL ASSERTION FAILED\n";

impl StringPool {
    fn new() -> Self {
        Self {
            bytes: vec![b'\n'],
            offsets: HashMap::new(),
        }
    }

    fn intern(&mut self, s: &str) -> (u32, u32) {
        if let Some(&entry) = self.offsets.get(s) {
            return entry;
        }
        let ptr = STATIC_DATA_BASE + self.bytes.len() as u32;
        let len = s.len() as u32;
        self.bytes.extend_from_slice(s.as_bytes());
        self.offsets.insert(s.to_string(), (ptr, len));
        (ptr, len)
    }

    fn get(&self, s: &str) -> Option<(u32, u32)> {
        self.offsets.get(s).copied()
    }

    fn heap_base(&self) -> Result<u32, String> {
        let end = (STATIC_DATA_BASE as u64)
            .checked_add(self.bytes.len() as u64)
            .ok_or_else(|| "static data segment exceeds 32-bit linear memory".to_string())?;
        let aligned = (end + 7) & !7;
        let aligned = aligned.max(128);
        if aligned > (u32::MAX as u64) {
            return Err("static data segment exceeds 32-bit linear memory".to_string());
        }
        Ok(aligned as u32)
    }
}

#[derive(Default)]
struct HelperNeeds {
    uses_strings: bool,
    uses_structs: bool,
    needs_memory: bool,
    needs_fd_write: bool,
    needs_proc_exit: bool,
    need_alloc: bool,
    need_str_concat: bool,
    need_str_eq: bool,
    need_str_contains: bool,
    need_str_slice: bool,
    need_int_to_str: bool,
    need_float_to_str: bool,
    need_write_fd: bool,
    need_print_int: bool,
    need_assert_fail: bool,
}

impl HelperNeeds {
    fn finalize(&mut self, force_memory: bool, pool: &mut StringPool) {
        if self.need_assert_fail {
            pool.intern(ASSERT_FAIL_MSG);
            self.need_write_fd = true;
            self.needs_proc_exit = true;
            self.needs_memory = true;
        }
        if self.need_print_int {
            self.need_int_to_str = true;
            self.need_write_fd = true;
        }
        if self.need_write_fd {
            self.needs_fd_write = true;
            self.needs_memory = true;
        }
        if self.need_float_to_str {
            pool.intern("nan");
            pool.intern("inf");
            pool.intern("-inf");
            pool.intern("0");
            pool.intern("-0");
            self.need_alloc = true;
            self.needs_memory = true;
        }
        if self.need_int_to_str || self.need_str_concat {
            self.need_alloc = true;
            self.needs_memory = true;
        }
        if self.need_str_eq || self.need_str_contains || self.need_str_slice {
            self.needs_memory = true;
        }
        if self.uses_strings || self.uses_structs {
            self.needs_memory = true;
            self.need_alloc = true;
        }
        if force_memory {
            self.needs_memory = true;
        }
    }
}

#[derive(Default)]
struct HelperIndices {
    fd_write: Option<u32>,
    proc_exit: Option<u32>,
    alloc: Option<u32>,
    str_concat: Option<u32>,
    str_eq: Option<u32>,
    str_contains: Option<u32>,
    str_slice: Option<u32>,
    int_to_str: Option<u32>,
    float_to_str: Option<u32>,
    write_fd: Option<u32>,
    print_int: Option<u32>,
    assert_fail: Option<u32>,
}

// ============================================================================
// Lexical Type Environment & Type Inference
// ============================================================================

struct ScopeTypes {
    scopes: Vec<HashMap<String, WasmVal>>,
}

impl ScopeTypes {
    fn new() -> Self {
        Self {
            scopes: vec![HashMap::new()],
        }
    }

    fn push(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn bind(&mut self, name: String, val: WasmVal) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, val);
        }
    }

    fn get(&self, name: &str) -> Option<WasmVal> {
        for scope in self.scopes.iter().rev() {
            if let Some(&ty) = scope.get(name) {
                return Some(ty);
            }
        }
        None
    }
}

fn builtin_ret_ty(callee: &str) -> Option<WasmVal> {
    match callee {
        "str_len" | "len" | "float_to_int" => Some(WasmVal::I64),
        "int_to_float" => Some(WasmVal::F64),
        "str_concat" | "str_slice" | "int_to_str" | "float_to_str" => Some(WasmVal::Str),
        "str_eq" | "str_contains" => Some(WasmVal::I32),
        "println" | "print" | "eprintln" | "eprint" | "assert" | "exit" => Some(WasmVal::Void),
        _ => None,
    }
}

fn infer_expr_val(
    e: &Expr,
    scopes: &ScopeTypes,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
) -> Option<WasmVal> {
    match &e.kind {
        ExprKind::Int(_) => Some(WasmVal::I64),
        ExprKind::Float(_) => Some(WasmVal::F64),
        ExprKind::Bool(_) => Some(WasmVal::I32),
        ExprKind::Str(_) => Some(WasmVal::Str),
        ExprKind::Var(n) => scopes.get(n),
        ExprKind::EnumVariant { enum_name, variant } => {
            tables.lookup_enum_variant(enum_name, variant).map(|(eid, _)| WasmVal::Enum(eid))
        }
        ExprKind::StructInit { ty_name, .. } => tables.struct_id(ty_name).map(WasmVal::Struct),
        ExprKind::Field { target, field } => {
            let tval = infer_expr_val(target, scopes, fn_ret_tys, tables)?;
            match tval {
                WasmVal::Struct(sid) => tables.structs[sid as usize].field(field).map(|f| f.val),
                _ => None,
            }
        }
        ExprKind::Unary { op: UnOp::Not, .. } => Some(WasmVal::I32),
        ExprKind::Unary { op: UnOp::Neg, expr } => infer_expr_val(expr, scopes, fn_ret_tys, tables),
        ExprKind::Binary { op, lhs, .. } => match op {
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::Le
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Some(WasmVal::I32),
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                infer_expr_val(lhs, scopes, fn_ret_tys, tables)
            }
        },
        ExprKind::Call { callee, .. } => {
            if let Some(b) = builtin_ret_ty(callee) {
                Some(b)
            } else {
                fn_ret_tys.get(callee.as_str()).copied()
            }
        }
        _ => None,
    }
}

fn expr_supported(
    e: &Expr,
    scopes: &ScopeTypes,
    allowed_fns: &HashSet<&str>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    allow_io: bool,
) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => true,
        ExprKind::Var(n) => scopes.get(n).is_some(),
        ExprKind::EnumVariant { enum_name, variant } => {
            tables.lookup_enum_variant(enum_name, variant).is_some()
        }
        ExprKind::StructInit { ty_name, fields } => {
            let sid = match tables.struct_id(ty_name) {
                Some(id) => id,
                None => return false,
            };
            let layout = &tables.structs[sid as usize];
            fields.iter().all(|(fname, fexpr)| {
                layout.field(fname).is_some()
                    && expr_supported(fexpr, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
            })
        }
        ExprKind::Field { target, field } => {
            if !expr_supported(target, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                return false;
            }
            match infer_expr_val(target, scopes, fn_ret_tys, tables) {
                Some(WasmVal::Struct(sid)) => tables.structs[sid as usize].field(field).is_some(),
                _ => false,
            }
        }
        ExprKind::Unary { op, expr } => {
            if !expr_supported(expr, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                return false;
            }
            match (op, infer_expr_val(expr, scopes, fn_ret_tys, tables)) {
                (UnOp::Neg, Some(WasmVal::I64) | Some(WasmVal::F64)) => true,
                (UnOp::Not, Some(WasmVal::I32)) => true,
                _ => false,
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            if !expr_supported(lhs, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
                || !expr_supported(rhs, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
            {
                return false;
            }
            let lt = match infer_expr_val(lhs, scopes, fn_ret_tys, tables) {
                Some(v) => v,
                None => return false,
            };
            let rt = match infer_expr_val(rhs, scopes, fn_ret_tys, tables) {
                Some(v) => v,
                None => return false,
            };
            if lt != rt {
                return false;
            }
            match (op, lt) {
                (
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod,
                    WasmVal::I64,
                ) => true,
                (
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge,
                    WasmVal::I64 | WasmVal::F64,
                ) => true,
                (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, WasmVal::F64) => true,
                (BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or, WasmVal::I32) => true,
                (BinOp::Eq | BinOp::Ne, WasmVal::Str | WasmVal::Enum(_)) => true,
                _ => false,
            }
        }
        ExprKind::Call { callee, args } => {
            if !args
                .iter()
                .all(|a| expr_supported(a, scopes, allowed_fns, fn_ret_tys, tables, allow_io))
            {
                return false;
            }
            match callee.as_str() {
                "str_len" | "len" => {
                    args.len() == 1
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables)
                            == Some(WasmVal::Str)
                }
                "str_concat" | "str_eq" | "str_contains" => args.len() == 2,
                "str_slice" => args.len() == 3,
                "int_to_str" | "int_to_float" | "float_to_int" | "float_to_str" | "assert" => {
                    args.len() == 1
                }
                "println" | "eprintln" => allow_io && args.len() == 1,
                "print" | "eprint" => {
                    allow_io
                        && args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::Str | WasmVal::I64 | WasmVal::F64)
                        )
                }
                "exit" => allow_io && args.len() == 1,
                other => allowed_fns.contains(other),
            }
        }
        _ => false,
    }
}

fn stmts_supported(
    stmts: &[Stmt],
    scopes: &mut ScopeTypes,
    allowed_fns: &HashSet<&str>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    allow_io: bool,
) -> bool {
    for st in stmts {
        let ok = match st {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if !expr_supported(value, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                    false
                } else {
                    let vty = match ty {
                        Some(t) => wasm_param_ty(t, tables),
                        None => infer_expr_val(value, scopes, fn_ret_tys, tables),
                    };
                    match vty {
                        Some(v) if v != WasmVal::Void => {
                            scopes.bind(name.clone(), v);
                            true
                        }
                        _ => false,
                    }
                }
            }
            Stmt::Assign { name, value, .. } => {
                scopes.get(name).is_some()
                    && expr_supported(value, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
            }
            Stmt::Guard {
                cond, else_stmt, ..
            } => {
                if !expr_supported(cond, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                    false
                } else {
                    scopes.push();
                    let r = stmts_supported(
                        std::slice::from_ref(else_stmt.as_ref()),
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        allow_io,
                    );
                    scopes.pop();
                    r
                }
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                if !expr_supported(cond, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                    false
                } else {
                    scopes.push();
                    let t_ok =
                        stmts_supported(then_body, scopes, allowed_fns, fn_ret_tys, tables, allow_io);
                    scopes.pop();
                    scopes.push();
                    let e_ok =
                        stmts_supported(else_body, scopes, allowed_fns, fn_ret_tys, tables, allow_io);
                    scopes.pop();
                    t_ok && e_ok
                }
            }
            Stmt::While { cond, body, .. } => {
                if !expr_supported(cond, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                    false
                } else {
                    scopes.push();
                    let b_ok =
                        stmts_supported(body, scopes, allowed_fns, fn_ret_tys, tables, allow_io);
                    scopes.pop();
                    b_ok
                }
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                if !expr_supported(start, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
                    || !expr_supported(end, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
                {
                    false
                } else {
                    scopes.push();
                    scopes.bind(var.clone(), WasmVal::I64);
                    let b_ok =
                        stmts_supported(body, scopes, allowed_fns, fn_ret_tys, tables, allow_io);
                    scopes.pop();
                    b_ok
                }
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                if !expr_supported(scrutinee, scopes, allowed_fns, fn_ret_tys, tables, allow_io) {
                    false
                } else if let Some(WasmVal::Enum(eid)) =
                    infer_expr_val(scrutinee, scopes, fn_ret_tys, tables)
                {
                    let mut all_ok = true;
                    for arm in arms {
                        let pat_ok = match &arm.pattern {
                            MatchPattern::Wildcard => true,
                            MatchPattern::EnumVariant { enum_name, variant } => {
                                matches!(
                                    tables.lookup_enum_variant(enum_name, variant),
                                    Some((peid, _)) if peid == eid
                                )
                            }
                        };
                        if !pat_ok {
                            all_ok = false;
                            break;
                        }
                        scopes.push();
                        let b_ok = stmts_supported(
                            &arm.body,
                            scopes,
                            allowed_fns,
                            fn_ret_tys,
                            tables,
                            allow_io,
                        );
                        scopes.pop();
                        if !b_ok {
                            all_ok = false;
                            break;
                        }
                    }
                    all_ok
                } else {
                    false
                }
            }
            Stmt::Return { value, .. } => value.as_ref().map_or(true, |v| {
                expr_supported(v, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
            }),
            Stmt::ExprStmt { expr, .. } => {
                expr_supported(expr, scopes, allowed_fns, fn_ret_tys, tables, allow_io)
            }
            Stmt::Fail { .. } => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn select_functions<'a>(
    m: &'a Module,
    tables: &TypeTables,
    target: WasmTarget,
) -> Vec<&'a FnDecl> {
    let allow_io = target == WasmTarget::Wasi;
    let mut candidates: Vec<&'a FnDecl> = m
        .functions
        .iter()
        .filter(|f| {
            let eff_ok = if allow_io {
                f.effects.iter().all(|e| e == "io")
            } else {
                f.effects.is_empty() && f.name != "main"
            };
            eff_ok
                && wasm_ret_ty(&f.ret_ty, tables).is_some()
                && f.params.iter().all(|p| wasm_param_ty(&p.ty, tables).is_some())
        })
        .collect();

    loop {
        let allowed: HashSet<&str> = candidates.iter().map(|f| f.name.as_str()).collect();
        let fn_ret_tys: HashMap<&str, WasmVal> = candidates
            .iter()
            .map(|f| (f.name.as_str(), wasm_ret_ty(&f.ret_ty, tables).unwrap()))
            .collect();
        let next: Vec<&'a FnDecl> = candidates
            .iter()
            .copied()
            .filter(|f| {
                let mut scopes = ScopeTypes::new();
                for p in &f.params {
                    scopes.bind(p.name.clone(), wasm_param_ty(&p.ty, tables).unwrap());
                }
                stmts_supported(&f.body, &mut scopes, &allowed, &fn_ret_tys, tables, allow_io)
            })
            .collect();
        if next.len() == candidates.len() {
            return next;
        }
        candidates = next;
    }
}

// ============================================================================
// Helper & Static Pool Scanning
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn scan_expr_needs(
    e: &Expr,
    scopes: &ScopeTypes,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    effective_target: WasmTarget,
    pool: &mut StringPool,
    needs: &mut HelperNeeds,
) {
    match &e.kind {
        ExprKind::Str(s) => {
            needs.uses_strings = true;
            pool.intern(s);
        }
        ExprKind::StructInit { fields, .. } => {
            needs.uses_structs = true;
            for (_, fexpr) in fields {
                scan_expr_needs(
                    fexpr,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
            }
        }
        ExprKind::Field { target, .. } => {
            needs.uses_structs = true;
            scan_expr_needs(
                target,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
        }
        ExprKind::Unary { expr, .. } => {
            scan_expr_needs(
                expr,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
        }
        ExprKind::Binary { op, lhs, rhs } => {
            scan_expr_needs(lhs, scopes, fn_ret_tys, tables, effective_target, pool, needs);
            scan_expr_needs(rhs, scopes, fn_ret_tys, tables, effective_target, pool, needs);
            if matches!(op, BinOp::Eq | BinOp::Ne)
                && infer_expr_val(lhs, scopes, fn_ret_tys, tables) == Some(WasmVal::Str)
            {
                needs.uses_strings = true;
                needs.need_str_eq = true;
            }
        }
        ExprKind::Call { callee, args } => {
            for a in args {
                scan_expr_needs(a, scopes, fn_ret_tys, tables, effective_target, pool, needs);
            }
            match callee.as_str() {
                "str_len" | "len" => {
                    needs.uses_strings = true;
                }
                "str_concat" => {
                    needs.uses_strings = true;
                    needs.need_str_concat = true;
                }
                "str_eq" => {
                    needs.uses_strings = true;
                    needs.need_str_eq = true;
                }
                "str_contains" => {
                    needs.uses_strings = true;
                    needs.need_str_contains = true;
                }
                "str_slice" => {
                    needs.uses_strings = true;
                    needs.need_str_slice = true;
                }
                "int_to_str" => {
                    needs.uses_strings = true;
                    needs.need_int_to_str = true;
                }
                "float_to_str" => {
                    needs.uses_strings = true;
                    needs.need_float_to_str = true;
                }
                "println" | "eprintln" => {
                    needs.uses_strings = true;
                    needs.need_write_fd = true;
                }
                "eprint" => {
                    needs.need_write_fd = true;
                    match infer_expr_val(&args[0], scopes, fn_ret_tys, tables) {
                        Some(WasmVal::I64) => {
                            needs.need_int_to_str = true;
                        }
                        Some(WasmVal::F64) => {
                            needs.need_float_to_str = true;
                        }
                        _ => {
                            needs.uses_strings = true;
                        }
                    }
                }
                "print" => match infer_expr_val(&args[0], scopes, fn_ret_tys, tables) {
                    Some(WasmVal::F64) => {
                        needs.need_float_to_str = true;
                        needs.need_write_fd = true;
                    }
                    Some(WasmVal::Str) => {
                        needs.uses_strings = true;
                        needs.need_write_fd = true;
                    }
                    _ => {
                        needs.need_print_int = true;
                    }
                },
                "assert" => {
                    if effective_target == WasmTarget::Wasi {
                        needs.need_assert_fail = true;
                    }
                }
                "exit" => {
                    needs.needs_proc_exit = true;
                }
                _ => {}
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_stmts_needs(
    stmts: &[Stmt],
    scopes: &mut ScopeTypes,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    effective_target: WasmTarget,
    pool: &mut StringPool,
    needs: &mut HelperNeeds,
) {
    for st in stmts {
        match st {
            Stmt::Let {
                name, ty, value, ..
            } => {
                scan_expr_needs(
                    value,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                let vty = ty
                    .as_ref()
                    .and_then(|t| wasm_param_ty(t, tables))
                    .or_else(|| infer_expr_val(value, scopes, fn_ret_tys, tables))
                    .unwrap_or(WasmVal::I64);
                match vty {
                    WasmVal::Str => needs.uses_strings = true,
                    WasmVal::Struct(_) => needs.uses_structs = true,
                    _ => {}
                }
                scopes.bind(name.clone(), vty);
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                scan_expr_needs(
                    value,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
            }
            Stmt::Guard {
                cond, else_stmt, ..
            } => {
                scan_expr_needs(
                    cond,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.push();
                scan_stmts_needs(
                    std::slice::from_ref(else_stmt.as_ref()),
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.pop();
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                scan_expr_needs(
                    cond,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.push();
                scan_stmts_needs(
                    then_body,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.pop();
                scopes.push();
                scan_stmts_needs(
                    else_body,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.pop();
            }
            Stmt::While { cond, body, .. } => {
                scan_expr_needs(
                    cond,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.push();
                scan_stmts_needs(
                    body,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.pop();
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                scan_expr_needs(
                    start,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scan_expr_needs(
                    end,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.push();
                scopes.bind(var.clone(), WasmVal::I64);
                scan_stmts_needs(
                    body,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                scopes.pop();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                scan_expr_needs(
                    scrutinee,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                for arm in arms {
                    scopes.push();
                    scan_stmts_needs(
                        &arm.body,
                        scopes,
                        fn_ret_tys,
                        tables,
                        effective_target,
                        pool,
                        needs,
                    );
                    scopes.pop();
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                scan_expr_needs(
                    v,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
            }
            _ => {}
        }
    }
}

// ============================================================================
// Top-Level Emission API
// ============================================================================

/// Emit a standalone `.wasm` binary (pure `int`/`float`/`bool`/`str`/struct/enum subset with zero
/// imports; automatically falls back to WASI Preview 1 if the module has only `@[io]` / `main` functions).
pub fn emit_wasm(m: &Module) -> Result<Vec<u8>, String> {
    emit_wasm_with_target(m, WasmTarget::Standalone)
}

/// Emit a WASI Preview 1 (`.wasm`) binary with linear memory, `wasi_snapshot_preview1` imports, and `_start`.
pub fn emit_wasm_wasi(m: &Module) -> Result<Vec<u8>, String> {
    emit_wasm_with_target(m, WasmTarget::Wasi)
}

/// Emit a `.wasm` binary for the specified `WasmTarget`, running strict binary validation before returning.
pub fn emit_wasm_with_target(m: &Module, requested: WasmTarget) -> Result<Vec<u8>, String> {
    let tables = TypeTables::build(m);
    let mut effective_target = requested;
    let mut fns = select_functions(m, &tables, effective_target);
    if fns.is_empty() && effective_target == WasmTarget::Standalone {
        let wasi_fns = select_functions(m, &tables, WasmTarget::Wasi);
        if !wasi_fns.is_empty() {
            effective_target = WasmTarget::Wasi;
            fns = wasi_fns;
        }
    }
    if fns.is_empty() {
        return Err(
            "no WASM-compatible (`int`/`float`/`bool`/`str`/struct/enum/`@[io]`) functions found"
                .into(),
        );
    }

    let fn_ret_tys: HashMap<&str, WasmVal> = fns
        .iter()
        .map(|f| (f.name.as_str(), wasm_ret_ty(&f.ret_ty, &tables).unwrap()))
        .collect();

    // Determine whether we need a synthetic `_start` wrapper for `fn main() -> int`
    let mut main_is_void = false;
    let mut main_is_int = false;
    for f in &fns {
        if f.name == "main" && f.params.is_empty() {
            match f.ret_ty {
                TypeExpr::Void => main_is_void = true,
                TypeExpr::Int => main_is_int = true,
                _ => {}
            }
        }
    }

    // First pass: scan static string literals and runtime helper needs
    let mut pool = StringPool::new();
    let mut needs = HelperNeeds::default();
    if effective_target == WasmTarget::Wasi && main_is_int {
        needs.needs_proc_exit = true;
    }

    for f in &fns {
        let rty = wasm_ret_ty(&f.ret_ty, &tables).unwrap();
        match rty {
            WasmVal::Str => needs.uses_strings = true,
            WasmVal::Struct(_) => needs.uses_structs = true,
            _ => {}
        }
        let mut scopes = ScopeTypes::new();
        for p in &f.params {
            let pty = wasm_param_ty(&p.ty, &tables).unwrap();
            match pty {
                WasmVal::Str => needs.uses_strings = true,
                WasmVal::Struct(_) => needs.uses_structs = true,
                _ => {}
            }
            scopes.bind(p.name.clone(), pty);
        }
        scan_stmts_needs(
            &f.body,
            &mut scopes,
            &fn_ret_tys,
            &tables,
            effective_target,
            &mut pool,
            &mut needs,
        );
    }

    needs.finalize(effective_target == WasmTarget::Wasi, &mut pool);

    // Build deduplicated type table and assign function indices:
    // [imported fd_write?, imported proc_exit?] -> [runtime helpers...] -> [user functions...] -> [synthetic _start?]
    let mut types = TypeTable::default();
    let mut helpers = HelperIndices::default();
    let mut next_fn_idx: u32 = 0;

    // Section 2: Import (canonical order: fd_write, then proc_exit)
    let mut import_sec = Vec::new();
    let import_count = (needs.needs_fd_write as u32) + (needs.needs_proc_exit as u32);
    if import_count > 0 {
        encode_u32_leb(import_count, &mut import_sec);
        if needs.needs_fd_write {
            let ty_fd_write = types.intern(vec![0x7f, 0x7f, 0x7f, 0x7f], vec![0x7f]);
            helpers.fd_write = Some(next_fn_idx);
            next_fn_idx += 1;

            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("fd_write", &mut import_sec);
            import_sec.push(0x00); // func import
            encode_u32_leb(ty_fd_write, &mut import_sec);
        }
        if needs.needs_proc_exit {
            let ty_proc_exit = types.intern(vec![0x7f], vec![]);
            helpers.proc_exit = Some(next_fn_idx);
            next_fn_idx += 1;

            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("proc_exit", &mut import_sec);
            import_sec.push(0x00); // func import
            encode_u32_leb(ty_proc_exit, &mut import_sec);
        }
    }

    let mut defined_type_indices: Vec<u32> = Vec::new();
    let mut defined_bodies: Vec<Vec<u8>> = Vec::new();

    // Reserve indices for needed runtime helpers first so helpers can call each other
    let mut helper_plan: Vec<(&'static str, u32)> = Vec::new();
    if needs.need_alloc {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.alloc = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("alloc", ty));
    }
    if needs.need_str_concat {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7e]);
        helpers.str_concat = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_concat", ty));
    }
    if needs.need_str_eq {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7f]);
        helpers.str_eq = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_eq", ty));
    }
    if needs.need_str_contains {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7f]);
        helpers.str_contains = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_contains", ty));
    }
    if needs.need_str_slice {
        let ty = types.intern(vec![0x7e, 0x7e, 0x7e], vec![0x7e]);
        helpers.str_slice = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_slice", ty));
    }
    if needs.need_int_to_str {
        let ty = types.intern(vec![0x7e], vec![0x7e]);
        helpers.int_to_str = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("int_to_str", ty));
    }
    if needs.need_float_to_str {
        let ty = types.intern(vec![0x7c], vec![0x7e]);
        helpers.float_to_str = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("float_to_str", ty));
    }
    if needs.need_write_fd {
        let ty = types.intern(vec![0x7f, 0x7e, 0x7f], vec![]);
        helpers.write_fd = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("write_fd", ty));
    }
    if needs.need_print_int {
        let ty = types.intern(vec![0x7e], vec![]);
        helpers.print_int = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("print_int", ty));
    }
    if needs.need_assert_fail {
        let ty = types.intern(vec![], vec![]);
        helpers.assert_fail = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("assert_fail", ty));
    }

    // Emit runtime helper bodies
    for (name, ty_idx) in helper_plan {
        defined_type_indices.push(ty_idx);
        let body = match name {
            "alloc" => build_helper_alloc(),
            "str_concat" => build_helper_str_concat(helpers.alloc.unwrap()),
            "str_eq" => build_helper_str_eq(),
            "str_contains" => build_helper_str_contains(),
            "str_slice" => build_helper_str_slice(),
            "int_to_str" => build_helper_int_to_str(helpers.alloc.unwrap()),
            "float_to_str" => build_helper_float_to_str(helpers.alloc.unwrap(), &pool),
            "write_fd" => build_helper_write_fd(helpers.fd_write.unwrap()),
            "print_int" => {
                build_helper_print_int(helpers.int_to_str.unwrap(), helpers.write_fd.unwrap())
            }
            "assert_fail" => build_helper_assert_fail(
                helpers.write_fd.unwrap(),
                helpers.proc_exit.unwrap(),
                &pool,
            ),
            _ => unreachable!(),
        };
        defined_bodies.push(body);
    }

    // Assign user function indices
    let mut fn_indices: HashMap<&str, u32> = HashMap::new();
    let mut main_fn_idx: Option<u32> = None;
    for f in &fns {
        let fidx = next_fn_idx;
        next_fn_idx += 1;
        fn_indices.insert(f.name.as_str(), fidx);
        if f.name == "main" && f.params.is_empty() && (main_is_void || main_is_int) {
            main_fn_idx = Some(fidx);
        }
        let p_bytes: Vec<u8> = f
            .params
            .iter()
            .map(|p| wasm_param_ty(&p.ty, &tables).unwrap().byte())
            .collect();
        let ret = wasm_ret_ty(&f.ret_ty, &tables).unwrap();
        let r_bytes: Vec<u8> = if ret == WasmVal::Void {
            vec![]
        } else {
            vec![ret.byte()]
        };
        let ty_idx = types.intern(p_bytes, r_bytes);
        defined_type_indices.push(ty_idx);
    }

    // Emit user function bodies using single-pass lexical scoped emitter + RLE local declarations
    for f in &fns {
        let ret_val = wasm_ret_ty(&f.ret_ty, &tables).unwrap();
        let mut fe = FuncEmitter::new(&f.params, &tables);
        fe.emit_stmts(
            &f.body,
            &fn_indices,
            &fn_ret_tys,
            &tables,
            &helpers,
            &pool,
            ret_val,
        )?;
        emit_default_val(ret_val, &mut fe.ops);
        fe.ops.push(0x0b); // end func
        defined_bodies.push(fe.finish_body());
    }

    // Synthesize `_start` wrapper for `fn main() -> int` under WASI
    let mut start_export_idx: Option<u32> = None;
    if effective_target == WasmTarget::Wasi {
        if let Some(midx) = main_fn_idx {
            if main_is_void {
                start_export_idx = Some(midx);
            } else if main_is_int {
                let start_idx = next_fn_idx;
                let ty_void_void = types.intern(vec![], vec![]);
                defined_type_indices.push(ty_void_void);

                let mut body = Vec::new();
                encode_u32_leb(0, &mut body); // 0 extra locals
                emit_call(midx, &mut body);
                body.push(0xa7); // i32.wrap_i64
                emit_call(helpers.proc_exit.unwrap(), &mut body);
                body.push(0x0b); // end
                defined_bodies.push(body);

                start_export_idx = Some(start_idx);
            }
        }
    }

    // Assemble WASM binary sections in canonical ID order:
    // 1 (Type), 2 (Import?), 3 (Function), 5 (Memory?), 6 (Global?), 7 (Export), 10 (Code), 11 (Data?)
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

    // Section 1: Type
    push_section(1, &types.encode(), &mut wasm);

    // Section 2: Import (optional WASI imports)
    if !import_sec.is_empty() {
        push_section(2, &import_sec, &mut wasm);
    }

    // Section 3: Function
    let mut func_sec = Vec::new();
    encode_u32_leb(defined_type_indices.len() as u32, &mut func_sec);
    for &ti in &defined_type_indices {
        encode_u32_leb(ti, &mut func_sec);
    }
    push_section(3, &func_sec, &mut wasm);

    // Section 5: Memory & Section 6: Global (__heap_ptr)
    if needs.needs_memory {
        let heap_base = pool.heap_base()?;
        let initial_pages_u64 = (((heap_base as u64) + 65535) / 65536).max(1);
        if initial_pages_u64 > 65536 {
            return Err(format!(
                "static data requires {} WASM pages, exceeding 65536-page 4 GiB limit",
                initial_pages_u64
            ));
        }
        let initial_pages = initial_pages_u64 as u32;

        let mut mem_sec = Vec::new();
        encode_u32_leb(1, &mut mem_sec);
        mem_sec.push(0x00); // min only
        encode_u32_leb(initial_pages, &mut mem_sec);
        push_section(5, &mem_sec, &mut wasm);

        let mut glob_sec = Vec::new();
        encode_u32_leb(1, &mut glob_sec);
        glob_sec.push(0x7f); // i32
        glob_sec.push(0x01); // mutable
        emit_i32_const(heap_base as i32, &mut glob_sec);
        glob_sec.push(0x0b); // end init expr
        push_section(6, &glob_sec, &mut wasm);
    }

    // Section 7: Export (with duplicate export guard)
    let mut exports: Vec<(&str, u8, u32)> = Vec::new();
    let mut seen_exports: HashSet<&str> = HashSet::new();
    if needs.needs_memory && seen_exports.insert("memory") {
        exports.push(("memory", 0x02, 0));
    }
    if let Some(alloc_idx) = helpers.alloc {
        if seen_exports.insert("__vexil_alloc") {
            exports.push(("__vexil_alloc", 0x00, alloc_idx));
        }
    }
    if let Some(start_idx) = start_export_idx {
        if seen_exports.insert("_start") {
            exports.push(("_start", 0x00, start_idx));
        }
    }
    for f in &fns {
        if seen_exports.insert(f.name.as_str()) {
            exports.push((f.name.as_str(), 0x00, fn_indices[f.name.as_str()]));
        }
    }
    let mut exp_sec = Vec::new();
    encode_u32_leb(exports.len() as u32, &mut exp_sec);
    for (name, kind, idx) in exports {
        push_name(name, &mut exp_sec);
        exp_sec.push(kind);
        encode_u32_leb(idx, &mut exp_sec);
    }
    push_section(7, &exp_sec, &mut wasm);

    // Section 10: Code
    let mut code_sec = Vec::new();
    encode_u32_leb(defined_bodies.len() as u32, &mut code_sec);
    for body in &defined_bodies {
        encode_u32_leb(body.len() as u32, &mut code_sec);
        code_sec.extend_from_slice(body);
    }
    push_section(10, &code_sec, &mut wasm);

    // Section 11: Data (static newline + interned UTF-8 literals at offset 128)
    if needs.needs_memory && !pool.bytes.is_empty() {
        let mut data_sec = Vec::new();
        encode_u32_leb(1, &mut data_sec); // 1 active data segment
        data_sec.push(0x00); // memory index 0
        emit_i32_const(STATIC_DATA_BASE as i32, &mut data_sec);
        data_sec.push(0x0b); // end offset expr
        encode_u32_leb(pool.bytes.len() as u32, &mut data_sec);
        data_sec.extend_from_slice(&pool.bytes);
        push_section(11, &data_sec, &mut wasm);
    }

    validate_wasm_binary(&wasm)?;
    Ok(wasm)
}

// ============================================================================
// Pure-WASM Runtime Helpers (bump allocator, strings, floats, WASI I/O)
// ============================================================================

/// Hardened `__vexil_alloc(size: i32) -> i32`:
/// 8-byte aligned bump allocator with negative-size guard, 32-bit wrap checks,
/// and 64-bit page-byte comparison before `memory.grow`.
fn build_helper_alloc() -> Vec<u8> {
    // param 0: size (i32)
    // locals:
    //   1=aligned(i32), 2=ptr(i32), 3=next(i32), 4=pages(i32)
    //   5=next64(i64), 6=mem64(i64)
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(4, &mut b);
    b.push(0x7f); // locals 1..=4: i32
    encode_u32_leb(2, &mut b);
    b.push(0x7e); // locals 5..=6: i64

    // if size <s 0 { unreachable }
    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x48); // i32.lt_s
    b.push(0x04);
    b.push(0x40);
    b.push(0x00); // unreachable
    b.push(0x0b);

    // aligned = (size + 7) & -8
    emit_local_get(0, &mut b);
    emit_i32_const(7, &mut b);
    b.push(0x6a); // i32.add
    emit_i32_const(-8, &mut b);
    b.push(0x71); // i32.and
    emit_local_set(1, &mut b);

    // if aligned <u size { unreachable } (32-bit wrap guard)
    emit_local_get(1, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x49); // i32.lt_u
    b.push(0x04);
    b.push(0x40);
    b.push(0x00);
    b.push(0x0b);

    // ptr = global.get 0; next = ptr + aligned
    b.push(0x23);
    encode_u32_leb(0, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(2, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x6a); // i32.add
    emit_local_set(3, &mut b);

    // if next <u ptr { unreachable } (32-bit wrap guard)
    emit_local_get(3, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x49); // i32.lt_u
    b.push(0x04);
    b.push(0x40);
    b.push(0x00);
    b.push(0x0b);

    // next64 = i64.extend_i32_u(next)
    emit_local_get(3, &mut b);
    b.push(0xad); // i64.extend_i32_u
    emit_local_set(5, &mut b);

    // mem64 = i64.extend_i32_u(memory.size(0)) << 16
    b.push(0x3f);
    b.push(0x00);
    b.push(0xad); // i64.extend_i32_u
    emit_i64_const(16, &mut b);
    b.push(0x86); // i64.shl
    emit_local_set(6, &mut b);

    // if next64 >u mem64 { grow }
    emit_local_get(5, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x56); // i64.gt_u
    b.push(0x04);
    b.push(0x40);
    // pages = i32.wrap_i64(((next64 - mem64) + 65535) >>u 16)
    emit_local_get(5, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x7d); // i64.sub
    emit_i64_const(65535, &mut b);
    b.push(0x7c); // i64.add
    emit_i64_const(16, &mut b);
    b.push(0x88); // i64.shr_u
    b.push(0xa7); // i32.wrap_i64
    emit_local_set(4, &mut b);
    // if memory.grow(pages) == -1 { unreachable }
    emit_local_get(4, &mut b);
    b.push(0x40);
    b.push(0x00);
    emit_i32_const(-1, &mut b);
    b.push(0x46); // i32.eq
    b.push(0x04);
    b.push(0x40);
    b.push(0x00); // unreachable
    b.push(0x0b);
    b.push(0x0b);

    // global.set 0, next
    emit_local_get(3, &mut b);
    b.push(0x24);
    encode_u32_leb(0, &mut b);

    // return ptr
    emit_local_get(2, &mut b);
    b.push(0x0b);
    b
}

/// Emit `pack_str(ptr_local, len_local)` -> pushes `((len as u64) << 32) | (ptr as u64)`.
fn emit_pack_str(ptr_local: u32, len_local: u32, out: &mut Vec<u8>) {
    emit_local_get(ptr_local, out);
    out.push(0xad); // i64.extend_i32_u
    emit_local_get(len_local, out);
    out.push(0xad); // i64.extend_i32_u
    emit_i64_const(32, out);
    out.push(0x86); // i64.shl
    out.push(0x84); // i64.or
}

/// `__vxl_str_concat(a: i64, b: i64) -> i64`
fn build_helper_str_concat(alloc_idx: u32) -> Vec<u8> {
    // params: 0=a(i64), 1=b(i64)
    // locals: 2=a_ptr, 3=a_len, 4=b_ptr, 5=b_len, 6=tot, 7=dst, 8=i (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(7, &mut b);
    b.push(0x7f);

    // unpack a
    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(2, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88); // i64.shr_u
    b.push(0xa7);
    emit_local_set(3, &mut b);

    // unpack b
    emit_local_get(1, &mut b);
    b.push(0xa7);
    emit_local_set(4, &mut b);
    emit_local_get(1, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(5, &mut b);

    // tot = a_len + b_len; dst = alloc(tot)
    emit_local_get(3, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x6a);
    emit_local_set(6, &mut b);
    emit_local_get(6, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(7, &mut b);

    // copy a -> dst[0..a_len]
    emit_i32_const(0, &mut b);
    emit_local_set(8, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(8, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(7, &mut b);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    emit_local_get(2, &mut b);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(8, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(8, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // copy b -> dst[a_len..a_len+b_len]
    emit_i32_const(0, &mut b);
    emit_local_set(8, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(8, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(7, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    emit_local_get(4, &mut b);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(8, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(8, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_pack_str(7, 6, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_str_eq(a: i64, b: i64) -> i32`
fn build_helper_str_eq() -> Vec<u8> {
    // params: 0=a(i64), 1=b(i64)
    // locals: 2=a_ptr, 3=a_len, 4=b_ptr, 5=b_len, 6=i (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(5, &mut b);
    b.push(0x7f);

    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(3, &mut b);

    emit_local_get(1, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(5, &mut b);

    // if a_len != b_len { return 0; }
    emit_local_get(3, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x47); // i32.ne
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(0, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(2, &mut b);
    emit_local_get(1, &mut b);
    b.push(0xa7);
    emit_local_set(4, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(2, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x47); // i32.ne
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(0, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(6, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(6, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_i32_const(1, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_str_contains(hay: i64, needle: i64) -> i32`
fn build_helper_str_contains() -> Vec<u8> {
    // params: 0=hay(i64), 1=needle(i64)
    // locals: 2=h_ptr, 3=h_len, 4=n_ptr, 5=n_len, 6=max_i, 7=i, 8=j (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(7, &mut b);
    b.push(0x7f);

    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(2, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(3, &mut b);

    emit_local_get(1, &mut b);
    b.push(0xa7);
    emit_local_set(4, &mut b);
    emit_local_get(1, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(5, &mut b);

    // if n_len == 0 { return 1; }
    emit_local_get(5, &mut b);
    b.push(0x45); // i32.eqz
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // if n_len >u h_len { return 0; }
    emit_local_get(5, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(0, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // max_i = h_len - n_len; i = 0
    emit_local_get(3, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x6b);
    emit_local_set(6, &mut b);
    emit_i32_const(0, &mut b);
    emit_local_set(7, &mut b);

    // outer loop: while i <=u max_i
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(7, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    // inner loop: j = 0; while j <u n_len
    emit_i32_const(0, &mut b);
    emit_local_set(8, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(8, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    // if hay[i + j] != needle[j] { break inner }
    emit_local_get(2, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_local_get(8, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x47); // i32.ne
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(8, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(8, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // if j == n_len { return 1; }
    emit_local_get(8, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x46); // i32.eq
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(7, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(7, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_i32_const(0, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_str_slice(s: i64, start: i64, end: i64) -> i64` (O(1) zero-copy, C11 clamping parity)
fn build_helper_str_slice() -> Vec<u8> {
    // params: 0=s(i64), 1=start(i64), 2=end(i64)
    // locals: 3=s_len(i64), 4=s_ptr(i32), 5=new_ptr(i32), 6=new_len(i32)
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(1, &mut b);
    b.push(0x7e); // local 3: i64
    encode_u32_leb(3, &mut b);
    b.push(0x7f); // locals 4,5,6: i32

    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(4, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    emit_local_set(3, &mut b);

    // if start < 0 { start = 0; }
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(0, &mut b);
    emit_local_set(1, &mut b);
    b.push(0x0b);

    // if start > s_len { start = s_len; }
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x55); // i64.gt_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_set(1, &mut b);
    b.push(0x0b);

    // if end < start { end = start; }
    emit_local_get(2, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(1, &mut b);
    emit_local_set(2, &mut b);
    b.push(0x0b);

    // if end > s_len { end = s_len; }
    emit_local_get(2, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x55); // i64.gt_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_set(2, &mut b);
    b.push(0x0b);

    // new_ptr = s_ptr + i32(start); new_len = i32(end - start)
    emit_local_get(4, &mut b);
    emit_local_get(1, &mut b);
    b.push(0xa7);
    b.push(0x6a);
    emit_local_set(5, &mut b);

    emit_local_get(2, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x7d); // i64.sub
    b.push(0xa7);
    emit_local_set(6, &mut b);

    emit_pack_str(5, 6, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_int_to_str(n: i64) -> i64` (handles 0, negatives, and `i64::MIN` without overflow)
fn build_helper_int_to_str(alloc_idx: u32) -> Vec<u8> {
    // param 0: n (i64)
    // locals: 1=u(i64), 2=neg(i32), 3=pos(i32), 4=len(i32), 5=dst(i32), 6=i(i32)
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(1, &mut b);
    b.push(0x7e); // local 1: i64
    encode_u32_leb(5, &mut b);
    b.push(0x7f); // locals 2..6: i32

    // if n < 0 { neg = 1; u = 0 - n; } else { neg = 0; u = n; }
    emit_local_get(0, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(1, &mut b);
    emit_local_set(2, &mut b);
    emit_i64_const(0, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x7d); // i64.sub (wrapping, safe for i64::MIN)
    emit_local_set(1, &mut b);
    b.push(0x05);
    emit_i32_const(0, &mut b);
    emit_local_set(2, &mut b);
    emit_local_get(0, &mut b);
    emit_local_set(1, &mut b);
    b.push(0x0b);

    // pos = 64 (write backwards into scratch [32..64])
    emit_i32_const(64, &mut b);
    emit_local_set(3, &mut b);

    // if u == 0 { pos = 63; store8(63, '0'); } else { while u != 0 { ... } }
    emit_local_get(1, &mut b);
    b.push(0x50); // i64.eqz
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(63, &mut b);
    emit_local_set(3, &mut b);
    emit_i32_const(63, &mut b);
    emit_i32_const(48, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    b.push(0x05);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x50); // i64.eqz
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    // pos -= 1
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(3, &mut b);
    // store8(pos, 48 + i32(u %u 10))
    emit_local_get(3, &mut b);
    emit_i32_const(48, &mut b);
    emit_local_get(1, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x82); // i64.rem_u
    b.push(0xa7);
    b.push(0x6a);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    // u = u /u 10
    emit_local_get(1, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x80); // i64.div_u
    emit_local_set(1, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);
    b.push(0x0b);

    // if neg != 0 { pos -= 1; store8(pos, '-'); }
    emit_local_get(2, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(3, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(45, &mut b); // '-'
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    b.push(0x0b);

    // len = 64 - pos; dst = alloc(len)
    emit_i32_const(64, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6b);
    emit_local_set(4, &mut b);
    emit_local_get(4, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(5, &mut b);

    // copy scratch[pos..64] -> dst[0..len]
    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(5, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x6a);
    emit_local_get(3, &mut b);
    emit_local_get(6, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(6, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(6, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_pack_str(5, 4, &mut b);
    b.push(0x0b);
    b
}

/// Emit `while (cond_op(ax, thresh)) { ax = step_op(ax, factor); exp += delta; }`
fn emit_f64_norm_loop(
    ax_local: u32,
    exp_local: u32,
    cmp_op: u8,
    thresh: f64,
    arith_op: u8,
    factor: f64,
    exp_delta: i32,
    b: &mut Vec<u8>,
) {
    // block { loop { if !cmp_op(ax, thresh) { br 1 }; ax = arith_op(ax, factor); exp += exp_delta; br 0 } }
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(ax_local, b);
    emit_f64_const(thresh, b);
    b.push(cmp_op);
    b.push(0x45); // i32.eqz
    b.push(0x0d);
    encode_u32_leb(1, b);

    emit_local_get(ax_local, b);
    emit_f64_const(factor, b);
    b.push(arith_op);
    emit_local_set(ax_local, b);

    emit_local_get(exp_local, b);
    emit_i32_const(exp_delta, b);
    b.push(0x6a); // i32.add
    emit_local_set(exp_local, b);

    b.push(0x0c);
    encode_u32_leb(0, b);
    b.push(0x0b);
    b.push(0x0b);
}

/// Emit base-10 formatting of unsigned `u_local` (i64) via scratch `[32..64]` into `[cur_local..]`.
fn emit_append_u64_dec(u_local: u32, pos_local: u32, cur_local: u32, b: &mut Vec<u8>) {
    emit_i32_const(64, b);
    emit_local_set(pos_local, b);

    // if u == 0 { pos = 63; store8(63, '0'); } else { while u != 0 { ... } }
    emit_local_get(u_local, b);
    b.push(0x50); // i64.eqz
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(63, b);
    emit_local_set(pos_local, b);
    emit_i32_const(63, b);
    emit_i32_const(48, b);
    b.push(0x3a);
    emit_memarg(0, 0, b);
    b.push(0x05);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(u_local, b);
    b.push(0x50); // i64.eqz
    b.push(0x0d);
    encode_u32_leb(1, b);
    emit_local_get(pos_local, b);
    emit_i32_const(1, b);
    b.push(0x6b);
    emit_local_set(pos_local, b);
    emit_local_get(pos_local, b);
    emit_i32_const(48, b);
    emit_local_get(u_local, b);
    emit_i64_const(10, b);
    b.push(0x82); // i64.rem_u
    b.push(0xa7);
    b.push(0x6a);
    b.push(0x3a);
    emit_memarg(0, 0, b);
    emit_local_get(u_local, b);
    emit_i64_const(10, b);
    b.push(0x80); // i64.div_u
    emit_local_set(u_local, b);
    b.push(0x0c);
    encode_u32_leb(0, b);
    b.push(0x0b);
    b.push(0x0b);
    b.push(0x0b);

    // copy scratch[pos..64] -> mem[cur..]
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(pos_local, b);
    emit_i32_const(64, b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, b);
    emit_local_get(cur_local, b);
    emit_local_get(pos_local, b);
    b.push(0x2d);
    emit_memarg(0, 0, b);
    b.push(0x3a);
    emit_memarg(0, 0, b);
    emit_local_get(cur_local, b);
    emit_i32_const(1, b);
    b.push(0x6a);
    emit_local_set(cur_local, b);
    emit_local_get(pos_local, b);
    emit_i32_const(1, b);
    b.push(0x6a);
    emit_local_set(pos_local, b);
    b.push(0x0c);
    encode_u32_leb(0, b);
    b.push(0x0b);
    b.push(0x0b);
}

/// `__vxl_float_to_str(x: f64) -> i64`:
/// Pure-WASM IEEE 754 float formatter matching C11 `snprintf("%.17g")` conventions:
/// - `"nan"`, `"inf"`, `"-inf"`, `"0"`, `"-0"`
/// - Fixed-point for `1e-4 <= |x| < 1e17`, scientific (`e+XX` / `e-XX` with >=2 exponent digits)
///   outside that range
/// - Up to 9 fractional digits (half-away-from-zero), stripping all trailing `'0'`s and stripping
///   `'.'` when no fractional digits remain (e.g., `42.0 -> "42"`, `-2.5 -> "-2.5"`, `1e20 -> "1e+20"`).
fn build_helper_float_to_str(alloc_idx: u32, pool: &StringPool) -> Vec<u8> {
    // param 0: x (f64)
    // locals:
    //   1=bits(i64), 2=abs_bits(i64), 3=int_part(i64), 4=frac(i64), 5=u(i64)
    //   6=ax(f64), 7=rem(f64)
    //   8=neg(i32), 9=use_exp(i32), 10=exp(i32), 11=cur(i32), 12=pos(i32),
    //   13=end(i32), 14=len(i32), 15=dst(i32), 16=uexp(i32)
    let (nan_p, nan_l) = pool.get("nan").unwrap();
    let (inf_p, inf_l) = pool.get("inf").unwrap();
    let (ninf_p, ninf_l) = pool.get("-inf").unwrap();
    let (zero_p, zero_l) = pool.get("0").unwrap();
    let (nzero_p, nzero_l) = pool.get("-0").unwrap();

    let mut b = Vec::new();
    encode_u32_leb(3, &mut b);
    encode_u32_leb(5, &mut b);
    b.push(0x7e); // locals 1..=5: i64
    encode_u32_leb(2, &mut b);
    b.push(0x7c); // locals 6..=7: f64
    encode_u32_leb(9, &mut b);
    b.push(0x7f); // locals 8..=16: i32

    // bits = i64.reinterpret_f64(x); abs_bits = bits & 0x7fff_ffff_ffff_ffff
    emit_local_get(0, &mut b);
    b.push(0xbd); // i64.reinterpret_f64
    emit_local_set(1, &mut b);

    emit_local_get(1, &mut b);
    emit_i64_const(0x7fff_ffff_ffff_ffff_i64, &mut b);
    b.push(0x83); // i64.and
    emit_local_set(2, &mut b);

    // NaN check: abs_bits >u 0x7ff0_0000_0000_0000
    emit_local_get(2, &mut b);
    emit_i64_const(0x7ff0_0000_0000_0000_i64, &mut b);
    b.push(0x56); // i64.gt_u
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(pack_static_str(nan_p, nan_l), &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // Inf check: abs_bits == 0x7ff0_0000_0000_0000
    emit_local_get(2, &mut b);
    emit_i64_const(0x7ff0_0000_0000_0000_i64, &mut b);
    b.push(0x51); // i64.eq
    b.push(0x04);
    b.push(0x40);
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(pack_static_str(ninf_p, ninf_l), &mut b);
    b.push(0x0f);
    b.push(0x0b);
    emit_i64_const(pack_static_str(inf_p, inf_l), &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // Zero check: abs_bits == 0
    emit_local_get(2, &mut b);
    b.push(0x50); // i64.eqz
    b.push(0x04);
    b.push(0x40);
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(pack_static_str(nzero_p, nzero_l), &mut b);
    b.push(0x0f);
    b.push(0x0b);
    emit_i64_const(pack_static_str(zero_p, zero_l), &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // neg = (bits <s 0); ax = f64.abs(x)
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    emit_local_set(8, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x99); // f64.abs
    emit_local_set(6, &mut b);

    // use_exp = 0; exp = 0
    emit_i32_const(0, &mut b);
    emit_local_set(9, &mut b);
    emit_i32_const(0, &mut b);
    emit_local_set(10, &mut b);

    // if ax < 1e-4 || ax >= 1e17 -> scientific normalization
    emit_local_get(6, &mut b);
    emit_f64_const(1e-4, &mut b);
    b.push(0x63); // f64.lt
    emit_local_get(6, &mut b);
    emit_f64_const(1e17, &mut b);
    b.push(0x66); // f64.ge
    b.push(0x72); // i32.or
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(1, &mut b);
    emit_local_set(9, &mut b);
    emit_f64_norm_loop(6, 10, 0x66, 1e16, 0xa3, 1e16, 16, &mut b); // >= 1e16 -> /= 1e16, exp += 16
    emit_f64_norm_loop(6, 10, 0x66, 1e4, 0xa3, 1e4, 4, &mut b); // >= 1e4 -> /= 1e4, exp += 4
    emit_f64_norm_loop(6, 10, 0x66, 10.0, 0xa3, 10.0, 1, &mut b); // >= 10 -> /= 10, exp += 1
    emit_f64_norm_loop(6, 10, 0x63, 1e-16, 0xa2, 1e16, -16, &mut b); // < 1e-16 -> *= 1e16, exp -= 16
    emit_f64_norm_loop(6, 10, 0x63, 1e-4, 0xa2, 1e4, -4, &mut b); // < 1e-4 -> *= 1e4, exp -= 4
    emit_f64_norm_loop(6, 10, 0x63, 1.0, 0xa2, 10.0, -1, &mut b); // < 1.0 -> *= 10, exp -= 1
    b.push(0x0b);

    // int_part = i64.trunc_f64_s(ax)
    emit_local_get(6, &mut b);
    b.push(0xb0); // i64.trunc_f64_s
    emit_local_set(3, &mut b);

    // rem = ax - f64.convert_i64_s(int_part)
    emit_local_get(6, &mut b);
    emit_local_get(3, &mut b);
    b.push(0xb9); // f64.convert_i64_s
    b.push(0xa1); // f64.sub
    emit_local_set(7, &mut b);

    // frac = i64.trunc_f64_s(rem * 1_000_000_000.0 + 0.5)
    emit_local_get(7, &mut b);
    emit_f64_const(1_000_000_000.0, &mut b);
    b.push(0xa2); // f64.mul
    emit_f64_const(0.5, &mut b);
    b.push(0xa0); // f64.add
    b.push(0xb0); // i64.trunc_f64_s
    emit_local_set(4, &mut b);

    // if frac >= 1_000_000_000 { frac -= 1_000_000_000; int_part += 1; }
    emit_local_get(4, &mut b);
    emit_i64_const(1_000_000_000, &mut b);
    b.push(0x59); // i64.ge_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(4, &mut b);
    emit_i64_const(1_000_000_000, &mut b);
    b.push(0x7d); // i64.sub
    emit_local_set(4, &mut b);
    emit_local_get(3, &mut b);
    emit_i64_const(1, &mut b);
    b.push(0x7c); // i64.add
    emit_local_set(3, &mut b);
    b.push(0x0b);

    // if use_exp != 0 && int_part >= 10 { int_part = 1; frac = 0; exp += 1; }
    emit_local_get(9, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x59); // i64.ge_s
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(1, &mut b);
    emit_local_set(3, &mut b);
    emit_i64_const(0, &mut b);
    emit_local_set(4, &mut b);
    emit_local_get(10, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(10, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // cur = 64
    emit_i32_const(64, &mut b);
    emit_local_set(11, &mut b);

    // if neg != 0 { mem[cur] = '-'; cur += 1; }
    emit_local_get(8, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(11, &mut b);
    emit_i32_const(45, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);
    b.push(0x0b);

    // append int_part digits
    emit_local_get(3, &mut b);
    emit_local_set(5, &mut b);
    emit_append_u64_dec(5, 12, 11, &mut b);

    // if frac != 0 { emit '.' + 9 digits, trim trailing '0's }
    emit_local_get(4, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x52); // i64.ne
    b.push(0x04);
    b.push(0x40);
    // store '.'
    emit_local_get(11, &mut b);
    emit_i32_const(46, &mut b); // '.'
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);

    // write 9 digits backwards from pos = cur + 9 down to cur
    emit_local_get(11, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x6a);
    emit_local_set(12, &mut b); // pos = cur + 9
    emit_local_get(12, &mut b);
    emit_local_set(13, &mut b); // end = cur + 9
    emit_local_get(4, &mut b);
    emit_local_set(5, &mut b); // u = frac

    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(12, &mut b);
    emit_local_get(11, &mut b);
    b.push(0x4d); // i32.le_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(12, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(12, &mut b);
    emit_local_get(12, &mut b);
    emit_i32_const(48, &mut b);
    emit_local_get(5, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x82); // i64.rem_u
    b.push(0xa7);
    b.push(0x6a);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(5, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x80); // i64.div_u
    emit_local_set(5, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // trim trailing '0's: while end > cur && mem[end - 1] == '0' { end -= 1; }
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(13, &mut b);
    emit_local_get(11, &mut b);
    b.push(0x4d); // i32.le_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(13, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_i32_const(48, &mut b);
    b.push(0x47); // i32.ne
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(13, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(13, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(13, &mut b);
    emit_local_set(11, &mut b); // cur = end
    b.push(0x0b); // end if frac != 0

    // if use_exp != 0 { emit 'e', '+'/'-', optional '0' if < 10, digits(uexp) }
    emit_local_get(9, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(11, &mut b);
    emit_i32_const(101, &mut b); // 'e'
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);

    emit_local_get(10, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x48); // i32.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(11, &mut b);
    emit_i32_const(45, &mut b); // '-'
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_i32_const(0, &mut b);
    emit_local_get(10, &mut b);
    b.push(0x6b);
    emit_local_set(16, &mut b);
    b.push(0x05);
    emit_local_get(11, &mut b);
    emit_i32_const(43, &mut b); // '+'
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(10, &mut b);
    emit_local_set(16, &mut b);
    b.push(0x0b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);

    // zero-pad exponent to at least 2 digits (matching C %g: e+05 / e-05)
    emit_local_get(16, &mut b);
    emit_i32_const(10, &mut b);
    b.push(0x49); // i32.lt_u
    b.push(0x04);
    b.push(0x40);
    emit_local_get(11, &mut b);
    emit_i32_const(48, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);
    b.push(0x0b);

    emit_local_get(16, &mut b);
    b.push(0xad); // i64.extend_i32_u
    emit_local_set(5, &mut b);
    emit_append_u64_dec(5, 12, 11, &mut b);
    b.push(0x0b); // end if use_exp != 0

    // len = cur - 64; dst = alloc(len)
    emit_local_get(11, &mut b);
    emit_i32_const(64, &mut b);
    b.push(0x6b);
    emit_local_set(14, &mut b);
    emit_local_get(14, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(15, &mut b);

    // copy scratch[64..64+len] -> dst[0..len] (reuse local 13 as loop index i)
    emit_i32_const(0, &mut b);
    emit_local_set(13, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(13, &mut b);
    emit_local_get(14, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(15, &mut b);
    emit_local_get(13, &mut b);
    b.push(0x6a);
    emit_i32_const(64, &mut b);
    emit_local_get(13, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    b.push(0x3a);
    emit_memarg(0, 0, &mut b);
    emit_local_get(13, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(13, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_pack_str(15, 14, &mut b);
    b.push(0x0b);
    b
}

/// Unified `__vxl_write_fd(fd: i32, s: i64, with_nl: i32) -> ()` via WASI `fd_write`.
fn build_helper_write_fd(fd_write_idx: u32) -> Vec<u8> {
    // params: 0=fd(i32), 1=s(i64), 2=with_nl(i32)
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b); // 0 extra locals

    // iov[0] at addr 0 = s (little-endian: [0..4]=ptr, [4..8]=len)
    emit_i32_const(0, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x37); // i64.store
    emit_memarg(3, 0, &mut b);

    // if with_nl != 0 { iov[1] = {"\n", 1}; fd_write(fd, 0, 2, 16) } else { fd_write(fd, 0, 1, 16) }
    emit_local_get(2, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(8, &mut b);
    let nl_iov = pack_static_str(NEWLINE_ADDR, 1);
    emit_i64_const(nl_iov, &mut b);
    b.push(0x37); // i64.store
    emit_memarg(3, 0, &mut b);
    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    emit_i32_const(2, &mut b);
    emit_i32_const(16, &mut b);
    emit_call(fd_write_idx, &mut b);
    b.push(0x1a); // drop errno
    b.push(0x05);
    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    emit_i32_const(1, &mut b);
    emit_i32_const(16, &mut b);
    emit_call(fd_write_idx, &mut b);
    b.push(0x1a); // drop errno
    b.push(0x0b);

    b.push(0x0b);
    b
}

/// `__vxl_print_int(n: i64) -> ()`
fn build_helper_print_int(int_to_str_idx: u32, write_fd_idx: u32) -> Vec<u8> {
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b);
    emit_i32_const(1, &mut b);
    emit_local_get(0, &mut b);
    emit_call(int_to_str_idx, &mut b);
    emit_i32_const(1, &mut b);
    emit_call(write_fd_idx, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_assert_fail() -> ()`: writes `"VEXIL ASSERTION FAILED\n"` to fd=2, then `proc_exit(1)`.
fn build_helper_assert_fail(write_fd_idx: u32, proc_exit_idx: u32, pool: &StringPool) -> Vec<u8> {
    let (ptr, len) = pool.get(ASSERT_FAIL_MSG).unwrap();
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b);
    emit_i32_const(2, &mut b);
    emit_i64_const(pack_static_str(ptr, len), &mut b);
    emit_i32_const(0, &mut b);
    emit_call(write_fd_idx, &mut b);
    emit_i32_const(1, &mut b);
    emit_call(proc_exit_idx, &mut b);
    b.push(0x00); // unreachable
    b.push(0x0b);
    b
}

// ============================================================================
// Single-Pass Lexical Scoped User Function Emitter
// ============================================================================

struct FuncEmitter {
    scopes: Vec<HashMap<String, (u32, WasmVal)>>,
    next_local: u32,
    extra_decls: Vec<WasmVal>,
    struct_depth: usize,
    struct_scratch: Vec<u32>,
    match_depth: usize,
    match_scratch: Vec<u32>,
    ops: Vec<u8>,
}

impl FuncEmitter {
    fn new(params: &[Param], tables: &TypeTables) -> Self {
        let mut root = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            let vty = wasm_param_ty(&p.ty, tables).unwrap();
            root.insert(p.name.clone(), (i as u32, vty));
        }
        Self {
            scopes: vec![root],
            next_local: params.len() as u32,
            extra_decls: Vec::new(),
            struct_depth: 0,
            struct_scratch: Vec::new(),
            match_depth: 0,
            match_scratch: Vec::new(),
            ops: Vec::new(),
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn alloc_local(&mut self, ty: WasmVal) -> u32 {
        let idx = self.next_local;
        self.next_local += 1;
        self.extra_decls.push(ty);
        idx
    }

    fn bind_local(&mut self, name: &str, ty: WasmVal) -> u32 {
        let idx = self.alloc_local(ty);
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_string(), (idx, ty));
        }
        idx
    }

    fn lookup(&self, name: &str) -> Option<(u32, WasmVal)> {
        for scope in self.scopes.iter().rev() {
            if let Some(&entry) = scope.get(name) {
                return Some(entry);
            }
        }
        None
    }

    fn get_struct_scratch(&mut self, depth: usize) -> u32 {
        while self.struct_scratch.len() <= depth {
            let idx = self.alloc_local(WasmVal::I32);
            self.struct_scratch.push(idx);
        }
        self.struct_scratch[depth]
    }

    fn get_match_scratch(&mut self, depth: usize) -> u32 {
        while self.match_scratch.len() <= depth {
            let idx = self.alloc_local(WasmVal::I32);
            self.match_scratch.push(idx);
        }
        self.match_scratch[depth]
    }

    fn infer_expr(
        &self,
        e: &Expr,
        fn_ret_tys: &HashMap<&str, WasmVal>,
        tables: &TypeTables,
    ) -> WasmVal {
        match &e.kind {
            ExprKind::Int(_) => WasmVal::I64,
            ExprKind::Float(_) => WasmVal::F64,
            ExprKind::Bool(_) => WasmVal::I32,
            ExprKind::Str(_) => WasmVal::Str,
            ExprKind::Var(n) => self.lookup(n).map(|(_, t)| t).unwrap_or(WasmVal::I64),
            ExprKind::EnumVariant { enum_name, variant } => tables
                .lookup_enum_variant(enum_name, variant)
                .map(|(eid, _)| WasmVal::Enum(eid))
                .unwrap_or(WasmVal::I32),
            ExprKind::StructInit { ty_name, .. } => tables
                .struct_id(ty_name)
                .map(WasmVal::Struct)
                .unwrap_or(WasmVal::I32),
            ExprKind::Field { target, field } => {
                if let WasmVal::Struct(sid) = self.infer_expr(target, fn_ret_tys, tables) {
                    tables.structs[sid as usize]
                        .field(field)
                        .map(|f| f.val)
                        .unwrap_or(WasmVal::I64)
                } else {
                    WasmVal::I64
                }
            }
            ExprKind::Unary { op: UnOp::Not, .. } => WasmVal::I32,
            ExprKind::Unary { op: UnOp::Neg, expr } => self.infer_expr(expr, fn_ret_tys, tables),
            ExprKind::Binary { op, lhs, .. } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => WasmVal::I32,
                _ => self.infer_expr(lhs, fn_ret_tys, tables),
            },
            ExprKind::Call { callee, .. } => {
                if let Some(b) = builtin_ret_ty(callee) {
                    b
                } else {
                    *fn_ret_tys.get(callee.as_str()).unwrap_or(&WasmVal::I64)
                }
            }
            _ => WasmVal::I64,
        }
    }

    /// Encode RLE-compressed local declarations followed by instruction bytes.
    fn finish_body(self) -> Vec<u8> {
        let mut groups: Vec<(u32, u8)> = Vec::new();
        for ty in &self.extra_decls {
            let b = ty.byte();
            if let Some(last) = groups.last_mut() {
                if last.1 == b {
                    last.0 += 1;
                    continue;
                }
            }
            groups.push((1, b));
        }
        let mut body = Vec::with_capacity(groups.len() * 3 + self.ops.len() + 4);
        encode_u32_leb(groups.len() as u32, &mut body);
        for (count, val_byte) in groups {
            encode_u32_leb(count, &mut body);
            body.push(val_byte);
        }
        body.extend_from_slice(&self.ops);
        body
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_stmts(
        &mut self,
        stmts: &[Stmt],
        fn_indices: &HashMap<&str, u32>,
        fn_ret_tys: &HashMap<&str, WasmVal>,
        tables: &TypeTables,
        helpers: &HelperIndices,
        pool: &StringPool,
        ret_val: WasmVal,
    ) -> Result<(), String> {
        for st in stmts {
            match st {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let vty = ty
                        .as_ref()
                        .and_then(|t| wasm_param_ty(t, tables))
                        .unwrap_or_else(|| self.infer_expr(value, fn_ret_tys, tables));
                    self.emit_expr(value, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    let idx = self.bind_local(name, vty);
                    emit_local_set(idx, &mut self.ops);
                }
                Stmt::Assign { name, value, .. } => {
                    self.emit_expr(value, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    let (idx, _) = self
                        .lookup(name)
                        .ok_or_else(|| format!("unknown local `{}`", name))?;
                    emit_local_set(idx, &mut self.ops);
                }
                Stmt::Guard {
                    cond, else_stmt, ..
                } => {
                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x04);
                    self.ops.push(0x40);
                    self.push_scope();
                    self.emit_stmts(
                        std::slice::from_ref(else_stmt.as_ref()),
                        fn_indices,
                        fn_ret_tys,
                        tables,
                        helpers,
                        pool,
                        ret_val,
                    )?;
                    self.pop_scope();
                    self.ops.push(0x0b);
                }
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    ..
                } => {
                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x04);
                    self.ops.push(0x40);
                    self.push_scope();
                    self.emit_stmts(
                        then_body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                    )?;
                    self.pop_scope();
                    if !else_body.is_empty() {
                        self.ops.push(0x05);
                        self.push_scope();
                        self.emit_stmts(
                            else_body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                        )?;
                        self.pop_scope();
                    }
                    self.ops.push(0x0b);
                }
                Stmt::While { cond, body, .. } => {
                    self.ops.push(0x02);
                    self.ops.push(0x40);
                    self.ops.push(0x03);
                    self.ops.push(0x40);
                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x0d);
                    encode_u32_leb(1, &mut self.ops);
                    self.push_scope();
                    self.emit_stmts(body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val)?;
                    self.pop_scope();
                    self.ops.push(0x0c);
                    encode_u32_leb(0, &mut self.ops);
                    self.ops.push(0x0b);
                    self.ops.push(0x0b);
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.emit_expr(start, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    let end_idx = self.alloc_local(WasmVal::I64);
                    self.push_scope();
                    let var_idx = self.bind_local(var, WasmVal::I64);
                    emit_local_set(var_idx, &mut self.ops);
                    self.emit_expr(end, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(end_idx, &mut self.ops);

                    self.ops.push(0x02);
                    self.ops.push(0x40);
                    self.ops.push(0x03);
                    self.ops.push(0x40);
                    emit_local_get(var_idx, &mut self.ops);
                    emit_local_get(end_idx, &mut self.ops);
                    self.ops.push(0x53); // i64.lt_s
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x0d);
                    encode_u32_leb(1, &mut self.ops);

                    self.emit_stmts(body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val)?;

                    emit_local_get(var_idx, &mut self.ops);
                    emit_i64_const(1, &mut self.ops);
                    self.ops.push(0x7c); // i64.add
                    emit_local_set(var_idx, &mut self.ops);

                    self.ops.push(0x0c);
                    encode_u32_leb(0, &mut self.ops);
                    self.ops.push(0x0b);
                    self.ops.push(0x0b);
                    self.pop_scope();
                }
                Stmt::Match {
                    scrutinee, arms, ..
                } => {
                    self.emit_expr(scrutinee, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    let depth = self.match_depth;
                    let scrut_idx = self.get_match_scratch(depth);
                    emit_local_set(scrut_idx, &mut self.ops);
                    self.match_depth = depth + 1;
                    self.emit_match_arms(
                        scrut_idx, arms, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                    )?;
                    self.match_depth = depth;
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.emit_expr(v, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x0f);
                }
                Stmt::Return { value: None, .. } => {
                    emit_default_val(ret_val, &mut self.ops);
                    self.ops.push(0x0f);
                }
                Stmt::ExprStmt { expr, .. } => {
                    let ety = self.infer_expr(expr, fn_ret_tys, tables);
                    self.emit_expr(expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    if ety != WasmVal::Void {
                        self.ops.push(0x1a); // drop unused value
                    }
                }
                Stmt::Fail { .. } => {
                    return Err("`fail` statement is unsupported in direct WASM emitter".into());
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_match_arms(
        &mut self,
        scrut_idx: u32,
        arms: &[MatchArm],
        fn_indices: &HashMap<&str, u32>,
        fn_ret_tys: &HashMap<&str, WasmVal>,
        tables: &TypeTables,
        helpers: &HelperIndices,
        pool: &StringPool,
        ret_val: WasmVal,
    ) -> Result<(), String> {
        let (first, rest) = match arms.split_first() {
            Some(pair) => pair,
            None => return Ok(()),
        };
        match &first.pattern {
            MatchPattern::Wildcard => {
                self.push_scope();
                self.emit_stmts(
                    &first.body,
                    fn_indices,
                    fn_ret_tys,
                    tables,
                    helpers,
                    pool,
                    ret_val,
                )?;
                self.pop_scope();
                Ok(())
            }
            MatchPattern::EnumVariant { enum_name, variant } => {
                let (_, tag) = tables
                    .lookup_enum_variant(enum_name, variant)
                    .ok_or_else(|| format!("unknown enum variant `{}::{}`", enum_name, variant))?;
                emit_local_get(scrut_idx, &mut self.ops);
                emit_i32_const(tag, &mut self.ops);
                self.ops.push(0x46); // i32.eq
                self.ops.push(0x04);
                self.ops.push(0x40);
                self.push_scope();
                self.emit_stmts(
                    &first.body,
                    fn_indices,
                    fn_ret_tys,
                    tables,
                    helpers,
                    pool,
                    ret_val,
                )?;
                self.pop_scope();
                if !rest.is_empty() {
                    self.ops.push(0x05);
                    self.emit_match_arms(
                        scrut_idx, rest, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                    )?;
                }
                self.ops.push(0x0b);
                Ok(())
            }
        }
    }

    fn emit_expr(
        &mut self,
        e: &Expr,
        fn_indices: &HashMap<&str, u32>,
        fn_ret_tys: &HashMap<&str, WasmVal>,
        tables: &TypeTables,
        helpers: &HelperIndices,
        pool: &StringPool,
    ) -> Result<(), String> {
        match &e.kind {
            ExprKind::Int(v) => emit_i64_const(*v, &mut self.ops),
            ExprKind::Float(v) => emit_f64_const(*v, &mut self.ops),
            ExprKind::Bool(b) => emit_i32_const(if *b { 1 } else { 0 }, &mut self.ops),
            ExprKind::Str(s) => {
                let (ptr, len) = pool
                    .get(s)
                    .ok_or_else(|| format!("uninterned string literal `{}`", s))?;
                emit_i64_const(pack_static_str(ptr, len), &mut self.ops);
            }
            ExprKind::Var(n) => {
                let (idx, _) = self
                    .lookup(n)
                    .ok_or_else(|| format!("unknown var `{}`", n))?;
                emit_local_get(idx, &mut self.ops);
            }
            ExprKind::EnumVariant { enum_name, variant } => {
                let (_, tag) = tables
                    .lookup_enum_variant(enum_name, variant)
                    .ok_or_else(|| format!("unknown enum variant `{}::{}`", enum_name, variant))?;
                emit_i32_const(tag, &mut self.ops);
            }
            ExprKind::StructInit { ty_name, fields } => {
                let sid = tables
                    .struct_id(ty_name)
                    .ok_or_else(|| format!("unknown struct `{}`", ty_name))?;
                let layout = &tables.structs[sid as usize];
                let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                let depth = self.struct_depth;
                let ptr_local = self.get_struct_scratch(depth);

                // Allocate total_size bytes (8-byte aligned)
                emit_i32_const(layout.total_size as i32, &mut self.ops);
                emit_call(alloc_idx, &mut self.ops);
                emit_local_set(ptr_local, &mut self.ops);

                // Zero-initialize any omitted fields for exact C11 designated-initializer parity
                let provided: HashSet<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
                for fl in &layout.fields {
                    if !provided.contains(fl.name.as_str()) {
                        emit_local_get(ptr_local, &mut self.ops);
                        emit_default_val(fl.val, &mut self.ops);
                        emit_field_store(fl.val, fl.offset, &mut self.ops);
                    }
                }

                // Evaluate and store initialized fields in exact source order
                self.struct_depth = depth + 1;
                for (fname, fexpr) in fields {
                    let fl = layout.field(fname).ok_or_else(|| {
                        format!("unknown field `{}` on struct `{}`", fname, ty_name)
                    })?;
                    emit_local_get(ptr_local, &mut self.ops);
                    self.emit_expr(fexpr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_field_store(fl.val, fl.offset, &mut self.ops);
                }
                self.struct_depth = depth;

                emit_local_get(ptr_local, &mut self.ops);
            }
            ExprKind::Field { target, field } => {
                let tval = self.infer_expr(target, fn_ret_tys, tables);
                let sid = match tval {
                    WasmVal::Struct(sid) => sid,
                    other => {
                        return Err(format!(
                            "field access `.{}` on non-struct WASM value {:?}",
                            field, other
                        ));
                    }
                };
                let fl = tables.structs[sid as usize]
                    .field(field)
                    .ok_or_else(|| format!("unknown struct field `{}`", field))?;
                self.emit_expr(target, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                emit_field_load(fl.val, fl.offset, &mut self.ops);
            }
            ExprKind::Unary { op: UnOp::Neg, expr } => {
                let ety = self.infer_expr(expr, fn_ret_tys, tables);
                if ety == WasmVal::F64 {
                    self.emit_expr(expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x9a); // f64.neg
                } else {
                    emit_i64_const(0, &mut self.ops);
                    self.emit_expr(expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x7d); // i64.sub
                }
            }
            ExprKind::Unary { op: UnOp::Not, expr } => {
                self.emit_expr(expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.ops.push(0x45); // i32.eqz
            }
            ExprKind::Binary { op, lhs, rhs } => {
                // Short-circuit logical `and` / `or` matching C11 `&&` / `||`
                if matches!(op, BinOp::And) {
                    self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x04); // if (result i32)
                    self.ops.push(0x7f);
                    self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x05); // else
                    emit_i32_const(0, &mut self.ops);
                    self.ops.push(0x0b); // end
                    return Ok(());
                }
                if matches!(op, BinOp::Or) {
                    self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x04); // if (result i32)
                    self.ops.push(0x7f);
                    emit_i32_const(1, &mut self.ops);
                    self.ops.push(0x05); // else
                    self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x0b); // end
                    return Ok(());
                }

                let lhs_ty = self.infer_expr(lhs, fn_ret_tys, tables);
                self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                if lhs_ty == WasmVal::Str && matches!(op, BinOp::Eq | BinOp::Ne) {
                    let eq_idx = helpers.str_eq.ok_or("missing str_eq helper")?;
                    emit_call(eq_idx, &mut self.ops);
                    if matches!(op, BinOp::Ne) {
                        self.ops.push(0x45); // i32.eqz
                    }
                    return Ok(());
                }
                let opcode = match (op, lhs_ty) {
                    // f64 arithmetic & comparisons
                    (BinOp::Add, WasmVal::F64) => 0xa0,
                    (BinOp::Sub, WasmVal::F64) => 0xa1,
                    (BinOp::Mul, WasmVal::F64) => 0xa2,
                    (BinOp::Div, WasmVal::F64) => 0xa3,
                    (BinOp::Eq, WasmVal::F64) => 0x61,
                    (BinOp::Ne, WasmVal::F64) => 0x62,
                    (BinOp::Lt, WasmVal::F64) => 0x63,
                    (BinOp::Gt, WasmVal::F64) => 0x64,
                    (BinOp::Le, WasmVal::F64) => 0x65,
                    (BinOp::Ge, WasmVal::F64) => 0x66,
                    // i32 (bool / enum) equality
                    (BinOp::Eq, WasmVal::I32 | WasmVal::Enum(_)) => 0x46,
                    (BinOp::Ne, WasmVal::I32 | WasmVal::Enum(_)) => 0x47,
                    // i64 arithmetic & comparisons
                    (BinOp::Add, WasmVal::I64) => 0x7c,
                    (BinOp::Sub, WasmVal::I64) => 0x7d,
                    (BinOp::Mul, WasmVal::I64) => 0x7e,
                    (BinOp::Div, WasmVal::I64) => 0x7f,
                    (BinOp::Mod, WasmVal::I64) => 0x81,
                    (BinOp::Eq, WasmVal::I64) => 0x51,
                    (BinOp::Ne, WasmVal::I64) => 0x52,
                    (BinOp::Lt, WasmVal::I64) => 0x53,
                    (BinOp::Gt, WasmVal::I64) => 0x55,
                    (BinOp::Le, WasmVal::I64) => 0x57,
                    (BinOp::Ge, WasmVal::I64) => 0x59,
                    _ => {
                        return Err(format!(
                            "unsupported binary op {:?} for WASM type {:?}",
                            op, lhs_ty
                        ));
                    }
                };
                self.ops.push(opcode);
            }
            ExprKind::Call { callee, args } => match callee.as_str() {
                "str_len" | "len" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_i64_const(32, &mut self.ops);
                    self.ops.push(0x88); // i64.shr_u -> high 32 bits = len as i64
                }
                "str_concat" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers.str_concat.ok_or("missing str_concat helper")?,
                        &mut self.ops,
                    );
                }
                "str_eq" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers.str_eq.ok_or("missing str_eq helper")?,
                        &mut self.ops,
                    );
                }
                "str_contains" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers.str_contains.ok_or("missing str_contains helper")?,
                        &mut self.ops,
                    );
                }
                "str_slice" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers.str_slice.ok_or("missing str_slice helper")?,
                        &mut self.ops,
                    );
                }
                "int_to_str" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(
                        helpers.int_to_str.ok_or("missing int_to_str helper")?,
                        &mut self.ops,
                    );
                }
                "int_to_float" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0xb9); // f64.convert_i64_s
                }
                "float_to_int" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0xfc); // saturating non-trapping float-to-int prefix
                    encode_u32_leb(0x06, &mut self.ops); // i64.trunc_sat_f64_s
                }
                "float_to_str" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(
                        helpers.float_to_str.ok_or("missing float_to_str helper")?,
                        &mut self.ops,
                    );
                }
                "println" => {
                    emit_i32_const(1, &mut self.ops);
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_i32_const(1, &mut self.ops);
                    emit_call(
                        helpers.write_fd.ok_or("missing write_fd helper")?,
                        &mut self.ops,
                    );
                }
                "eprintln" => {
                    emit_i32_const(2, &mut self.ops);
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_i32_const(1, &mut self.ops);
                    emit_call(
                        helpers.write_fd.ok_or("missing write_fd helper")?,
                        &mut self.ops,
                    );
                }
                "eprint" => {
                    let arg_ty = self.infer_expr(&args[0], fn_ret_tys, tables);
                    emit_i32_const(2, &mut self.ops);
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    match arg_ty {
                        WasmVal::I64 => emit_call(
                            helpers.int_to_str.ok_or("missing int_to_str helper")?,
                            &mut self.ops,
                        ),
                        WasmVal::F64 => emit_call(
                            helpers.float_to_str.ok_or("missing float_to_str helper")?,
                            &mut self.ops,
                        ),
                        _ => {}
                    }
                    emit_i32_const(0, &mut self.ops);
                    emit_call(
                        helpers.write_fd.ok_or("missing write_fd helper")?,
                        &mut self.ops,
                    );
                }
                "print" => {
                    let arg_ty = self.infer_expr(&args[0], fn_ret_tys, tables);
                    match arg_ty {
                        WasmVal::F64 => {
                            emit_i32_const(1, &mut self.ops);
                            self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                            emit_call(
                                helpers.float_to_str.ok_or("missing float_to_str helper")?,
                                &mut self.ops,
                            );
                            emit_i32_const(1, &mut self.ops);
                            emit_call(
                                helpers.write_fd.ok_or("missing write_fd helper")?,
                                &mut self.ops,
                            );
                        }
                        WasmVal::Str => {
                            emit_i32_const(1, &mut self.ops);
                            self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                            emit_i32_const(1, &mut self.ops);
                            emit_call(
                                helpers.write_fd.ok_or("missing write_fd helper")?,
                                &mut self.ops,
                            );
                        }
                        _ => {
                            self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                            emit_call(
                                helpers.print_int.ok_or("missing print_int helper")?,
                                &mut self.ops,
                            );
                        }
                    }
                }
                "assert" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x04);
                    self.ops.push(0x40);
                    if let Some(af_idx) = helpers.assert_fail {
                        emit_call(af_idx, &mut self.ops);
                    } else {
                        self.ops.push(0x00); // unreachable (standalone zero-import trap)
                    }
                    self.ops.push(0x0b);
                }
                "exit" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0xa7); // i32.wrap_i64
                    emit_call(
                        helpers.proc_exit.ok_or("missing proc_exit import")?,
                        &mut self.ops,
                    );
                    self.ops.push(0x00); // unreachable
                }
                _ => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    let fidx = *fn_indices
                        .get(callee.as_str())
                        .ok_or_else(|| format!("unknown wasm callee `{}`", callee))?;
                    emit_call(fidx, &mut self.ops);
                }
            },
            other => {
                return Err(format!(
                    "unsupported expr in direct WASM emitter: {:?}",
                    other
                ));
            }
        }
        Ok(())
    }
}

// ============================================================================
// Pure-Rust Structural WebAssembly Binary Validator
// ============================================================================

struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_byte(&mut self) -> Result<u8, String> {
        if self.pos >= self.data.len() {
            return Err(format!("unexpected EOF at offset {}", self.pos));
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.remaining() < n {
            return Err(format!(
                "unexpected EOF reading {} bytes at offset {}",
                n, self.pos
            ));
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u32_leb(&mut self) -> Result<u32, String> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for i in 0..5 {
            let b = self.read_byte()?;
            if i == 4 && (b & 0xf0) != 0 {
                return Err(format!("invalid 5th byte 0x{:02x} in u32 LEB128", b));
            }
            result |= ((b & 0x7f) as u32) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err("overlong u32 LEB128".into())
    }

    fn read_i32_sleb(&mut self) -> Result<i32, String> {
        let mut result: i32 = 0;
        let mut shift: u32 = 0;
        for i in 0..5 {
            let b = self.read_byte()?;
            if i == 4 {
                let sign_ok = (b & 0x80) == 0 && ((b & 0x78) == 0x00 || (b & 0x78) == 0x78);
                if !sign_ok {
                    return Err(format!("invalid 5th byte 0x{:02x} in i32 SLEB128", b));
                }
            }
            result |= ((b & 0x7f) as i32).wrapping_shl(shift);
            shift += 7;
            if (b & 0x80) == 0 {
                if shift < 32 && (b & 0x40) != 0 {
                    result |= !0i32 << shift;
                }
                return Ok(result);
            }
        }
        Err("overlong i32 SLEB128".into())
    }

    fn read_i64_sleb(&mut self) -> Result<i64, String> {
        let mut result: i64 = 0;
        let mut shift: u32 = 0;
        for i in 0..10 {
            let b = self.read_byte()?;
            if i == 9 {
                let sign_ok = (b & 0x80) == 0 && (b == 0x00 || b == 0x7f);
                if !sign_ok {
                    return Err(format!("invalid 10th byte 0x{:02x} in i64 SLEB128", b));
                }
            }
            result |= ((b & 0x7f) as i64).wrapping_shl(shift);
            shift += 7;
            if (b & 0x80) == 0 {
                if shift < 64 && (b & 0x40) != 0 {
                    result |= !0i64 << shift;
                }
                return Ok(result);
            }
        }
        Err("overlong i64 SLEB128".into())
    }

    fn read_name(&mut self) -> Result<&'a str, String> {
        let len = self.read_u32_leb()? as usize;
        let raw = self.read_bytes(len)?;
        std::str::from_utf8(raw).map_err(|e| format!("invalid UTF-8 name: {}", e))
    }
}

fn is_valid_valtype(b: u8) -> bool {
    matches!(b, 0x7f | 0x7e | 0x7d | 0x7c)
}

fn is_valid_blocktype(b: u8) -> bool {
    b == 0x40 || is_valid_valtype(b)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CtrlFrame {
    Func,
    Block,
    Loop,
    If { saw_else: bool },
}

/// Strictly validates WebAssembly binary framing, LEB128 varints, section ordering & lengths,
/// index bounds, unique exports, data segment bounds, `memarg.align` limits, and balanced
/// structured control flow across every function body.
pub fn validate_wasm_binary(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 8 {
        return Err("WASM binary shorter than 8-byte header".into());
    }
    if &bytes[0..4] != b"\0asm" {
        return Err("invalid WASM magic header".into());
    }
    if &bytes[4..8] != &[0x01, 0x00, 0x00, 0x00] {
        return Err("unsupported WASM binary version".into());
    }

    let mut r = ByteReader::new(&bytes[8..]);
    let mut prev_sec_id: u8 = 0;

    let mut num_types: u32 = 0;
    let mut num_imported_funcs: u32 = 0;
    let mut num_defined_funcs: u32 = 0;
    let mut has_memory = false;
    let mut mem_min_pages: u32 = 0;
    let mut num_globals: u32 = 0;
    let mut code_bodies: u32 = 0;

    while r.remaining() > 0 {
        let sec_id = r.read_byte()?;
        let sec_len = r.read_u32_leb()? as usize;
        let payload = r.read_bytes(sec_len)?;

        if sec_id != 0 {
            if sec_id <= prev_sec_id {
                return Err(format!(
                    "out-of-order or duplicate WASM section id {} after {}",
                    sec_id, prev_sec_id
                ));
            }
            if sec_id > 12 {
                return Err(format!("unknown WASM section id {}", sec_id));
            }
            prev_sec_id = sec_id;
        }

        let mut sr = ByteReader::new(payload);
        match sec_id {
            0 => {
                // Custom section: skip
                sr.pos = payload.len();
            }
            1 => {
                // Type section
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let form = sr.read_byte()?;
                    if form != 0x60 {
                        return Err(format!("invalid functype form 0x{:02x}", form));
                    }
                    let pn = sr.read_u32_leb()?;
                    for _ in 0..pn {
                        let vt = sr.read_byte()?;
                        if !is_valid_valtype(vt) {
                            return Err(format!("invalid param valtype 0x{:02x}", vt));
                        }
                    }
                    let rn = sr.read_u32_leb()?;
                    for _ in 0..rn {
                        let vt = sr.read_byte()?;
                        if !is_valid_valtype(vt) {
                            return Err(format!("invalid result valtype 0x{:02x}", vt));
                        }
                    }
                }
                num_types = count;
            }
            2 => {
                // Import section
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let _mod_name = sr.read_name()?;
                    let _field_name = sr.read_name()?;
                    let kind = sr.read_byte()?;
                    match kind {
                        0x00 => {
                            let tidx = sr.read_u32_leb()?;
                            if tidx >= num_types {
                                return Err(format!(
                                    "import type index {} out of bounds (types={})",
                                    tidx, num_types
                                ));
                            }
                            num_imported_funcs += 1;
                        }
                        _ => {
                            return Err(format!("unexpected import kind 0x{:02x}", kind));
                        }
                    }
                }
            }
            3 => {
                // Function section
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let tidx = sr.read_u32_leb()?;
                    if tidx >= num_types {
                        return Err(format!(
                            "function type index {} out of bounds (types={})",
                            tidx, num_types
                        ));
                    }
                }
                num_defined_funcs = count;
            }
            5 => {
                // Memory section
                let count = sr.read_u32_leb()?;
                if count != 1 {
                    return Err(format!("expected 1 linear memory, found {}", count));
                }
                let flags = sr.read_byte()?;
                let min_p = sr.read_u32_leb()?;
                if min_p > 65536 {
                    return Err(format!("memory min pages {} exceeds 65536", min_p));
                }
                if flags == 0x01 {
                    let max_p = sr.read_u32_leb()?;
                    if max_p < min_p || max_p > 65536 {
                        return Err(format!(
                            "invalid memory limits min={} max={}",
                            min_p, max_p
                        ));
                    }
                } else if flags != 0x00 {
                    return Err(format!("invalid memory limits flag 0x{:02x}", flags));
                }
                has_memory = true;
                mem_min_pages = min_p;
            }
            6 => {
                // Global section
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let vt = sr.read_byte()?;
                    if !is_valid_valtype(vt) {
                        return Err(format!("invalid global valtype 0x{:02x}", vt));
                    }
                    let mutability = sr.read_byte()?;
                    if mutability > 1 {
                        return Err(format!("invalid global mutability 0x{:02x}", mutability));
                    }
                    let op = sr.read_byte()?;
                    match op {
                        0x41 => {
                            let _ = sr.read_i32_sleb()?;
                        }
                        0x42 => {
                            let _ = sr.read_i64_sleb()?;
                        }
                        0x44 => {
                            let _ = sr.read_bytes(8)?;
                        }
                        _ => return Err(format!("unsupported global init opcode 0x{:02x}", op)),
                    }
                    let end = sr.read_byte()?;
                    if end != 0x0b {
                        return Err("global init expression missing 0x0b end".into());
                    }
                }
                num_globals = count;
            }
            7 => {
                // Export section
                let total_funcs = num_imported_funcs + num_defined_funcs;
                let count = sr.read_u32_leb()?;
                let mut seen: HashSet<&str> = HashSet::new();
                for _ in 0..count {
                    let name = sr.read_name()?;
                    if !seen.insert(name) {
                        return Err(format!("duplicate WASM export name `{}`", name));
                    }
                    let kind = sr.read_byte()?;
                    let idx = sr.read_u32_leb()?;
                    match kind {
                        0x00 => {
                            if idx >= total_funcs {
                                return Err(format!(
                                    "exported func `{}` index {} out of bounds (total={})",
                                    name, idx, total_funcs
                                ));
                            }
                        }
                        0x02 => {
                            if !has_memory || idx != 0 {
                                return Err(format!("invalid exported memory index {}", idx));
                            }
                        }
                        0x03 => {
                            if idx >= num_globals {
                                return Err(format!("exported global index {} out of bounds", idx));
                            }
                        }
                        _ => return Err(format!("unexpected export kind 0x{:02x}", kind)),
                    }
                }
            }
            10 => {
                // Code section
                let total_funcs = num_imported_funcs + num_defined_funcs;
                let count = sr.read_u32_leb()?;
                code_bodies = count;
                if count != num_defined_funcs {
                    return Err(format!(
                        "code body count {} != defined function count {}",
                        count, num_defined_funcs
                    ));
                }
                for body_idx in 0..count {
                    let body_len = sr.read_u32_leb()? as usize;
                    let body_bytes = sr.read_bytes(body_len)?;
                    validate_code_body(
                        body_idx,
                        body_bytes,
                        total_funcs,
                        num_globals,
                        has_memory,
                    )?;
                }
            }
            11 => {
                // Data section
                if !has_memory {
                    return Err("data section present without linear memory".into());
                }
                let count = sr.read_u32_leb()?;
                let mem_cap = (mem_min_pages as u64) * 65536;
                for _ in 0..count {
                    let flags = sr.read_u32_leb()?;
                    if flags != 0 {
                        return Err(format!("unexpected data segment mode {}", flags));
                    }
                    let op = sr.read_byte()?;
                    if op != 0x41 {
                        return Err(format!("expected i32.const in data offset, got 0x{:02x}", op));
                    }
                    let offset = sr.read_i32_sleb()?;
                    if offset < 0 {
                        return Err(format!("negative data segment offset {}", offset));
                    }
                    let end = sr.read_byte()?;
                    if end != 0x0b {
                        return Err("data offset expression missing 0x0b end".into());
                    }
                    let dlen = sr.read_u32_leb()? as usize;
                    let _data = sr.read_bytes(dlen)?;
                    if (offset as u64) + (dlen as u64) > mem_cap {
                        return Err(format!(
                            "data segment [{}..{}] exceeds initial memory capacity {}",
                            offset,
                            (offset as u64) + (dlen as u64),
                            mem_cap
                        ));
                    }
                }
            }
            _ => {
                sr.pos = payload.len();
            }
        }

        if sr.remaining() != 0 {
            return Err(format!(
                "section {} has {} unconsumed trailing bytes",
                sec_id,
                sr.remaining()
            ));
        }
    }

    if num_defined_funcs != code_bodies {
        return Err(format!(
            "defined function count {} != code section body count {}",
            num_defined_funcs, code_bodies
        ));
    }

    Ok(())
}

fn validate_code_body(
    body_idx: u32,
    body_bytes: &[u8],
    total_funcs: u32,
    num_globals: u32,
    has_memory: bool,
) -> Result<(), String> {
    let mut br = ByteReader::new(body_bytes);
    let local_groups = br.read_u32_leb()?;
    for _ in 0..local_groups {
        let _cnt = br.read_u32_leb()?;
        let vt = br.read_byte()?;
        if !is_valid_valtype(vt) {
            return Err(format!(
                "body {}: invalid local valtype 0x{:02x}",
                body_idx, vt
            ));
        }
    }

    let mut stack: Vec<CtrlFrame> = vec![CtrlFrame::Func];
    while br.remaining() > 0 {
        let op = br.read_byte()?;
        match op {
            0x00 | 0x01 | 0x0f | 0x1a | 0x1b => {}
            0x02 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid blocktype 0x{:02x}", body_idx, bt));
                }
                stack.push(CtrlFrame::Block);
            }
            0x03 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid loop blocktype 0x{:02x}", body_idx, bt));
                }
                stack.push(CtrlFrame::Loop);
            }
            0x04 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid if blocktype 0x{:02x}", body_idx, bt));
                }
                stack.push(CtrlFrame::If { saw_else: false });
            }
            0x05 => match stack.last_mut() {
                Some(CtrlFrame::If { saw_else }) if !*saw_else => {
                    *saw_else = true;
                }
                _ => {
                    return Err(format!("body {}: misplaced `else` instruction", body_idx));
                }
            },
            0x0b => {
                if stack.pop().is_none() {
                    return Err(format!("body {}: unexpected `end` instruction", body_idx));
                }
                if stack.is_empty() && br.remaining() > 0 {
                    return Err(format!(
                        "body {}: {} trailing bytes after function `end`",
                        body_idx,
                        br.remaining()
                    ));
                }
            }
            0x0c | 0x0d => {
                let depth = br.read_u32_leb()? as usize;
                if depth >= stack.len() {
                    return Err(format!(
                        "body {}: branch depth {} exceeds control stack {}",
                        body_idx,
                        depth,
                        stack.len()
                    ));
                }
            }
            0x10 => {
                let fidx = br.read_u32_leb()?;
                if fidx >= total_funcs {
                    return Err(format!(
                        "body {}: call target {} out of bounds (total={})",
                        body_idx, fidx, total_funcs
                    ));
                }
            }
            0x20 | 0x21 | 0x22 => {
                let _lidx = br.read_u32_leb()?;
            }
            0x23 | 0x24 => {
                let gidx = br.read_u32_leb()?;
                if gidx >= num_globals {
                    return Err(format!(
                        "body {}: global index {} out of bounds (globals={})",
                        body_idx, gidx, num_globals
                    ));
                }
            }
            0x28..=0x3e => {
                if !has_memory {
                    return Err(format!("body {}: memory op 0x{:02x} without memory", body_idx, op));
                }
                let align = br.read_u32_leb()?;
                let _offset = br.read_u32_leb()?;
                let max_align = match op {
                    0x2c | 0x2d | 0x30 | 0x31 | 0x3a | 0x3c => 0, // 8-bit
                    0x2e | 0x2f | 0x32 | 0x33 | 0x3b | 0x3d => 1, // 16-bit
                    0x28 | 0x2a | 0x34 | 0x35 | 0x36 | 0x38 | 0x3e => 2, // 32-bit
                    0x29 | 0x2b | 0x37 | 0x39 => 3, // 64-bit
                    _ => 3,
                };
                if align > max_align {
                    return Err(format!(
                        "body {}: memory op 0x{:02x} align {} exceeds natural alignment {}",
                        body_idx, op, align, max_align
                    ));
                }
            }
            0x3f | 0x40 => {
                if !has_memory {
                    return Err(format!("body {}: memory.size/grow without memory", body_idx));
                }
                let mem_idx = br.read_byte()?;
                if mem_idx != 0 {
                    return Err(format!("body {}: non-zero memory index {}", body_idx, mem_idx));
                }
            }
            0x41 => {
                let _ = br.read_i32_sleb()?;
            }
            0x42 => {
                let _ = br.read_i64_sleb()?;
            }
            0x43 => {
                let _ = br.read_bytes(4)?;
            }
            0x44 => {
                let _ = br.read_bytes(8)?;
            }
            0x45..=0xc4 => {}
            0xfc => {
                let sub = br.read_u32_leb()?;
                if sub > 0x07 {
                    return Err(format!(
                        "body {}: unsupported 0xfc sub-opcode 0x{:x}",
                        body_idx, sub
                    ));
                }
            }
            other => {
                return Err(format!(
                    "body {}: unrecognized opcode 0x{:02x}",
                    body_idx, other
                ));
            }
        }
    }

    if !stack.is_empty() {
        return Err(format!(
            "body {}: unbalanced control blocks ({} unclosed frames)",
            body_idx,
            stack.len()
        ));
    }
    Ok(())
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sp() -> Span {
        Span {
            start: 0,
            end: 0,
            line: 1,
            col: 1,
        }
    }

    fn ex(kind: ExprKind) -> Expr {
        Expr { kind, span: sp() }
    }

    fn empty_mod(functions: Vec<FnDecl>) -> Module {
        Module {
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions,
        }
    }

    #[test]
    fn emit_wasm_for_range_function() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "sum_to".into(),
            params: vec![Param {
                name: "n".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Int,
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::Let {
                    name: "acc".into(),
                    ownership: Ownership::Mut,
                    ty: None,
                    value: ex(ExprKind::Int(0)),
                    span: sp,
                },
                Stmt::ForRange {
                    var: "i".into(),
                    start: ex(ExprKind::Int(0)),
                    end: ex(ExprKind::Var("n".into())),
                    body: vec![Stmt::Assign {
                        name: "acc".into(),
                        value: ex(ExprKind::Binary {
                            op: BinOp::Add,
                            lhs: Box::new(ex(ExprKind::Var("acc".into()))),
                            rhs: Box::new(ex(ExprKind::Var("i".into()))),
                        }),
                        span: sp,
                    }],
                    span: sp,
                },
                Stmt::Return {
                    value: Some(ex(ExprKind::Var("acc".into()))),
                    span: sp,
                },
            ],
            span: sp,
        }]);
        let bytes = emit_wasm(&m).expect("wasm emission should succeed");
        assert_eq!(&bytes[..4], b"\0asm");
        validate_wasm_binary(&bytes).expect("binary should validate");
    }

    #[test]
    fn emit_wasm_bool_predicate_function() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "is_even".into(),
            params: vec![Param {
                name: "n".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Int,
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Bool,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(ex(ExprKind::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(ex(ExprKind::Binary {
                        op: BinOp::Mod,
                        lhs: Box::new(ex(ExprKind::Var("n".into()))),
                        rhs: Box::new(ex(ExprKind::Int(2))),
                    })),
                    rhs: Box::new(ex(ExprKind::Int(0))),
                })),
                span: sp,
            }],
            span: sp,
        }]);
        let bytes = emit_wasm(&m).expect("wasm bool emission should succeed");
        validate_wasm_binary(&bytes).expect("binary should validate");
    }

    #[test]
    fn emit_wasm_strings_and_linear_memory_standalone() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "greet".into(),
            params: vec![Param {
                name: "who".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Str,
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Str,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(ex(ExprKind::Call {
                    callee: "str_concat".into(),
                    args: vec![
                        ex(ExprKind::Str("Hello, ".into())),
                        ex(ExprKind::Var("who".into())),
                    ],
                })),
                span: sp,
            }],
            span: sp,
        }]);
        let bytes = emit_wasm(&m).expect("standalone string wasm should succeed");
        assert!(bytes.windows(6).any(|w| w == b"memory"));
        assert!(bytes.windows(7).any(|w| w == b"Hello, "));
        assert!(!bytes.windows(8).any(|w| w == b"fd_write"));
    }

    #[test]
    fn emit_wasm_wasi_fd_write_and_start() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "main".into(),
            params: vec![],
            effects: vec!["io".into()],
            ret_ty: TypeExpr::Void,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::ExprStmt {
                    expr: ex(ExprKind::Call {
                        callee: "println".into(),
                        args: vec![ex(ExprKind::Str("Hello WASI!".into()))],
                    }),
                    span: sp,
                },
                Stmt::ExprStmt {
                    expr: ex(ExprKind::Call {
                        callee: "print".into(),
                        args: vec![ex(ExprKind::Int(42))],
                    }),
                    span: sp,
                },
            ],
            span: sp,
        }]);
        let bytes = emit_wasm_wasi(&m).expect("WASI emission should succeed");
        assert!(bytes.windows(22).any(|w| w == b"wasi_snapshot_preview1"));
        assert!(bytes.windows(8).any(|w| w == b"fd_write"));
        assert!(bytes.windows(6).any(|w| w == b"_start"));
        assert!(bytes.windows(6).any(|w| w == b"memory"));
        assert!(bytes.windows(11).any(|w| w == b"Hello WASI!"));
        let auto_bytes = emit_wasm(&m).expect("auto-fallback to WASI should succeed");
        assert_eq!(bytes, auto_bytes);
    }

    #[test]
    fn encode_leb_boundaries() {
        for &v in &[0i32, 1, 63, 64, 127, 128, -1, -64, -65, i32::MIN, i32::MAX] {
            let mut out = Vec::new();
            encode_i32_sleb(v, &mut out);
            let mut r = ByteReader::new(&out);
            assert_eq!(r.read_i32_sleb().unwrap(), v);
            assert_eq!(r.remaining(), 0);
        }
        for &v in &[0i64, 63, 64, -1, -64, -65, i64::MIN, i64::MAX] {
            let mut out = Vec::new();
            encode_i64_sleb(v, &mut out);
            let mut r = ByteReader::new(&out);
            assert_eq!(r.read_i64_sleb().unwrap(), v);
            assert_eq!(r.remaining(), 0);
        }
        for &v in &[0u32, 127, 128, 16384, u32::MAX] {
            let mut out = Vec::new();
            encode_u32_leb(v, &mut out);
            let mut r = ByteReader::new(&out);
            assert_eq!(r.read_u32_leb().unwrap(), v);
            assert_eq!(r.remaining(), 0);
        }
    }

    #[test]
    fn emit_wasm_f64_ops_casts_and_float_to_str() {
        let sp = sp();
        let m = empty_mod(vec![
            FnDecl {
                name: "fmath".into(),
                params: vec![
                    Param {
                        name: "a".into(),
                        ownership: Ownership::Let,
                        ty: TypeExpr::Float,
                        span: sp,
                    },
                    Param {
                        name: "b".into(),
                        ownership: Ownership::Let,
                        ty: TypeExpr::Int,
                        span: sp,
                    },
                ],
                effects: vec![],
                ret_ty: TypeExpr::Float,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "bf".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: ex(ExprKind::Call {
                            callee: "int_to_float".into(),
                            args: vec![ex(ExprKind::Var("b".into()))],
                        }),
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(ex(ExprKind::Unary {
                            op: UnOp::Neg,
                            expr: Box::new(ex(ExprKind::Binary {
                                op: BinOp::Div,
                                lhs: Box::new(ex(ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(ex(ExprKind::Var("a".into()))),
                                    rhs: Box::new(ex(ExprKind::Var("bf".into()))),
                                })),
                                rhs: Box::new(ex(ExprKind::Float(2.0))),
                            })),
                        })),
                        span: sp,
                    },
                ],
                span: sp,
            },
            FnDecl {
                name: "trunc_and_fmt".into(),
                params: vec![Param {
                    name: "x".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Float,
                    span: sp,
                }],
                effects: vec![],
                ret_ty: TypeExpr::Str,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "n".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Int),
                        value: ex(ExprKind::Call {
                            callee: "float_to_int".into(),
                            args: vec![ex(ExprKind::Var("x".into()))],
                        }),
                        span: sp,
                    },
                    Stmt::If {
                        cond: ex(ExprKind::Binary {
                            op: BinOp::Ge,
                            lhs: Box::new(ex(ExprKind::Var("x".into()))),
                            rhs: Box::new(ex(ExprKind::Float(0.0))),
                        }),
                        then_body: vec![Stmt::Return {
                            value: Some(ex(ExprKind::Call {
                                callee: "float_to_str".into(),
                                args: vec![ex(ExprKind::Var("x".into()))],
                            })),
                            span: sp,
                        }],
                        else_body: vec![Stmt::Return {
                            value: Some(ex(ExprKind::Call {
                                callee: "int_to_str".into(),
                                args: vec![ex(ExprKind::Var("n".into()))],
                            })),
                            span: sp,
                        }],
                        span: sp,
                    },
                ],
                span: sp,
            },
        ]);
        let bytes = emit_wasm(&m).expect("f64 standalone emission should succeed");
        validate_wasm_binary(&bytes).expect("f64 module must validate");
        assert!(!bytes.windows(8).any(|w| w == b"fd_write"));
        assert!(bytes.windows(3).any(|w| w == b"nan"));
        assert!(bytes.windows(4).any(|w| w == b"-inf"));
    }

    #[test]
    fn emit_wasm_structs_nested_and_enums_match() {
        let sp = sp();
        let m = Module {
            name: None,
            structs: vec![
                StructDecl {
                    name: "Vec2".into(),
                    fields: vec![
                        FieldDecl {
                            name: "x".into(),
                            ty: TypeExpr::Float,
                            span: sp,
                        },
                        FieldDecl {
                            name: "y".into(),
                            ty: TypeExpr::Float,
                            span: sp,
                        },
                    ],
                    span: sp,
                },
                StructDecl {
                    name: "Body".into(),
                    fields: vec![
                        FieldDecl {
                            name: "pos".into(),
                            ty: TypeExpr::Named("Vec2".into(), vec![]),
                            span: sp,
                        },
                        FieldDecl {
                            name: "active".into(),
                            ty: TypeExpr::Bool,
                            span: sp,
                        },
                        FieldDecl {
                            name: "tag".into(),
                            ty: TypeExpr::Int,
                            span: sp,
                        },
                    ],
                    span: sp,
                },
            ],
            enums: vec![EnumDecl {
                name: "Axis".into(),
                variants: vec!["X".into(), "Y".into()],
                span: sp,
            }],
            tests: vec![],
            functions: vec![
                FnDecl {
                    name: "make_body".into(),
                    params: vec![Param {
                        name: "t".into(),
                        ownership: Ownership::Let,
                        ty: TypeExpr::Int,
                        span: sp,
                    }],
                    effects: vec![],
                    ret_ty: TypeExpr::Named("Body".into(), vec![]),
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![Stmt::Return {
                        value: Some(ex(ExprKind::StructInit {
                            ty_name: "Body".into(),
                            fields: vec![
                                (
                                    "pos".into(),
                                    ex(ExprKind::StructInit {
                                        ty_name: "Vec2".into(),
                                        fields: vec![
                                            ("x".into(), ex(ExprKind::Float(1.5))),
                                            ("y".into(), ex(ExprKind::Float(2.5))),
                                        ],
                                    }),
                                ),
                                ("active".into(), ex(ExprKind::Bool(true))),
                                ("tag".into(), ex(ExprKind::Var("t".into()))),
                            ],
                        })),
                        span: sp,
                    }],
                    span: sp,
                },
                FnDecl {
                    name: "pick_axis".into(),
                    params: vec![
                        Param {
                            name: "b".into(),
                            ownership: Ownership::Let,
                            ty: TypeExpr::Named("Body".into(), vec![]),
                            span: sp,
                        },
                        Param {
                            name: "ax".into(),
                            ownership: Ownership::Let,
                            ty: TypeExpr::Named("Axis".into(), vec![]),
                            span: sp,
                        },
                    ],
                    effects: vec![],
                    ret_ty: TypeExpr::Float,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![Stmt::Match {
                        scrutinee: ex(ExprKind::Var("ax".into())),
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::EnumVariant {
                                    enum_name: "Axis".into(),
                                    variant: "X".into(),
                                },
                                body: vec![Stmt::Return {
                                    value: Some(ex(ExprKind::Field {
                                        target: Box::new(ex(ExprKind::Field {
                                            target: Box::new(ex(ExprKind::Var("b".into()))),
                                            field: "pos".into(),
                                        })),
                                        field: "x".into(),
                                    })),
                                    span: sp,
                                }],
                                span: sp,
                            },
                            MatchArm {
                                pattern: MatchPattern::Wildcard,
                                body: vec![Stmt::Return {
                                    value: Some(ex(ExprKind::Field {
                                        target: Box::new(ex(ExprKind::Field {
                                            target: Box::new(ex(ExprKind::Var("b".into()))),
                                            field: "pos".into(),
                                        })),
                                        field: "y".into(),
                                    })),
                                    span: sp,
                                }],
                                span: sp,
                            },
                        ],
                        span: sp,
                    }],
                    span: sp,
                },
            ],
        };
        let bytes = emit_wasm(&m).expect("nested struct + enum wasm should succeed");
        validate_wasm_binary(&bytes).expect("struct+enum module must validate");
        assert!(bytes.windows(13).any(|w| w == b"__vexil_alloc"));
        assert!(!bytes.windows(8).any(|w| w == b"fd_write"));
    }

    #[test]
    fn emit_wasm_scoped_shadowing_different_types_and_short_circuit() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "shadow_test".into(),
            params: vec![Param {
                name: "flag".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Bool,
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::If {
                    cond: ex(ExprKind::Binary {
                        op: BinOp::And,
                        lhs: Box::new(ex(ExprKind::Var("flag".into()))),
                        rhs: Box::new(ex(ExprKind::Binary {
                            op: BinOp::Or,
                            lhs: Box::new(ex(ExprKind::Bool(false))),
                            rhs: Box::new(ex(ExprKind::Bool(true))),
                        })),
                    }),
                    then_body: vec![
                        Stmt::Let {
                            name: "x".into(),
                            ownership: Ownership::Let,
                            ty: Some(TypeExpr::Float),
                            value: ex(ExprKind::Float(3.5)),
                            span: sp,
                        },
                        // unused float expr drop test
                        Stmt::ExprStmt {
                            expr: ex(ExprKind::Binary {
                                op: BinOp::Add,
                                lhs: Box::new(ex(ExprKind::Var("x".into()))),
                                rhs: Box::new(ex(ExprKind::Float(1.0))),
                            }),
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(ex(ExprKind::Call {
                                callee: "float_to_int".into(),
                                args: vec![ex(ExprKind::Var("x".into()))],
                            })),
                            span: sp,
                        },
                    ],
                    else_body: vec![
                        // Same variable name `x` with different type (`int` vs `float`)
                        Stmt::Let {
                            name: "x".into(),
                            ownership: Ownership::Let,
                            ty: Some(TypeExpr::Int),
                            value: ex(ExprKind::Int(99)),
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(ex(ExprKind::Var("x".into()))),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
            ],
            span: sp,
        }]);
        let bytes = emit_wasm(&m).expect("shadowed types + short-circuit should succeed");
        validate_wasm_binary(&bytes).expect("must validate cleanly");
    }

    #[test]
    fn emit_wasm_wasi_stderr_assert_and_main_exit_code() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "main".into(),
            params: vec![],
            effects: vec!["io".into()],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::ExprStmt {
                    expr: ex(ExprKind::Call {
                        callee: "eprintln".into(),
                        args: vec![ex(ExprKind::Str("warn".into()))],
                    }),
                    span: sp,
                },
                Stmt::ExprStmt {
                    expr: ex(ExprKind::Call {
                        callee: "eprint".into(),
                        args: vec![ex(ExprKind::Str("err:".into()))],
                    }),
                    span: sp,
                },
                Stmt::ExprStmt {
                    expr: ex(ExprKind::Call {
                        callee: "assert".into(),
                        args: vec![ex(ExprKind::Bool(true))],
                    }),
                    span: sp,
                },
                Stmt::Return {
                    value: Some(ex(ExprKind::Int(42))),
                    span: sp,
                },
            ],
            span: sp,
        }]);
        let bytes = emit_wasm_wasi(&m).expect("WASI exit code + stderr should succeed");
        validate_wasm_binary(&bytes).expect("WASI module must validate");
        assert!(bytes.windows(8).any(|w| w == b"fd_write"));
        assert!(bytes.windows(9).any(|w| w == b"proc_exit"));
        assert!(bytes.windows(6).any(|w| w == b"_start"));
        assert!(bytes.windows(23).any(|w| w == ASSERT_FAIL_MSG.as_bytes()));
    }

    #[test]
    fn emit_wasm_large_data_segment_and_deep_blocks() {
        let sp = sp();
        let big_str: String = "A".repeat(70_000);
        let mut inner = vec![Stmt::Return {
            value: Some(ex(ExprKind::Call {
                callee: "str_len".into(),
                args: vec![ex(ExprKind::Str(big_str))],
            })),
            span: sp,
        }];
        for _ in 0..10 {
            inner = vec![Stmt::If {
                cond: ex(ExprKind::Bool(true)),
                then_body: inner,
                else_body: vec![],
                span: sp,
            }];
        }
        let m = empty_mod(vec![FnDecl {
            name: "deep_big".into(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: inner,
            span: sp,
        }]);
        let bytes = emit_wasm(&m).expect("large data segment + deep blocks should succeed");
        validate_wasm_binary(&bytes).expect("must allocate >=2 initial pages and validate");
    }

    #[test]
    fn validator_rejects_corrupted_binaries() {
        assert!(validate_wasm_binary(&[0, 1, 2]).is_err());
        assert!(validate_wasm_binary(b"bad!\x01\x00\x00\x00").is_err());
        // Out-of-order sections (section 3 before section 1)
        let bad_order = vec![
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
            3, 1, 0, // func sec
            1, 1, 0, // type sec
        ];
        assert!(validate_wasm_binary(&bad_order).is_err());
        // Unbalanced block in code body
        let bad_block = vec![
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
            1, 4, 1, 0x60, 0, 0, // type ()->()
            3, 2, 1, 0, // func 0 -> type 0
            10, 6, 1, 4, 0, 0x02, 0x40, 0x0b, // missing outer end!
        ];
        assert!(validate_wasm_binary(&bad_block).is_err());
    }
}
