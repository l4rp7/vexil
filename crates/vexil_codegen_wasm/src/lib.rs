//! Direct pure-Rust WebAssembly binary emitter for Vexil (`.vxl`) — v1.0.0.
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

#[derive(Clone, PartialEq, Eq, Debug)]
enum WasmVal {
    I64,
    U64,
    F64,
    I32,
    Str,                                     // i64 fat pointer: low 32 bits = ptr, high 32 bits = len
    Struct(u32),                             // i32 pointer to 8-byte-aligned linear-memory record
    Enum(u32),                               // i32 discriminant (0..N-1)
    List(Box<WasmVal>),                      // i32 pointer to 12-byte header { data_ptr: i32, len: i32, cap: i32 }
    Option(Box<WasmVal>),                    // i32 pointer to 16-byte heap { tag: i32 (0=None,1=Some), val @ 8 }
    Result(Box<WasmVal>, Box<WasmVal>),      // i32 pointer to 16-byte heap { tag: i32 (0=Err,1=Ok), val @ 8 }
    Any,                                     // polymorphic placeholder for `[]`, `None`, `Ok`, `Err`
    Void,
}

impl WasmVal {
    fn byte(&self) -> u8 {
        match self {
            WasmVal::I64 | WasmVal::U64 | WasmVal::Str | WasmVal::Any => 0x7e, // i64
            WasmVal::F64 => 0x7c,                                              // f64
            WasmVal::I32
            | WasmVal::Struct(_)
            | WasmVal::Enum(_)
            | WasmVal::List(_)
            | WasmVal::Option(_)
            | WasmVal::Result(_, _) => 0x7f, // i32
            WasmVal::Void => 0x40,           // empty block type
        }
    }

    fn unify(&self, other: &WasmVal) -> Option<WasmVal> {
        match (self, other) {
            (WasmVal::Any, x) | (x, WasmVal::Any) => Some(x.clone()),
            (WasmVal::I64, WasmVal::U64) | (WasmVal::U64, WasmVal::I64) => Some(WasmVal::U64),
            (WasmVal::List(a), WasmVal::List(b)) => {
                a.unify(b).map(|u| WasmVal::List(Box::new(u)))
            }
            (WasmVal::Option(a), WasmVal::Option(b)) => {
                a.unify(b).map(|u| WasmVal::Option(Box::new(u)))
            }
            (WasmVal::Result(o1, e1), WasmVal::Result(o2, e2)) => Some(WasmVal::Result(
                Box::new(o1.unify(o2)?),
                Box::new(e1.unify(e2)?),
            )),
            (a, b) if a == b => Some(a.clone()),
            _ => None,
        }
    }

    fn uses_heap(&self) -> bool {
        matches!(
            self,
            WasmVal::Struct(_)
                | WasmVal::List(_)
                | WasmVal::Option(_)
                | WasmVal::Result(_, _)
        )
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
    has_payloads: bool,
    payloads: Vec<Vec<WasmVal>>,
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

        // 1. Register enums
        for ed in &m.enums {
            let id = tables.enums.len() as u32;
            tables.enum_by_name.insert(ed.name.clone(), id);
            tables.enums.push(EnumLayout {
                variants: ed.variants.clone(),
                has_payloads: ed.has_payloads(),
                payloads: vec![Vec::new(); ed.variants.len()],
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
                let ok = sd.fields.iter().all(|f| {
                    struct_field_ty_ok(&f.ty, &candidate_names, &tables.enum_by_name)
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

        // 3. Resolve algebraic enum payload WasmVals now that structs & enums are registered
        for ed in &m.enums {
            if let Some(&eid) = tables.enum_by_name.get(&ed.name) {
                let mut resolved = Vec::with_capacity(ed.variants.len());
                for vi in 0..ed.variants.len() {
                    let mut vals = Vec::new();
                    if let Some(p_tys) = ed.variant_payloads.get(vi) {
                        for ty in p_tys {
                            vals.push(wasm_param_ty(ty, &tables).unwrap_or(WasmVal::Any));
                        }
                    }
                    resolved.push(vals);
                }
                tables.enums[eid as usize].payloads = resolved;
            }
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

fn struct_field_ty_ok(
    ty: &TypeExpr,
    candidate_names: &HashSet<String>,
    enums: &HashMap<String, u32>,
) -> bool {
    match ty {
        TypeExpr::Int | TypeExpr::Uint | TypeExpr::Float | TypeExpr::Bool | TypeExpr::Str => true,
        TypeExpr::Named(n, args) if n == "List" && args.len() == 1 => {
            struct_field_ty_ok(&args[0], candidate_names, enums)
        }
        TypeExpr::Named(n, args) if n == "Option" && args.len() == 1 => {
            struct_field_ty_ok(&args[0], candidate_names, enums)
        }
        TypeExpr::Named(n, args) if n == "Result" && args.len() == 2 => {
            struct_field_ty_ok(&args[0], candidate_names, enums)
                && struct_field_ty_ok(&args[1], candidate_names, enums)
        }
        TypeExpr::Result(ok, err) => {
            (matches!(ok.as_ref(), TypeExpr::Void)
                || struct_field_ty_ok(ok, candidate_names, enums))
                && struct_field_ty_ok(err, candidate_names, enums)
        }
        TypeExpr::Named(n, args) if args.is_empty() => {
            candidate_names.contains(n) || enums.contains_key(n)
        }
        _ => false,
    }
}

fn wasm_param_ty(ty: &TypeExpr, tables: &TypeTables) -> Option<WasmVal> {
    match ty {
        TypeExpr::Int => Some(WasmVal::I64),
        TypeExpr::Uint => Some(WasmVal::U64),
        TypeExpr::Float => Some(WasmVal::F64),
        TypeExpr::Bool => Some(WasmVal::I32),
        TypeExpr::Str => Some(WasmVal::Str),
        TypeExpr::Named(name, args) if name == "List" && args.len() == 1 => {
            Some(WasmVal::List(Box::new(wasm_param_ty(&args[0], tables)?)))
        }
        TypeExpr::Named(name, args) if name == "Option" && args.len() == 1 => {
            Some(WasmVal::Option(Box::new(wasm_param_ty(&args[0], tables)?)))
        }
        TypeExpr::Named(name, args) if name == "Result" && args.len() == 2 => {
            Some(WasmVal::Result(
                Box::new(wasm_ret_ty(&args[0], tables)?),
                Box::new(wasm_param_ty(&args[1], tables)?),
            ))
        }
        TypeExpr::Result(ok, err) => Some(WasmVal::Result(
            Box::new(wasm_ret_ty(ok, tables)?),
            Box::new(wasm_param_ty(err, tables)?),
        )),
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

fn emit_default_val(v: &WasmVal, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::U64 | WasmVal::Str | WasmVal::Any => emit_i64_const(0, out),
        WasmVal::F64 => emit_f64_const(0.0, out),
        WasmVal::I32
        | WasmVal::Struct(_)
        | WasmVal::Enum(_)
        | WasmVal::List(_)
        | WasmVal::Option(_)
        | WasmVal::Result(_, _) => emit_i32_const(0, out),
        WasmVal::Void => {}
    }
}

fn emit_field_load(v: &WasmVal, offset: u32, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::U64 | WasmVal::Str | WasmVal::Any => {
            out.push(0x29); // i64.load
            emit_memarg(3, offset, out);
        }
        WasmVal::F64 => {
            out.push(0x2b); // f64.load
            emit_memarg(3, offset, out);
        }
        WasmVal::I32
        | WasmVal::Struct(_)
        | WasmVal::Enum(_)
        | WasmVal::List(_)
        | WasmVal::Option(_)
        | WasmVal::Result(_, _) => {
            out.push(0x28); // i32.load (align=2, never 3!)
            emit_memarg(2, offset, out);
        }
        WasmVal::Void => {}
    }
}

fn emit_field_store(v: &WasmVal, offset: u32, out: &mut Vec<u8>) {
    match v {
        WasmVal::I64 | WasmVal::U64 | WasmVal::Str | WasmVal::Any => {
            out.push(0x37); // i64.store
            emit_memarg(3, offset, out);
        }
        WasmVal::F64 => {
            out.push(0x39); // f64.store
            emit_memarg(3, offset, out);
        }
        WasmVal::I32
        | WasmVal::Struct(_)
        | WasmVal::Enum(_)
        | WasmVal::List(_)
        | WasmVal::Option(_)
        | WasmVal::Result(_, _) => {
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
    uses_heap: bool,
    needs_memory: bool,
    needs_fd_write: bool,
    needs_proc_exit: bool,
    uses_wasi_clock: bool,
    uses_wasi_args: bool,
    uses_wasi_env: bool,
    need_alloc: bool,
    need_str_concat: bool,
    need_str_eq: bool,
    need_str_contains: bool,
    need_str_slice: bool,
    need_str_trim: bool,
    need_str_starts_with: bool,
    need_str_ends_with: bool,
    need_str_to_int: bool,
    need_int_to_str: bool,
    need_float_to_str: bool,
    need_list_new: bool,
    need_list_push_slot: bool,
    need_list_pop: bool,
    need_list_sum_i64: bool,
    need_list_min_i64: bool,
    need_list_max_i64: bool,
    need_list_sum_f64: bool,
    need_list_min_f64: bool,
    need_list_max_f64: bool,
    need_write_fd: bool,
    need_print_int: bool,
    need_assert_fail: bool,
    need_sin: bool,
    need_fb_alloc: bool,
    need_fb_set_px: bool,
    need_fb_get_px: bool,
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
        if self.uses_wasi_clock || self.uses_wasi_args || self.uses_wasi_env {
            self.needs_memory = true;
        }
        if self.uses_wasi_args || self.uses_wasi_env {
            self.need_alloc = true;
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
        if self.need_str_to_int {
            pool.intern("str_to_int: empty string");
            pool.intern("str_to_int: invalid integer");
            pool.intern("str_to_int: integer out of range");
            pool.intern("str_to_int: trailing characters");
            self.need_alloc = true;
            self.needs_memory = true;
        }
        if self.need_int_to_str
            || self.need_str_concat
            || self.need_list_new
            || self.need_list_push_slot
            || self.need_list_pop
            || self.need_list_min_i64
            || self.need_list_max_i64
            || self.need_list_min_f64
            || self.need_list_max_f64
        {
            self.need_alloc = true;
            self.needs_memory = true;
        }
        if self.need_str_eq
            || self.need_str_contains
            || self.need_str_slice
            || self.need_str_trim
            || self.need_str_starts_with
            || self.need_str_ends_with
            || self.need_list_sum_i64
            || self.need_list_sum_f64
        {
            self.needs_memory = true;
        }
        if self.need_fb_alloc {
            self.need_alloc = true;
            self.needs_memory = true;
        }
        if self.uses_strings || self.uses_structs || self.uses_heap {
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
    clock_time_get: Option<u32>,
    args_sizes_get: Option<u32>,
    args_get: Option<u32>,
    environ_sizes_get: Option<u32>,
    environ_get: Option<u32>,
    wasi_arg_count: Option<u32>,
    wasi_arg_get: Option<u32>,
    wasi_env_get: Option<u32>,
    alloc: Option<u32>,
    str_concat: Option<u32>,
    str_eq: Option<u32>,
    str_contains: Option<u32>,
    str_slice: Option<u32>,
    str_trim: Option<u32>,
    str_starts_with: Option<u32>,
    str_ends_with: Option<u32>,
    str_to_int: Option<u32>,
    int_to_str: Option<u32>,
    float_to_str: Option<u32>,
    sin: Option<u32>,
    fb_alloc: Option<u32>,
    fb_set_px: Option<u32>,
    fb_get_px: Option<u32>,
    list_new: Option<u32>,
    alloc_buf: Option<u32>,
    free_buf: Option<u32>,
    list_push_slot: Option<u32>,
    list_pop: Option<u32>,
    list_sum_i64: Option<u32>,
    list_min_i64: Option<u32>,
    list_max_i64: Option<u32>,
    list_sum_f64: Option<u32>,
    list_min_f64: Option<u32>,
    list_max_f64: Option<u32>,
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
            if let Some(ty) = scope.get(name) {
                return Some(ty.clone());
            }
        }
        None
    }
}

fn builtin_ret_ty(callee: &str) -> Option<WasmVal> {
    match callee {
        "str_len" | "len" | "float_to_int" | "now_ms" | "arg_count" | "fb_alloc" | "fb_get_px" => Some(WasmVal::I64),
        "arg_get" | "env_get" => Some(WasmVal::Option(Box::new(WasmVal::Str))),
        "int_to_float" | "sqrt" | "fabs" | "ceil" | "floor" | "fmin" | "fmax" | "sin" | "cos" => Some(WasmVal::F64),
        "str_concat" | "str_slice" | "str_trim" | "int_to_str" | "float_to_str" => {
            Some(WasmVal::Str)
        }
        "str_eq"
        | "str_contains"
        | "str_starts_with"
        | "str_ends_with"
        | "is_some"
        | "is_none"
        | "is_ok"
        | "is_err" => Some(WasmVal::I32),
        "str_to_int" => Some(WasmVal::Result(
            Box::new(WasmVal::I64),
            Box::new(WasmVal::Str),
        )),
        "println" | "print" | "eprintln" | "eprint" | "assert" | "exit" | "fb_set_px" => Some(WasmVal::Void),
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
        ExprKind::Var(n) => {
            if let Some(t) = scopes.get(n) {
                Some(t)
            } else if n == "None" {
                Some(WasmVal::Option(Box::new(WasmVal::Any)))
            } else {
                None
            }
        }
        ExprKind::EnumVariant { enum_name, variant, .. } => {
            tables
                .lookup_enum_variant(enum_name, variant)
                .map(|(eid, _)| WasmVal::Enum(eid))
        }
        ExprKind::StructInit { ty_name, .. } => tables.struct_id(ty_name).map(WasmVal::Struct),
        ExprKind::Field { target, field } => {
            let tval = infer_expr_val(target, scopes, fn_ret_tys, tables)?;
            match tval {
                WasmVal::Struct(sid) => {
                    tables.structs[sid as usize].field(field).map(|f| f.val.clone())
                }
                _ => None,
            }
        }
        ExprKind::ListLit(elems) => {
            let mut acc = WasmVal::Any;
            for el in elems {
                let et = infer_expr_val(el, scopes, fn_ret_tys, tables)?;
                acc = acc.unify(&et)?;
            }
            Some(WasmVal::List(Box::new(acc)))
        }
        ExprKind::Index { target, .. } => {
            match infer_expr_val(target, scopes, fn_ret_tys, tables)? {
                WasmVal::List(elem) => Some(*elem),
                _ => None,
            }
        }
        ExprKind::Try(inner) => match infer_expr_val(inner, scopes, fn_ret_tys, tables)? {
            WasmVal::Option(inner_ty) => Some(*inner_ty),
            WasmVal::Result(ok_ty, _) => Some(*ok_ty),
            _ => None,
        },
        ExprKind::IfExpr {
            then_expr,
            else_expr,
            ..
        } => {
            let tt = infer_expr_val(then_expr, scopes, fn_ret_tys, tables)?;
            let et = infer_expr_val(else_expr, scopes, fn_ret_tys, tables)?;
            tt.unify(&et)
        }
        ExprKind::Unary { op: UnOp::Not, .. } => Some(WasmVal::I32),
        ExprKind::Unary { op: UnOp::Neg | UnOp::BitNot, expr } => infer_expr_val(expr, scopes, fn_ret_tys, tables),
        ExprKind::Binary { op, lhs, rhs } => match op {
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::Le
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Some(WasmVal::I32),
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Mod
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr => {
                let lt = infer_expr_val(lhs, scopes, fn_ret_tys, tables)?;
                let rt = infer_expr_val(rhs, scopes, fn_ret_tys, tables)?;
                lt.unify(&rt)
            }
        },
        ExprKind::Call { callee, args } => match callee.as_str() {
            "Some" if args.len() == 1 => {
                let inner = infer_expr_val(&args[0], scopes, fn_ret_tys, tables)?;
                Some(WasmVal::Option(Box::new(inner)))
            }
            "None" if args.is_empty() => Some(WasmVal::Option(Box::new(WasmVal::Any))),
            "Ok" if args.len() == 1 => {
                let ok = infer_expr_val(&args[0], scopes, fn_ret_tys, tables)?;
                Some(WasmVal::Result(Box::new(ok), Box::new(WasmVal::Any)))
            }
            "Err" if args.len() == 1 => {
                let err = infer_expr_val(&args[0], scopes, fn_ret_tys, tables)?;
                Some(WasmVal::Result(Box::new(WasmVal::Any), Box::new(err)))
            }
            "unwrap_or" if args.len() == 2 => {
                let container = infer_expr_val(&args[0], scopes, fn_ret_tys, tables)?;
                let def = infer_expr_val(&args[1], scopes, fn_ret_tys, tables)?;
                let inner = match container {
                    WasmVal::Option(t) => *t,
                    WasmVal::Result(t, _) => *t,
                    _ => return None,
                };
                inner.unify(&def)
            }
            "list_push" if args.len() == 2 => {
                let lt = infer_expr_val(&args[0], scopes, fn_ret_tys, tables)?;
                let vt = infer_expr_val(&args[1], scopes, fn_ret_tys, tables)?;
                match lt {
                    WasmVal::List(elem) => Some(WasmVal::List(Box::new(elem.unify(&vt)?))),
                    _ => None,
                }
            }
            "list_pop" if args.len() == 1 => {
                match infer_expr_val(&args[0], scopes, fn_ret_tys, tables)? {
                    WasmVal::List(elem) => Some(WasmVal::Option(elem)),
                    _ => None,
                }
            }
            "list_sum" if args.len() == 1 => {
                match infer_expr_val(&args[0], scopes, fn_ret_tys, tables)? {
                    WasmVal::List(elem) => match *elem {
                        WasmVal::F64 => Some(WasmVal::F64),
                        WasmVal::U64 => Some(WasmVal::U64),
                        WasmVal::I64 | WasmVal::Any => Some(WasmVal::I64),
                        _ => None,
                    },
                    _ => None,
                }
            }
            "list_min" | "list_max" if args.len() == 1 => {
                match infer_expr_val(&args[0], scopes, fn_ret_tys, tables)? {
                    WasmVal::List(elem) => match *elem {
                        WasmVal::F64 => Some(WasmVal::Option(Box::new(WasmVal::F64))),
                        WasmVal::I64 | WasmVal::Any => {
                            Some(WasmVal::Option(Box::new(WasmVal::I64)))
                        }
                        _ => None,
                    },
                    _ => None,
                }
            }
            other => {
                if let Some(b) = builtin_ret_ty(other) {
                    Some(b)
                } else {
                    fn_ret_tys.get(other).cloned()
                }
            }
        },
        ExprKind::MethodCall { .. } | ExprKind::Closure { .. } => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn expr_supported(
    e: &Expr,
    scopes: &ScopeTypes,
    allowed_fns: &HashSet<&str>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    ret_val: &WasmVal,
    allow_io: bool,
) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => true,
        ExprKind::Var(n) => scopes.get(n).is_some() || n == "None",
        ExprKind::EnumVariant { enum_name, variant, args } => {
            if let Some((eid, tag)) = tables.lookup_enum_variant(enum_name, variant) {
                let p_vals = &tables.enums[eid as usize].payloads[tag as usize];
                args.len() == p_vals.len()
                    && !p_vals.iter().any(|v| matches!(v, WasmVal::Any))
                    && args.iter().all(|a| expr_supported(a, scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io))
            } else {
                false
            }
        }
        ExprKind::StructInit { ty_name, fields } => {
            let sid = match tables.struct_id(ty_name) {
                Some(id) => id,
                None => return false,
            };
            let layout = &tables.structs[sid as usize];
            fields.iter().all(|(fname, fexpr)| {
                layout.field(fname).is_some()
                    && expr_supported(
                        fexpr,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                    )
            })
        }
        ExprKind::Field { target, field } => {
            if !expr_supported(
                target,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
                return false;
            }
            match infer_expr_val(target, scopes, fn_ret_tys, tables) {
                Some(WasmVal::Struct(sid)) => tables.structs[sid as usize].field(field).is_some(),
                _ => false,
            }
        }
        ExprKind::ListLit(elems) => {
            let mut acc = WasmVal::Any;
            for el in elems {
                if !expr_supported(
                    el,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    return false;
                }
                let et = match infer_expr_val(el, scopes, fn_ret_tys, tables) {
                    Some(v) if v != WasmVal::Void => v,
                    _ => return false,
                };
                acc = match acc.unify(&et) {
                    Some(u) => u,
                    None => return false,
                };
            }
            true
        }
        ExprKind::Index { target, index } => {
            if !expr_supported(
                target,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) || !expr_supported(
                index,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
                return false;
            }
            let target_ok = matches!(
                infer_expr_val(target, scopes, fn_ret_tys, tables),
                Some(WasmVal::List(_))
            );
            let idx_ok = matches!(
                infer_expr_val(index, scopes, fn_ret_tys, tables),
                Some(WasmVal::I64 | WasmVal::U64)
            );
            target_ok && idx_ok
        }
        ExprKind::Try(inner) => {
            if !expr_supported(
                inner,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
                return false;
            }
            match (infer_expr_val(inner, scopes, fn_ret_tys, tables), ret_val) {
                (Some(WasmVal::Option(_)), WasmVal::Option(_)) => true,
                (Some(WasmVal::Result(_, e1)), WasmVal::Result(_, e2)) => e1.unify(e2).is_some(),
                _ => false,
            }
        }
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            if !expr_supported(
                cond,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) || !expr_supported(
                then_expr,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) || !expr_supported(
                else_expr,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
                return false;
            }
            if infer_expr_val(cond, scopes, fn_ret_tys, tables) != Some(WasmVal::I32) {
                return false;
            }
            match (
                infer_expr_val(then_expr, scopes, fn_ret_tys, tables),
                infer_expr_val(else_expr, scopes, fn_ret_tys, tables),
            ) {
                (Some(t), Some(e)) => t.unify(&e).is_some(),
                _ => false,
            }
        }
        ExprKind::Unary { op, expr } => {
            if !expr_supported(
                expr,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
                return false;
            }
            match (op, infer_expr_val(expr, scopes, fn_ret_tys, tables)) {
                (UnOp::Neg, Some(WasmVal::I64) | Some(WasmVal::F64)) => true,
                (UnOp::Not, Some(WasmVal::I32)) => true,
                (UnOp::BitNot, Some(WasmVal::I64) | Some(WasmVal::U64)) => true,
                _ => false,
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            if !expr_supported(
                lhs,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) || !expr_supported(
                rhs,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ) {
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
            let unified = match lt.unify(&rt) {
                Some(u) => u,
                None => return false,
            };
            match (op, unified) {
                (
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Mod
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::Shl
                    | BinOp::Shr,
                    WasmVal::I64 | WasmVal::U64,
                ) => true,
                (
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge,
                    WasmVal::I64 | WasmVal::U64 | WasmVal::F64,
                ) => true,
                (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, WasmVal::F64) => true,
                (BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or, WasmVal::I32) => true,
                (BinOp::Eq | BinOp::Ne, WasmVal::Str) => true,
                (BinOp::Eq | BinOp::Ne, WasmVal::Enum(eid)) => !tables.enums[eid as usize].has_payloads,
                _ => false,
            }
        }
        ExprKind::Call { callee, args } => {
            if !args.iter().all(|a| {
                expr_supported(
                    a,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                )
            }) {
                return false;
            }
            match callee.as_str() {
                "str_len" => {
                    args.len() == 1
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables)
                            == Some(WasmVal::Str)
                }
                "len" => {
                    args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::Str | WasmVal::List(_))
                        )
                }
                "str_concat" | "str_eq" | "str_contains" | "str_starts_with" | "str_ends_with" => {
                    args.len() == 2
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables)
                            == Some(WasmVal::Str)
                        && infer_expr_val(&args[1], scopes, fn_ret_tys, tables)
                            == Some(WasmVal::Str)
                }
                "str_trim" | "str_to_int" => {
                    args.len() == 1
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables)
                            == Some(WasmVal::Str)
                }
                "str_slice" => args.len() == 3,
                "now_ms" | "arg_count" => allow_io && args.is_empty(),
                "arg_get" => {
                    allow_io
                        && args.len() == 1
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables) == Some(WasmVal::I64)
                        && expr_supported(&args[0], scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io)
                }
                "env_get" => {
                    allow_io
                        && args.len() == 1
                        && infer_expr_val(&args[0], scopes, fn_ret_tys, tables) == Some(WasmVal::Str)
                        && expr_supported(&args[0], scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io)
                }
                "int_to_str"
                | "int_to_float"
                | "float_to_int"
                | "float_to_str"
                | "assert"
                | "sqrt"
                | "fabs"
                | "ceil"
                | "floor"
                | "sin"
                | "cos" => args.len() == 1,
                "fmin" | "fmax" | "fb_alloc" | "fb_get_px" => args.len() == 2,
                "fb_set_px" => args.len() == 3,
                "Some" | "Ok" | "Err" => args.len() == 1,
                "None" => args.is_empty(),
                "is_some" | "is_none" => {
                    args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::Option(_))
                        )
                }
                "is_ok" | "is_err" => {
                    args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::Result(_, _))
                        )
                }
                "unwrap_or" => {
                    args.len() == 2
                        && infer_expr_val(e, scopes, fn_ret_tys, tables).is_some()
                }
                "list_push" => {
                    args.len() == 2
                        && infer_expr_val(e, scopes, fn_ret_tys, tables).is_some()
                }
                "list_pop" => {
                    args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::List(_))
                        )
                }
                "list_sum" => {
                    args.len() == 1
                        && infer_expr_val(e, scopes, fn_ret_tys, tables).is_some()
                }
                "list_min" | "list_max" => {
                    args.len() == 1
                        && infer_expr_val(e, scopes, fn_ret_tys, tables).is_some()
                }
                "println" | "eprintln" => allow_io && args.len() == 1,
                "print" | "eprint" => {
                    allow_io
                        && args.len() == 1
                        && matches!(
                            infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                            Some(WasmVal::Str | WasmVal::I64 | WasmVal::U64 | WasmVal::F64)
                        )
                }
                "exit" => allow_io && args.len() == 1,
                other => allowed_fns.contains(other),
            }
        }
        ExprKind::MethodCall { .. } | ExprKind::Closure { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn stmts_supported(
    stmts: &[Stmt],
    scopes: &mut ScopeTypes,
    allowed_fns: &HashSet<&str>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    tables: &TypeTables,
    ret_val: &WasmVal,
    allow_io: bool,
    in_loop: bool,
) -> bool {
    for st in stmts {
        let ok = match st {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if !expr_supported(
                    value,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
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
                    && expr_supported(
                        value,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                    )
            }
            Stmt::Guard {
                cond, else_stmt, ..
            } => {
                if !expr_supported(
                    cond,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else {
                    scopes.push();
                    let r = stmts_supported(
                        std::slice::from_ref(else_stmt.as_ref()),
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        in_loop,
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
                if !expr_supported(
                    cond,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else {
                    scopes.push();
                    let t_ok = stmts_supported(
                        then_body,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        in_loop,
                    );
                    scopes.pop();
                    scopes.push();
                    let e_ok = stmts_supported(
                        else_body,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        in_loop,
                    );
                    scopes.pop();
                    t_ok && e_ok
                }
            }
            Stmt::While { cond, body, .. } => {
                if !expr_supported(
                    cond,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else {
                    scopes.push();
                    let b_ok = stmts_supported(
                        body,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        true,
                    );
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
                if !expr_supported(
                    start,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) || !expr_supported(
                    end,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else {
                    scopes.push();
                    scopes.bind(var.clone(), WasmVal::I64);
                    let b_ok = stmts_supported(
                        body,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        true,
                    );
                    scopes.pop();
                    b_ok
                }
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                if !expr_supported(
                    iter,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else if let Some(WasmVal::List(elem_ty)) =
                    infer_expr_val(iter, scopes, fn_ret_tys, tables)
                {
                    scopes.push();
                    scopes.bind(var.clone(), *elem_ty);
                    let b_ok = stmts_supported(
                        body,
                        scopes,
                        allowed_fns,
                        fn_ret_tys,
                        tables,
                        ret_val,
                        allow_io,
                        true,
                    );
                    scopes.pop();
                    b_ok
                } else {
                    false
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => in_loop,
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                if !expr_supported(
                    scrutinee,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                ) {
                    false
                } else {
                    match infer_expr_val(scrutinee, scopes, fn_ret_tys, tables) {
                        Some(WasmVal::Enum(eid)) => {
                            let mut all_ok = true;
                            for arm in arms {
                                scopes.push();
                                let pat_ok = match &arm.pattern {
                                    MatchPattern::Wildcard => true,
                                    MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                                        if let Some((peid, tag)) = tables.lookup_enum_variant(enum_name, variant) {
                                            if peid == eid {
                                                let p_vals = &tables.enums[eid as usize].payloads[tag as usize];
                                                if bindings.len() == p_vals.len() && !p_vals.iter().any(|v| matches!(v, WasmVal::Any)) {
                                                    for (b, ty) in bindings.iter().zip(p_vals.iter()) {
                                                        if b != "_" {
                                                            scopes.bind(b.clone(), ty.clone());
                                                        }
                                                    }
                                                    true
                                                } else {
                                                    false
                                                }
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        }
                                    }
                                    _ => false,
                                };
                                let b_ok = pat_ok && stmts_supported(
                                    &arm.body,
                                    scopes,
                                    allowed_fns,
                                    fn_ret_tys,
                                    tables,
                                    ret_val,
                                    allow_io,
                                    in_loop,
                                );
                                scopes.pop();
                                if !b_ok {
                                    all_ok = false;
                                    break;
                                }
                            }
                            all_ok
                        }
                        Some(WasmVal::Option(inner_ty)) => {
                            let mut all_ok = true;
                            for arm in arms {
                                scopes.push();
                                let pat_ok = match &arm.pattern {
                                    MatchPattern::Wildcard | MatchPattern::OptionNone => true,
                                    MatchPattern::OptionSome(binding) => {
                                        if binding != "_" {
                                            scopes.bind(binding.clone(), (*inner_ty).clone());
                                        }
                                        true
                                    }
                                    _ => false,
                                };
                                let b_ok = pat_ok
                                    && stmts_supported(
                                        &arm.body,
                                        scopes,
                                        allowed_fns,
                                        fn_ret_tys,
                                        tables,
                                        ret_val,
                                        allow_io,
                                        in_loop,
                                    );
                                scopes.pop();
                                if !b_ok {
                                    all_ok = false;
                                    break;
                                }
                            }
                            all_ok
                        }
                        Some(WasmVal::Result(ok_ty, err_ty)) => {
                            let mut all_ok = true;
                            for arm in arms {
                                scopes.push();
                                let pat_ok = match &arm.pattern {
                                    MatchPattern::Wildcard => true,
                                    MatchPattern::ResultOk(binding) => {
                                        if binding != "_" {
                                            scopes.bind(binding.clone(), (*ok_ty).clone());
                                        }
                                        true
                                    }
                                    MatchPattern::ResultErr(binding) => {
                                        if binding != "_" {
                                            scopes.bind(binding.clone(), (*err_ty).clone());
                                        }
                                        true
                                    }
                                    _ => false,
                                };
                                let b_ok = pat_ok
                                    && stmts_supported(
                                        &arm.body,
                                        scopes,
                                        allowed_fns,
                                        fn_ret_tys,
                                        tables,
                                        ret_val,
                                        allow_io,
                                        in_loop,
                                    );
                                scopes.pop();
                                if !b_ok {
                                    all_ok = false;
                                    break;
                                }
                            }
                            all_ok
                        }
                        _ => false,
                    }
                }
            }
            Stmt::Return { value, .. } => value.as_ref().map_or(true, |v| {
                expr_supported(
                    v,
                    scopes,
                    allowed_fns,
                    fn_ret_tys,
                    tables,
                    ret_val,
                    allow_io,
                )
            }),
            Stmt::ExprStmt { expr, .. } => expr_supported(
                expr,
                scopes,
                allowed_fns,
                fn_ret_tys,
                tables,
                ret_val,
                allow_io,
            ),
            Stmt::Fail { .. } => false,
            Stmt::FieldAssign { target, value, .. } => matches!(scopes.get(target), Some(WasmVal::Struct(_))) && expr_supported(value, scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io),
            Stmt::IndexAssign { target, index, value, .. } => matches!(scopes.get(target), Some(WasmVal::List(_))) && expr_supported(index, scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io) && expr_supported(value, scopes, allowed_fns, fn_ret_tys, tables, ret_val, allow_io),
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
                f.effects.iter().all(|e| e == "io" || e == "clock")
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
                let rty = wasm_ret_ty(&f.ret_ty, tables).unwrap();
                stmts_supported(
                    &f.body,
                    &mut scopes,
                    &allowed,
                    &fn_ret_tys,
                    tables,
                    &rty,
                    allow_io,
                    false,
                )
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
        ExprKind::Var(n) => {
            if scopes.get(n).is_none() && n == "None" {
                needs.uses_heap = true;
            }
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
        ExprKind::EnumVariant { enum_name, args, .. } => {
            if let Some(eid) = tables.enum_id(enum_name) {
                if tables.enums[eid as usize].has_payloads {
                    needs.uses_heap = true;
                }
            }
            for a in args {
                scan_expr_needs(a, scopes, fn_ret_tys, tables, effective_target, pool, needs);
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
        ExprKind::ListLit(elems) => {
            needs.uses_heap = true;
            needs.need_list_new = true;
            for el in elems {
                scan_expr_needs(el, scopes, fn_ret_tys, tables, effective_target, pool, needs);
            }
        }
        ExprKind::Index { target, index } => {
            needs.uses_heap = true;
            scan_expr_needs(
                target,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
            scan_expr_needs(
                index,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
        }
        ExprKind::Try(inner) => {
            needs.uses_heap = true;
            scan_expr_needs(
                inner,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
        }
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            scan_expr_needs(cond, scopes, fn_ret_tys, tables, effective_target, pool, needs);
            scan_expr_needs(
                then_expr,
                scopes,
                fn_ret_tys,
                tables,
                effective_target,
                pool,
                needs,
            );
            scan_expr_needs(
                else_expr,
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
                "str_len" => {
                    needs.uses_strings = true;
                }
                "len" => match infer_expr_val(&args[0], scopes, fn_ret_tys, tables) {
                    Some(WasmVal::List(_)) => needs.uses_heap = true,
                    _ => needs.uses_strings = true,
                },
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
                "str_trim" => {
                    needs.uses_strings = true;
                    needs.need_str_trim = true;
                }
                "str_starts_with" => {
                    needs.uses_strings = true;
                    needs.need_str_starts_with = true;
                }
                "str_ends_with" => {
                    needs.uses_strings = true;
                    needs.need_str_ends_with = true;
                }
                "str_to_int" => {
                    needs.uses_strings = true;
                    needs.uses_heap = true;
                    needs.need_str_to_int = true;
                }
                "int_to_str" => {
                    needs.uses_strings = true;
                    needs.need_int_to_str = true;
                }
                "float_to_str" => {
                    needs.uses_strings = true;
                    needs.need_float_to_str = true;
                }
                "sin" | "cos" => {
                    needs.need_sin = true;
                }
                "fb_alloc" => {
                    needs.uses_heap = true;
                    needs.need_fb_alloc = true;
                }
                "fb_set_px" => {
                    needs.needs_memory = true;
                    needs.need_fb_set_px = true;
                }
                "fb_get_px" => {
                    needs.needs_memory = true;
                    needs.need_fb_get_px = true;
                }
                "now_ms" => {
                    needs.uses_wasi_clock = true;
                }
                "arg_count" | "arg_get" => {
                    needs.uses_wasi_args = true;
                    if callee == "arg_get" {
                        needs.uses_strings = true;
                        needs.uses_heap = true;
                    }
                }
                "env_get" => {
                    needs.uses_wasi_env = true;
                    needs.uses_strings = true;
                    needs.uses_heap = true;
                }
                "Some" | "None" | "Ok" | "Err" | "is_some" | "is_none" | "is_ok" | "is_err"
                | "unwrap_or" => {
                    needs.uses_heap = true;
                }
                "list_push" => {
                    needs.uses_heap = true;
                    needs.need_list_push_slot = true;
                }
                "list_pop" => {
                    needs.uses_heap = true;
                    needs.need_list_pop = true;
                }
                "list_sum" => {
                    needs.uses_heap = true;
                    if matches!(
                        infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                        Some(WasmVal::List(ref el)) if **el == WasmVal::F64
                    ) {
                        needs.need_list_sum_f64 = true;
                    } else {
                        needs.need_list_sum_i64 = true;
                    }
                }
                "list_min" => {
                    needs.uses_heap = true;
                    if matches!(
                        infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                        Some(WasmVal::List(ref el)) if **el == WasmVal::F64
                    ) {
                        needs.need_list_min_f64 = true;
                    } else {
                        needs.need_list_min_i64 = true;
                    }
                }
                "list_max" => {
                    needs.uses_heap = true;
                    if matches!(
                        infer_expr_val(&args[0], scopes, fn_ret_tys, tables),
                        Some(WasmVal::List(ref el)) if **el == WasmVal::F64
                    ) {
                        needs.need_list_max_f64 = true;
                    } else {
                        needs.need_list_max_i64 = true;
                    }
                }
                "println" | "eprintln" => {
                    needs.uses_strings = true;
                    needs.need_write_fd = true;
                }
                "eprint" => {
                    needs.need_write_fd = true;
                    match infer_expr_val(&args[0], scopes, fn_ret_tys, tables) {
                        Some(WasmVal::I64 | WasmVal::U64) => {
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
                match &vty {
                    WasmVal::Str => needs.uses_strings = true,
                    WasmVal::Struct(_) => needs.uses_structs = true,
                    v if v.uses_heap() => needs.uses_heap = true,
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
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                needs.uses_heap = true;
                scan_expr_needs(
                    iter,
                    scopes,
                    fn_ret_tys,
                    tables,
                    effective_target,
                    pool,
                    needs,
                );
                let elem_ty = match infer_expr_val(iter, scopes, fn_ret_tys, tables) {
                    Some(WasmVal::List(el)) => *el,
                    _ => WasmVal::I64,
                };
                scopes.push();
                scopes.bind(var.clone(), elem_ty);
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
                let scrut_ty = infer_expr_val(scrutinee, scopes, fn_ret_tys, tables);
                if matches!(scrut_ty, Some(WasmVal::Option(_) | WasmVal::Result(_, _))) {
                    needs.uses_heap = true;
                }
                for arm in arms {
                    scopes.push();
                    match (&scrut_ty, &arm.pattern) {
                        (Some(WasmVal::Option(inner)), MatchPattern::OptionSome(b))
                            if b != "_" =>
                        {
                            scopes.bind(b.clone(), (**inner).clone());
                        }
                        (Some(WasmVal::Result(ok, _)), MatchPattern::ResultOk(b)) if b != "_" => {
                            scopes.bind(b.clone(), (**ok).clone());
                        }
                        (Some(WasmVal::Result(_, err)), MatchPattern::ResultErr(b))
                            if b != "_" =>
                        {
                            scopes.bind(b.clone(), (**err).clone());
                        }
                        (Some(WasmVal::Enum(eid)), MatchPattern::EnumVariant { enum_name, variant, bindings }) => {
                            if let Some((peid, tag)) = tables.lookup_enum_variant(enum_name, variant) {
                                if peid == *eid {
                                    let p_vals = &tables.enums[*eid as usize].payloads[tag as usize];
                                    for (b, ty) in bindings.iter().zip(p_vals.iter()) {
                                        if b != "_" {
                                            scopes.bind(b.clone(), ty.clone());
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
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
        match &rty {
            WasmVal::Str => needs.uses_strings = true,
            WasmVal::Struct(_) => needs.uses_structs = true,
            WasmVal::Enum(eid) if tables.enums[*eid as usize].has_payloads => needs.uses_heap = true,
            v if v.uses_heap() => needs.uses_heap = true,
            _ => {}
        }
        let mut scopes = ScopeTypes::new();
        for p in &f.params {
            let pty = wasm_param_ty(&p.ty, &tables).unwrap();
            match &pty {
                WasmVal::Str => needs.uses_strings = true,
                WasmVal::Struct(_) => needs.uses_structs = true,
                WasmVal::Enum(eid) if tables.enums[*eid as usize].has_payloads => needs.uses_heap = true,
                v if v.uses_heap() => needs.uses_heap = true,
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

    // Section 2: Import (demand-gated WASI Preview 1 imports)
    let mut import_sec = Vec::new();
    let import_count = (needs.needs_fd_write as u32)
        + (needs.needs_proc_exit as u32)
        + (needs.uses_wasi_clock as u32)
        + if needs.uses_wasi_args { 2 } else { 0 }
        + if needs.uses_wasi_env { 2 } else { 0 };
    if import_count > 0 {
        encode_u32_leb(import_count, &mut import_sec);
        if needs.needs_fd_write {
            let ty_fd_write = types.intern(vec![0x7f, 0x7f, 0x7f, 0x7f], vec![0x7f]);
            helpers.fd_write = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("fd_write", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_fd_write, &mut import_sec);
        }
        if needs.needs_proc_exit {
            let ty_proc_exit = types.intern(vec![0x7f], vec![]);
            helpers.proc_exit = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("proc_exit", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_proc_exit, &mut import_sec);
        }
        if needs.uses_wasi_clock {
            let ty_clk = types.intern(vec![0x7f, 0x7e, 0x7f], vec![0x7f]);
            helpers.clock_time_get = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("clock_time_get", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_clk, &mut import_sec);
        }
        if needs.uses_wasi_args {
            let ty_two = types.intern(vec![0x7f, 0x7f], vec![0x7f]);
            helpers.args_sizes_get = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("args_sizes_get", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_two, &mut import_sec);

            helpers.args_get = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("args_get", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_two, &mut import_sec);
        }
        if needs.uses_wasi_env {
            let ty_two = types.intern(vec![0x7f, 0x7f], vec![0x7f]);
            helpers.environ_sizes_get = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("environ_sizes_get", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_two, &mut import_sec);

            helpers.environ_get = Some(next_fn_idx);
            next_fn_idx += 1;
            push_name("wasi_snapshot_preview1", &mut import_sec);
            push_name("environ_get", &mut import_sec);
            import_sec.push(0x00);
            encode_u32_leb(ty_two, &mut import_sec);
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
    if needs.need_str_trim {
        let ty = types.intern(vec![0x7e], vec![0x7e]);
        helpers.str_trim = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_trim", ty));
    }
    if needs.need_str_starts_with {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7f]);
        helpers.str_starts_with = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_starts_with", ty));
    }
    if needs.need_str_ends_with {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7f]);
        helpers.str_ends_with = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_ends_with", ty));
    }
    if needs.need_str_to_int {
        let ty = types.intern(vec![0x7e], vec![0x7f]);
        helpers.str_to_int = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("str_to_int", ty));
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
    if needs.need_sin {
        let ty = types.intern(vec![0x7c], vec![0x7c]);
        helpers.sin = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("sin", ty));
    }
    if needs.need_fb_alloc {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7e]);
        helpers.fb_alloc = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("fb_alloc", ty));
    }
    if needs.need_fb_set_px {
        let ty = types.intern(vec![0x7e, 0x7e, 0x7e], vec![]);
        helpers.fb_set_px = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("fb_set_px", ty));
    }
    if needs.need_fb_get_px {
        let ty = types.intern(vec![0x7e, 0x7e], vec![0x7e]);
        helpers.fb_get_px = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("fb_get_px", ty));
    }
    if needs.need_list_new {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_new = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_new", ty));
    }
    if needs.need_list_push_slot {
        let ty_ab = types.intern(vec![0x7f], vec![0x7f]);
        helpers.alloc_buf = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("alloc_buf", ty_ab));
        let ty_fb = types.intern(vec![0x7f, 0x7f], vec![]);
        helpers.free_buf = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("free_buf", ty_fb));
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_push_slot = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_push_slot", ty));
    }
    if needs.need_list_pop {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_pop = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_pop", ty));
    }
    if needs.need_list_sum_i64 {
        let ty = types.intern(vec![0x7f], vec![0x7e]);
        helpers.list_sum_i64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_sum_i64", ty));
    }
    if needs.need_list_min_i64 {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_min_i64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_min_i64", ty));
    }
    if needs.need_list_max_i64 {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_max_i64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_max_i64", ty));
    }
    if needs.need_list_sum_f64 {
        let ty = types.intern(vec![0x7f], vec![0x7c]);
        helpers.list_sum_f64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_sum_f64", ty));
    }
    if needs.need_list_min_f64 {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_min_f64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_min_f64", ty));
    }
    if needs.need_list_max_f64 {
        let ty = types.intern(vec![0x7f], vec![0x7f]);
        helpers.list_max_f64 = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("list_max_f64", ty));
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
    if needs.uses_wasi_args {
        let ty_ac = types.intern(vec![], vec![0x7e]);
        helpers.wasi_arg_count = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("wasi_arg_count", ty_ac));

        let ty_ag = types.intern(vec![0x7e], vec![0x7f]);
        helpers.wasi_arg_get = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("wasi_arg_get", ty_ag));
    }
    if needs.uses_wasi_env {
        let ty_eg = types.intern(vec![0x7e], vec![0x7f]);
        helpers.wasi_env_get = Some(next_fn_idx);
        next_fn_idx += 1;
        helper_plan.push(("wasi_env_get", ty_eg));
    }
    for (name, ty_idx) in helper_plan {
        defined_type_indices.push(ty_idx);
        let body = match name {
            "alloc" => build_helper_alloc(),
            "str_concat" => build_helper_str_concat(helpers.alloc.unwrap()),
            "str_eq" => build_helper_str_eq(),
            "str_contains" => build_helper_str_contains(),
            "str_slice" => build_helper_str_slice(),
            "str_trim" => build_helper_str_trim(),
            "str_starts_with" => build_helper_str_starts_with(),
            "str_ends_with" => build_helper_str_ends_with(),
            "str_to_int" => build_helper_str_to_int(helpers.alloc.unwrap(), &pool),
            "int_to_str" => build_helper_int_to_str(helpers.alloc.unwrap()),
            "float_to_str" => build_helper_float_to_str(helpers.alloc.unwrap(), &pool),
            "sin" => build_helper_sin(),
            "fb_alloc" => build_helper_fb_alloc(helpers.alloc.unwrap()),
            "fb_set_px" => build_helper_fb_set_px(),
            "fb_get_px" => build_helper_fb_get_px(),
            "list_new" => build_helper_list_new(helpers.alloc.unwrap()),
            "alloc_buf" => build_helper_alloc_buf(helpers.alloc.unwrap()),
            "free_buf" => build_helper_free_buf(),
            "list_push_slot" => build_helper_list_push_slot(helpers.alloc_buf.unwrap(), helpers.free_buf.unwrap()),
            "list_pop" => build_helper_list_pop(helpers.alloc.unwrap()),
            "list_sum_i64" => build_helper_list_sum_i64(),
            "list_min_i64" => build_helper_list_minmax_i64(false, helpers.alloc.unwrap()),
            "list_max_i64" => build_helper_list_minmax_i64(true, helpers.alloc.unwrap()),
            "list_sum_f64" => build_helper_list_sum_f64(),
            "list_min_f64" => build_helper_list_minmax_f64(false, helpers.alloc.unwrap()),
            "list_max_f64" => build_helper_list_minmax_f64(true, helpers.alloc.unwrap()),
            "write_fd" => build_helper_write_fd(helpers.fd_write.unwrap()),
            "print_int" => {
                build_helper_print_int(helpers.int_to_str.unwrap(), helpers.write_fd.unwrap())
            }
            "assert_fail" => build_helper_assert_fail(
                helpers.write_fd.unwrap(),
                helpers.proc_exit.unwrap(),
                &pool,
            ),
            "wasi_arg_count" => build_helper_wasi_arg_count(helpers.args_sizes_get.unwrap()),
            "wasi_arg_get" => build_helper_wasi_arg_get(
                helpers.args_sizes_get.unwrap(),
                helpers.args_get.unwrap(),
                helpers.alloc.unwrap(),
            ),
            "wasi_env_get" => build_helper_wasi_env_get(
                helpers.environ_sizes_get.unwrap(),
                helpers.environ_get.unwrap(),
                helpers.alloc.unwrap(),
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
            &ret_val,
        )?;
        emit_default_val(&ret_val, &mut fe.ops);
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

/// Unified `__vxl_write_fd(fd: i32, s: i64, with_nl: i32) -> ()` via WASI `fd_write`
/// with short-write retry loop and errno check ([F09]).

/// Zero-import pure-WASM `sin(f64) -> f64` using `f64.nearest` range reduction
/// onto `[-pi/2, pi/2]` and an 11th-order Horner polynomial (max error < 6e-8).
fn build_helper_sin() -> Vec<u8> {
    // param 0: x (f64)
    // locals: 1 = r (f64), 2 = x2 (f64)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(2, &mut b);
    b.push(0x7c); // 2 f64 locals

    const TAU: f64 = 6.283185307179586476925286766559_f64;
    const INV_TAU: f64 = 0.15915494309189533576888376337251_f64;
    const PI: f64 = 3.1415926535897932384626433832795_f64;
    const HALF_PI: f64 = 1.5707963267948966192313216916398_f64;

    // r = x - f64.nearest(x * INV_TAU) * TAU
    emit_local_get(0, &mut b);
    emit_local_get(0, &mut b);
    emit_f64_const(INV_TAU, &mut b);
    b.push(0xa2); // f64.mul
    b.push(0x9e); // f64.nearest
    emit_f64_const(TAU, &mut b);
    b.push(0xa2); // f64.mul
    b.push(0xa1); // f64.sub
    emit_local_set(1, &mut b);

    // if r > HALF_PI { r = PI - r }
    emit_local_get(1, &mut b);
    emit_f64_const(HALF_PI, &mut b);
    b.push(0x64); // f64.gt
    b.push(0x04); // if
    b.push(0x40); // void
    emit_f64_const(PI, &mut b);
    emit_local_get(1, &mut b);
    b.push(0xa1); // f64.sub
    emit_local_set(1, &mut b);
    b.push(0x05); // else
    // if r < -HALF_PI { r = -PI - r }
    emit_local_get(1, &mut b);
    emit_f64_const(-HALF_PI, &mut b);
    b.push(0x63); // f64.lt
    b.push(0x04); // if
    b.push(0x40); // void
    emit_f64_const(-PI, &mut b);
    emit_local_get(1, &mut b);
    b.push(0xa1); // f64.sub
    emit_local_set(1, &mut b);
    b.push(0x0b); // end inner if
    b.push(0x0b); // end outer if

    // x2 = r * r
    emit_local_get(1, &mut b);
    emit_local_get(1, &mut b);
    b.push(0xa2); // f64.mul
    emit_local_set(2, &mut b);

    // Horner: r * (1 + x2 * (-1/6 + x2 * (1/120 + x2 * (-1/5040 + x2 * (1/362880 + x2 * (-1/39916800))))))
    emit_local_get(1, &mut b);
    emit_f64_const(1.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(-1.0 / 6.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(1.0 / 120.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(-1.0 / 5040.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(1.0 / 362880.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(-1.0 / 39916800.0, &mut b);
    emit_local_get(2, &mut b);
    emit_f64_const(1.0 / 6227020800.0, &mut b);
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul
    b.push(0xa0); // f64.add
    b.push(0xa2); // f64.mul (r * poly)
    b.push(0x0b); // end
    b
}

/// Zero-copy linear-memory RGBA framebuffer allocator: `fb_alloc(w: i64, h: i64) -> i64`
/// Returns the raw linear-memory byte pointer (zero-extended to i64) so JS can construct
/// `new Uint8ClampedArray(wasm.memory.buffer, Number(ptr), w * h * 4)` directly.
fn build_helper_fb_alloc(alloc_idx: u32) -> Vec<u8> {
    // param 0: w (i64), param 1: h (i64)
    // locals: 2 = bytes (i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(1, &mut b);
    b.push(0x7f); // 1 i32 local

    // guard: if w <= 0 || h <= 0 || w > 8192 || h > 8192 { return 0; }
    emit_local_get(0, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x57); // i64.le_s
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x57); // i64.le_s
    b.push(0x72); // i32.or
    emit_local_get(0, &mut b);
    emit_i64_const(8192, &mut b);
    b.push(0x55); // i64.gt_s
    b.push(0x72); // i32.or
    emit_local_get(1, &mut b);
    emit_i64_const(8192, &mut b);
    b.push(0x55); // i64.gt_s
    b.push(0x72); // i32.or
    b.push(0x04); // if
    b.push(0x40); // void
    emit_i64_const(0, &mut b);
    b.push(0x0f); // return
    b.push(0x0b); // end

    // bytes = ((w as i32) * (h as i32)) << 2
    emit_local_get(0, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_local_get(1, &mut b);
    b.push(0xa7); // i32.wrap_i64
    b.push(0x6c); // i32.mul
    emit_i32_const(2, &mut b);
    b.push(0x74); // i32.shl
    emit_local_set(2, &mut b);

    emit_local_get(2, &mut b);
    emit_call(alloc_idx, &mut b);
    b.push(0xad); // i64.extend_i32_u
    b.push(0x0b); // end
    b
}


/// Safe linear-memory pixel write: traps if `fb < 128` or `idx < 0`.
fn build_helper_fb_set_px() -> Vec<u8> {
    // param 0: fb (i64), param 1: idx (i64), param 2: rgba (i64)
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(128, &mut b);
    b.push(0x53); // i64.lt_s
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x72); // i32.or
    b.push(0x04); // if
    b.push(0x40); // void
    b.push(0x00); // unreachable
    b.push(0x0b); // end

    emit_local_get(0, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_local_get(1, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_i32_const(2, &mut b);
    b.push(0x74); // i32.shl
    b.push(0x6a); // i32.add
    emit_local_get(2, &mut b);
    b.push(0xa7); // i32.wrap_i64
    b.push(0x36); // i32.store
    emit_memarg(2, 0, &mut b);
    b.push(0x0b); // end
    b
}

/// Safe linear-memory pixel read: traps if `fb < 128` or `idx < 0`.
fn build_helper_fb_get_px() -> Vec<u8> {
    // param 0: fb (i64), param 1: idx (i64) -> i64
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(128, &mut b);
    b.push(0x53); // i64.lt_s
    emit_local_get(1, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x72); // i32.or
    b.push(0x04); // if
    b.push(0x40); // void
    b.push(0x00); // unreachable
    b.push(0x0b); // end

    emit_local_get(0, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_local_get(1, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_i32_const(2, &mut b);
    b.push(0x74); // i32.shl
    b.push(0x6a); // i32.add
    b.push(0x28); // i32.load
    emit_memarg(2, 0, &mut b);
    b.push(0xad); // i64.extend_i32_u
    b.push(0x0b); // end
    b
}

fn build_helper_write_fd(fd_write_idx: u32) -> Vec<u8> {
    // params: 0=fd(i32), 1=s(i64), 2=with_nl(i32)
    // locals: 3=ptr(i32), 4=rem(i32), 5=nw(i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(3, &mut b);
    b.push(0x7f);

    emit_local_get(1, &mut b);
    b.push(0xa7);
    emit_local_set(3, &mut b);

    emit_local_get(1, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(4, &mut b);

    b.push(0x02); b.push(0x40);
    b.push(0x03); b.push(0x40);
    emit_local_get(4, &mut b);
    b.push(0x45); // i32.eqz (unsigned rem == 0)
    b.push(0x0d); encode_u32_leb(1, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);
    emit_i32_const(4, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    emit_i32_const(1, &mut b);
    emit_i32_const(16, &mut b);
    emit_call(fd_write_idx, &mut b);
    b.push(0x0d); encode_u32_leb(1, &mut b);

    emit_i32_const(16, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    b.push(0x22); encode_u32_leb(5, &mut b);
    b.push(0x45);
    b.push(0x0d); encode_u32_leb(1, &mut b);

    emit_local_get(3, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x6b);
    emit_local_set(4, &mut b);
    b.push(0x0c); encode_u32_leb(0, &mut b);

    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(2, &mut b);
    b.push(0x04); b.push(0x40);
    emit_i32_const(0, &mut b);
    let nl_iov = pack_static_str(NEWLINE_ADDR, 1);
    emit_i64_const(nl_iov, &mut b);
    b.push(0x37); emit_memarg(3, 0, &mut b);
    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    emit_i32_const(1, &mut b);
    emit_i32_const(16, &mut b);
    emit_call(fd_write_idx, &mut b);
    b.push(0x1a);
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


/// `str_trim(s: i64) -> i64`: O(n) zero-copy ASCII whitespace trim (` `, `\t`, `\n`, `\x0b`, `\x0c`, `\r`).
fn build_helper_str_trim() -> Vec<u8> {
    // param 0: s (i64)
    // locals: 1: ptr (i32), 2: len (i32), 3: start (i32), 4: end (i32), 5: ch (i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(5, &mut b);
    b.push(0x7f);

    emit_local_get(0, &mut b);
    b.push(0xa7); // i32.wrap_i64
    emit_local_set(1, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88); // i64.shr_u
    b.push(0xa7);
    emit_local_set(2, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(3, &mut b);
    emit_local_get(2, &mut b);
    emit_local_set(4, &mut b);

    // Trim leading whitespace
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a); // i32.add
    b.push(0x2d); // i32.load8_u
    emit_memarg(0, 0, &mut b);
    emit_local_set(5, &mut b);

    // is_ws = (ch == 32) | ((ch - 9) <=_u 4)
    emit_local_get(5, &mut b);
    emit_i32_const(32, &mut b);
    b.push(0x46); // i32.eq
    emit_local_get(5, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x6b); // i32.sub
    emit_i32_const(4, &mut b);
    b.push(0x4d); // i32.le_u
    b.push(0x72); // i32.or
    b.push(0x45); // i32.eqz
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // Trim trailing whitespace
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b); // i32.sub
    b.push(0x6a); // i32.add
    b.push(0x2d); // i32.load8_u
    emit_memarg(0, 0, &mut b);
    emit_local_set(5, &mut b);

    emit_local_get(5, &mut b);
    emit_i32_const(32, &mut b);
    b.push(0x46);
    emit_local_get(5, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x6b);
    emit_i32_const(4, &mut b);
    b.push(0x4d);
    b.push(0x72);
    b.push(0x45);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(4, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // ptr = ptr + start, len = end - start
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    emit_local_set(1, &mut b);
    emit_local_get(4, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6b);
    emit_local_set(2, &mut b);

    emit_pack_str(1, 2, &mut b);
    b.push(0x0b);
    b
}

/// `str_starts_with(s: i64, prefix: i64) -> i32`
fn build_helper_str_starts_with() -> Vec<u8> {
    // params: 0: s, 1: prefix
    // locals: 2: sp, 3: sl, 4: pp, 5: pl, 6: i (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(5, &mut b);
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

    // if pl > sl -> return 0
    emit_local_get(5, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(0, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(5, &mut b);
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

/// `str_ends_with(s: i64, suffix: i64) -> i32`
fn build_helper_str_ends_with() -> Vec<u8> {
    // params: 0: s, 1: suffix
    // locals: 2: sp, 3: sl, 4: pp, 5: pl, 6: i, 7: off (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(6, &mut b);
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

    // if pl > sl -> return 0
    emit_local_get(5, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(0, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // off = sp + (sl - pl)
    emit_local_get(2, &mut b);
    emit_local_get(3, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x6b); // i32.sub
    b.push(0x6a); // i32.add
    emit_local_set(7, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(7, &mut b);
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

/// `str_to_int(s: i64) -> Result[int, str]` (i32 ptr to 16-byte Result heap struct; C11 error parity)
fn build_helper_str_to_int(alloc_idx: u32, pool: &StringPool) -> Vec<u8> {
    // param 0: s (i64)
    // locals:
    //   i32: 1: ptr, 2: len, 3: start, 4: end, 5: ch, 6: neg, 7: res, 8: d
    //   i64: 9: acc, 10: limit, 11: d64
    let pack = |msg: &str| {
        let (p, l) = pool.get(msg).expect("str_to_int error string interned");
        pack_static_str(p, l)
    };
    let err_empty = pack("str_to_int: empty string");
    let err_invalid = pack("str_to_int: invalid integer");
    let err_range = pack("str_to_int: integer out of range");
    let err_trailing = pack("str_to_int: trailing characters");

    let emit_ret_err = |b: &mut Vec<u8>, err_packed: i64| {
        emit_local_get(7, b);
        emit_i32_const(0, b);
        b.push(0x36); // tag=0 (Err)
        emit_memarg(2, 0, b);
        emit_local_get(7, b);
        emit_i64_const(err_packed, b);
        b.push(0x37); // err str @ 8
        emit_memarg(3, 8, b);
        emit_local_get(7, b);
        b.push(0x0f); // return
    };

    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(8, &mut b);
    b.push(0x7f);
    encode_u32_leb(3, &mut b);
    b.push(0x7e);

    // Allocate Result[int, str]
    emit_i32_const(16, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(7, &mut b);

    // Unpack ptr & len
    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(1, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(2, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(3, &mut b);
    emit_local_get(2, &mut b);
    emit_local_set(4, &mut b);

    // Trim leading whitespace
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_local_set(5, &mut b);
    emit_local_get(5, &mut b);
    emit_i32_const(32, &mut b);
    b.push(0x46);
    emit_local_get(5, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x6b);
    emit_i32_const(4, &mut b);
    b.push(0x4d);
    b.push(0x72);
    b.push(0x45);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // Trim trailing whitespace
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_local_set(5, &mut b);
    emit_local_get(5, &mut b);
    emit_i32_const(32, &mut b);
    b.push(0x46);
    emit_local_get(5, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x6b);
    emit_i32_const(4, &mut b);
    b.push(0x4d);
    b.push(0x72);
    b.push(0x45);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);
    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(4, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // Empty -> Err("str_to_int: empty string")
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f);
    b.push(0x04);
    b.push(0x40);
    emit_ret_err(&mut b, err_empty);
    b.push(0x0b);

    // Optional leading sign
    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_local_set(5, &mut b);
    emit_local_get(5, &mut b);
    emit_i32_const(45, &mut b); // '-'
    b.push(0x46);
    b.push(0x04);
    b.push(0x40);
    emit_i32_const(1, &mut b);
    emit_local_set(6, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x05);
    emit_local_get(5, &mut b);
    emit_i32_const(43, &mut b); // '+'
    b.push(0x46);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // First char after optional sign must be an ASCII digit
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f);
    b.push(0x04);
    b.push(0x40);
    emit_ret_err(&mut b, err_invalid);
    b.push(0x0b);

    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_i32_const(48, &mut b);
    b.push(0x6b);
    emit_i32_const(9, &mut b);
    b.push(0x4b); // d >_u 9
    b.push(0x04);
    b.push(0x40);
    emit_ret_err(&mut b, err_invalid);
    b.push(0x0b);

    // limit = neg ? (1u64 << 63) : i64::MAX
    emit_local_get(6, &mut b);
    b.push(0x04);
    b.push(0x7e);
    emit_i64_const(i64::MIN, &mut b);
    b.push(0x05);
    emit_i64_const(i64::MAX, &mut b);
    b.push(0x0b);
    emit_local_set(10, &mut b);

    emit_i64_const(0, &mut b);
    emit_local_set(9, &mut b);

    // Parse digits
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x6a);
    b.push(0x2d);
    emit_memarg(0, 0, &mut b);
    emit_i32_const(48, &mut b);
    b.push(0x6b); // d = ch - '0'
    emit_local_set(8, &mut b);

    // Non-digit after >= 1 digit -> Err("str_to_int: trailing characters")
    emit_local_get(8, &mut b);
    emit_i32_const(9, &mut b);
    b.push(0x4b);
    b.push(0x04);
    b.push(0x40);
    emit_ret_err(&mut b, err_trailing);
    b.push(0x0b);

    emit_local_get(8, &mut b);
    b.push(0xad); // i64.extend_i32_u
    emit_local_set(11, &mut b);

    // Overflow check -> Err("str_to_int: integer out of range")
    emit_local_get(9, &mut b);
    emit_local_get(10, &mut b);
    emit_local_get(11, &mut b);
    b.push(0x7d); // i64.sub
    emit_i64_const(10, &mut b);
    b.push(0x80); // i64.div_u
    b.push(0x56); // i64.gt_u
    b.push(0x04);
    b.push(0x40);
    emit_ret_err(&mut b, err_range);
    b.push(0x0b);

    // acc = acc * 10 + d64
    emit_local_get(9, &mut b);
    emit_i64_const(10, &mut b);
    b.push(0x7e); // i64.mul
    emit_local_get(11, &mut b);
    b.push(0x7c); // i64.add
    emit_local_set(9, &mut b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // Apply sign
    emit_local_get(6, &mut b);
    b.push(0x04);
    b.push(0x40);
    emit_i64_const(0, &mut b);
    emit_local_get(9, &mut b);
    b.push(0x7d); // i64.sub
    emit_local_set(9, &mut b);
    b.push(0x0b);

    // Populate Ok(acc)
    emit_local_get(7, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36); // tag=1 (Ok)
    emit_memarg(2, 0, &mut b);
    emit_local_get(7, &mut b);
    emit_local_get(9, &mut b);
    b.push(0x37); // val @ 8
    emit_memarg(3, 8, &mut b);

    emit_local_get(7, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_new(cap: i32) -> i32`: allocates 12-byte List header `{ data_ptr, len=0, cap }`.
fn build_helper_list_new(alloc_idx: u32) -> Vec<u8> {
    // param 0: cap (i32)
    // locals: 1: hdr (i32), 2: data (i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(2, &mut b);
    b.push(0x7f);

    emit_i32_const(12, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(1, &mut b);

    emit_local_get(0, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x4a); // i32.gt_s
    b.push(0x04);
    b.push(0x40);
    // guard cap <= 0x0fff_ffff so cap << 3 never overflows
    emit_local_get(0, &mut b);
    emit_i32_const(0x0fff_ffff, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04);
    b.push(0x40);
    b.push(0x00); // unreachable
    b.push(0x0b);

    emit_local_get(0, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74); // i32.shl
    emit_call(alloc_idx, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 4, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 8, &mut b);

    b.push(0x05); // else cap <= 0
    emit_local_get(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 4, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 8, &mut b);
    b.push(0x0b);

    emit_local_get(1, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_push_slot(hdr: i32) -> i32`: grows backing array if `len >= cap`,
/// increments `len`, and returns the 8-byte-aligned slot pointer for the new element.

/// `[F08]` `__vxl_free_buf(ptr: i32, size: i32)` — pushes recycled buffer onto
/// power-of-two size-class free-list head at low memory `24 + (k << 2)` (16 classes: 8..=262144 B).
fn build_helper_free_buf() -> Vec<u8> {
    // params: 0=ptr(i32), 1=size(i32); local 2=head_addr(i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(1, &mut b);
    b.push(0x7f);

    // if ptr == 0 || size < 8 || size > 262144 -> return
    emit_local_get(0, &mut b);
    b.push(0x45); // i32.eqz
    emit_local_get(1, &mut b);
    emit_i32_const(8, &mut b);
    b.push(0x49); // i32.lt_u
    b.push(0x72); // i32.or
    emit_local_get(1, &mut b);
    emit_i32_const(262144, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x72); // i32.or
    b.push(0x04); b.push(0x40);
    b.push(0x0f); // return
    b.push(0x0b);

    // [F08] guard: if (size & (size - 1)) != 0 -> return (reject non-power-of-two buffers)
    emit_local_get(1, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b); // i32.sub
    b.push(0x71); // i32.and
    b.push(0x04); b.push(0x40);
    b.push(0x0f); // return
    b.push(0x0b);

    // head_addr = 24 + ((29 - clz(size - 1)) << 2)
    emit_i32_const(24, &mut b);
    emit_i32_const(29, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b); // sub
    b.push(0x67); // i32.clz
    b.push(0x6b); // sub
    emit_i32_const(2, &mut b);
    b.push(0x74); // shl
    b.push(0x6a); // add
    emit_local_set(2, &mut b);

    // *(i32*)ptr = *(i32*)head_addr; *(i32*)head_addr = ptr
    emit_local_get(0, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    emit_local_get(2, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    b.push(0x0b);
    b
}

/// `[F08]` `__vxl_alloc_buf(size: i32) -> i32` — pops from power-of-two size-class
/// free-list at `24..88` if available, else bump-allocates rounded power-of-two block.
fn build_helper_alloc_buf(alloc_idx: u32) -> Vec<u8> {
    // param: 0=size(i32); locals: 1=sz(i32), 2=k(i32), 3=head_addr(i32), 4=p(i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(4, &mut b);
    b.push(0x7f);

    // if size > 262144 { return alloc(size) }
    emit_local_get(0, &mut b);
    emit_i32_const(262144, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04); b.push(0x40);
    emit_local_get(0, &mut b);
    emit_call(alloc_idx, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // sz = (size < 8) ? 8 : size
    emit_local_get(0, &mut b);
    emit_i32_const(8, &mut b);
    b.push(0x49); // lt_u
    b.push(0x04); b.push(0x7f);
    emit_i32_const(8, &mut b);
    b.push(0x05);
    emit_local_get(0, &mut b);
    b.push(0x0b);
    emit_local_set(1, &mut b);

    // k = 29 - clz(sz - 1)
    emit_i32_const(29, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    b.push(0x67);
    b.push(0x6b);
    emit_local_set(2, &mut b);

    // head_addr = 24 + (k << 2)
    emit_i32_const(24, &mut b);
    emit_local_get(2, &mut b);
    emit_i32_const(2, &mut b);
    b.push(0x74);
    b.push(0x6a);
    emit_local_set(3, &mut b);

    // p = *(i32*)head_addr; if p != 0 { *(i32*)head_addr = *(i32*)p; return p }
    emit_local_get(3, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    b.push(0x22); encode_u32_leb(4, &mut b);
    b.push(0x04); b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    // fallback: alloc(8 << k)
    emit_i32_const(8, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x74);
    emit_call(alloc_idx, &mut b);
    b.push(0x0b);
    b
}

fn build_helper_list_push_slot(alloc_idx: u32, free_idx: u32) -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: 1: data, 2: len, 3: cap, 4: new_cap, 5: new_data, 6: i, 7: off (all i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(7, &mut b);
    b.push(0x7f);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(1, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 8, &mut b);
    emit_local_set(3, &mut b);

    // if len >= cap -> grow
    emit_local_get(2, &mut b);
    emit_local_get(3, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x04);
    b.push(0x40);

    emit_local_get(3, &mut b);
    b.push(0x45); // i32.eqz
    b.push(0x04);
    b.push(0x7f);
    emit_i32_const(4, &mut b);
    b.push(0x05);
    emit_local_get(3, &mut b);
    emit_i32_const(0x07ff_ffff, &mut b);
    b.push(0x4b); // i32.gt_u
    b.push(0x04);
    b.push(0x40);
    b.push(0x00); // unreachable
    b.push(0x0b);
    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x74); // cap << 1
    b.push(0x0b);
    emit_local_set(4, &mut b);

    emit_local_get(4, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    emit_call(alloc_idx, &mut b);
    emit_local_set(5, &mut b);

    // Copy len 8-byte slots from data -> new_data
    emit_i32_const(0, &mut b);
    emit_local_set(6, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f); // i32.ge_u
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(6, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    emit_local_set(7, &mut b);

    emit_local_get(5, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    emit_local_get(1, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    b.push(0x29); // i64.load
    emit_memarg(3, 0, &mut b);
    b.push(0x37); // i64.store
    emit_memarg(3, 0, &mut b);

    emit_local_get(6, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(6, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    // [F08] Recycle old backing buffer into size-class free-list
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    emit_call(free_idx, &mut b);

    emit_local_get(0, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(0, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x36);
    emit_memarg(2, 8, &mut b);
    emit_local_get(5, &mut b);
    emit_local_set(1, &mut b);

    b.push(0x0b); // end if grow

    // hdr.len = len + 1
    emit_local_get(0, &mut b);
    emit_local_get(2, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    b.push(0x36);
    emit_memarg(2, 4, &mut b);

    // return data + (len << 3)
    emit_local_get(1, &mut b);
    emit_local_get(2, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x0b);
    b
}

/// `__vxl_list_pop(hdr: i32) -> Option[T]` (16-byte Option heap struct; works for all T via 8-byte slot copy).
fn build_helper_list_pop(alloc_idx: u32) -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: 1: len (i32), 2: opt (i32), 3: data (i32)
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(3, &mut b);
    b.push(0x7f);

    emit_i32_const(16, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(1, &mut b);

    emit_local_get(1, &mut b);
    b.push(0x45); // i32.eqz
    b.push(0x04);
    b.push(0x40);
    // None: tag = 0, val = 0
    emit_local_get(2, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(2, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x37);
    emit_memarg(3, 8, &mut b);
    b.push(0x05);
    // Some(data[len - 1])
    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6b);
    emit_local_set(1, &mut b);

    emit_local_get(0, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x36);
    emit_memarg(2, 4, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(3, &mut b);

    emit_local_get(2, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);

    emit_local_get(2, &mut b);
    emit_local_get(3, &mut b);
    emit_local_get(1, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x29); // i64.load 8-byte slot
    emit_memarg(3, 0, &mut b);
    b.push(0x37); // i64.store to opt+8
    emit_memarg(3, 8, &mut b);
    b.push(0x0b);

    emit_local_get(2, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_sum_i64(hdr: i32) -> i64`

// ============================================================================
// Wave 14 [B07]: WASI Preview 1 Helpers (arg_count, arg_get, env_get)
// Scratch layout: 96..104 clock_time_get ns; 104..108 count; 108..112 buf_size
// ============================================================================

fn build_helper_wasi_arg_count(args_sizes_get: u32) -> Vec<u8> {
    let mut b = Vec::new();
    encode_u32_leb(0, &mut b); // 0 locals
    emit_i32_const(104, &mut b);
    emit_i32_const(108, &mut b);
    emit_call(args_sizes_get, &mut b);
    b.push(0x1a); // drop errno
    emit_i32_const(104, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b); // i32.load argc
    b.push(0xad); // i64.extend_i32_u
    b.push(0x0b);
    b
}

fn build_helper_wasi_arg_get(args_sizes_get: u32, args_get: u32, alloc: u32) -> Vec<u8> {
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(7, &mut b);
    b.push(0x7f); // locals 1..7: i32

    emit_i32_const(16, &mut b);
    emit_call(alloc, &mut b);
    b.push(0x22); encode_u32_leb(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    emit_local_get(0, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x53); // i64.lt_s
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(104, &mut b);
    emit_i32_const(108, &mut b);
    emit_call(args_sizes_get, &mut b);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(104, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(2, &mut b);

    emit_i32_const(108, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(3, &mut b);

    emit_local_get(0, &mut b);
    emit_local_get(2, &mut b);
    b.push(0xad);
    b.push(0x56); // i64.ge_u
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(2, &mut b);
    emit_i32_const(2, &mut b);
    b.push(0x74);
    emit_call(alloc, &mut b);
    emit_local_set(4, &mut b);

    emit_local_get(3, &mut b);
    emit_call(alloc, &mut b);
    emit_local_set(5, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(5, &mut b);
    emit_call(args_get, &mut b);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(4, &mut b);
    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_i32_const(2, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(6, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(7, &mut b);
    b.push(0x02); b.push(0x40);
    b.push(0x03); b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    b.push(0x2d); emit_memarg(0, 0, &mut b);
    b.push(0x45);
    b.push(0x0d); encode_u32_leb(1, &mut b);
    emit_local_get(7, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(7, &mut b);
    b.push(0x0c); encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(6, &mut b);
    b.push(0xad);
    emit_local_get(7, &mut b);
    b.push(0xad);
    emit_i64_const(32, &mut b);
    b.push(0x86);
    b.push(0x84);
    b.push(0x37); emit_memarg(3, 8, &mut b);

    emit_local_get(1, &mut b);
    b.push(0x0b);
    b
}

fn build_helper_wasi_env_get(environ_sizes_get: u32, environ_get: u32, alloc: u32) -> Vec<u8> {
    let mut b = Vec::new();
    encode_u32_leb(1, &mut b);
    encode_u32_leb(11, &mut b);
    b.push(0x7f); // locals 1..11: i32

    emit_i32_const(16, &mut b);
    emit_call(alloc, &mut b);
    b.push(0x22); encode_u32_leb(1, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);

    emit_local_get(0, &mut b);
    b.push(0xa7);
    emit_local_set(6, &mut b);
    emit_local_get(0, &mut b);
    emit_i64_const(32, &mut b);
    b.push(0x88);
    b.push(0xa7);
    emit_local_set(7, &mut b);

    emit_local_get(7, &mut b);
    b.push(0x45);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(104, &mut b);
    emit_i32_const(108, &mut b);
    emit_call(environ_sizes_get, &mut b);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(104, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(2, &mut b);
    emit_i32_const(108, &mut b);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(3, &mut b);

    emit_local_get(2, &mut b);
    b.push(0x45);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(2, &mut b);
    emit_i32_const(2, &mut b);
    b.push(0x74);
    emit_call(alloc, &mut b);
    emit_local_set(4, &mut b);
    emit_local_get(3, &mut b);
    emit_call(alloc, &mut b);
    emit_local_set(5, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(5, &mut b);
    emit_call(environ_get, &mut b);
    b.push(0x04); b.push(0x40);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_i32_const(0, &mut b);
    emit_local_set(8, &mut b);
    b.push(0x02); b.push(0x40); // outer block
    b.push(0x03); b.push(0x40); // outer loop
    emit_local_get(8, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f);
    b.push(0x0d); encode_u32_leb(1, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(8, &mut b);
    emit_i32_const(2, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x28); emit_memarg(2, 0, &mut b);
    emit_local_set(9, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(10, &mut b);
    b.push(0x02); b.push(0x40); // mismatch block
    b.push(0x03); b.push(0x40); // match loop
    emit_local_get(10, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x46);
    b.push(0x04); b.push(0x40);
    emit_local_get(9, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    b.push(0x2d); emit_memarg(0, 0, &mut b);
    emit_i32_const(61, &mut b);
    b.push(0x46);
    b.push(0x04); b.push(0x40);
    emit_local_get(9, &mut b);
    emit_local_get(7, &mut b);
    b.push(0x6a);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(9, &mut b);
    emit_i32_const(0, &mut b);
    emit_local_set(11, &mut b);
    b.push(0x02); b.push(0x40);
    b.push(0x03); b.push(0x40);
    emit_local_get(9, &mut b);
    emit_local_get(11, &mut b);
    b.push(0x6a);
    b.push(0x2d); emit_memarg(0, 0, &mut b);
    b.push(0x45);
    b.push(0x0d); encode_u32_leb(1, &mut b);
    emit_local_get(11, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(11, &mut b);
    b.push(0x0c); encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);
    emit_local_get(1, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36); emit_memarg(2, 0, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(9, &mut b);
    b.push(0xad);
    emit_local_get(11, &mut b);
    b.push(0xad);
    emit_i64_const(32, &mut b);
    b.push(0x86);
    b.push(0x84);
    b.push(0x37); emit_memarg(3, 8, &mut b);
    emit_local_get(1, &mut b);
    b.push(0x0f);
    b.push(0x0b);
    b.push(0x0c); encode_u32_leb(2, &mut b);
    b.push(0x0b);

    emit_local_get(9, &mut b);
    emit_local_get(10, &mut b);
    b.push(0x6a);
    b.push(0x2d); emit_memarg(0, 0, &mut b);
    emit_local_get(6, &mut b);
    emit_local_get(10, &mut b);
    b.push(0x6a);
    b.push(0x2d); emit_memarg(0, 0, &mut b);
    b.push(0x47);
    b.push(0x0d); encode_u32_leb(1, &mut b);

    emit_local_get(10, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(10, &mut b);
    b.push(0x0c); encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(8, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(8, &mut b);
    b.push(0x0c); encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(1, &mut b);
    b.push(0x0b);
    b
}

fn build_helper_list_sum_i64() -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: 1: data (i32), 2: len (i32), 3: i (i32), 4: sum (i64)
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(3, &mut b);
    b.push(0x7f);
    encode_u32_leb(1, &mut b);
    b.push(0x7e);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(1, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(2, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(3, &mut b);
    emit_i64_const(0, &mut b);
    emit_local_set(4, &mut b);

    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x29);
    emit_memarg(3, 0, &mut b);
    b.push(0x7c); // i64.add
    emit_local_set(4, &mut b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(4, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_min_i64` / `__vxl_list_max_i64(hdr: i32) -> Option[int]`
fn build_helper_list_minmax_i64(is_max: bool, alloc_idx: u32) -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: i32: 1: data, 2: len, 3: i, 4: opt; i64: 5: best, 6: cur
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(4, &mut b);
    b.push(0x7f);
    encode_u32_leb(2, &mut b);
    b.push(0x7e);

    emit_i32_const(16, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(4, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(2, &mut b);
    b.push(0x45); // i32.eqz
    b.push(0x04);
    b.push(0x40);
    emit_local_get(4, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x37);
    emit_memarg(3, 8, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(1, &mut b);

    emit_local_get(1, &mut b);
    b.push(0x29);
    emit_memarg(3, 0, &mut b);
    emit_local_set(5, &mut b);

    emit_i32_const(1, &mut b);
    emit_local_set(3, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x29);
    emit_memarg(3, 0, &mut b);
    emit_local_set(6, &mut b);

    emit_local_get(6, &mut b);
    emit_local_get(5, &mut b);
    b.push(if is_max { 0x55 } else { 0x53 }); // i64.gt_s : i64.lt_s
    b.push(0x04);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_set(5, &mut b);
    b.push(0x0b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x37);
    emit_memarg(3, 8, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_sum_f64(hdr: i32) -> f64`
fn build_helper_list_sum_f64() -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: i32: 1: data, 2: len, 3: i; f64: 4: sum
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(3, &mut b);
    b.push(0x7f);
    encode_u32_leb(1, &mut b);
    b.push(0x7c);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(1, &mut b);
    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(2, &mut b);

    emit_i32_const(0, &mut b);
    emit_local_set(3, &mut b);
    emit_f64_const(0.0, &mut b);
    emit_local_set(4, &mut b);

    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(4, &mut b);
    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x2b); // f64.load
    emit_memarg(3, 0, &mut b);
    b.push(0xa0); // f64.add
    emit_local_set(4, &mut b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(4, &mut b);
    b.push(0x0b);
    b
}

/// `__vxl_list_min_f64` / `__vxl_list_max_f64(hdr: i32) -> Option[float]`
fn build_helper_list_minmax_f64(is_max: bool, alloc_idx: u32) -> Vec<u8> {
    // param 0: hdr (i32)
    // locals: i32: 1: data, 2: len, 3: i, 4: opt; f64: 5: best, 6: cur
    let mut b = Vec::new();
    encode_u32_leb(2, &mut b);
    encode_u32_leb(4, &mut b);
    b.push(0x7f);
    encode_u32_leb(2, &mut b);
    b.push(0x7c);

    emit_i32_const(16, &mut b);
    emit_call(alloc_idx, &mut b);
    emit_local_set(4, &mut b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 4, &mut b);
    emit_local_set(2, &mut b);

    emit_local_get(2, &mut b);
    b.push(0x45);
    b.push(0x04);
    b.push(0x40);
    emit_local_get(4, &mut b);
    emit_i32_const(0, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_i64_const(0, &mut b);
    b.push(0x37);
    emit_memarg(3, 8, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x0f);
    b.push(0x0b);

    emit_local_get(0, &mut b);
    b.push(0x28);
    emit_memarg(2, 0, &mut b);
    emit_local_set(1, &mut b);

    emit_local_get(1, &mut b);
    b.push(0x2b); // f64.load
    emit_memarg(3, 0, &mut b);
    emit_local_set(5, &mut b);

    emit_i32_const(1, &mut b);
    emit_local_set(3, &mut b);
    b.push(0x02);
    b.push(0x40);
    b.push(0x03);
    b.push(0x40);
    emit_local_get(3, &mut b);
    emit_local_get(2, &mut b);
    b.push(0x4f);
    b.push(0x0d);
    encode_u32_leb(1, &mut b);

    emit_local_get(1, &mut b);
    emit_local_get(3, &mut b);
    emit_i32_const(3, &mut b);
    b.push(0x74);
    b.push(0x6a);
    b.push(0x2b);
    emit_memarg(3, 0, &mut b);
    emit_local_set(6, &mut b);

    emit_local_get(6, &mut b);
    emit_local_get(5, &mut b);
    b.push(if is_max { 0x64 } else { 0x63 }); // f64.gt : f64.lt
    b.push(0x04);
    b.push(0x40);
    emit_local_get(6, &mut b);
    emit_local_set(5, &mut b);
    b.push(0x0b);

    emit_local_get(3, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x6a);
    emit_local_set(3, &mut b);
    b.push(0x0c);
    encode_u32_leb(0, &mut b);
    b.push(0x0b);
    b.push(0x0b);

    emit_local_get(4, &mut b);
    emit_i32_const(1, &mut b);
    b.push(0x36);
    emit_memarg(2, 0, &mut b);
    emit_local_get(4, &mut b);
    emit_local_get(5, &mut b);
    b.push(0x39); // f64.store
    emit_memarg(3, 8, &mut b);
    emit_local_get(4, &mut b);
    b.push(0x0b);
    b
}

#[derive(Clone, Copy, Debug)]
struct LoopFrame {
    break_depth: u32,
    continue_depth: u32,
}

struct FuncEmitter {
    scopes: Vec<HashMap<String, (u32, WasmVal)>>,
    next_local: u32,
    extra_decls: Vec<WasmVal>,
    struct_depth: usize,
    struct_scratch: Vec<u32>,
    match_depth: usize,
    match_scratch: Vec<u32>,
    ctrl_depth: u32,
    loop_stack: Vec<LoopFrame>,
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
            ctrl_depth: 0,
            loop_stack: Vec::new(),
            ops: Vec::new(),
        }
    }

    fn push_block(&mut self, bt: u8) {
        self.ops.push(0x02);
        self.ops.push(bt);
        self.ctrl_depth += 1;
    }

    fn push_loop(&mut self, bt: u8) {
        self.ops.push(0x03);
        self.ops.push(bt);
        self.ctrl_depth += 1;
    }

    fn push_if(&mut self, bt: u8) {
        self.ops.push(0x04);
        self.ops.push(bt);
        self.ctrl_depth += 1;
    }

    fn push_else(&mut self) {
        self.ops.push(0x05);
    }

    fn push_end(&mut self) {
        self.ops.push(0x0b);
        self.ctrl_depth = self.ctrl_depth.saturating_sub(1);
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
        let idx = self.alloc_local(ty.clone());
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_string(), (idx, ty));
        }
        idx
    }

    fn lookup(&self, name: &str) -> Option<(u32, WasmVal)> {
        for scope in self.scopes.iter().rev() {
            if let Some((idx, ty)) = scope.get(name) {
                return Some((*idx, ty.clone()));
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
            ExprKind::Var(n) => {
                if let Some((_, t)) = self.lookup(n) {
                    t
                } else if n == "None" {
                    WasmVal::Option(Box::new(WasmVal::Any))
                } else {
                    WasmVal::I64
                }
            }
            ExprKind::EnumVariant { enum_name, variant, .. } => tables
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
                        .map(|f| f.val.clone())
                        .unwrap_or(WasmVal::I64)
                } else {
                    WasmVal::I64
                }
            }
            ExprKind::ListLit(elems) => {
                let mut acc = WasmVal::Any;
                for el in elems {
                    let et = self.infer_expr(el, fn_ret_tys, tables);
                    if let Some(u) = acc.unify(&et) {
                        acc = u;
                    }
                }
                WasmVal::List(Box::new(acc))
            }
            ExprKind::Index { target, .. } => match self.infer_expr(target, fn_ret_tys, tables) {
                WasmVal::List(el) => *el,
                _ => WasmVal::I64,
            },
            ExprKind::Try(inner) => match self.infer_expr(inner, fn_ret_tys, tables) {
                WasmVal::Option(inner_ty) => *inner_ty,
                WasmVal::Result(ok_ty, _) => *ok_ty,
                _ => WasmVal::I64,
            },
            ExprKind::IfExpr {
                then_expr,
                else_expr,
                ..
            } => {
                let tt = self.infer_expr(then_expr, fn_ret_tys, tables);
                let et = self.infer_expr(else_expr, fn_ret_tys, tables);
                tt.unify(&et).unwrap_or(tt)
            }
            ExprKind::Unary { op: UnOp::Not, .. } => WasmVal::I32,
            ExprKind::Unary { op: UnOp::Neg | UnOp::BitNot, expr } => self.infer_expr(expr, fn_ret_tys, tables),
            ExprKind::Binary { op, lhs, rhs } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => WasmVal::I32,
                _ => {
                    let lt = self.infer_expr(lhs, fn_ret_tys, tables);
                    let rt = self.infer_expr(rhs, fn_ret_tys, tables);
                    lt.unify(&rt).unwrap_or(lt)
                }
            },
            ExprKind::Call { callee, args } => match callee.as_str() {
                "Some" if args.len() == 1 => {
                    WasmVal::Option(Box::new(self.infer_expr(&args[0], fn_ret_tys, tables)))
                }
                "None" if args.is_empty() => WasmVal::Option(Box::new(WasmVal::Any)),
                "Ok" if args.len() == 1 => WasmVal::Result(
                    Box::new(self.infer_expr(&args[0], fn_ret_tys, tables)),
                    Box::new(WasmVal::Any),
                ),
                "Err" if args.len() == 1 => WasmVal::Result(
                    Box::new(WasmVal::Any),
                    Box::new(self.infer_expr(&args[0], fn_ret_tys, tables)),
                ),
                "unwrap_or" if args.len() == 2 => {
                    let ct = self.infer_expr(&args[0], fn_ret_tys, tables);
                    let dt = self.infer_expr(&args[1], fn_ret_tys, tables);
                    let inner = match ct {
                        WasmVal::Option(t) => *t,
                        WasmVal::Result(t, _) => *t,
                        _ => dt.clone(),
                    };
                    inner.unify(&dt).unwrap_or(dt)
                }
                "list_push" if args.len() == 2 => {
                    let lt = self.infer_expr(&args[0], fn_ret_tys, tables);
                    let vt = self.infer_expr(&args[1], fn_ret_tys, tables);
                    match lt {
                        WasmVal::List(el) => {
                            WasmVal::List(Box::new(el.unify(&vt).unwrap_or(vt)))
                        }
                        _ => WasmVal::List(Box::new(vt)),
                    }
                }
                "list_pop" if args.len() == 1 => {
                    match self.infer_expr(&args[0], fn_ret_tys, tables) {
                        WasmVal::List(el) => WasmVal::Option(el),
                        _ => WasmVal::Option(Box::new(WasmVal::Any)),
                    }
                }
                "list_sum" if args.len() == 1 => {
                    match self.infer_expr(&args[0], fn_ret_tys, tables) {
                        WasmVal::List(el) => match *el {
                            WasmVal::F64 => WasmVal::F64,
                            WasmVal::U64 => WasmVal::U64,
                            _ => WasmVal::I64,
                        },
                        _ => WasmVal::I64,
                    }
                }
                "list_min" | "list_max" if args.len() == 1 => {
                    match self.infer_expr(&args[0], fn_ret_tys, tables) {
                        WasmVal::List(el) if *el == WasmVal::F64 => {
                            WasmVal::Option(Box::new(WasmVal::F64))
                        }
                        _ => WasmVal::Option(Box::new(WasmVal::I64)),
                    }
                }
                other => {
                    if let Some(b) = builtin_ret_ty(other) {
                        b
                    } else {
                        fn_ret_tys.get(other).cloned().unwrap_or(WasmVal::I64)
                    }
                }
            },
            ExprKind::MethodCall { .. } | ExprKind::Closure { .. } => WasmVal::Void,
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
        ret_val: &WasmVal,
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
                Stmt::FieldAssign { target, fields, value, .. } => {
                    let (mut cur_local, mut ty) = self.lookup(target).ok_or_else(|| format!("unknown local `{}`", target))?;
                    if fields.is_empty() { return Err("empty field assignment path".into()); }
                    for seg in &fields[..fields.len() - 1] {
                        let sid = match ty { WasmVal::Struct(sid) => sid, other => return Err(format!("field assign `.{}` on non-struct {:?}", seg, other)) };
                        let fl = tables.structs[sid as usize].field(seg).ok_or_else(|| format!("unknown struct field `{}`", seg))?;
                        let next = self.alloc_local(fl.val.clone());
                        emit_local_get(cur_local, &mut self.ops);
                        emit_field_load(&fl.val, fl.offset, &mut self.ops);
                        emit_local_set(next, &mut self.ops);
                        cur_local = next;
                        ty = fl.val.clone();
                    }
                    let sid = match ty { WasmVal::Struct(sid) => sid, other => return Err(format!("field assign on non-struct {:?}", other)) };
                    let last = fields.last().unwrap();
                    let fl = tables.structs[sid as usize].field(last).ok_or_else(|| format!("unknown struct field `{}`", last))?;
                    emit_local_get(cur_local, &mut self.ops);
                    self.emit_expr(value, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_field_store(&fl.val, fl.offset, &mut self.ops);
                }
                Stmt::IndexAssign { target, index, value, .. } => {
                    let (hdr_local, ty) = self.lookup(target).ok_or_else(|| format!("unknown local `{}`", target))?;
                    let elem_ty = match ty { WasmVal::List(el) => *el, other => return Err(format!("index assign on non-list {:?}", other)) };
                    let idx_local = self.alloc_local(WasmVal::I64);
                    self.emit_expr(index, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(idx_local, &mut self.ops);
                    emit_local_get(idx_local, &mut self.ops);
                    emit_local_get(hdr_local, &mut self.ops);
                    self.ops.push(0x28); emit_memarg(2, 4, &mut self.ops);
                    self.ops.push(0xad); self.ops.push(0x5a);
                    self.push_if(0x40); self.ops.push(0x00); self.push_end();
                    emit_local_get(hdr_local, &mut self.ops);
                    self.ops.push(0x28); emit_memarg(2, 0, &mut self.ops);
                    emit_local_get(idx_local, &mut self.ops);
                    self.ops.push(0xa7); emit_i32_const(3, &mut self.ops);
                    self.ops.push(0x74); self.ops.push(0x6a);
                    self.emit_expr(value, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_field_store(&elem_ty, 0, &mut self.ops);
                }
                Stmt::Guard {
                    cond, else_stmt, ..
                } => {
                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x45); // i32.eqz
                    self.push_if(0x40);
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
                    self.push_end();
                }
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    ..
                } => {
                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.push_if(0x40);
                    self.push_scope();
                    self.emit_stmts(
                        then_body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                    )?;
                    self.pop_scope();
                    if !else_body.is_empty() {
                        self.push_else();
                        self.push_scope();
                        self.emit_stmts(
                            else_body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val,
                        )?;
                        self.pop_scope();
                    }
                    self.push_end();
                }
                Stmt::While { cond, body, .. } => {
                    self.push_block(0x40);
                    let break_depth = self.ctrl_depth;
                    self.push_loop(0x40);
                    let continue_depth = self.ctrl_depth;

                    self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x0d); // br_if 1 (break outer block)
                    encode_u32_leb(1, &mut self.ops);

                    self.loop_stack.push(LoopFrame {
                        break_depth,
                        continue_depth,
                    });
                    self.push_scope();
                    self.emit_stmts(body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val)?;
                    self.pop_scope();
                    self.loop_stack.pop();

                    self.ops.push(0x0c); // br 0 (loop head)
                    encode_u32_leb(0, &mut self.ops);
                    self.push_end(); // end loop
                    self.push_end(); // end outer block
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

                    self.push_block(0x40);
                    let break_depth = self.ctrl_depth;
                    self.push_loop(0x40);
                    emit_local_get(var_idx, &mut self.ops);
                    emit_local_get(end_idx, &mut self.ops);
                    self.ops.push(0x53); // i64.lt_s
                    self.ops.push(0x45); // i32.eqz
                    self.ops.push(0x0d);
                    encode_u32_leb(1, &mut self.ops);

                    // Inner continue target block ensures `continue` still increments `var`
                    self.push_block(0x40);
                    let continue_depth = self.ctrl_depth;
                    self.loop_stack.push(LoopFrame {
                        break_depth,
                        continue_depth,
                    });
                    self.emit_stmts(body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val)?;
                    self.loop_stack.pop();
                    self.push_end(); // end inner continue block

                    emit_local_get(var_idx, &mut self.ops);
                    emit_i64_const(1, &mut self.ops);
                    self.ops.push(0x7c); // i64.add
                    emit_local_set(var_idx, &mut self.ops);

                    self.ops.push(0x0c); // br 0 (loop head)
                    encode_u32_leb(0, &mut self.ops);
                    self.push_end(); // end loop
                    self.push_end(); // end outer block
                    self.pop_scope();
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    let elem_ty = match self.infer_expr(iter, fn_ret_tys, tables) {
                        WasmVal::List(el) => *el,
                        other => {
                            return Err(format!(
                                "`for .. in` requires List[T], found {:?}",
                                other
                            ));
                        }
                    };
                    let list_idx = self.alloc_local(WasmVal::I32);
                    let idx_local = self.alloc_local(WasmVal::I32);
                    self.emit_expr(iter, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(list_idx, &mut self.ops);
                    emit_i32_const(0, &mut self.ops);
                    emit_local_set(idx_local, &mut self.ops);

                    self.push_scope();
                    let var_idx = self.bind_local(var, elem_ty.clone());

                    self.push_block(0x40);
                    let break_depth = self.ctrl_depth;
                    self.push_loop(0x40);

                    // Exit when idx >= list.len
                    emit_local_get(idx_local, &mut self.ops);
                    emit_local_get(list_idx, &mut self.ops);
                    self.ops.push(0x28); // i32.load len @ 4
                    emit_memarg(2, 4, &mut self.ops);
                    self.ops.push(0x4f); // i32.ge_u
                    self.ops.push(0x0d);
                    encode_u32_leb(1, &mut self.ops);

                    // var = data[idx]
                    emit_local_get(list_idx, &mut self.ops);
                    self.ops.push(0x28); // i32.load data_ptr @ 0
                    emit_memarg(2, 0, &mut self.ops);
                    emit_local_get(idx_local, &mut self.ops);
                    emit_i32_const(3, &mut self.ops);
                    self.ops.push(0x74); // i32.shl
                    self.ops.push(0x6a); // i32.add
                    emit_field_load(&elem_ty, 0, &mut self.ops);
                    emit_local_set(var_idx, &mut self.ops);

                    // Inner continue target block ensures `continue` increments `idx_local`
                    self.push_block(0x40);
                    let continue_depth = self.ctrl_depth;
                    self.loop_stack.push(LoopFrame {
                        break_depth,
                        continue_depth,
                    });
                    self.emit_stmts(body, fn_indices, fn_ret_tys, tables, helpers, pool, ret_val)?;
                    self.loop_stack.pop();
                    self.push_end(); // end inner continue block

                    emit_local_get(idx_local, &mut self.ops);
                    emit_i32_const(1, &mut self.ops);
                    self.ops.push(0x6a); // i32.add
                    emit_local_set(idx_local, &mut self.ops);

                    self.ops.push(0x0c); // br 0 (loop head)
                    encode_u32_leb(0, &mut self.ops);
                    self.push_end(); // end loop
                    self.push_end(); // end outer block
                    self.pop_scope();
                }
                Stmt::Break { .. } => {
                    let frame = *self
                        .loop_stack
                        .last()
                        .ok_or_else(|| "`break` outside of loop".to_string())?;
                    let rel = self.ctrl_depth - frame.break_depth;
                    self.ops.push(0x0c); // br
                    encode_u32_leb(rel, &mut self.ops);
                }
                Stmt::Continue { .. } => {
                    let frame = *self
                        .loop_stack
                        .last()
                        .ok_or_else(|| "`continue` outside of loop".to_string())?;
                    let rel = self.ctrl_depth - frame.continue_depth;
                    self.ops.push(0x0c); // br
                    encode_u32_leb(rel, &mut self.ops);
                }
                Stmt::Match {
                    scrutinee, arms, ..
                } => {
                    let scrut_ty = self.infer_expr(scrutinee, fn_ret_tys, tables);
                    self.emit_expr(scrutinee, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    let depth = self.match_depth;
                    let scrut_idx = self.get_match_scratch(depth);
                    emit_local_set(scrut_idx, &mut self.ops);
                    self.match_depth = depth + 1;
                    self.emit_match_arms(
                        scrut_idx,
                        &scrut_ty,
                        arms,
                        fn_indices,
                        fn_ret_tys,
                        tables,
                        helpers,
                        pool,
                        ret_val,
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
        scrut_ty: &WasmVal,
        arms: &[MatchArm],
        fn_indices: &HashMap<&str, u32>,
        fn_ret_tys: &HashMap<&str, WasmVal>,
        tables: &TypeTables,
        helpers: &HelperIndices,
        pool: &StringPool,
        ret_val: &WasmVal,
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
            MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                let (eid, tag) = tables
                    .lookup_enum_variant(enum_name, variant)
                    .ok_or_else(|| format!("unknown enum variant `{}::{}`", enum_name, variant))?;
                let layout = &tables.enums[eid as usize];
                emit_local_get(scrut_idx, &mut self.ops);
                if layout.has_payloads {
                    self.ops.push(0x28);
                    emit_memarg(2, 0, &mut self.ops);
                }
                emit_i32_const(tag, &mut self.ops);
                self.ops.push(0x46); // i32.eq
                self.push_if(0x40);
                self.push_scope();
                if layout.has_payloads {
                    let p_vals = &layout.payloads[tag as usize];
                    for (i, b) in bindings.iter().enumerate() {
                        if b != "_" {
                            let b_idx = self.bind_local(b, p_vals[i].clone());
                            emit_local_get(scrut_idx, &mut self.ops);
                            emit_field_load(&p_vals[i], (8 + i * 8) as u32, &mut self.ops);
                            emit_local_set(b_idx, &mut self.ops);
                        }
                    }
                }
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
                    self.push_else();
                    self.emit_match_arms(
                        scrut_idx, scrut_ty, rest, fn_indices, fn_ret_tys, tables, helpers, pool,
                        ret_val,
                    )?;
                }
                self.push_end();
                Ok(())
            }
            MatchPattern::OptionSome(binding) => {
                let inner_ty = match scrut_ty {
                    WasmVal::Option(inner) => inner.as_ref(),
                    other => {
                        return Err(format!("`Some` pattern on non-Option {:?}", other));
                    }
                };
                emit_local_get(scrut_idx, &mut self.ops);
                self.ops.push(0x28); // i32.load tag @ 0 (1 = Some)
                emit_memarg(2, 0, &mut self.ops);
                self.push_if(0x40);
                self.push_scope();
                if binding != "_" {
                    let b_idx = self.bind_local(binding, inner_ty.clone());
                    emit_local_get(scrut_idx, &mut self.ops);
                    emit_field_load(inner_ty, 8, &mut self.ops);
                    emit_local_set(b_idx, &mut self.ops);
                }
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
                    self.push_else();
                    self.emit_match_arms(
                        scrut_idx, scrut_ty, rest, fn_indices, fn_ret_tys, tables, helpers, pool,
                        ret_val,
                    )?;
                }
                self.push_end();
                Ok(())
            }
            MatchPattern::OptionNone => {
                emit_local_get(scrut_idx, &mut self.ops);
                self.ops.push(0x28); // i32.load tag @ 0 (0 = None)
                emit_memarg(2, 0, &mut self.ops);
                self.ops.push(0x45); // i32.eqz
                self.push_if(0x40);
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
                    self.push_else();
                    self.emit_match_arms(
                        scrut_idx, scrut_ty, rest, fn_indices, fn_ret_tys, tables, helpers, pool,
                        ret_val,
                    )?;
                }
                self.push_end();
                Ok(())
            }
            MatchPattern::ResultOk(binding) => {
                let ok_ty = match scrut_ty {
                    WasmVal::Result(ok, _) => ok.as_ref(),
                    other => {
                        return Err(format!("`Ok` pattern on non-Result {:?}", other));
                    }
                };
                emit_local_get(scrut_idx, &mut self.ops);
                self.ops.push(0x28); // i32.load tag @ 0 (1 = Ok)
                emit_memarg(2, 0, &mut self.ops);
                self.push_if(0x40);
                self.push_scope();
                if binding != "_" && *ok_ty != WasmVal::Void {
                    let b_idx = self.bind_local(binding, ok_ty.clone());
                    emit_local_get(scrut_idx, &mut self.ops);
                    emit_field_load(ok_ty, 8, &mut self.ops);
                    emit_local_set(b_idx, &mut self.ops);
                }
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
                    self.push_else();
                    self.emit_match_arms(
                        scrut_idx, scrut_ty, rest, fn_indices, fn_ret_tys, tables, helpers, pool,
                        ret_val,
                    )?;
                }
                self.push_end();
                Ok(())
            }
            MatchPattern::ResultErr(binding) => {
                let err_ty = match scrut_ty {
                    WasmVal::Result(_, err) => err.as_ref(),
                    other => {
                        return Err(format!("`Err` pattern on non-Result {:?}", other));
                    }
                };
                emit_local_get(scrut_idx, &mut self.ops);
                self.ops.push(0x28); // i32.load tag @ 0 (0 = Err)
                emit_memarg(2, 0, &mut self.ops);
                self.ops.push(0x45); // i32.eqz
                self.push_if(0x40);
                self.push_scope();
                if binding != "_" {
                    let b_idx = self.bind_local(binding, err_ty.clone());
                    emit_local_get(scrut_idx, &mut self.ops);
                    emit_field_load(err_ty, 8, &mut self.ops);
                    emit_local_set(b_idx, &mut self.ops);
                }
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
                    self.push_else();
                    self.emit_match_arms(
                        scrut_idx, scrut_ty, rest, fn_indices, fn_ret_tys, tables, helpers, pool,
                        ret_val,
                    )?;
                }
                self.push_end();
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
                if let Some((idx, _)) = self.lookup(n) {
                    emit_local_get(idx, &mut self.ops);
                } else if n == "None" {
                    let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    emit_i32_const(16, &mut self.ops);
                    emit_call(alloc_idx, &mut self.ops);
                    emit_local_set(ptr_local, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i32_const(0, &mut self.ops);
                    self.ops.push(0x36); // tag=0 (None)
                    emit_memarg(2, 0, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i64_const(0, &mut self.ops);
                    self.ops.push(0x37); // zero val @ 8
                    emit_memarg(3, 8, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                } else {
                    return Err(format!("unknown var `{}`", n));
                }
            }
            ExprKind::EnumVariant { enum_name, variant, args } => {
                let (eid, tag) = tables
                    .lookup_enum_variant(enum_name, variant)
                    .ok_or_else(|| format!("unknown enum variant `{}::{}`", enum_name, variant))?;
                let layout = &tables.enums[eid as usize];
                if !layout.has_payloads {
                    emit_i32_const(tag, &mut self.ops);
                } else {
                    let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                    let p_vals = &layout.payloads[tag as usize];
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    emit_i32_const((8 + p_vals.len() * 8) as i32, &mut self.ops);
                    emit_call(alloc_idx, &mut self.ops);
                    emit_local_set(ptr_local, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i32_const(tag, &mut self.ops);
                    self.ops.push(0x36);
                    emit_memarg(2, 0, &mut self.ops);
                    for (i, (arg, ty)) in args.iter().zip(p_vals.iter()).enumerate() {
                        emit_local_get(ptr_local, &mut self.ops);
                        self.emit_expr(arg, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                        emit_field_store(ty, (8 + i * 8) as u32, &mut self.ops);
                    }
                    emit_local_get(ptr_local, &mut self.ops);
                }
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
                        emit_default_val(&fl.val, &mut self.ops);
                        emit_field_store(&fl.val, fl.offset, &mut self.ops);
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
                    emit_field_store(&fl.val, fl.offset, &mut self.ops);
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
                emit_field_load(&fl.val, fl.offset, &mut self.ops);
            }
            ExprKind::ListLit(elems) => {
                let list_new_idx = helpers.list_new.ok_or("missing list_new helper")?;
                let n = elems.len() as i32;
                let hdr_local = self.alloc_local(WasmVal::I32);
                emit_i32_const(n, &mut self.ops);
                emit_call(list_new_idx, &mut self.ops);
                emit_local_set(hdr_local, &mut self.ops);

                if !elems.is_empty() {
                    let data_local = self.alloc_local(WasmVal::I32);
                    emit_local_get(hdr_local, &mut self.ops);
                    self.ops.push(0x28); // data_ptr @ 0
                    emit_memarg(2, 0, &mut self.ops);
                    emit_local_set(data_local, &mut self.ops);

                    let mut elem_ty = WasmVal::Any;
                    for el in elems {
                        let et = self.infer_expr(el, fn_ret_tys, tables);
                        if let Some(u) = elem_ty.unify(&et) {
                            elem_ty = u;
                        }
                    }

                    for (i, el) in elems.iter().enumerate() {
                        emit_local_get(data_local, &mut self.ops);
                        self.emit_expr(el, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                        emit_field_store(&elem_ty, (i as u32) * 8, &mut self.ops);
                    }

                    emit_local_get(hdr_local, &mut self.ops);
                    emit_i32_const(n, &mut self.ops);
                    self.ops.push(0x36); // len @ 4
                    emit_memarg(2, 4, &mut self.ops);
                }

                emit_local_get(hdr_local, &mut self.ops);
            }
            ExprKind::Index { target, index } => {
                let elem_ty = match self.infer_expr(target, fn_ret_tys, tables) {
                    WasmVal::List(el) => *el,
                    other => {
                        return Err(format!("indexing non-list WASM value {:?}", other));
                    }
                };
                let hdr_local = self.alloc_local(WasmVal::I32);
                let idx_local = self.alloc_local(WasmVal::I64);
                self.emit_expr(target, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                emit_local_set(hdr_local, &mut self.ops);
                self.emit_expr(index, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                emit_local_set(idx_local, &mut self.ops);

                // Bounds check: if (idx as u64) >= (len as u64) -> trap (`unreachable`)
                // Handles both idx < 0 (large u64) and idx >= len in one unsigned comparison.
                emit_local_get(idx_local, &mut self.ops);
                emit_local_get(hdr_local, &mut self.ops);
                self.ops.push(0x28); // i32.load len @ 4
                emit_memarg(2, 4, &mut self.ops);
                self.ops.push(0xad); // i64.extend_i32_u
                self.ops.push(0x5a); // i64.ge_u
                self.push_if(0x40);
                self.ops.push(0x00); // unreachable
                self.push_end();

                // Load element at data_ptr + ((idx as i32) << 3)
                emit_local_get(hdr_local, &mut self.ops);
                self.ops.push(0x28); // data_ptr @ 0
                emit_memarg(2, 0, &mut self.ops);
                emit_local_get(idx_local, &mut self.ops);
                self.ops.push(0xa7); // i32.wrap_i64
                emit_i32_const(3, &mut self.ops);
                self.ops.push(0x74); // i32.shl
                self.ops.push(0x6a); // i32.add
                emit_field_load(&elem_ty, 0, &mut self.ops);
            }
            ExprKind::Try(inner) => {
                let inner_ty = self.infer_expr(inner, fn_ret_tys, tables);
                let ok_ty = match inner_ty {
                    WasmVal::Option(t) => *t,
                    WasmVal::Result(t, _) => *t,
                    other => {
                        return Err(format!("`?` operator on non-Option/Result {:?}", other));
                    }
                };
                let ptr_local = self.alloc_local(WasmVal::I32);
                self.emit_expr(inner, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                emit_local_set(ptr_local, &mut self.ops);

                // If tag == 0 (None or Err), early-return ptr_local directly
                emit_local_get(ptr_local, &mut self.ops);
                self.ops.push(0x28); // i32.load tag @ 0
                emit_memarg(2, 0, &mut self.ops);
                self.ops.push(0x45); // i32.eqz
                self.push_if(0x40);
                emit_local_get(ptr_local, &mut self.ops);
                self.ops.push(0x0f); // return
                self.push_end();

                // Otherwise unwrap payload at offset 8
                if ok_ty != WasmVal::Void {
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_field_load(&ok_ty, 8, &mut self.ops);
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                let res_ty = self.infer_expr(e, fn_ret_tys, tables);
                self.emit_expr(cond, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.push_if(res_ty.byte());
                self.emit_expr(then_expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.push_else();
                self.emit_expr(else_expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.push_end();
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
            ExprKind::Unary { op: UnOp::BitNot, expr } => {
                self.emit_expr(expr, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                emit_i64_const(-1, &mut self.ops);
                self.ops.push(0x85); // i64.xor
            }
            ExprKind::Binary { op, lhs, rhs } => {
                // Short-circuit logical `and` / `or` matching C11 `&&` / `||`
                if matches!(op, BinOp::And) {
                    self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.push_if(0x7f); // if (result i32)
                    self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.push_else();
                    emit_i32_const(0, &mut self.ops);
                    self.push_end();
                    return Ok(());
                }
                if matches!(op, BinOp::Or) {
                    self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.push_if(0x7f); // if (result i32)
                    emit_i32_const(1, &mut self.ops);
                    self.push_else();
                    self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.push_end();
                    return Ok(());
                }

                let lhs_ty = self.infer_expr(lhs, fn_ret_tys, tables);
                let rhs_ty = self.infer_expr(rhs, fn_ret_tys, tables);
                let unified = lhs_ty.unify(&rhs_ty).unwrap_or(lhs_ty);
                self.emit_expr(lhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                self.emit_expr(rhs, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                if unified == WasmVal::Str && matches!(op, BinOp::Eq | BinOp::Ne) {
                    let eq_idx = helpers.str_eq.ok_or("missing str_eq helper")?;
                    emit_call(eq_idx, &mut self.ops);
                    if matches!(op, BinOp::Ne) {
                        self.ops.push(0x45); // i32.eqz
                    }
                    return Ok(());
                }
                let opcode = match (op, &unified) {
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
                    // u64 unsigned arithmetic & comparisons
                    (BinOp::Add, WasmVal::U64) => 0x7c,
                    (BinOp::Sub, WasmVal::U64) => 0x7d,
                    (BinOp::Mul, WasmVal::U64) => 0x7e,
                    (BinOp::Div, WasmVal::U64) => 0x80, // i64.div_u
                    (BinOp::Mod, WasmVal::U64) => 0x82, // i64.rem_u
                    (BinOp::BitAnd, WasmVal::U64) => 0x83,
                    (BinOp::BitOr, WasmVal::U64) => 0x84,
                    (BinOp::BitXor, WasmVal::U64) => 0x85,
                    (BinOp::Shl, WasmVal::U64) => 0x86,
                    (BinOp::Shr, WasmVal::U64) => 0x88,
                    (BinOp::Eq, WasmVal::U64) => 0x51,
                    (BinOp::Ne, WasmVal::U64) => 0x52,
                    (BinOp::Lt, WasmVal::U64) => 0x54, // i64.lt_u
                    (BinOp::Gt, WasmVal::U64) => 0x56, // i64.gt_u
                    (BinOp::Le, WasmVal::U64) => 0x58, // i64.le_u
                    (BinOp::Ge, WasmVal::U64) => 0x5a, // i64.ge_u
                    // i64 signed arithmetic & comparisons
                    (BinOp::Add, WasmVal::I64) => 0x7c,
                    (BinOp::Sub, WasmVal::I64) => 0x7d,
                    (BinOp::Mul, WasmVal::I64) => 0x7e,
                    (BinOp::Div, WasmVal::I64) => 0x7f,
                    (BinOp::Mod, WasmVal::I64) => 0x81,
                    (BinOp::BitAnd, WasmVal::I64) => 0x83,
                    (BinOp::BitOr, WasmVal::I64) => 0x84,
                    (BinOp::BitXor, WasmVal::I64) => 0x85,
                    (BinOp::Shl, WasmVal::I64) => 0x86,
                    (BinOp::Shr, WasmVal::I64) => 0x87,
                    (BinOp::Eq, WasmVal::I64) => 0x51,
                    (BinOp::Ne, WasmVal::I64) => 0x52,
                    (BinOp::Lt, WasmVal::I64) => 0x53,
                    (BinOp::Gt, WasmVal::I64) => 0x55,
                    (BinOp::Le, WasmVal::I64) => 0x57,
                    (BinOp::Ge, WasmVal::I64) => 0x59,
                    _ => {
                        return Err(format!(
                            "unsupported binary op {:?} for WASM type {:?}",
                            op, unified
                        ));
                    }
                };
                self.ops.push(opcode);
            }
            ExprKind::Call { callee, args } => match callee.as_str() {
                "str_len" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_i64_const(32, &mut self.ops);
                    self.ops.push(0x88); // i64.shr_u -> high 32 bits = len as i64
                }
                "len" => {
                    let arg_ty = self.infer_expr(&args[0], fn_ret_tys, tables);
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    if matches!(arg_ty, WasmVal::List(_)) {
                        self.ops.push(0x28); // i32.load len @ 4
                        emit_memarg(2, 4, &mut self.ops);
                        self.ops.push(0xad); // i64.extend_i32_u
                    } else {
                        emit_i64_const(32, &mut self.ops);
                        self.ops.push(0x88); // i64.shr_u
                    }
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
                "str_trim" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(
                        helpers.str_trim.ok_or("missing str_trim helper")?,
                        &mut self.ops,
                    );
                }
                "str_starts_with" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers
                            .str_starts_with
                            .ok_or("missing str_starts_with helper")?,
                        &mut self.ops,
                    );
                }
                "str_ends_with" => {
                    for a in args {
                        self.emit_expr(a, fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    }
                    emit_call(
                        helpers
                            .str_ends_with
                            .ok_or("missing str_ends_with helper")?,
                        &mut self.ops,
                    );
                }
                "str_to_int" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(
                        helpers.str_to_int.ok_or("missing str_to_int helper")?,
                        &mut self.ops,
                    );
                }
                "Some" | "Ok" => {
                    let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                    let val_ty = self.infer_expr(&args[0], fn_ret_tys, tables);
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    emit_i32_const(16, &mut self.ops);
                    emit_call(alloc_idx, &mut self.ops);
                    emit_local_set(ptr_local, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i32_const(1, &mut self.ops);
                    self.ops.push(0x36); // tag=1 (Some / Ok)
                    emit_memarg(2, 0, &mut self.ops);
                    if val_ty != WasmVal::Void {
                        emit_local_get(ptr_local, &mut self.ops);
                        self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                        emit_field_store(&val_ty, 8, &mut self.ops);
                    }
                    emit_local_get(ptr_local, &mut self.ops);
                }
                "None" => {
                    let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    emit_i32_const(16, &mut self.ops);
                    emit_call(alloc_idx, &mut self.ops);
                    emit_local_set(ptr_local, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i32_const(0, &mut self.ops);
                    self.ops.push(0x36); // tag=0 (None)
                    emit_memarg(2, 0, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i64_const(0, &mut self.ops);
                    self.ops.push(0x37); // zero val @ 8
                    emit_memarg(3, 8, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                }
                "Err" => {
                    let alloc_idx = helpers.alloc.ok_or("missing __vexil_alloc helper")?;
                    let err_ty = self.infer_expr(&args[0], fn_ret_tys, tables);
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    emit_i32_const(16, &mut self.ops);
                    emit_call(alloc_idx, &mut self.ops);
                    emit_local_set(ptr_local, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_i32_const(0, &mut self.ops);
                    self.ops.push(0x36); // tag=0 (Err)
                    emit_memarg(2, 0, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_field_store(&err_ty, 8, &mut self.ops);
                    emit_local_get(ptr_local, &mut self.ops);
                }
                "is_some" | "is_ok" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x28); // i32.load tag @ 0
                    emit_memarg(2, 0, &mut self.ops);
                }
                "is_none" | "is_err" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x28); // i32.load tag @ 0
                    emit_memarg(2, 0, &mut self.ops);
                    self.ops.push(0x45); // i32.eqz
                }
                "unwrap_or" => {
                    let res_ty = self.infer_expr(e, fn_ret_tys, tables);
                    let ptr_local = self.alloc_local(WasmVal::I32);
                    let def_local = self.alloc_local(res_ty.clone());
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(ptr_local, &mut self.ops);
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(def_local, &mut self.ops);

                    emit_local_get(ptr_local, &mut self.ops);
                    self.ops.push(0x28); // tag @ 0
                    emit_memarg(2, 0, &mut self.ops);
                    self.push_if(res_ty.byte());
                    emit_local_get(ptr_local, &mut self.ops);
                    emit_field_load(&res_ty, 8, &mut self.ops);
                    self.push_else();
                    emit_local_get(def_local, &mut self.ops);
                    self.push_end();
                }
                "list_push" => {
                    let push_slot_idx = helpers
                        .list_push_slot
                        .ok_or("missing list_push_slot helper")?;
                    let val_ty = self.infer_expr(&args[1], fn_ret_tys, tables);
                    let list_elem_ty = match self.infer_expr(&args[0], fn_ret_tys, tables) {
                        WasmVal::List(el) => el.unify(&val_ty).unwrap_or(val_ty),
                        _ => val_ty,
                    };
                    let hdr_local = self.alloc_local(WasmVal::I32);
                    let val_local = self.alloc_local(list_elem_ty.clone());

                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(hdr_local, &mut self.ops);
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_local_set(val_local, &mut self.ops);

                    emit_local_get(hdr_local, &mut self.ops);
                    emit_call(push_slot_idx, &mut self.ops); // leaves slot_ptr on stack
                    emit_local_get(val_local, &mut self.ops);
                    emit_field_store(&list_elem_ty, 0, &mut self.ops);

                    emit_local_get(hdr_local, &mut self.ops);
                }
                "list_pop" => {
                    let pop_idx = helpers.list_pop.ok_or("missing list_pop helper")?;
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(pop_idx, &mut self.ops);
                }
                "list_sum" => {
                    let is_float = matches!(
                        self.infer_expr(&args[0], fn_ret_tys, tables),
                        WasmVal::List(ref el) if **el == WasmVal::F64
                    );
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    if is_float {
                        emit_call(
                            helpers.list_sum_f64.ok_or("missing list_sum_f64 helper")?,
                            &mut self.ops,
                        );
                    } else {
                        emit_call(
                            helpers.list_sum_i64.ok_or("missing list_sum_i64 helper")?,
                            &mut self.ops,
                        );
                    }
                }
                "list_min" => {
                    let is_float = matches!(
                        self.infer_expr(&args[0], fn_ret_tys, tables),
                        WasmVal::List(ref el) if **el == WasmVal::F64
                    );
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    if is_float {
                        emit_call(
                            helpers.list_min_f64.ok_or("missing list_min_f64 helper")?,
                            &mut self.ops,
                        );
                    } else {
                        emit_call(
                            helpers.list_min_i64.ok_or("missing list_min_i64 helper")?,
                            &mut self.ops,
                        );
                    }
                }
                "list_max" => {
                    let is_float = matches!(
                        self.infer_expr(&args[0], fn_ret_tys, tables),
                        WasmVal::List(ref el) if **el == WasmVal::F64
                    );
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    if is_float {
                        emit_call(
                            helpers.list_max_f64.ok_or("missing list_max_f64 helper")?,
                            &mut self.ops,
                        );
                    } else {
                        emit_call(
                            helpers.list_max_i64.ok_or("missing list_max_i64 helper")?,
                            &mut self.ops,
                        );
                    }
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
                "sqrt" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x9f); // f64.sqrt
                }
                "fabs" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x99); // f64.abs
                }
                "ceil" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x9b); // f64.ceil
                }
                "floor" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0x9c); // f64.floor
                }
                "fmin" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0xa4); // f64.min
                }
                "fmax" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.ops.push(0xa5); // f64.max
                }
                "sin" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.sin.ok_or("missing sin helper")?, &mut self.ops);
                }
                "cos" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_f64_const(std::f64::consts::FRAC_PI_2, &mut self.ops);
                    self.ops.push(0xa0); // f64.add
                    emit_call(helpers.sin.ok_or("missing sin helper")?, &mut self.ops);
                }
                "fb_alloc" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.fb_alloc.ok_or("missing fb_alloc helper")?, &mut self.ops);
                }
                "fb_set_px" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[2], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.fb_set_px.ok_or("missing fb_set_px helper")?, &mut self.ops);
                }
                "fb_get_px" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    self.emit_expr(&args[1], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.fb_get_px.ok_or("missing fb_get_px helper")?, &mut self.ops);
                }
                "now_ms" => {
                    let clk = helpers.clock_time_get.ok_or("missing clock_time_get import")?;
                    emit_i32_const(1, &mut self.ops);
                    emit_i64_const(1_000_000, &mut self.ops);
                    emit_i32_const(96, &mut self.ops);
                    emit_call(clk, &mut self.ops);
                    self.ops.push(0x1a);
                    emit_i32_const(96, &mut self.ops);
                    self.ops.push(0x29);
                    emit_memarg(3, 0, &mut self.ops);
                    emit_i64_const(1_000_000, &mut self.ops);
                    self.ops.push(0x80);
                }
                "arg_count" => {
                    emit_call(helpers.wasi_arg_count.ok_or("missing wasi_arg_count")?, &mut self.ops);
                }
                "arg_get" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.wasi_arg_get.ok_or("missing wasi_arg_get")?, &mut self.ops);
                }
                "env_get" => {
                    self.emit_expr(&args[0], fn_indices, fn_ret_tys, tables, helpers, pool)?;
                    emit_call(helpers.wasi_env_get.ok_or("missing wasi_env_get")?, &mut self.ops);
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
                        WasmVal::I64 | WasmVal::U64 => emit_call(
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
                    self.push_if(0x40);
                    if let Some(af_idx) = helpers.assert_fail {
                        emit_call(af_idx, &mut self.ops);
                    } else {
                        self.ops.push(0x00); // unreachable (standalone zero-import trap)
                    }
                    self.push_end();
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
            ExprKind::MethodCall { .. } | ExprKind::Closure { .. } => return Err("MethodCall/Closure must be desugared before WASM codegen".into()),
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

pub fn validate_wasm_binary(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 8 {
        return Err("WASM binary shorter than 8-byte header".into());
    }
    if &bytes[0..4] != b"\0asm" {
        return Err("invalid WASM magic bytes".into());
    }
    if &bytes[4..8] != &[0x01, 0x00, 0x00, 0x00] {
        return Err("unsupported WASM binary version".into());
    }

    #[derive(Clone)]
    struct TypeSig {
        params: Vec<u8>,
        results: Vec<u8>,
    }

    let mut r = ByteReader::new(&bytes[8..]);
    let mut prev_sec_id: u8 = 0;

    let mut type_sigs: Vec<TypeSig> = Vec::new();
    let mut func_sigs: Vec<usize> = Vec::new();
    let mut num_imported_funcs: u32 = 0;
    let mut num_defined_funcs: u32 = 0;
    let mut def_func_sigs: Vec<usize> = Vec::new();
    let mut has_memory = false;
    let mut mem_min_pages: u32 = 0;
    let mut num_globals: u32 = 0;
    let mut globals_info: Vec<(u8, bool)> = Vec::new();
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
                sr.pos = payload.len();
            }
            1 => {
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let form = sr.read_byte()?;
                    if form != 0x60 {
                        return Err(format!("invalid functype form 0x{:02x}", form));
                    }
                    let pn = sr.read_u32_leb()?;
                    if (pn as usize) > sr.remaining() {
                        return Err(format!("type param count {} exceeds section bytes", pn));
                    }
                    let mut params = Vec::with_capacity(pn as usize);
                    for _ in 0..pn {
                        let vt = sr.read_byte()?;
                        if !is_valid_valtype(vt) {
                            return Err(format!("invalid param valtype 0x{:02x}", vt));
                        }
                        params.push(vt);
                    }
                    let rn = sr.read_u32_leb()?;
                    if (rn as usize) > sr.remaining() {
                        return Err(format!("type result count {} exceeds section bytes", rn));
                    }
                    let mut results = Vec::with_capacity(rn as usize);
                    for _ in 0..rn {
                        let vt = sr.read_byte()?;
                        if !is_valid_valtype(vt) {
                            return Err(format!("invalid result valtype 0x{:02x}", vt));
                        }
                        results.push(vt);
                    }
                    type_sigs.push(TypeSig { params, results });
                }
            }
            2 => {
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let _mod_name = sr.read_name()?;
                    let _field_name = sr.read_name()?;
                    let kind = sr.read_byte()?;
                    match kind {
                        0x00 => {
                            let tidx = sr.read_u32_leb()? as usize;
                            if tidx >= type_sigs.len() {
                                return Err(format!(
                                    "import type index {} out of bounds (types={})",
                                    tidx,
                                    type_sigs.len()
                                ));
                            }
                            func_sigs.push(tidx);
                            num_imported_funcs += 1;
                        }
                        _ => {
                            return Err(format!("unexpected import kind 0x{:02x}", kind));
                        }
                    }
                }
            }
            3 => {
                let count = sr.read_u32_leb()?;
                for _ in 0..count {
                    let tidx = sr.read_u32_leb()? as usize;
                    if tidx >= type_sigs.len() {
                        return Err(format!(
                            "function type index {} out of bounds (types={})",
                            tidx,
                            type_sigs.len()
                        ));
                    }
                    func_sigs.push(tidx);
                    def_func_sigs.push(tidx);
                }
                num_defined_funcs = count;
            }
            5 => {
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
                    globals_info.push((vt, mutability == 1));
                    let op = sr.read_byte()?;
                    match op {
                        0x41 => {
                            if vt != 0x7f {
                                return Err(format!("global init i32.const mismatches valtype 0x{:02x}", vt));
                            }
                            let _ = sr.read_i32_sleb()?;
                        }
                        0x42 => {
                            if vt != 0x7e {
                                return Err(format!("global init i64.const mismatches valtype 0x{:02x}", vt));
                            }
                            let _ = sr.read_i64_sleb()?;
                        }
                        0x43 => {
                            if vt != 0x7d {
                                return Err(format!("global init f32.const mismatches valtype 0x{:02x}", vt));
                            }
                            let _ = sr.read_bytes(4)?;
                        }
                        0x44 => {
                            if vt != 0x7c {
                                return Err(format!("global init f64.const mismatches valtype 0x{:02x}", vt));
                            }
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
                let count = sr.read_u32_leb()?;
                code_bodies = count;
                if count != num_defined_funcs {
                    return Err(format!(
                        "code body count {} != defined function count {}",
                        count, num_defined_funcs
                    ));
                }
                let sig_pairs: Vec<(&[u8], &[u8])> = type_sigs
                    .iter()
                    .map(|s| (s.params.as_slice(), s.results.as_slice()))
                    .collect();
                for body_idx in 0..count {
                    let body_len = sr.read_u32_leb()? as usize;
                    let body_bytes = sr.read_bytes(body_len)?;
                    let sig_idx = def_func_sigs[body_idx as usize];
                    validate_code_body(
                        body_idx,
                        body_bytes,
                        &sig_pairs,
                        &func_sigs,
                        sig_idx,
                        &globals_info,
                        has_memory,
                    )?;
                }
            }
            11 => {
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

/// Polymorphic WebAssembly 1.0 operand-stack & control-frame validator.
fn validate_code_body(
    body_idx: u32,
    body_bytes: &[u8],
    type_sigs: &[(&[u8], &[u8])],
    func_sigs: &[usize],
    self_sig_idx: usize,
    globals_info: &[(u8, bool)],
    has_memory: bool,
) -> Result<(), String> {
    const VT_ANY: u8 = 0x00;
    const VT_I32: u8 = 0x7f;
    const VT_I64: u8 = 0x7e;
    const VT_F32: u8 = 0x7d;
    const VT_F64: u8 = 0x7c;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FrameKind {
        Func,
        Block,
        Loop,
        If { saw_else: bool },
    }

    struct VFrame {
        kind: FrameKind,
        label_types: Vec<u8>,
        end_types: Vec<u8>,
        height: usize,
        unreach: bool,
    }

    fn bt_to_vec(bt: u8) -> Vec<u8> {
        if bt == 0x40 {
            Vec::new()
        } else {
            vec![bt]
        }
    }

    fn pop_any(
        body_idx: u32,
        vstack: &mut Vec<u8>,
        frames: &[VFrame],
    ) -> Result<u8, String> {
        let top = frames.last().ok_or_else(|| format!("body {}: empty control stack", body_idx))?;
        if vstack.len() == top.height {
            if top.unreach {
                return Ok(VT_ANY);
            }
            return Err(format!("body {}: operand stack underflow", body_idx));
        }
        Ok(vstack.pop().unwrap())
    }

    fn pop_expect(
        body_idx: u32,
        vstack: &mut Vec<u8>,
        frames: &[VFrame],
        expected: u8,
    ) -> Result<u8, String> {
        let got = pop_any(body_idx, vstack, frames)?;
        if got != VT_ANY && expected != VT_ANY && got != expected {
            return Err(format!(
                "body {}: operand type mismatch (expected 0x{:02x}, got 0x{:02x})",
                body_idx, expected, got
            ));
        }
        Ok(if got == VT_ANY { expected } else { got })
    }

    fn pop_types(
        body_idx: u32,
        vstack: &mut Vec<u8>,
        frames: &[VFrame],
        tys: &[u8],
    ) -> Result<(), String> {
        for &t in tys.iter().rev() {
            let _ = pop_expect(body_idx, vstack, frames, t)?;
        }
        Ok(())
    }

    fn mark_unreachable(vstack: &mut Vec<u8>, frames: &mut [VFrame]) {
        if let Some(top) = frames.last_mut() {
            vstack.truncate(top.height);
            top.unreach = true;
        }
    }

    let mut br = ByteReader::new(body_bytes);
    let (self_params, self_results) = type_sigs[self_sig_idx];
    let mut local_types: Vec<u8> = self_params.to_vec();
    let local_groups = br.read_u32_leb()?;
    for _ in 0..local_groups {
        let cnt = br.read_u32_leb()?;
        let vt = br.read_byte()?;
        if !is_valid_valtype(vt) {
            return Err(format!("body {}: invalid local valtype 0x{:02x}", body_idx, vt));
        }
        let new_len = (local_types.len() as u64)
            .checked_add(cnt as u64)
            .ok_or_else(|| format!("body {}: local count overflow", body_idx))?;
        if new_len > 65536 {
            return Err(format!("body {}: excessive local count {}", body_idx, new_len));
        }
        for _ in 0..cnt {
            local_types.push(vt);
        }
    }

    let mut vstack: Vec<u8> = Vec::new();
    let mut frames: Vec<VFrame> = vec![VFrame {
        kind: FrameKind::Func,
        label_types: self_results.to_vec(),
        end_types: self_results.to_vec(),
        height: 0,
        unreach: false,
    }];

    let total_funcs = func_sigs.len() as u32;
    while br.remaining() > 0 {
        let op = br.read_byte()?;
        match op {
            0x00 => {
                mark_unreachable(&mut vstack, &mut frames);
            }
            0x01 => {}
            0x02 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid blocktype 0x{:02x}", body_idx, bt));
                }
                let res = bt_to_vec(bt);
                frames.push(VFrame {
                    kind: FrameKind::Block,
                    label_types: res.clone(),
                    end_types: res,
                    height: vstack.len(),
                    unreach: false,
                });
            }
            0x03 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid loop blocktype 0x{:02x}", body_idx, bt));
                }
                frames.push(VFrame {
                    kind: FrameKind::Loop,
                    label_types: Vec::new(),
                    end_types: bt_to_vec(bt),
                    height: vstack.len(),
                    unreach: false,
                });
            }
            0x04 => {
                let bt = br.read_byte()?;
                if !is_valid_blocktype(bt) {
                    return Err(format!("body {}: invalid if blocktype 0x{:02x}", body_idx, bt));
                }
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                let res = bt_to_vec(bt);
                frames.push(VFrame {
                    kind: FrameKind::If { saw_else: false },
                    label_types: res.clone(),
                    end_types: res,
                    height: vstack.len(),
                    unreach: false,
                });
            }
            0x05 => {
                let (end_tys, height) = match frames.last() {
                    Some(f) if matches!(f.kind, FrameKind::If { saw_else: false }) => {
                        (f.end_types.clone(), f.height)
                    }
                    _ => {
                        return Err(format!("body {}: misplaced `else` instruction", body_idx));
                    }
                };
                pop_types(body_idx, &mut vstack, &frames, &end_tys)?;
                if vstack.len() != height {
                    return Err(format!(
                        "body {}: surplus operands before `else` (got {}, expected {})",
                        body_idx,
                        vstack.len(),
                        height
                    ));
                }
                let top = frames.last_mut().unwrap();
                top.kind = FrameKind::If { saw_else: true };
                top.unreach = false;
            }
            0x0b => {
                let (kind, end_tys, height) = match frames.last() {
                    Some(f) => (f.kind, f.end_types.clone(), f.height),
                    None => return Err(format!("body {}: unexpected `end` instruction", body_idx)),
                };
                if matches!(kind, FrameKind::If { saw_else: false }) && !end_tys.is_empty() {
                    return Err(format!(
                        "body {}: typed `if` block missing `else` branch",
                        body_idx
                    ));
                }
                pop_types(body_idx, &mut vstack, &frames, &end_tys)?;
                if vstack.len() != height {
                    return Err(format!(
                        "body {}: operand stack height mismatch at `end` (got {}, expected {})",
                        body_idx,
                        vstack.len(),
                        height
                    ));
                }
                frames.pop();
                if frames.is_empty() {
                    if br.remaining() > 0 {
                        return Err(format!(
                            "body {}: {} trailing bytes after function `end`",
                            body_idx,
                            br.remaining()
                        ));
                    }
                } else {
                    vstack.extend_from_slice(&end_tys);
                }
            }
            0x0c => {
                let depth = br.read_u32_leb()? as usize;
                if depth >= frames.len() {
                    return Err(format!(
                        "body {}: branch depth {} exceeds control stack {}",
                        body_idx,
                        depth,
                        frames.len()
                    ));
                }
                let target_tys = frames[frames.len() - 1 - depth].label_types.clone();
                pop_types(body_idx, &mut vstack, &frames, &target_tys)?;
                mark_unreachable(&mut vstack, &mut frames);
            }
            0x0d => {
                let depth = br.read_u32_leb()? as usize;
                if depth >= frames.len() {
                    return Err(format!(
                        "body {}: branch depth {} exceeds control stack {}",
                        body_idx,
                        depth,
                        frames.len()
                    ));
                }
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                let target_tys = frames[frames.len() - 1 - depth].label_types.clone();
                pop_types(body_idx, &mut vstack, &frames, &target_tys)?;
                vstack.extend_from_slice(&target_tys);
            }
            0x0f => {
                let ret_tys = frames[0].end_types.clone();
                pop_types(body_idx, &mut vstack, &frames, &ret_tys)?;
                mark_unreachable(&mut vstack, &mut frames);
            }
            0x10 => {
                let fidx = br.read_u32_leb()?;
                if fidx >= total_funcs {
                    return Err(format!(
                        "body {}: call target {} out of bounds (total={})",
                        body_idx, fidx, total_funcs
                    ));
                }
                let (params, results) = type_sigs[func_sigs[fidx as usize]];
                pop_types(body_idx, &mut vstack, &frames, params)?;
                vstack.extend_from_slice(results);
            }
            0x1a => {
                let _ = pop_any(body_idx, &mut vstack, &frames)?;
            }
            0x1b => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                let t2 = pop_any(body_idx, &mut vstack, &frames)?;
                let t1 = pop_expect(body_idx, &mut vstack, &frames, t2)?;
                vstack.push(if t1 == VT_ANY { t2 } else { t1 });
            }
            0x20 => {
                let lidx = br.read_u32_leb()? as usize;
                if lidx >= local_types.len() {
                    return Err(format!(
                        "body {}: local index {} out of bounds (locals={})",
                        body_idx,
                        lidx,
                        local_types.len()
                    ));
                }
                vstack.push(local_types[lidx]);
            }
            0x21 => {
                let lidx = br.read_u32_leb()? as usize;
                if lidx >= local_types.len() {
                    return Err(format!(
                        "body {}: local index {} out of bounds (locals={})",
                        body_idx,
                        lidx,
                        local_types.len()
                    ));
                }
                let _ = pop_expect(body_idx, &mut vstack, &frames, local_types[lidx])?;
            }
            0x22 => {
                let lidx = br.read_u32_leb()? as usize;
                if lidx >= local_types.len() {
                    return Err(format!(
                        "body {}: local index {} out of bounds (locals={})",
                        body_idx,
                        lidx,
                        local_types.len()
                    ));
                }
                let t = local_types[lidx];
                let _ = pop_expect(body_idx, &mut vstack, &frames, t)?;
                vstack.push(t);
            }
            0x23 => {
                let gidx = br.read_u32_leb()? as usize;
                if gidx >= globals_info.len() {
                    return Err(format!(
                        "body {}: global index {} out of bounds (globals={})",
                        body_idx,
                        gidx,
                        globals_info.len()
                    ));
                }
                vstack.push(globals_info[gidx].0);
            }
            0x24 => {
                let gidx = br.read_u32_leb()? as usize;
                if gidx >= globals_info.len() {
                    return Err(format!(
                        "body {}: global index {} out of bounds (globals={})",
                        body_idx,
                        gidx,
                        globals_info.len()
                    ));
                }
                if !globals_info[gidx].1 {
                    return Err(format!("body {}: global.set on immutable global {}", body_idx, gidx));
                }
                let _ = pop_expect(body_idx, &mut vstack, &frames, globals_info[gidx].0)?;
            }
            0x28..=0x3e => {
                if !has_memory {
                    return Err(format!("body {}: memory op 0x{:02x} without memory", body_idx, op));
                }
                let align = br.read_u32_leb()?;
                let _offset = br.read_u32_leb()?;
                let max_align = match op {
                    0x2c | 0x2d | 0x30 | 0x31 | 0x3a | 0x3c => 0,
                    0x2e | 0x2f | 0x32 | 0x33 | 0x3b | 0x3d => 1,
                    0x28 | 0x2a | 0x34 | 0x35 | 0x36 | 0x38 | 0x3e => 2,
                    0x29 | 0x2b | 0x37 | 0x39 => 3,
                    _ => 3,
                };
                if align > max_align {
                    return Err(format!(
                        "body {}: memory op 0x{:02x} align {} exceeds natural alignment {}",
                        body_idx, op, align, max_align
                    ));
                }
                match op {
                    0x28 | 0x2c | 0x2d | 0x2e | 0x2f => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                        vstack.push(VT_I32);
                    }
                    0x29 | 0x30 | 0x31 | 0x32 | 0x33 | 0x34 | 0x35 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                        vstack.push(VT_I64);
                    }
                    0x2a => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                        vstack.push(VT_F32);
                    }
                    0x2b => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                        vstack.push(VT_F64);
                    }
                    0x36 | 0x3a | 0x3b => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                    }
                    0x37 | 0x3c | 0x3d | 0x3e => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                    }
                    0x38 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                    }
                    0x39 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                    }
                    _ => unreachable!(),
                }
            }
            0x3f => {
                if !has_memory {
                    return Err(format!("body {}: memory.size without memory", body_idx));
                }
                let mem_idx = br.read_byte()?;
                if mem_idx != 0 {
                    return Err(format!("body {}: non-zero memory index {}", body_idx, mem_idx));
                }
                vstack.push(VT_I32);
            }
            0x40 => {
                if !has_memory {
                    return Err(format!("body {}: memory.grow without memory", body_idx));
                }
                let mem_idx = br.read_byte()?;
                if mem_idx != 0 {
                    return Err(format!("body {}: non-zero memory index {}", body_idx, mem_idx));
                }
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0x41 => {
                let _ = br.read_i32_sleb()?;
                vstack.push(VT_I32);
            }
            0x42 => {
                let _ = br.read_i64_sleb()?;
                vstack.push(VT_I64);
            }
            0x43 => {
                let _ = br.read_bytes(4)?;
                vstack.push(VT_F32);
            }
            0x44 => {
                let _ = br.read_bytes(8)?;
                vstack.push(VT_F64);
            }
            0x45 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0x46..=0x4f => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0x50 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I32);
            }
            0x51..=0x5a => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I32);
            }
            0x5b..=0x60 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_I32);
            }
            0x61..=0x66 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_I32);
            }
            0x67..=0x69 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0x6a..=0x78 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0x79..=0x7b => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I64);
            }
            0x7c..=0x8a => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I64);
            }
            0x8b..=0x91 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_F32);
            }
            0x92..=0x98 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_F32);
            }
            0x99..=0x9f => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_F64);
            }
            0xa0..=0xa6 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_F64);
            }
            0xa7 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I32);
            }
            0xa8 | 0xa9 | 0xbc => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_I32);
            }
            0xaa | 0xab => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_I32);
            }
            0xac | 0xad => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I64);
            }
            0xae | 0xaf => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_I64);
            }
            0xb0 | 0xb1 | 0xbd => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_I64);
            }
            0xb2 | 0xb3 | 0xbe => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_F32);
            }
            0xb4 | 0xb5 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_F32);
            }
            0xb6 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                vstack.push(VT_F32);
            }
            0xb7 | 0xb8 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_F64);
            }
            0xb9 | 0xba | 0xbf => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_F64);
            }
            0xbb => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                vstack.push(VT_F64);
            }
            0xc0 | 0xc1 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I32)?;
                vstack.push(VT_I32);
            }
            0xc2 | 0xc3 | 0xc4 => {
                let _ = pop_expect(body_idx, &mut vstack, &frames, VT_I64)?;
                vstack.push(VT_I64);
            }
            0xfc => {
                let sub = br.read_u32_leb()?;
                match sub {
                    0x00 | 0x01 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                        vstack.push(VT_I32);
                    }
                    0x02 | 0x03 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                        vstack.push(VT_I32);
                    }
                    0x04 | 0x05 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F32)?;
                        vstack.push(VT_I64);
                    }
                    0x06 | 0x07 => {
                        let _ = pop_expect(body_idx, &mut vstack, &frames, VT_F64)?;
                        vstack.push(VT_I64);
                    }
                    _ => {
                        return Err(format!(
                            "body {}: unsupported 0xfc sub-opcode 0x{:x}",
                            body_idx, sub
                        ));
                    }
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

    if !frames.is_empty() {
        return Err(format!(
            "body {}: unbalanced control blocks ({} unclosed frames)",
            body_idx,
            frames.len()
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
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions,
            units: Vec::new(),
            laws: Vec::new(),
        }
    }

    #[test]
    fn emit_wasm_for_range_function() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "sum_to".into(), type_params: Vec::new(),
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
            name: "is_even".into(), type_params: Vec::new(),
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
            name: "greet".into(), type_params: Vec::new(),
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
            name: "main".into(), type_params: Vec::new(),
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
                name: "fmath".into(), type_params: Vec::new(),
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
                name: "trunc_and_fmt".into(), type_params: Vec::new(),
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
            impls: vec![],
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
                variant_payloads: vec![vec![], vec![]],
                span: sp,
            }],
            tests: vec![],
            functions: vec![
                FnDecl {
                    name: "make_body".into(), type_params: Vec::new(),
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
                    name: "pick_axis".into(), type_params: Vec::new(),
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
                                    variant: "X".into(), bindings: vec![] },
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
            ], units: Vec::new(), laws: Vec::new() };
        let bytes = emit_wasm(&m).expect("nested struct + enum wasm should succeed");
        validate_wasm_binary(&bytes).expect("struct+enum module must validate");
        assert!(bytes.windows(13).any(|w| w == b"__vexil_alloc"));
        assert!(!bytes.windows(8).any(|w| w == b"fd_write"));
    }

    #[test]
    fn emit_wasm_scoped_shadowing_different_types_and_short_circuit() {
        let sp = sp();
        let m = empty_mod(vec![FnDecl {
            name: "shadow_test".into(), type_params: Vec::new(),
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
            name: "main".into(), type_params: Vec::new(),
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
            name: "deep_big".into(), type_params: Vec::new(),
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

    fn call_e(callee: &str, args: Vec<Expr>) -> Expr {
        ex(ExprKind::Call {
            callee: callee.into(),
            args,
        })
    }

    fn var_e(name: &str) -> Expr {
        ex(ExprKind::Var(name.into()))
    }

    fn bin_e(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
        ex(ExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        })
    }

    #[test]
    fn emit_wasm_v1_if_expr_all_types_and_else_if() {
        let mut m = empty_mod(vec![
            FnDecl {
                name: "classify".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "x".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Float,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Str,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(ex(ExprKind::IfExpr {
                        cond: Box::new(bin_e(BinOp::Lt, var_e("x"), ex(ExprKind::Float(0.0)))),
                        then_expr: Box::new(ex(ExprKind::Str("neg".into()))),
                        else_expr: Box::new(ex(ExprKind::IfExpr {
                            cond: Box::new(bin_e(BinOp::Eq, var_e("x"), ex(ExprKind::Float(0.0)))),
                            then_expr: Box::new(ex(ExprKind::Str("zero".into()))),
                            else_expr: Box::new(ex(ExprKind::Str("pos".into()))),
                        })),
                    })),
                    span: sp(),
                }],
                span: sp(),
            },
            FnDecl {
                name: "opt_if".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "flag".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Bool,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(ex(ExprKind::IfExpr {
                        cond: Box::new(var_e("flag")),
                        then_expr: Box::new(call_e("Some", vec![ex(ExprKind::Int(99))])),
                        else_expr: Box::new(var_e("None")),
                    })),
                    span: sp(),
                }],
                span: sp(),
            },
            FnDecl {
                name: "res_if".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "ok".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Bool,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Named("Result".into(), vec![TypeExpr::Float, TypeExpr::Str]),
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(ex(ExprKind::IfExpr {
                        cond: Box::new(var_e("ok")),
                        then_expr: Box::new(call_e("Ok", vec![ex(ExprKind::Float(3.5))])),
                        else_expr: Box::new(call_e("Err", vec![ex(ExprKind::Str("bad".into()))])),
                    })),
                    span: sp(),
                }],
                span: sp(),
            },
        ]);
        m.structs.push(StructDecl {
            name: "Pair".into(),
            fields: vec![
                FieldDecl { name: "a".into(), ty: TypeExpr::Int, span: sp() },
                FieldDecl { name: "b".into(), ty: TypeExpr::Float, span: sp() },
            ],
            span: sp(),
        });
        m.functions.push(FnDecl {
            name: "struct_if".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "flag".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Bool,
                span: sp(),
            }],
            effects: vec![],
            ret_ty: TypeExpr::Named("Pair".into(), vec![]),
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(ex(ExprKind::IfExpr {
                    cond: Box::new(var_e("flag")),
                    then_expr: Box::new(ex(ExprKind::StructInit {
                        ty_name: "Pair".into(),
                        fields: vec![("a".into(), ex(ExprKind::Int(1))), ("b".into(), ex(ExprKind::Float(1.5)))],
                    })),
                    else_expr: Box::new(ex(ExprKind::StructInit {
                        ty_name: "Pair".into(),
                        fields: vec![("a".into(), ex(ExprKind::Int(2))), ("b".into(), ex(ExprKind::Float(2.5)))],
                    })),
                })),
                span: sp(),
            }],
            span: sp(),
        });

        let wasm = emit_wasm(&m).expect("v1 IfExpr standalone emission should succeed");
        validate_wasm_binary(&wasm).expect("v1 IfExpr binary must validate");
        assert!(!wasm.windows(b"wasi_snapshot_preview1".len()).any(|w| w == b"wasi_snapshot_preview1"));
        assert!(wasm.windows(b"classify".len()).any(|w| w == b"classify"));
        assert!(wasm.windows(b"opt_if".len()).any(|w| w == b"opt_if"));
        assert!(wasm.windows(b"res_if".len()).any(|w| w == b"res_if"));
        assert!(wasm.windows(b"struct_if".len()).any(|w| w == b"struct_if"));
    }

    #[test]
    fn emit_wasm_v1_break_continue_nested_loops_and_outside_rejected() {
        let m = empty_mod(vec![
            FnDecl {
                name: "loop_mix".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "n".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Int,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "acc".into(),
                        ownership: Ownership::Mut,
                        ty: Some(TypeExpr::Int),
                        value: ex(ExprKind::Int(0)),
                        span: sp(),
                    },
                    // ForRange with continue & break
                    Stmt::ForRange {
                        var: "i".into(),
                        start: ex(ExprKind::Int(0)),
                        end: var_e("n"),
                        body: vec![
                            Stmt::If {
                                cond: bin_e(BinOp::Eq, var_e("i"), ex(ExprKind::Int(2))),
                                then_body: vec![Stmt::Continue { span: sp() }],
                                else_body: vec![],
                                span: sp(),
                            },
                            Stmt::If {
                                cond: bin_e(BinOp::Eq, var_e("i"), ex(ExprKind::Int(6))),
                                then_body: vec![Stmt::Break { span: sp() }],
                                else_body: vec![],
                                span: sp(),
                            },
                            Stmt::Assign {
                                name: "acc".into(),
                                value: bin_e(BinOp::Add, var_e("acc"), var_e("i")),
                                span: sp(),
                            },
                        ],
                        span: sp(),
                    },
                    // Nested while with continue & break
                    Stmt::Let {
                        name: "k".into(),
                        ownership: Ownership::Mut,
                        ty: Some(TypeExpr::Int),
                        value: ex(ExprKind::Int(0)),
                        span: sp(),
                    },
                    Stmt::While {
                        cond: bin_e(BinOp::Lt, var_e("k"), ex(ExprKind::Int(10))),
                        body: vec![
                            Stmt::Assign {
                                name: "k".into(),
                                value: bin_e(BinOp::Add, var_e("k"), ex(ExprKind::Int(1))),
                                span: sp(),
                            },
                            Stmt::If {
                                cond: bin_e(BinOp::Eq, bin_e(BinOp::Mod, var_e("k"), ex(ExprKind::Int(2))), ex(ExprKind::Int(0))),
                                then_body: vec![Stmt::Continue { span: sp() }],
                                else_body: vec![],
                                span: sp(),
                            },
                            Stmt::If {
                                cond: bin_e(BinOp::Gt, var_e("k"), ex(ExprKind::Int(5))),
                                then_body: vec![Stmt::Break { span: sp() }],
                                else_body: vec![],
                                span: sp(),
                            },
                            Stmt::Assign {
                                name: "acc".into(),
                                value: bin_e(BinOp::Add, var_e("acc"), var_e("k")),
                                span: sp(),
                            },
                        ],
                        span: sp(),
                    },
                    Stmt::Return { value: Some(var_e("acc")), span: sp() },
                ],
                span: sp(),
            },
            // Illegal break outside loop must be filtered out by select_functions
            FnDecl {
                name: "bad_break".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Break { span: sp() },
                    Stmt::Return { value: Some(ex(ExprKind::Int(0))), span: sp() },
                ],
                span: sp(),
            },
        ]);

        let wasm = emit_wasm(&m).expect("loop_mix should emit cleanly");
        validate_wasm_binary(&wasm).expect("loop_mix binary must validate");
        assert!(wasm.windows(b"loop_mix".len()).any(|w| w == b"loop_mix"));
        assert!(!wasm.windows(b"bad_break".len()).any(|w| w == b"bad_break"));
    }

    #[test]
    fn emit_wasm_v1_lists_int_float_bool_str_struct_and_for_in() {
        let mut m = empty_mod(vec![]);
        m.structs.push(StructDecl {
            name: "Item".into(),
            fields: vec![
                FieldDecl { name: "name".into(), ty: TypeExpr::Str, span: sp() },
                FieldDecl { name: "weight".into(), ty: TypeExpr::Float, span: sp() },
            ],
            span: sp(),
        });
        m.functions.push(FnDecl {
            name: "list_all_types".into(), type_params: Vec::new(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Float,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                // List[int] with push, pop, sum, min, max, index
                Stmt::Let {
                    name: "ints".into(),
                    ownership: Ownership::Mut,
                    ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Int])),
                    value: ex(ExprKind::ListLit(vec![])),
                    span: sp(),
                },
                Stmt::Assign {
                    name: "ints".into(),
                    value: call_e("list_push", vec![var_e("ints"), ex(ExprKind::Int(10))]),
                    span: sp(),
                },
                Stmt::Assign {
                    name: "ints".into(),
                    value: call_e("list_push", vec![var_e("ints"), ex(ExprKind::Int(20))]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "isum".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("list_sum", vec![var_e("ints")]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "imin".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("unwrap_or", vec![call_e("list_min", vec![var_e("ints")]), ex(ExprKind::Int(0))]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "imax".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("unwrap_or", vec![call_e("list_max", vec![var_e("ints")]), ex(ExprKind::Int(0))]),
                    span: sp(),
                },
                // List[float] with sum, min, max, pop
                Stmt::Let {
                    name: "flts".into(),
                    ownership: Ownership::Mut,
                    ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Float])),
                    value: ex(ExprKind::ListLit(vec![ex(ExprKind::Float(1.5)), ex(ExprKind::Float(4.5))])),
                    span: sp(),
                },
                Stmt::Assign {
                    name: "flts".into(),
                    value: call_e("list_push", vec![var_e("flts"), ex(ExprKind::Float(2.0))]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "fsum".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("list_sum", vec![var_e("flts")]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "fmin".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("unwrap_or", vec![call_e("list_min", vec![var_e("flts")]), ex(ExprKind::Float(0.0))]),
                    span: sp(),
                },
                Stmt::Let {
                    name: "fmax".into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: call_e("unwrap_or", vec![call_e("list_max", vec![var_e("flts")]), ex(ExprKind::Float(0.0))]),
                    span: sp(),
                },
                // List[bool] & List[str]
                Stmt::Let {
                    name: "flags".into(),
                    ownership: Ownership::Let,
                    ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Bool])),
                    value: ex(ExprKind::ListLit(vec![ex(ExprKind::Bool(true)), ex(ExprKind::Bool(false))])),
                    span: sp(),
                },
                Stmt::Let {
                    name: "words".into(),
                    ownership: Ownership::Let,
                    ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Str])),
                    value: ex(ExprKind::ListLit(vec![ex(ExprKind::Str("hi".into()))])),
                    span: sp(),
                },
                // List[Struct] + ForIn with continue/break
                Stmt::Let {
                    name: "items".into(),
                    ownership: Ownership::Let,
                    ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Named("Item".into(), vec![])])),
                    value: ex(ExprKind::ListLit(vec![
                        ex(ExprKind::StructInit {
                            ty_name: "Item".into(),
                            fields: vec![
                                ("name".into(), ex(ExprKind::Str("a".into()))),
                                ("weight".into(), ex(ExprKind::Float(3.0))),
                            ],
                        }),
                    ])),
                    span: sp(),
                },
                Stmt::Let {
                    name: "wsum".into(),
                    ownership: Ownership::Mut,
                    ty: Some(TypeExpr::Float),
                    value: ex(ExprKind::Float(0.0)),
                    span: sp(),
                },
                Stmt::ForIn {
                    var: "it".into(),
                    iter: var_e("items"),
                    body: vec![Stmt::Assign {
                        name: "wsum".into(),
                        value: bin_e(
                            BinOp::Add,
                            var_e("wsum"),
                            ex(ExprKind::Field { target: Box::new(var_e("it")), field: "weight".into() }),
                        ),
                        span: sp(),
                    }],
                    span: sp(),
                },
                Stmt::Return {
                    value: Some(bin_e(
                        BinOp::Add,
                        bin_e(BinOp::Add, var_e("fsum"), bin_e(BinOp::Add, var_e("fmin"), var_e("fmax"))),
                        bin_e(
                            BinOp::Add,
                            var_e("wsum"),
                            call_e(
                                "int_to_float",
                                vec![bin_e(
                                    BinOp::Add,
                                    bin_e(BinOp::Add, var_e("isum"), bin_e(BinOp::Add, var_e("imin"), var_e("imax"))),
                                    bin_e(
                                        BinOp::Add,
                                        call_e("len", vec![var_e("flags")]),
                                        call_e("len", vec![var_e("words")]),
                                    ),
                                )],
                            ),
                        ),
                    )),
                    span: sp(),
                },
            ],
            span: sp(),
        });

        let wasm = emit_wasm(&m).expect("list_all_types should emit cleanly");
        validate_wasm_binary(&wasm).expect("list_all_types binary must validate");
    }

    #[test]
    fn emit_wasm_v1_option_result_match_and_try() {
        let m = empty_mod(vec![
            FnDecl {
                name: "opt_try".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "o".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "v".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Int),
                        value: ex(ExprKind::Try(Box::new(var_e("o")))),
                        span: sp(),
                    },
                    Stmt::Return {
                        value: Some(call_e("Some", vec![bin_e(BinOp::Mul, var_e("v"), ex(ExprKind::Int(2)))])),
                        span: sp(),
                    },
                ],
                span: sp(),
            },
            FnDecl {
                name: "res_match".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "r".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]),
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Match {
                        scrutinee: var_e("r"),
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::ResultOk("x".into()),
                                body: vec![Stmt::Return { value: Some(var_e("x")), span: sp() }],
                                span: sp(),
                            },
                            MatchArm {
                                pattern: MatchPattern::ResultErr("e".into()),
                                body: vec![Stmt::Return {
                                    value: Some(call_e("str_len", vec![var_e("e")])),
                                    span: sp(),
                                }],
                                span: sp(),
                            },
                        ],
                        span: sp(),
                    },
                    Stmt::Return { value: Some(ex(ExprKind::Int(0))), span: sp() },
                ],
                span: sp(),
            },
            FnDecl {
                name: "opt_match".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "o".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Match {
                        scrutinee: var_e("o"),
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::OptionSome("v".into()),
                                body: vec![Stmt::Return { value: Some(var_e("v")), span: sp() }],
                                span: sp(),
                            },
                            MatchArm {
                                pattern: MatchPattern::OptionNone,
                                body: vec![Stmt::Return { value: Some(ex(ExprKind::Int(-1))), span: sp() }],
                                span: sp(),
                            },
                        ],
                        span: sp(),
                    },
                    Stmt::Return { value: Some(ex(ExprKind::Int(0))), span: sp() },
                ],
                span: sp(),
            },
        ]);

        let wasm = emit_wasm(&m).expect("option/result/try should emit cleanly");
        validate_wasm_binary(&wasm).expect("option/result/try binary must validate");
    }

    #[test]
    fn emit_wasm_v1_string_builtins_and_str_to_int() {
        let m = empty_mod(vec![FnDecl {
            name: "str_ops".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "s".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Str,
                span: sp(),
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::Let {
                    name: "t".into(),
                    ownership: Ownership::Let,
                    ty: Some(TypeExpr::Str),
                    value: call_e("str_trim", vec![var_e("s")]),
                    span: sp(),
                },
                Stmt::If {
                    cond: bin_e(
                        BinOp::And,
                        call_e("str_starts_with", vec![var_e("t"), ex(ExprKind::Str("num:".into()))]),
                        call_e("str_ends_with", vec![var_e("t"), ex(ExprKind::Str("!".into()))]),
                    ),
                    then_body: vec![
                        Stmt::Let {
                            name: "num".into(),
                            ownership: Ownership::Let,
                            ty: Some(TypeExpr::Str),
                            value: call_e(
                                "str_slice",
                                vec![
                                    var_e("t"),
                                    ex(ExprKind::Int(4)),
                                    bin_e(BinOp::Sub, call_e("str_len", vec![var_e("t")]), ex(ExprKind::Int(1))),
                                ],
                            ),
                            span: sp(),
                        },
                        Stmt::Return {
                            value: Some(call_e("unwrap_or", vec![call_e("str_to_int", vec![var_e("num")]), ex(ExprKind::Int(-1))])),
                            span: sp(),
                        },
                    ],
                    else_body: vec![],
                    span: sp(),
                },
                Stmt::Return { value: Some(ex(ExprKind::Int(-2))), span: sp() },
            ],
            span: sp(),
        }]);

        let wasm = emit_wasm(&m).expect("str_ops should emit cleanly");
        validate_wasm_binary(&wasm).expect("str_ops binary must validate");
    }

    #[test]
    fn emit_wasm_v1_node_runtime_float_lists_try_strings_and_oob_trap() {
        let m = empty_mod(vec![
            // Polymorphic List[float] sum/min/max (empty + populated)
            FnDecl {
                name: "flt_stats".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "empty".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Bool,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Float,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "xs".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Float])),
                        value: ex(ExprKind::IfExpr {
                            cond: Box::new(var_e("empty")),
                            then_expr: Box::new(ex(ExprKind::ListLit(vec![]))),
                            else_expr: Box::new(ex(ExprKind::ListLit(vec![
                                ex(ExprKind::Float(3.5)),
                                ex(ExprKind::Float(-1.25)),
                                ex(ExprKind::Float(7.75)),
                            ]))),
                        }),
                        span: sp(),
                    },
                    Stmt::Let {
                        name: "s".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: call_e("list_sum", vec![var_e("xs")]),
                        span: sp(),
                    },
                    Stmt::Let {
                        name: "lo".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: call_e("unwrap_or", vec![call_e("list_min", vec![var_e("xs")]), ex(ExprKind::Float(-99.0))]),
                        span: sp(),
                    },
                    Stmt::Let {
                        name: "hi".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: call_e("unwrap_or", vec![call_e("list_max", vec![var_e("xs")]), ex(ExprKind::Float(99.0))]),
                        span: sp(),
                    },
                    Stmt::Return {
                        value: Some(bin_e(BinOp::Add, var_e("s"), bin_e(BinOp::Add, var_e("lo"), var_e("hi")))),
                        span: sp(),
                    },
                ],
                span: sp(),
            },
            // Bounds-checked index
            FnDecl {
                name: "get_at".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "i".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Int,
                    span: sp(),
                }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "xs".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Int])),
                        value: ex(ExprKind::ListLit(vec![ex(ExprKind::Int(11)), ex(ExprKind::Int(22))])),
                        span: sp(),
                    },
                    Stmt::Return {
                        value: Some(ex(ExprKind::Index {
                            target: Box::new(var_e("xs")),
                            index: Box::new(var_e("i")),
                        })),
                        span: sp(),
                    },
                ],
                span: sp(),
            },
            // str_to_int boundary test (unwrap_or)
            FnDecl {
                name: "parse_or".into(), type_params: Vec::new(),
                params: vec![
                    Param { name: "s".into(), ownership: Ownership::Let, ty: TypeExpr::Str, span: sp() },
                    Param { name: "def".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp() },
                ],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(call_e("unwrap_or", vec![call_e("str_to_int", vec![var_e("s")]), var_e("def")])),
                    span: sp(),
                }],
                span: sp(),
            },
        ]);

        let wasm = emit_wasm(&m).expect("node runtime test module must emit");
        validate_wasm_binary(&wasm).expect("node runtime test module must validate");

        // Execute directly in Node.js when available
        let tmp_wasm = std::env::temp_dir().join("vexil_v1_wasm_unit_runtime.wasm");
        std::fs::write(&tmp_wasm, &wasm).expect("write temp wasm");
        let js = r#"
const fs = require('fs');
const assert = require('assert');
(async () => {
  const bytes = fs.readFileSync(process.argv[1]);
  assert.strictEqual(WebAssembly.validate(bytes), true);
  const mod = new WebAssembly.Module(bytes);
  assert.strictEqual(WebAssembly.Module.imports(mod).length, 0);
  const { exports: ex } = await WebAssembly.instantiate(mod);
  const enc = new TextEncoder();
  const writeStr = (s) => {
    const b = enc.encode(s);
    const p = ex.__vexil_alloc(b.length);
    new Uint8Array(ex.memory.buffer, p, b.length).set(b);
    return (BigInt(b.length) << 32n) | BigInt(p >>> 0);
  };
  // List[float] sum=10.0, min=-1.25, max=7.75 -> 16.5; empty -> 0 + (-99) + 99 = 0.0
  assert.strictEqual(ex.flt_stats(0), 16.5);
  assert.strictEqual(ex.flt_stats(1), 0.0);
  // Bounds-checked indexing
  assert.strictEqual(ex.get_at(0n), 11n);
  assert.strictEqual(ex.get_at(1n), 22n);
  assert.throws(() => ex.get_at(-1n), WebAssembly.RuntimeError);
  assert.throws(() => ex.get_at(2n), WebAssembly.RuntimeError);
  // str_to_int edge cases including i64::MIN / i64::MAX / overflow
  assert.strictEqual(ex.parse_or(writeStr('  -9223372036854775808 '), 0n), -9223372036854775808n);
  assert.strictEqual(ex.parse_or(writeStr('9223372036854775807'), 0n), 9223372036854775807n);
  assert.strictEqual(ex.parse_or(writeStr('9223372036854775808'), -7n), -7n);
  assert.strictEqual(ex.parse_or(writeStr('-9223372036854775809'), -7n), -7n);
  assert.strictEqual(ex.parse_or(writeStr('   '), -7n), -7n);
  assert.strictEqual(ex.parse_or(writeStr('12xyz'), -7n), -7n);
  assert.strictEqual(ex.parse_or(writeStr('+42'), -7n), 42n);
})().catch((e) => { console.error(e); process.exit(1); });
"#;
        if let Ok(out) = std::process::Command::new("node")
            .arg("-e")
            .arg(js)
            .arg(&tmp_wasm)
            .output()
        {
            let _ = std::fs::remove_file(&tmp_wasm);
            assert!(
                out.status.success(),
                "Node.js runtime check failed: stdout={}, stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn validator_rejects_oob_local_and_immutable_global_set() {
        let bad_local: Vec<u8> = vec![
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            1, 4, 1, 0x60, 0, 0,
            3, 2, 1, 0,
            10, 6, 1, 4, 0, 0x20, 5, 0x0b,
        ];
        assert!(validate_wasm_binary(&bad_local).is_err());
        let bad_glob: Vec<u8> = vec![
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            1, 4, 1, 0x60, 0, 0,
            3, 2, 1, 0,
            6, 6, 1, 0x7f, 0x00, 0x41, 0x00, 0x0b,
            10, 8, 1, 6, 0, 0x41, 0x01, 0x24, 0x00, 0x0b,
        ];
        assert!(validate_wasm_binary(&bad_glob).unwrap_err().contains("immutable global"));
    }


    #[test]
    fn w6_validator_rejects_malformed_operand_stacks() {
        fn wrap_body(results: &[u8], ops: &[u8]) -> Vec<u8> {
            let mut out = vec![0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
            let mut sec1 = vec![1, 0x60, 0, results.len() as u8];
            sec1.extend_from_slice(results);
            out.push(1);
            out.push(sec1.len() as u8);
            out.extend_from_slice(&sec1);
            out.extend_from_slice(&[3, 2, 1, 0]);
            let mut body = vec![0];
            body.extend_from_slice(ops);
            body.push(0x0b);
            let mut sec10 = vec![1, body.len() as u8];
            sec10.extend_from_slice(&body);
            out.push(10);
            out.push(sec10.len() as u8);
            out.extend_from_slice(&sec10);
            out
        }

        let bad_underflow = wrap_body(&[0x7e], &[0x42, 0x01, 0x7c]);
        let e1 = validate_wasm_binary(&bad_underflow).expect_err("must reject stack underflow");
        assert!(e1.contains("underflow"), "got: {}", e1);

        let bad_type = wrap_body(&[0x7e], &[0x41, 0x05]);
        let e2 = validate_wasm_binary(&bad_type).expect_err("must reject type mismatch");
        assert!(e2.contains("mismatch"), "got: {}", e2);

        let bad_if = wrap_body(&[0x7e], &[0x41, 0x01, 0x04, 0x7e, 0x42, 0x01, 0x0b]);
        let e3 = validate_wasm_binary(&bad_if).expect_err("must reject typed if without else");
        assert!(e3.contains("else"), "got: {}", e3);

        let ok_unreach = wrap_body(&[0x7e], &[0x42, 0x07, 0x0f, 0x7c]);
        validate_wasm_binary(&ok_unreach).expect("polymorphic stack after return must validate");
    }
}
