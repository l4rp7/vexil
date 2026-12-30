//! Modular C11/gnu11 native code generator for Vexil (.vxl).
//! Emits portable, warning-free (`-Wall -Wextra -Werror` on GCC & Clang),
//! ASan/UBSan/LSan-clean C11 with inline hints from `vexil_ir` decision policy,
//! UB-free wrapping integer arithmetic, checked division/modulo, thread-safe tracked
//! allocation cleanup, `List[T]` runtime slices, `Option[T]` / `Result[T, E]` tagged
//! structs, `?` early-return lowering, `Map[K, V]` runtime tables, `enum` + `switch`,
//! concurrency (`Channel[T]`, `Task[T]`), float/stderr builtins, and `vexil test` harness.

use std::collections::{HashMap, HashSet};
use vexil_ast::*;
use vexil_ir::OptDecision;

fn as_list(t: &TypeExpr) -> Option<&TypeExpr> {
    match t {
        TypeExpr::Named(n, args) if n == "List" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

fn as_option(t: &TypeExpr) -> Option<&TypeExpr> {
    match t {
        TypeExpr::Named(n, args) if n == "Option" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

fn as_result(t: &TypeExpr) -> Option<(&TypeExpr, &TypeExpr)> {
    match t {
        TypeExpr::Result(ok, err) => Some((ok.as_ref(), err.as_ref())),
        TypeExpr::Named(n, args) if n == "Result" && args.len() == 2 => Some((&args[0], &args[1])),
        _ => None,
    }
}

fn as_map(t: &TypeExpr) -> Option<(&TypeExpr, &TypeExpr)> {
    match t {
        TypeExpr::Named(n, args) if n == "Map" && args.len() == 2 => Some((&args[0], &args[1])),
        _ => None,
    }
}

fn as_channel(t: &TypeExpr) -> Option<&TypeExpr> {
    match t {
        TypeExpr::Named(n, args) if n == "Channel" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

fn as_task(t: &TypeExpr) -> Option<&TypeExpr> {
    match t {
        TypeExpr::Named(n, args) if n == "Task" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

fn is_c_lvalue(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(n) => n != "None",
        ExprKind::Field { target, .. } => is_c_lvalue(target),
        _ => false,
    }
}

fn is_empty_list_lit(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::ListLit(elems) if elems.is_empty())
}

fn stmts_contain_unscoped_break(stmts: &[Stmt]) -> bool {
    for st in stmts {
        match st {
            Stmt::Break { .. } => return true,
            Stmt::If { then_body, else_body, .. } => {
                if stmts_contain_unscoped_break(then_body) || stmts_contain_unscoped_break(else_body) {
                    return true;
                }
            }
            Stmt::Guard { else_stmt, .. } => {
                if stmts_contain_unscoped_break(std::slice::from_ref(else_stmt.as_ref())) {
                    return true;
                }
            }
            Stmt::Match { arms, .. } => {
                if arms.iter().any(|a| stmts_contain_unscoped_break(&a.body)) {
                    return true;
                }
            }
            // Inner loops capture their own `break`
            Stmt::While { .. } | Stmt::ForRange { .. } | Stmt::ForIn { .. } => {}
            _ => {}
        }
    }
    false
}

fn is_c_reserved_ident(name: &str) -> bool {
    matches!(
        name,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "_Alignas"
            | "_Alignof"
            | "_Atomic"
            | "_Bool"
            | "_Complex"
            | "_Generic"
            | "_Imaginary"
            | "_Noreturn"
            | "_Static_assert"
            | "_Thread_local"
            | "bool"
            | "true"
            | "false"
            | "typeof"
            | "NULL"
            | "EOF"
            | "errno"
            | "stdin"
            | "stdout"
            | "stderr"
            | "NAN"
            | "INFINITY"
            | "INT64_MIN"
            | "INT64_MAX"
            | "UINT64_MAX"
            | "SIZE_MAX"
            | "argc"
            | "argv"
    )
}

fn c_fn_name(name: &str) -> String {
    if name.starts_with("opt_")
        || name.starts_with("res_")
        || name.starts_with("list_")
        || name.starts_with("map_")
        || name.starts_with("chan_")
        || name.starts_with("task_")
        || matches!(name, "alloc" | "free" | "calloc" | "realloc" | "spawn")
    {
        format!("vxl_fn_{}", name)
    } else {
        format!("vxl_{}", name)
    }
}

fn c_var_name(name: &str) -> String {
    if is_c_reserved_ident(name) {
        format!("vxl_v_{}", name)
    } else {
        name.to_string()
    }
}

fn c_field_name(name: &str) -> String {
    if is_c_reserved_ident(name) {
        format!("vxl_f_{}", name)
    } else {
        name.to_string()
    }
}

fn c_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut prev_q = false;
    for b in s.bytes() {
        match b {
            b'\\' => {
                out.push_str("\\\\");
                prev_q = false;
            }
            b'"' => {
                out.push_str("\\\"");
                prev_q = false;
            }
            b'\n' => {
                out.push_str("\\n");
                prev_q = false;
            }
            b'\r' => {
                out.push_str("\\r");
                prev_q = false;
            }
            b'\t' => {
                out.push_str("\\t");
                prev_q = false;
            }
            b'?' if prev_q => {
                // Break C trigraph sequences like ??/
                out.push_str("\\?");
                prev_q = false;
            }
            b'?' => {
                out.push('?');
                prev_q = true;
            }
            c if c < 0x20 || c == 0x7f => {
                out.push_str(&format!("\\{:03o}", c));
                prev_q = false;
            }
            c => {
                out.push(c as char);
                prev_q = false;
            }
        }
    }
    out
}

fn c_type(t: &TypeExpr) -> String {
    if let Some(elem) = as_list(t) {
        return format!("vxl_list_{}", c_mangle(elem));
    }
    if let Some(inner) = as_option(t) {
        return format!("vxl_opt_{}", c_mangle(inner));
    }
    if let Some((ok, err)) = as_result(t) {
        return format!("vxl_res_{}_{}", c_mangle(ok), c_mangle(err));
    }
    if let Some((k, v)) = as_map(t) {
        return format!("vxl_map_{}_{}", c_mangle(k), c_mangle(v));
    }
    if let Some(elem) = as_channel(t) {
        return format!("vxl_chan_{}", c_mangle(elem));
    }
    if let Some(ret) = as_task(t) {
        return format!("vxl_task_{}", c_mangle(ret));
    }
    match t {
        TypeExpr::Int => "int64_t".into(),
        TypeExpr::Uint => "uint64_t".into(),
        TypeExpr::Float => "double".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::Str => "const char*".into(),
        TypeExpr::Void => "void".into(),
        TypeExpr::Named(n, _) => format!("vxl_{}", n),
        TypeExpr::Result(ok, err) => format!("vxl_res_{}_{}", c_mangle(ok), c_mangle(err)),
    }
}

/// C field storage type (replaces `void` with `uint8_t` so structs remain valid ISO C11).
fn c_storage_type(t: &TypeExpr) -> String {
    if matches!(t, TypeExpr::Void) {
        "uint8_t".into()
    } else {
        c_type(t)
    }
}

fn c_mangle(t: &TypeExpr) -> String {
    if let Some(elem) = as_list(t) {
        return format!("list_{}", c_mangle(elem));
    }
    if let Some(inner) = as_option(t) {
        return format!("opt_{}", c_mangle(inner));
    }
    if let Some((ok, err)) = as_result(t) {
        return format!("res_{}_{}", c_mangle(ok), c_mangle(err));
    }
    if let Some((k, v)) = as_map(t) {
        return format!("map_{}_{}", c_mangle(k), c_mangle(v));
    }
    if let Some(elem) = as_channel(t) {
        return format!("chan_{}", c_mangle(elem));
    }
    if let Some(ret) = as_task(t) {
        return format!("task_{}", c_mangle(ret));
    }
    match t {
        TypeExpr::Int => "int".into(),
        TypeExpr::Uint => "uint".into(),
        TypeExpr::Float => "float".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::Str => "str".into(),
        TypeExpr::Void => "void".into(),
        TypeExpr::Named(n, _) => n.clone(),
        TypeExpr::Result(o, e) => format!("res_{}_{}", c_mangle(o), c_mangle(e)),
    }
}

#[derive(Debug, Clone)]
enum GenericInst {
    List(TypeExpr),
    Option(TypeExpr),
    Result(TypeExpr, TypeExpr),
    Map(TypeExpr, TypeExpr),
    Channel(TypeExpr),
    Task(TypeExpr),
}

impl GenericInst {
    fn key(&self) -> String {
        match self {
            GenericInst::List(t) => format!("vxl_list_{}", c_mangle(t)),
            GenericInst::Option(t) => format!("vxl_opt_{}", c_mangle(t)),
            GenericInst::Result(o, e) => format!("vxl_res_{}_{}", c_mangle(o), c_mangle(e)),
            GenericInst::Map(k, v) => format!("vxl_map_{}_{}", c_mangle(k), c_mangle(v)),
            GenericInst::Channel(t) => format!("vxl_chan_{}", c_mangle(t)),
            GenericInst::Task(t) => format!("vxl_task_{}", c_mangle(t)),
        }
    }
}

struct CodegenCtx {
    fn_ret_types: HashMap<String, TypeExpr>,
    fn_param_types: HashMap<String, Vec<TypeExpr>>,
    struct_fields: HashMap<String, HashMap<String, TypeExpr>>,
    struct_decls: HashMap<String, StructDecl>,
    struct_names: HashSet<String>,
    enum_decls: HashMap<String, EnumDecl>,
    payload_enums: HashSet<String>,
}

impl CodegenCtx {
    fn from_module(m: &Module) -> Self {
        let mut fn_ret_types = HashMap::new();
        let mut fn_param_types = HashMap::new();
        for f in &m.functions {
            fn_ret_types.insert(f.name.clone(), f.ret_ty.clone());
            fn_param_types.insert(f.name.clone(), f.params.iter().map(|p| p.ty.clone()).collect());
        }
        let mut struct_fields = HashMap::new();
        let mut struct_decls = HashMap::new();
        let mut struct_names = HashSet::new();
        for s in &m.structs {
            struct_names.insert(s.name.clone());
            struct_decls.insert(s.name.clone(), s.clone());
            let mut fmap = HashMap::new();
            for fld in &s.fields {
                fmap.insert(fld.name.clone(), fld.ty.clone());
            }
            struct_fields.insert(s.name.clone(), fmap);
        }
        let mut enum_decls = HashMap::new();
        let mut payload_enums = HashSet::new();
        for e in &m.enums {
            if e.has_payloads() {
                payload_enums.insert(e.name.clone());
            }
            enum_decls.insert(e.name.clone(), e.clone());
        }
        CodegenCtx {
            fn_ret_types,
            fn_param_types,
            struct_fields,
            struct_decls,
            struct_names,
            enum_decls,
            payload_enums,
        }
    }

    fn enum_has_payloads(&self, name: &str) -> bool {
        self.payload_enums.contains(name)
    }

    fn enum_variant_payload_ty(&self, enum_name: &str, variant: &str, idx: usize) -> Option<&TypeExpr> {
        let ed = self.enum_decls.get(enum_name)?;
        let vi = ed.variants.iter().position(|v| v == variant)?;
        ed.variant_payloads.get(vi)?.get(idx)
    }

    fn infer_expr_ty(&self, e: &Expr, vars: &HashMap<String, TypeExpr>) -> Option<TypeExpr> {
        match &e.kind {
            ExprKind::Int(_) => Some(TypeExpr::Int),
            ExprKind::Float(_) => Some(TypeExpr::Float),
            ExprKind::Bool(_) => Some(TypeExpr::Bool),
            ExprKind::Str(_) => Some(TypeExpr::Str),
            ExprKind::Var(n) => {
                if n == "None" && !vars.contains_key(n) {
                    return None;
                }
                vars.get(n).cloned()
            }
            ExprKind::Unary { op: UnOp::Not, .. } => Some(TypeExpr::Bool),
            ExprKind::Unary { op: UnOp::Neg | UnOp::BitNot, expr } => self.infer_expr_ty(expr, vars),
            ExprKind::Binary { op, lhs, rhs } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(TypeExpr::Bool)
                }
                _ => self.infer_expr_ty(lhs, vars).or_else(|| self.infer_expr_ty(rhs, vars)),
            },
            ExprKind::Call { callee, args } => match callee.as_str() {
                "len"
                | "str_len"
                | "now_ms"
                | "chan_len"
                | "http_status"
                | "http_mock_register"
                | "float_to_int"
                | "arg_count"
                | "fs_mock_register"
                | "fs_write_bytes"
                | "fb_alloc"
                | "fb_get_px"
                | "fb_write_ppm" => Some(TypeExpr::Int),
                "clock_mock_set" | "fb_set_px" => Some(TypeExpr::Void),
                "int_to_float"
                | "sin"
                | "cos"
                | "tan"
                | "exp"
                | "log"
                | "log10"
                | "asin"
                | "acos"
                | "atan"
                | "sqrt"
                | "floor"
                | "ceil"
                | "fabs"
                | "fmin"
                | "fmax"
                | "pow"
                | "atan2"
                | "hypot" => Some(TypeExpr::Float),
                "str_concat"
                | "str_slice"
                | "str_join"
                | "str_replace"
                | "str_trim"
                | "int_to_str"
                | "float_to_str"
                | "json_escape"
                | "json_kv_str"
                | "json_kv_int" => Some(TypeExpr::Str),
                "is_some"
                | "is_none"
                | "is_ok"
                | "is_err"
                | "map_has"
                | "map_remove"
                | "str_eq"
                | "str_contains"
                | "str_starts_with"
                | "str_ends_with"
                | "fs_exists"
                | "chan_send" => Some(TypeExpr::Bool),
                "print" | "println" | "eprint" | "eprintln" | "assert" | "chan_close" | "map_set" => {
                    Some(TypeExpr::Void)
                }
                "arg_get" | "env_get" | "read_line" => {
                    Some(TypeExpr::Named("Option".into(), vec![TypeExpr::Str]))
                }
                "str_split" => Some(TypeExpr::Named("List".into(), vec![TypeExpr::Str])),
                "fs_read" | "http_get" | "http_post" => {
                    Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]))
                }
                "fs_write" | "fs_append" | "str_to_int" => {
                    Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]))
                }
                "str_to_float" => {
                    Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Float, TypeExpr::Str]))
                }
                "list_pop" if args.len() == 1 => self
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_list(&t).cloned())
                    .map(|elem| TypeExpr::Named("Option".into(), vec![elem])),
                "map_keys" if args.len() == 1 => self
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, _)| k.clone()))
                    .map(|k| TypeExpr::Named("List".into(), vec![k])),
                "chan_recv" if args.len() == 1 => self
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_channel(&t).cloned())
                    .map(|elem| TypeExpr::Named("Option".into(), vec![elem])),
                "spawn_task" if args.len() == 2 => {
                    if let ExprKind::Var(fn_name) = &args[0].kind {
                        self.fn_ret_types
                            .get(fn_name)
                            .cloned()
                            .map(|r| TypeExpr::Named("Task".into(), vec![r]))
                    } else {
                        None
                    }
                }
                "join_task" if args.len() == 1 => self
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_task(&t).cloned()),
                "list_push" if args.len() == 2 => {
                    let is_empty = matches!(&args[0].kind, ExprKind::ListLit(elems) if elems.is_empty());
                    if is_empty {
                        self.infer_expr_ty(&args[1], vars)
                            .map(|v| TypeExpr::Named("List".into(), vec![v]))
                    } else {
                        self.infer_expr_ty(&args[0], vars).or_else(|| {
                            self.infer_expr_ty(&args[1], vars)
                                .map(|v| TypeExpr::Named("List".into(), vec![v]))
                        })
                    }
                }
                "list_sum" if args.len() == 1 => {
                    let elem = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_list(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    Some(elem)
                }
                "list_min" | "list_max" if args.len() == 1 => {
                    let elem = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_list(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    Some(TypeExpr::Named("Option".into(), vec![elem]))
                }
                "Some" if args.len() == 1 => {
                    let inner = self.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Int);
                    Some(TypeExpr::Named("Option".into(), vec![inner]))
                }
                "None" => None,
                "Ok" if args.len() == 1 => {
                    let ok = self.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Int);
                    Some(TypeExpr::Named("Result".into(), vec![ok, TypeExpr::Str]))
                }
                "Err" if args.len() == 1 => {
                    let err = self.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Str);
                    Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Int, err]))
                }
                "unwrap_or" if args.len() == 2 => {
                    if let Some(t) = self.infer_expr_ty(&args[0], vars) {
                        if let Some(inner) = as_option(&t) {
                            return Some(inner.clone());
                        }
                        if let Some((ok, _)) = as_result(&t) {
                            return Some(ok.clone());
                        }
                    }
                    self.infer_expr_ty(&args[1], vars)
                }
                "map_new" => None,
                "map_get" if args.len() == 2 => {
                    if let Some(t) = self.infer_expr_ty(&args[0], vars) {
                        if let Some((_, v)) = as_map(&t) {
                            return Some(TypeExpr::Named("Option".into(), vec![v.clone()]));
                        }
                    }
                    None
                }
                _ => self.fn_ret_types.get(callee).cloned(),
            },
            ExprKind::MethodCall { receiver, method, .. } => {
            let rty = self.infer_expr_ty(receiver, vars)?;
            if let TypeExpr::Named(ref n, _) = rty {
                self.fn_ret_types.get(&format!("{}__{}", n, method)).cloned()
            } else {
                None
            }
        }
        ExprKind::Field { target, field } => {
                if let Some(TypeExpr::Named(sname, _)) = self.infer_expr_ty(target, vars) {
                    self.struct_fields.get(&sname).and_then(|fm| fm.get(field)).cloned()
                } else {
                    None
                }
            }
            ExprKind::StructInit { ty_name, .. } => Some(TypeExpr::Named(ty_name.clone(), Vec::new())),
            ExprKind::EnumVariant { enum_name, .. } => Some(TypeExpr::Named(enum_name.clone(), Vec::new())),
            ExprKind::ListLit(elems) => {
                let elem_ty = elems
                    .first()
                    .and_then(|el| self.infer_expr_ty(el, vars))
                    .unwrap_or(TypeExpr::Int);
                Some(TypeExpr::Named("List".into(), vec![elem_ty]))
            }
            ExprKind::Index { target, .. } => {
                if let Some(t) = self.infer_expr_ty(target, vars) {
                    if let Some(elem) = as_list(&t) {
                        return Some(elem.clone());
                    }
                }
                None
            }
            ExprKind::Try(inner) => {
                if let Some(t) = self.infer_expr_ty(inner, vars) {
                    if let Some((ok, _)) = as_result(&t) {
                        return Some(ok.clone());
                    }
                    if let Some(inner_ty) = as_option(&t) {
                        return Some(inner_ty.clone());
                    }
                }
                None
            }
            ExprKind::IfExpr { then_expr, else_expr, .. } => {
                // Combine Ok(v) / Err(e) across branches accurately
                fn ok_arg(ex: &Expr) -> Option<&Expr> {
                    match &ex.kind {
                        ExprKind::Call { callee, args } if callee == "Ok" && args.len() == 1 => Some(&args[0]),
                        _ => None,
                    }
                }
                fn err_arg(ex: &Expr) -> Option<&Expr> {
                    match &ex.kind {
                        ExprKind::Call { callee, args } if callee == "Err" && args.len() == 1 => Some(&args[0]),
                        _ => None,
                    }
                }
                if let (Some(oa), Some(ea)) = (ok_arg(then_expr), err_arg(else_expr)) {
                    let ot = self.infer_expr_ty(oa, vars).unwrap_or(TypeExpr::Int);
                    let et = self.infer_expr_ty(ea, vars).unwrap_or(TypeExpr::Str);
                    return Some(TypeExpr::Named("Result".into(), vec![ot, et]));
                }
                if let (Some(ea), Some(oa)) = (err_arg(then_expr), ok_arg(else_expr)) {
                    let ot = self.infer_expr_ty(oa, vars).unwrap_or(TypeExpr::Int);
                    let et = self.infer_expr_ty(ea, vars).unwrap_or(TypeExpr::Str);
                    return Some(TypeExpr::Named("Result".into(), vec![ot, et]));
                }
                let t1 = if is_empty_list_lit(then_expr) {
                    None
                } else {
                    self.infer_expr_ty(then_expr, vars)
                };
                let t2 = if is_empty_list_lit(else_expr) {
                    None
                } else {
                    self.infer_expr_ty(else_expr, vars)
                };
                match (t1, t2) {
                    (Some(TypeExpr::Int), Some(TypeExpr::Uint))
                    | (Some(TypeExpr::Uint), Some(TypeExpr::Int)) => Some(TypeExpr::Uint),
                    (Some(a), _) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => {
                        if is_empty_list_lit(then_expr) || is_empty_list_lit(else_expr) {
                            Some(TypeExpr::Named("List".into(), vec![TypeExpr::Int]))
                        } else {
                            None
                        }
                    }
                }
            }
            ExprKind::Closure { .. } => None,
        }
    }

    fn collect_generics_in_ty(&self, ty: &TypeExpr, out: &mut Vec<GenericInst>, seen: &mut HashSet<String>) {
        if let Some(elem) = as_list(ty) {
            self.collect_generics_in_ty(elem, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::List(elem.clone()));
            }
            return;
        }
        if let Some(inner) = as_option(ty) {
            self.collect_generics_in_ty(inner, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::Option(inner.clone()));
            }
            return;
        }
        if let Some(elem) = as_channel(ty) {
            self.collect_generics_in_ty(elem, out, seen);
            let opt_elem = TypeExpr::Named("Option".into(), vec![elem.clone()]);
            self.collect_generics_in_ty(&opt_elem, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::Channel(elem.clone()));
            }
            return;
        }
        if let Some(ret) = as_task(ty) {
            self.collect_generics_in_ty(ret, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::Task(ret.clone()));
            }
            return;
        }
        if let Some((ok, err)) = as_result(ty) {
            self.collect_generics_in_ty(ok, out, seen);
            self.collect_generics_in_ty(err, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::Result(ok.clone(), err.clone()));
            }
            return;
        }
        if let Some((k, v)) = as_map(ty) {
            self.collect_generics_in_ty(k, out, seen);
            self.collect_generics_in_ty(v, out, seen);
            // map_get returns Option[V], so ensure Option[V] is emitted before Map[K, V]
            let opt_v = TypeExpr::Named("Option".into(), vec![v.clone()]);
            self.collect_generics_in_ty(&opt_v, out, seen);
            let key = c_type(ty);
            if seen.insert(key) {
                out.push(GenericInst::Map(k.clone(), v.clone()));
            }
        }
    }

    fn collect_generics_in_expr(
        &self,
        e: &Expr,
        expected: Option<&TypeExpr>,
        vars: &HashMap<String, TypeExpr>,
        out: &mut Vec<GenericInst>,
        seen: &mut HashSet<String>,
    ) {
        if let Some(exp) = expected {
            self.collect_generics_in_ty(exp, out, seen);
        }
        match &e.kind {
            ExprKind::ListLit(elems) => {
                let elem_exp = expected.and_then(as_list);
                for el in elems {
                    self.collect_generics_in_expr(el, elem_exp, vars, out, seen);
                }
                if let Some(ty) = expected.cloned().or_else(|| self.infer_expr_ty(e, vars)) {
                    self.collect_generics_in_ty(&ty, out, seen);
                }
            }
            ExprKind::Index { target, index } => {
                self.collect_generics_in_expr(target, None, vars, out, seen);
                self.collect_generics_in_expr(index, None, vars, out, seen);
            }
            ExprKind::Unary { expr, .. } | ExprKind::Field { target: expr, .. } | ExprKind::Try(expr) => {
                self.collect_generics_in_expr(expr, None, vars, out, seen);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.collect_generics_in_expr(lhs, None, vars, out, seen);
                self.collect_generics_in_expr(rhs, None, vars, out, seen);
            }
            ExprKind::Call { callee, args } => {
                if callee == "Some" && args.len() == 1 {
                    let inner_exp = expected.and_then(as_option);
                    self.collect_generics_in_expr(&args[0], inner_exp, vars, out, seen);
                    let opt_ty = expected
                        .filter(|t| as_option(t).is_some())
                        .cloned()
                        .or_else(|| self.infer_expr_ty(e, vars));
                    if let Some(t) = opt_ty {
                        self.collect_generics_in_ty(&t, out, seen);
                    }
                    return;
                }
                if (callee == "Ok" || callee == "Err") && args.len() == 1 {
                    let res_exp = expected.and_then(as_result);
                    let arg_exp = res_exp.map(|(o, er)| if callee == "Ok" { o } else { er });
                    self.collect_generics_in_expr(&args[0], arg_exp, vars, out, seen);
                    let res_ty = expected
                        .filter(|t| as_result(t).is_some())
                        .cloned()
                        .or_else(|| self.infer_expr_ty(e, vars));
                    if let Some(t) = res_ty {
                        self.collect_generics_in_ty(&t, out, seen);
                    }
                    return;
                }
                if callee == "map_new" {
                    let mty = expected
                        .filter(|t| as_map(t).is_some())
                        .cloned()
                        .unwrap_or_else(|| TypeExpr::Named("Map".into(), vec![TypeExpr::Int, TypeExpr::Int]));
                    self.collect_generics_in_ty(&mty, out, seen);
                    return;
                }
                if callee == "map_get" && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], None, vars, out, seen);
                    self.collect_generics_in_expr(&args[1], None, vars, out, seen);
                    if let Some(t) = self.infer_expr_ty(e, vars) {
                        self.collect_generics_in_ty(&t, out, seen);
                    }
                    return;
                }
                if callee == "list_push" && args.len() == 2 {
                    let is_empty = matches!(&args[0].kind, ExprKind::ListLit(elems) if elems.is_empty());
                    let elem_ty = expected
                        .and_then(as_list)
                        .cloned()
                        .or_else(|| {
                            if is_empty {
                                self.infer_expr_ty(&args[1], vars)
                            } else {
                                self.infer_expr_ty(&args[0], vars)
                                    .and_then(|t| as_list(&t).cloned())
                                    .or_else(|| self.infer_expr_ty(&args[1], vars))
                            }
                        })
                        .unwrap_or(TypeExpr::Int);
                    let list_ty = TypeExpr::Named("List".into(), vec![elem_ty.clone()]);
                    self.collect_generics_in_expr(&args[0], Some(&list_ty), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&elem_ty), vars, out, seen);
                    self.collect_generics_in_ty(&list_ty, out, seen);
                    return;
                }
                if callee == "list_sum" && args.len() == 1 {
                    let elem = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_list(&t).cloned())
                        .or_else(|| expected.cloned())
                        .unwrap_or(TypeExpr::Int);
                    let list_ty = TypeExpr::Named("List".into(), vec![elem]);
                    self.collect_generics_in_expr(&args[0], Some(&list_ty), vars, out, seen);
                    self.collect_generics_in_ty(&list_ty, out, seen);
                    return;
                }
                if (callee == "list_min" || callee == "list_max") && args.len() == 1 {
                    let elem = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_list(&t).cloned())
                        .or_else(|| expected.and_then(as_option).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let list_ty = TypeExpr::Named("List".into(), vec![elem.clone()]);
                    let opt_ty = TypeExpr::Named("Option".into(), vec![elem]);
                    self.collect_generics_in_expr(&args[0], Some(&list_ty), vars, out, seen);
                    self.collect_generics_in_ty(&list_ty, out, seen);
                    self.collect_generics_in_ty(&opt_ty, out, seen);
                    return;
                }
                if (callee == "fs_read" || callee == "http_get" || callee == "http_status") && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    let res_ss = TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_ss, out, seen);
                    return;
                }
                if (callee == "http_post" || callee == "http_mock_register") && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&TypeExpr::Str), vars, out, seen);
                    let res_ss = TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_ss, out, seen);
                    return;
                }
                if callee == "chan_new" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Int), vars, out, seen);
                    if let Some(exp) = expected {
                        self.collect_generics_in_ty(exp, out, seen);
                    }
                    return;
                }
                if callee == "spawn_task" && args.len() == 2 {
                    if let ExprKind::Var(fn_name) = &args[0].kind {
                        if let Some(ret) = self.fn_ret_types.get(fn_name).cloned() {
                            let task_ty = TypeExpr::Named("Task".into(), vec![ret]);
                            self.collect_generics_in_ty(&task_ty, out, seen);
                        }
                        let pexp = self.fn_param_types.get(fn_name).and_then(|ps| ps.first());
                        self.collect_generics_in_expr(&args[1], pexp, vars, out, seen);
                    }
                    return;
                }
                if (callee == "fs_write" || callee == "fs_append") && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&TypeExpr::Str), vars, out, seen);
                    let res_is = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_is, out, seen);
                    return;
                }
                if callee == "arg_get" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Int), vars, out, seen);
                    let opt_str = TypeExpr::Named("Option".into(), vec![TypeExpr::Str]);
                    self.collect_generics_in_ty(&opt_str, out, seen);
                    return;
                }
                if callee == "env_get" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    let opt_str = TypeExpr::Named("Option".into(), vec![TypeExpr::Str]);
                    self.collect_generics_in_ty(&opt_str, out, seen);
                    return;
                }
                if callee == "read_line" && args.is_empty() {
                    let opt_str = TypeExpr::Named("Option".into(), vec![TypeExpr::Str]);
                    self.collect_generics_in_ty(&opt_str, out, seen);
                    return;
                }
                if callee == "str_split" && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&TypeExpr::Str), vars, out, seen);
                    let list_str = TypeExpr::Named("List".into(), vec![TypeExpr::Str]);
                    self.collect_generics_in_ty(&list_str, out, seen);
                    return;
                }
                if callee == "str_join" && args.len() == 2 {
                    let list_str = TypeExpr::Named("List".into(), vec![TypeExpr::Str]);
                    self.collect_generics_in_expr(&args[0], Some(&list_str), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&TypeExpr::Str), vars, out, seen);
                    self.collect_generics_in_ty(&list_str, out, seen);
                    return;
                }
                if callee == "str_to_int" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    let res_is = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_is, out, seen);
                    return;
                }
                if callee == "str_to_float" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    let res_fs = TypeExpr::Named("Result".into(), vec![TypeExpr::Float, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_fs, out, seen);
                    return;
                }
                if callee == "list_pop" && args.len() == 1 {
                    let elem_ty = expected
                        .and_then(as_option)
                        .cloned()
                        .or_else(|| self.infer_expr_ty(&args[0], vars).and_then(|t| as_list(&t).cloned()))
                        .unwrap_or(TypeExpr::Int);
                    let list_ty = TypeExpr::Named("List".into(), vec![elem_ty.clone()]);
                    let opt_ty = TypeExpr::Named("Option".into(), vec![elem_ty]);
                    self.collect_generics_in_expr(&args[0], Some(&list_ty), vars, out, seen);
                    self.collect_generics_in_ty(&list_ty, out, seen);
                    self.collect_generics_in_ty(&opt_ty, out, seen);
                    return;
                }
                if callee == "map_keys" && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], None, vars, out, seen);
                    let k_ty = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_map(&t).map(|(k, _)| k.clone()))
                        .or_else(|| expected.and_then(as_list).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let list_k = TypeExpr::Named("List".into(), vec![k_ty]);
                    self.collect_generics_in_ty(&list_k, out, seen);
                    return;
                }
                if callee == "map_remove" && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], None, vars, out, seen);
                    let k_exp = self
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_map(&t).map(|(k, _)| k.clone()));
                    self.collect_generics_in_expr(&args[1], k_exp.as_ref(), vars, out, seen);
                    return;
                }
                if callee == "unwrap_or" && args.len() == 2 {
                    let def_ty = expected.cloned().or_else(|| self.infer_expr_ty(&args[1], vars));
                    let arg0_ty = self.infer_expr_ty(&args[0], vars);
                    let opt_exp = arg0_ty
                        .or_else(|| def_ty.clone().map(|d| TypeExpr::Named("Option".into(), vec![d])));
                    self.collect_generics_in_expr(&args[0], opt_exp.as_ref(), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], def_ty.as_ref(), vars, out, seen);
                    if let Some(t) = opt_exp {
                        self.collect_generics_in_ty(&t, out, seen);
                    }
                    return;
                }
                let param_tys = self.fn_param_types.get(callee);
                for (i, a) in args.iter().enumerate() {
                    let pexp = param_tys.and_then(|ps| ps.get(i));
                    self.collect_generics_in_expr(a, pexp, vars, out, seen);
                }
            }
            ExprKind::StructInit { ty_name, fields } => {
                for (k, v) in fields {
                    let fexp = self.struct_fields.get(ty_name).and_then(|fm| fm.get(k));
                    self.collect_generics_in_expr(v, fexp, vars, out, seen);
                }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.collect_generics_in_expr(cond, Some(&TypeExpr::Bool), vars, out, seen);
                let branch_ty = expected.cloned().or_else(|| self.infer_expr_ty(e, vars));
                self.collect_generics_in_expr(then_expr, branch_ty.as_ref(), vars, out, seen);
                self.collect_generics_in_expr(else_expr, branch_ty.as_ref(), vars, out, seen);
                if let Some(t) = branch_ty {
                    self.collect_generics_in_ty(&t, out, seen);
                }
            }
            _ => {}
        }
    }

    fn infer_unannotated_map_ty(
        &self,
        var_name: &str,
        rest: &[Stmt],
        vars: &HashMap<String, TypeExpr>,
    ) -> Option<TypeExpr> {
        for st in rest {
            if let Stmt::ExprStmt {
                expr: Expr {
                    kind: ExprKind::Call { callee, args },
                    ..
                },
                ..
            } = st
            {
                if callee == "map_set" && args.len() == 3 {
                    if let ExprKind::Var(n) = &args[0].kind {
                        if n == var_name {
                            let kt = self.infer_expr_ty(&args[1], vars).unwrap_or(TypeExpr::Int);
                            let vt = self.infer_expr_ty(&args[2], vars).unwrap_or(TypeExpr::Int);
                            return Some(TypeExpr::Named("Map".into(), vec![kt, vt]));
                        }
                    }
                }
            }
        }
        None
    }

    fn collect_generics_in_stmts(
        &self,
        stmts: &[Stmt],
        ret_ty: &TypeExpr,
        vars: &mut HashMap<String, TypeExpr>,
        out: &mut Vec<GenericInst>,
        seen: &mut HashSet<String>,
    ) {
        for (idx, st) in stmts.iter().enumerate() {
            match st {
                Stmt::Let { name, ty, value, .. } => {
                    let resolved_ty = if let Some(t) = ty {
                        Some(t.clone())
                    } else if matches!(&value.kind, ExprKind::Call { callee, .. } if callee == "map_new") {
                        self.infer_unannotated_map_ty(name, &stmts[idx + 1..], vars)
                            .or_else(|| Some(TypeExpr::Named("Map".into(), vec![TypeExpr::Int, TypeExpr::Int])))
                    } else {
                        self.infer_expr_ty(value, vars)
                    };
                    self.collect_generics_in_expr(value, resolved_ty.as_ref(), vars, out, seen);
                    if let Some(t) = resolved_ty {
                        self.collect_generics_in_ty(&t, out, seen);
                        vars.insert(name.clone(), t);
                    }
                }
                Stmt::FieldAssign { target, fields, value, .. } => {
                    let mut expected = vars.get(target).cloned();
                    for f in fields {
                        expected = expected.and_then(|t| match t {
                            TypeExpr::Named(sn, _) => self.struct_fields.get(&sn).and_then(|m| m.get(f)).cloned(),
                            _ => None,
                        });
                    }
                    self.collect_generics_in_expr(value, expected.as_ref(), vars, out, seen);
                }
                Stmt::IndexAssign { target, index, value, .. } => {
                    let elem_ty = vars.get(target).and_then(as_list).cloned();
                    self.collect_generics_in_expr(index, Some(&TypeExpr::Int), vars, out, seen);
                    self.collect_generics_in_expr(value, elem_ty.as_ref(), vars, out, seen);
                }
                Stmt::Assign { name, value, .. } => {
                    let exp = vars.get(name).cloned();
                    self.collect_generics_in_expr(value, exp.as_ref(), vars, out, seen);
                }
                Stmt::Fail { value, .. } => {
                    let err_exp = as_result(ret_ty).map(|(_, e)| e);
                    self.collect_generics_in_expr(value, err_exp, vars, out, seen);
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.collect_generics_in_expr(expr, None, vars, out, seen);
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    self.collect_generics_in_expr(cond, None, vars, out, seen);
                    self.collect_generics_in_stmts(std::slice::from_ref(else_stmt.as_ref()), ret_ty, vars, out, seen);
                }
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    ..
                } => {
                    self.collect_generics_in_expr(cond, None, vars, out, seen);
                    let mut v1 = vars.clone();
                    let mut v2 = vars.clone();
                    self.collect_generics_in_stmts(then_body, ret_ty, &mut v1, out, seen);
                    self.collect_generics_in_stmts(else_body, ret_ty, &mut v2, out, seen);
                }
                Stmt::While { cond, body, .. } => {
                    self.collect_generics_in_expr(cond, None, vars, out, seen);
                    let mut vb = vars.clone();
                    self.collect_generics_in_stmts(body, ret_ty, &mut vb, out, seen);
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.collect_generics_in_expr(start, None, vars, out, seen);
                    self.collect_generics_in_expr(end, None, vars, out, seen);
                    let mut vb = vars.clone();
                    vb.insert(var.clone(), TypeExpr::Int);
                    self.collect_generics_in_stmts(body, ret_ty, &mut vb, out, seen);
                }
                Stmt::ForIn { var, iter, body, .. } => {
                    self.collect_generics_in_expr(iter, None, vars, out, seen);
                    let elem_ty = self
                        .infer_expr_ty(iter, vars)
                        .and_then(|t| as_list(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let list_ty = TypeExpr::Named("List".into(), vec![elem_ty.clone()]);
                    self.collect_generics_in_ty(&list_ty, out, seen);
                    let mut vb = vars.clone();
                    if var != "_" {
                        vb.insert(var.clone(), elem_ty);
                    }
                    self.collect_generics_in_stmts(body, ret_ty, &mut vb, out, seen);
                }
                Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::Match { scrutinee, arms, .. } => {
                    let scrut_ty = self.infer_expr_ty(scrutinee, vars);
                    let has_opt_pat = arms
                        .iter()
                        .any(|a| matches!(a.pattern, MatchPattern::OptionSome(_) | MatchPattern::OptionNone));
                    let has_res_pat = arms
                        .iter()
                        .any(|a| matches!(a.pattern, MatchPattern::ResultOk(_) | MatchPattern::ResultErr(_)));
                    let inferred_scrut = scrut_ty.or_else(|| {
                        if has_opt_pat {
                            Some(TypeExpr::Named("Option".into(), vec![TypeExpr::Int]))
                        } else if has_res_pat {
                            Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]))
                        } else {
                            None
                        }
                    });
                    self.collect_generics_in_expr(scrutinee, inferred_scrut.as_ref(), vars, out, seen);
                    if let Some(ref st) = inferred_scrut {
                        self.collect_generics_in_ty(st, out, seen);
                    }
                    for arm in arms {
                        let mut va = vars.clone();
                        match &arm.pattern {
                            MatchPattern::OptionSome(name) if name != "_" => {
                                if let Some(inner) = inferred_scrut.as_ref().and_then(as_option) {
                                    va.insert(name.clone(), inner.clone());
                                }
                            }
                            MatchPattern::ResultOk(name) if name != "_" => {
                                if let Some((ok, _)) = inferred_scrut.as_ref().and_then(as_result) {
                                    va.insert(name.clone(), ok.clone());
                                }
                            }
                            MatchPattern::ResultErr(name) if name != "_" => {
                                if let Some((_, err)) = inferred_scrut.as_ref().and_then(as_result) {
                                    va.insert(name.clone(), err.clone());
                                }
                            }
                            _ => {}
                        }
                        self.collect_generics_in_stmts(&arm.body, ret_ty, &mut va, out, seen);
                    }
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.collect_generics_in_expr(v, Some(ret_ty), vars, out, seen);
                }
                Stmt::Return { value: None, .. } => {}
            }
        }
    }
}

fn c_eq_expr(ty: &TypeExpr, lhs: &str, rhs: &str, ctx: &CodegenCtx) -> String {
    if matches!(ty, TypeExpr::Str) {
        return format!("vxl_str_eq({}, {})", lhs, rhs);
    }
    if let TypeExpr::Named(n, _) = ty {
        if ctx.struct_names.contains(n) {
            return format!("vxl_{}_eq({}, {})", n, lhs, rhs);
        }
    }
    if let Some(inner) = as_option(ty) {
        if matches!(inner, TypeExpr::Void) {
            return format!("(({}).is_some == ({}).is_some)", lhs, rhs);
        }
        let inner_eq = c_eq_expr(inner, &format!("({}).val", lhs), &format!("({}).val", rhs), ctx);
        return format!(
            "(({}).is_some == ({}).is_some && (!({}).is_some || {}))",
            lhs, rhs, lhs, inner_eq
        );
    }
    if let Some((ok, err)) = as_result(ty) {
        let ok_eq = if matches!(ok, TypeExpr::Void) {
            "true".to_string()
        } else {
            c_eq_expr(ok, &format!("({}).ok", lhs), &format!("({}).ok", rhs), ctx)
        };
        let err_eq = if matches!(err, TypeExpr::Void) {
            "true".to_string()
        } else {
            c_eq_expr(err, &format!("({}).err", lhs), &format!("({}).err", rhs), ctx)
        };
        return format!(
            "(({}).is_ok == ({}).is_ok && (({}).is_ok ? ({}) : ({})))",
            lhs, rhs, lhs, ok_eq, err_eq
        );
    }
    if as_map(ty).is_some() || as_channel(ty).is_some() {
        return format!("(({}).inner == ({}).inner)", lhs, rhs);
    }
    if as_task(ty).is_some() {
        return format!("(({}).state == ({}).state)", lhs, rhs);
    }
    if let Some(elem) = as_list(ty) {
        return format!("vxl_list_{}_eq({}, {})", c_mangle(elem), lhs, rhs);
    }
    format!("(({}) == ({}))", lhs, rhs)
}

fn emit_list_helper(elem_ty: &TypeExpr, ctx: &CodegenCtx, out: &mut String) {
    let m = c_mangle(elem_ty);
    let ct = c_storage_type(elem_ty);
    let src_ct = if ct.starts_with("const ") {
        format!("{} const", ct)
    } else {
        format!("const {}", ct)
    };
    let lname = format!("vxl_list_{}", m);
    let elem_eq = c_eq_expr(elem_ty, "a.data[i]", "b.data[i]", ctx);
    out.push_str(&format!(
        "typedef struct {lname} {{\n  {ct}* data;\n  int64_t len;\n}} {lname};\n",
        lname = lname,
        ct = ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {lname} {lname}_new(int64_t n, {src_ct}* src) {{\n  if (n <= 0LL) {{ return ({lname}){{ .data = NULL, .len = 0LL }}; }}\n  {ct}* buf = ({ct}*)vxl_calloc((size_t)n, sizeof({ct}));\n  if (src) {{ memcpy(buf, src, (size_t)n * sizeof({ct})); }}\n  return ({lname}){{ .data = buf, .len = n }};\n}}\n",
        lname = lname,
        ct = ct,
        src_ct = src_ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {ct} {lname}_get({lname} xs, int64_t idx) {{\n  if (idx < 0LL || idx >= xs.len || !xs.data) {{ fprintf(stderr, \"VEXIL INDEX OUT OF BOUNDS: %lld (len=%lld)\\n\", (long long)idx, (long long)xs.len); exit(1); }}\n  return xs.data[idx];\n}}\n",
        lname = lname,
        ct = ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {lname} {lname}_push({lname} xs, {ct} val) {{\n  if (xs.len < 0LL || xs.len >= INT64_MAX) {{ fprintf(stderr, \"VEXIL LIST LENGTH OVERFLOW\\n\"); exit(1); }}\n  size_t len = (size_t)xs.len;\n  if (xs.data) {{\n    VxlListHdrAligned* h = ((VxlListHdrAligned*)xs.data) - 1;\n    if (h->hdr.magic == 0x56584C4C49535432ULL && h->hdr.cap > 0u && len == __atomic_load_n(&h->hdr.len_hwm, __ATOMIC_ACQUIRE) && len < h->hdr.cap) {{\n      size_t expected = len;\n      if (__atomic_compare_exchange_n(&h->hdr.len_hwm, &expected, len + 1u, 0, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) {{\n        xs.data[len] = val;\n        return ({lname}){{ .data = xs.data, .len = xs.len + 1LL }};\n      }}\n    }}\n  }}\n  size_t old_cap = 0u;\n  if (xs.data) {{\n    VxlListHdrAligned* h = ((VxlListHdrAligned*)xs.data) - 1;\n    if (h->hdr.magic == 0x56584C4C49535432ULL) {{ old_cap = h->hdr.cap; }}\n  }}\n  size_t new_cap = (old_cap >= 4u && old_cap <= SIZE_MAX / 2u) ? (old_cap * 2u) : (old_cap >= 4u ? SIZE_MAX : 8u);\n  if (new_cap < len + 1u) {{ new_cap = len + 1u; }}\n  {ct}* buf = ({ct}*)vxl_list_alloc_buf(len + 1u, sizeof({ct}), new_cap);\n  if (len > 0u && xs.data) {{ memcpy(buf, xs.data, len * sizeof({ct})); }}\n  buf[len] = val;\n  return ({lname}){{ .data = buf, .len = xs.len + 1LL }};\n}}\n",
        lname = lname,
        ct = ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline bool {lname}_eq({lname} a, {lname} b) {{\n  if (a.len != b.len) {{ return false; }}\n  for (int64_t i = 0LL; i < a.len; i++) {{\n    if (!({elem_eq})) {{ return false; }}\n  }}\n  return true;\n}}\n\n",
        lname = lname,
        elem_eq = elem_eq
    ));
}

fn emit_option_helper(inner_ty: &TypeExpr, out: &mut String) {
    let m = c_mangle(inner_ty);
    let ct = c_storage_type(inner_ty);
    let oname = format!("vxl_opt_{}", m);
    out.push_str(&format!(
        "typedef struct {{ int is_some; {ct} val; }} {oname};\n",
        ct = ct,
        oname = oname
    ));
    if matches!(inner_ty, TypeExpr::Void) {
        out.push_str(&format!(
            "VXL_MAYBE_UNUSED static inline void {oname}_unwrap_or({oname} o) {{ (void)o; }}\n\n",
            oname = oname
        ));
    } else {
        out.push_str(&format!(
            "VXL_MAYBE_UNUSED static inline {ct} {oname}_unwrap_or({oname} o, {ct} def) {{ return o.is_some ? o.val : def; }}\n\n",
            ct = ct,
            oname = oname
        ));
    }
}

fn emit_result_helper(ok_ty: &TypeExpr, err_ty: &TypeExpr, out: &mut String) {
    let rname = format!("vxl_res_{}_{}", c_mangle(ok_ty), c_mangle(err_ty));
    let ok_ct = c_storage_type(ok_ty);
    let err_ct = c_storage_type(err_ty);
    out.push_str(&format!(
        "typedef struct {{ int is_ok; {ok_ct} ok; {err_ct} err; }} {rname};\n",
        ok_ct = ok_ct,
        err_ct = err_ct,
        rname = rname
    ));
    if matches!(ok_ty, TypeExpr::Void) {
        out.push_str(&format!(
            "VXL_MAYBE_UNUSED static inline void {rname}_unwrap_or({rname} r) {{ (void)r; }}\n\n",
            rname = rname
        ));
    } else {
        out.push_str(&format!(
            "VXL_MAYBE_UNUSED static inline {ok_ct} {rname}_unwrap_or({rname} r, {ok_ct} def) {{ return r.is_ok ? r.ok : def; }}\n\n",
            ok_ct = ok_ct,
            rname = rname
        ));
    }
}

fn emit_map_helper(k_ty: &TypeExpr, v_ty: &TypeExpr, ctx: &CodegenCtx, out: &mut String) {
    let mname = format!("vxl_map_{}_{}", c_mangle(k_ty), c_mangle(v_ty));
    let k_ct = c_storage_type(k_ty);
    let v_ct = c_storage_type(v_ty);
    let opt_v = format!("vxl_opt_{}", c_mangle(v_ty));
    let key_eq = c_eq_expr(k_ty, "m.inner->entries[i].key", "k", ctx);
    out.push_str(&format!(
        "typedef struct {mname}_entry {{ {k_ct} key; {v_ct} val; }} {mname}_entry;\n",
        mname = mname,
        k_ct = k_ct,
        v_ct = v_ct
    ));
    out.push_str(&format!(
        "typedef struct {mname}_data {{ {mname}_entry* entries; int64_t len; int64_t cap; }} {mname}_data;\n",
        mname = mname
    ));
    out.push_str(&format!(
        "typedef struct {mname} {{ {mname}_data* inner; }} {mname};\n",
        mname = mname
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {mname} {mname}_new(void) {{\n  {mname}_data* d = ({mname}_data*)vxl_calloc(1u, sizeof({mname}_data));\n  return ({mname}){{ .inner = d }};\n}}\n",
        mname = mname
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline void {mname}_set({mname} m, {k_ct} k, {v_ct} v) {{\n  if (!m.inner) {{ fprintf(stderr, \"VEXIL NULL MAP\\n\"); exit(1); }}\n  for (int64_t i = 0LL; i < m.inner->len; i++) {{\n    bool vxl_eq = {key_eq}; if (vxl_eq) {{ m.inner->entries[i].val = v; return; }}\n  }}\n  if (m.inner->len >= m.inner->cap) {{\n    if (m.inner->cap > INT64_MAX / 2LL) {{ fprintf(stderr, \"VEXIL MAP CAPACITY OVERFLOW\\n\"); exit(1); }}\n    int64_t ncap = (m.inner->cap == 0LL) ? 8LL : (m.inner->cap * 2LL);\n    size_t uncap = (size_t)ncap;
    if (uncap > SIZE_MAX / sizeof({mname}_entry)) {{ fprintf(stderr, \"VEXIL OUT OF MEMORY\\n\"); exit(1); }}\n    m.inner->entries = ({mname}_entry*)vxl_realloc(m.inner->entries, (size_t)ncap * sizeof({mname}_entry));\n    m.inner->cap = ncap;\n  }}\n  m.inner->entries[m.inner->len].key = k;\n  m.inner->entries[m.inner->len].val = v;\n  m.inner->len += 1LL;\n}}\n",
        mname = mname,
        k_ct = k_ct,
        v_ct = v_ct,
        key_eq = key_eq
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {opt_v} {mname}_get({mname} m, {k_ct} k) {{\n  if (!m.inner) {{ return ({opt_v}){{ .is_some = 0 }}; }}\n  for (int64_t i = 0LL; i < m.inner->len; i++) {{\n    bool vxl_eq = {key_eq}; if (vxl_eq) {{ return ({opt_v}){{ .is_some = 1, .val = m.inner->entries[i].val }}; }}\n  }}\n  return ({opt_v}){{ .is_some = 0 }};\n}}\n",
        opt_v = opt_v,
        mname = mname,
        k_ct = k_ct,
        key_eq = key_eq
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline bool {mname}_has({mname} m, {k_ct} k) {{\n  if (!m.inner) {{ return false; }}\n  for (int64_t i = 0LL; i < m.inner->len; i++) {{\n    bool vxl_eq = {key_eq}; if (vxl_eq) {{ return true; }}\n  }}\n  return false;\n}}\n",
        mname = mname,
        k_ct = k_ct,
        key_eq = key_eq
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline bool {mname}_remove({mname} m, {k_ct} k) {{\n  if (!m.inner) {{ return false; }}\n  for (int64_t i = 0LL; i < m.inner->len; i++) {{\n    bool vxl_eq = {key_eq};\n    if (vxl_eq) {{\n      if (i + 1LL < m.inner->len) {{\n        memmove(&m.inner->entries[i], &m.inner->entries[i + 1LL], (size_t)(m.inner->len - i - 1LL) * sizeof({mname}_entry));\n      }}\n      m.inner->len -= 1LL;\n      return true;\n    }}\n  }}\n  return false;\n}}\n",
        mname = mname,
        k_ct = k_ct,
        key_eq = key_eq
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline int64_t {mname}_len({mname} m) {{ return m.inner ? m.inner->len : 0LL; }}\n\n",
        mname = mname
    ));
}

fn emit_channel_helper(elem_ty: &TypeExpr, out: &mut String) {
    let ct = c_storage_type(elem_ty);
    let m = c_mangle(elem_ty);
    let cname = format!("vxl_chan_{}", m);
    let opt_name = format!("vxl_opt_{}", m);
    out.push_str(&format!(
        "typedef struct {c}_data {{\n  {ct}* buf;\n  int64_t cap;\n  int64_t head;\n  int64_t tail;\n  int64_t len;\n  bool closed;\n  pthread_mutex_t mu;\n  pthread_cond_t not_empty;\n  pthread_cond_t not_full;\n}} {c}_data;\n",
        c = cname,
        ct = ct
    ));
    out.push_str(&format!("typedef struct {c} {{ {c}_data* inner; }} {c};\n", c = cname));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static void {c}_dtor(void* raw) {{\n  {c}_data* d = ({c}_data*)raw;\n  pthread_cond_destroy(&d->not_full);\n  pthread_cond_destroy(&d->not_empty);\n  pthread_mutex_destroy(&d->mu);\n}}\n",
        c = cname
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {c} {c}_new(int64_t cap) {{\n  if (cap < 1LL) {{ cap = 1LL; }}\n  {c}_data* d = ({c}_data*)vxl_calloc_dtor(1u, sizeof({c}_data), {c}_dtor);\n  d->buf = ({ct}*)vxl_alloc_array((size_t)cap, sizeof({ct}));\n  d->cap = cap;\n  pthread_mutex_init(&d->mu, NULL);\n  pthread_cond_init(&d->not_empty, NULL);\n  pthread_cond_init(&d->not_full, NULL);\n  return ({c}){{ .inner = d }};\n}}\n",
        c = cname,
        ct = ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline bool {c}_send({c} ch, {ct} val) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return false; }}\n  pthread_mutex_lock(&d->mu);\n  while (d->len == d->cap && !d->closed) {{ pthread_cond_wait(&d->not_full, &d->mu); }}\n  if (d->closed) {{ pthread_mutex_unlock(&d->mu); return false; }}\n  d->buf[d->tail] = val;\n  d->tail = (d->tail + 1LL == d->cap) ? 0LL : (d->tail + 1LL);\n  d->len += 1LL;\n  pthread_cond_signal(&d->not_empty);\n  pthread_mutex_unlock(&d->mu);\n  return true;\n}}\n",
        c = cname,
        ct = ct
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline {opt} {c}_recv({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return ({opt}){{ .is_some = 0 }}; }}\n  pthread_mutex_lock(&d->mu);\n  while (d->len == 0LL && !d->closed) {{ pthread_cond_wait(&d->not_empty, &d->mu); }}\n  if (d->len == 0LL && d->closed) {{ pthread_mutex_unlock(&d->mu); return ({opt}){{ .is_some = 0 }}; }}\n  {ct} val = d->buf[d->head];\n  d->head = (d->head + 1LL == d->cap) ? 0LL : (d->head + 1LL);\n  d->len -= 1LL;\n  pthread_cond_signal(&d->not_full);\n  pthread_mutex_unlock(&d->mu);\n  return ({opt}){{ .is_some = 1, .val = val }};\n}}\n",
        c = cname,
        ct = ct,
        opt = opt_name
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline int64_t {c}_len({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return 0LL; }}\n  pthread_mutex_lock(&d->mu);\n  int64_t n = d->len;\n  pthread_mutex_unlock(&d->mu);\n  return n;\n}}\n",
        c = cname
    ));
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline void {c}_close({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return; }}\n  pthread_mutex_lock(&d->mu);\n  d->closed = true;\n  pthread_cond_broadcast(&d->not_empty);\n  pthread_cond_broadcast(&d->not_full);\n  pthread_mutex_unlock(&d->mu);\n}}\n\n",
        c = cname
    ));
}

fn emit_task_helper(ret_ty: &TypeExpr, out: &mut String) {
    let ct = c_type(ret_ty);
    let m = c_mangle(ret_ty);
    let tname = format!("vxl_task_{}", m);
    // Keep t.state alive until process exit via tracked allocator + atomic `joined` exchange
    // so joining an aliased handle never triggers heap-use-after-free AND never leaks.
    if matches!(ret_ty, TypeExpr::Void) {
        out.push_str(&format!(
            "typedef struct {t}_state {{\n  pthread_t tid;\n  int joined;\n}} {t}_state;\ntypedef struct {t} {{ {t}_state* state; }} {t};\nVXL_MAYBE_UNUSED static inline void {t}_join({t} t) {{\n  if (!t.state || __atomic_exchange_n(&t.state->joined, 1, __ATOMIC_ACQ_REL) != 0) {{ fprintf(stderr, \"VEXIL TASK ALREADY JOINED\\n\"); exit(1); }}\n  if (pthread_join(t.state->tid, NULL) != 0) {{ fprintf(stderr, \"VEXIL TASK JOIN FAILED\\n\"); exit(1); }}\n}}\n\n",
            t = tname
        ));
    } else {
        out.push_str(&format!(
            "typedef struct {t}_state {{\n  pthread_t tid;\n  int joined;\n  {ct} result;\n}} {t}_state;\ntypedef struct {t} {{ {t}_state* state; }} {t};\nVXL_MAYBE_UNUSED static inline {ct} {t}_join({t} t) {{\n  if (!t.state || __atomic_exchange_n(&t.state->joined, 1, __ATOMIC_ACQ_REL) != 0) {{ fprintf(stderr, \"VEXIL TASK ALREADY JOINED\\n\"); exit(1); }}\n  if (pthread_join(t.state->tid, NULL) != 0) {{ fprintf(stderr, \"VEXIL TASK JOIN FAILED\\n\"); exit(1); }}\n  return t.state->result;\n}}\n\n",
            t = tname,
            ct = ct
        ));
    }
}

fn emit_struct_decl(s: &StructDecl, ctx: &CodegenCtx, out: &mut String) {
    out.push_str(&format!("typedef struct vxl_{} {{\n", s.name));
    if s.fields.is_empty() {
        out.push_str("  uint8_t _empty;\n");
    } else {
        for f in &s.fields {
            out.push_str(&format!("  {} {};\n", c_storage_type(&f.ty), c_field_name(&f.name)));
        }
    }
    out.push_str(&format!("}} vxl_{};\n", s.name));
    // Field-wise equality helper (avoids indeterminate padding-byte UB from memcmp)
    out.push_str(&format!(
        "VXL_MAYBE_UNUSED static inline bool vxl_{name}_eq(VXL_MAYBE_UNUSED vxl_{name} a, VXL_MAYBE_UNUSED vxl_{name} b) {{\n",
        name = s.name
    ));
    if s.fields.is_empty() {
        out.push_str("  return true;\n}\n\n");
    } else {
        let checks: Vec<String> = s
            .fields
            .iter()
            .map(|f| {
                let fnm = c_field_name(&f.name);
                c_eq_expr(&f.ty, &format!("a.{}", fnm), &format!("b.{}", fnm), ctx)
            })
            .collect();
        out.push_str(&format!("  return {};\n}}\n\n", checks.join(" && ")));
    }
}

fn emit_generic_inst(inst: &GenericInst, ctx: &CodegenCtx, out: &mut String) {
    match inst {
        GenericInst::List(t) => emit_list_helper(t, ctx, out),
        GenericInst::Option(t) => emit_option_helper(t, out),
        GenericInst::Result(ok, err) => emit_result_helper(ok, err, out),
        GenericInst::Map(k, v) => emit_map_helper(k, v, ctx, out),
        GenericInst::Channel(t) => emit_channel_helper(t, out),
        GenericInst::Task(t) => emit_task_helper(t, out),
    }
}

fn emit_type_deps(
    ty: &TypeExpr,
    ctx: &CodegenCtx,
    generic_map: &HashMap<String, GenericInst>,
    emitted: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
    out: &mut String,
) {
    if let Some(elem) = as_list(ty) {
        emit_type_deps(elem, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let Some(inner) = as_option(ty) {
        emit_type_deps(inner, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let Some(elem) = as_channel(ty) {
        emit_type_deps(elem, ctx, generic_map, emitted, visiting, out);
        let opt_ty = TypeExpr::Named("Option".into(), vec![elem.clone()]);
        emit_type_deps(&opt_ty, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let Some(ret) = as_task(ty) {
        emit_type_deps(ret, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let Some((ok, err)) = as_result(ty) {
        emit_type_deps(ok, ctx, generic_map, emitted, visiting, out);
        emit_type_deps(err, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let Some((k, v)) = as_map(ty) {
        emit_type_deps(k, ctx, generic_map, emitted, visiting, out);
        emit_type_deps(v, ctx, generic_map, emitted, visiting, out);
        let opt_v = TypeExpr::Named("Option".into(), vec![v.clone()]);
        emit_type_deps(&opt_v, ctx, generic_map, emitted, visiting, out);
        let key = c_type(ty);
        if let Some(inst) = generic_map.get(&key) {
            emit_generic_topo(inst, ctx, generic_map, emitted, visiting, out);
        }
        return;
    }
    if let TypeExpr::Named(n, _) = ty {
        if let Some(sdecl) = ctx.struct_decls.get(n) {
            emit_struct_topo(sdecl, ctx, generic_map, emitted, visiting, out);
        } else if let Some(edecl) = ctx.enum_decls.get(n) {
            if edecl.has_payloads() {
                emit_enum_topo(edecl, ctx, generic_map, emitted, visiting, out);
            }
        }
    }
}

fn emit_enum_topo(
    e: &EnumDecl,
    ctx: &CodegenCtx,
    generic_map: &HashMap<String, GenericInst>,
    emitted: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
    out: &mut String,
) {
    let key = format!("vxl_{}", e.name);
    if emitted.contains(&key) || !visiting.insert(key.clone()) {
        return;
    }
    for ptys in &e.variant_payloads {
        for t in ptys {
            emit_type_deps(t, ctx, generic_map, emitted, visiting, out);
        }
    }
    visiting.remove(&key);
    if emitted.insert(key) {
        out.push_str(&format!("typedef enum vxl_{}_tag {{\n", e.name));
        for (idx, v) in e.variants.iter().enumerate() {
            let comma = if idx + 1 < e.variants.len() { "," } else { "" };
            out.push_str(&format!("  vxl_{}_tag_{} = {}{}\n", e.name, v, idx, comma));
        }
        out.push_str(&format!("}} vxl_{}_tag;\n", e.name));
        out.push_str(&format!("typedef struct vxl_{} {{\n  int64_t tag;\n  union {{\n    int _unit;\n", e.name));
        for (idx, v) in e.variants.iter().enumerate() {
            let ptys = e.variant_payloads.get(idx).map(|s| s.as_slice()).unwrap_or(&[]);
            if !ptys.is_empty() {
                let fields: Vec<String> = ptys.iter().enumerate()
                    .map(|(i, t)| format!("{} f{};", c_storage_type(t), i))
                    .collect();
                out.push_str(&format!("    struct {{ {} }} v_{};\n", fields.join(" "), v));
            }
        }
        out.push_str(&format!("  }} data;\n}} vxl_{};\n", e.name));
        for (idx, v) in e.variants.iter().enumerate() {
            let ptys = e.variant_payloads.get(idx).map(|s| s.as_slice()).unwrap_or(&[]);
            let params: Vec<String> = ptys.iter().enumerate()
                .map(|(i, t)| format!("{} f{}", c_storage_type(t), i))
                .collect();
            let inits: Vec<String> = (0..ptys.len()).map(|i| format!(".f{} = f{}", i, i)).collect();
            let body = if ptys.is_empty() {
                format!("(vxl_{}){{ .tag = vxl_{}_tag_{} }}", e.name, e.name, v)
            } else {
                format!(
                    "(vxl_{}){{ .tag = vxl_{}_tag_{}, .data = {{ .v_{} = {{ {} }} }} }}",
                    e.name, e.name, v, v, inits.join(", ")
                )
            };
            let sig = if params.is_empty() { "void".into() } else { params.join(", ") };
            out.push_str(&format!(
                "VXL_MAYBE_UNUSED static inline vxl_{} vxl_{}_{}({}) {{ return {}; }}\n",
                e.name, e.name, v, sig, body
            ));
        }
        out.push('\n');
    }
}

fn emit_struct_topo(
    s: &StructDecl,
    ctx: &CodegenCtx,
    generic_map: &HashMap<String, GenericInst>,
    emitted: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
    out: &mut String,
) {
    let key = format!("vxl_{}", s.name);
    if emitted.contains(&key) || !visiting.insert(key.clone()) {
        return;
    }
    for fld in &s.fields {
        emit_type_deps(&fld.ty, ctx, generic_map, emitted, visiting, out);
    }
    visiting.remove(&key);
    if emitted.insert(key) {
        emit_struct_decl(s, ctx, out);
    }
}

fn emit_generic_topo(
    inst: &GenericInst,
    ctx: &CodegenCtx,
    generic_map: &HashMap<String, GenericInst>,
    emitted: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
    out: &mut String,
) {
    let key = inst.key();
    if emitted.contains(&key) || !visiting.insert(key.clone()) {
        return;
    }
    match inst {
        GenericInst::List(t) | GenericInst::Option(t) | GenericInst::Task(t) => {
            emit_type_deps(t, ctx, generic_map, emitted, visiting, out);
        }
        GenericInst::Channel(t) => {
            emit_type_deps(t, ctx, generic_map, emitted, visiting, out);
            let opt_t = TypeExpr::Named("Option".into(), vec![t.clone()]);
            emit_type_deps(&opt_t, ctx, generic_map, emitted, visiting, out);
        }
        GenericInst::Result(ok, err) => {
            emit_type_deps(ok, ctx, generic_map, emitted, visiting, out);
            emit_type_deps(err, ctx, generic_map, emitted, visiting, out);
        }
        GenericInst::Map(k, v) => {
            emit_type_deps(k, ctx, generic_map, emitted, visiting, out);
            emit_type_deps(v, ctx, generic_map, emitted, visiting, out);
            let opt_v = TypeExpr::Named("Option".into(), vec![v.clone()]);
            emit_type_deps(&opt_v, ctx, generic_map, emitted, visiting, out);
        }
    }
    visiting.remove(&key);
    if emitted.insert(key) {
        emit_generic_inst(inst, ctx, out);
    }
}

fn collect_spawned_workers_expr(e: &Expr, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            if callee == "spawn_task" && args.len() == 2 {
                if let ExprKind::Var(w) = &args[0].kind {
                    if seen.insert(w.clone()) {
                        out.push(w.clone());
                    }
                }
            }
            for a in args {
                collect_spawned_workers_expr(a, out, seen);
            }
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => collect_spawned_workers_expr(expr, out, seen),
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_spawned_workers_expr(lhs, out, seen);
            collect_spawned_workers_expr(rhs, out, seen);
        }
        ExprKind::Field { target, .. } => collect_spawned_workers_expr(target, out, seen),
        ExprKind::Index { target, index } => {
            collect_spawned_workers_expr(target, out, seen);
            collect_spawned_workers_expr(index, out, seen);
        }
        ExprKind::ListLit(elems) => {
            for el in elems {
                collect_spawned_workers_expr(el, out, seen);
            }
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_spawned_workers_expr(v, out, seen);
            }
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            collect_spawned_workers_expr(cond, out, seen);
            collect_spawned_workers_expr(then_expr, out, seen);
            collect_spawned_workers_expr(else_expr, out, seen);
        }
        _ => {}
    }
}

fn collect_spawned_workers_stmts(stmts: &[Stmt], out: &mut Vec<String>, seen: &mut HashSet<String>) {
    for st in stmts {
        match st {
            Stmt::Let { value, .. } | Stmt::Assign { value, .. } | Stmt::Fail { value, .. } => {
                collect_spawned_workers_expr(value, out, seen);
            }
            Stmt::ExprStmt { expr, .. } => collect_spawned_workers_expr(expr, out, seen),
            Stmt::Return { value: Some(v), .. } => collect_spawned_workers_expr(v, out, seen),
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                collect_spawned_workers_expr(cond, out, seen);
                collect_spawned_workers_stmts(then_body, out, seen);
                collect_spawned_workers_stmts(else_body, out, seen);
            }
            Stmt::While { cond, body, .. } => {
                collect_spawned_workers_expr(cond, out, seen);
                collect_spawned_workers_stmts(body, out, seen);
            }
            Stmt::ForRange { start, end, body, .. } => {
                collect_spawned_workers_expr(start, out, seen);
                collect_spawned_workers_expr(end, out, seen);
                collect_spawned_workers_stmts(body, out, seen);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_spawned_workers_expr(iter, out, seen);
                collect_spawned_workers_stmts(body, out, seen);
            }
            Stmt::Match { scrutinee, arms, .. } => {
                collect_spawned_workers_expr(scrutinee, out, seen);
                for arm in arms {
                    collect_spawned_workers_stmts(&arm.body, out, seen);
                }
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                collect_spawned_workers_expr(cond, out, seen);
                collect_spawned_workers_stmts(std::slice::from_ref(else_stmt.as_ref()), out, seen);
            }
            _ => {}
        }
    }
}

fn expr_uses_http(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            matches!(
                callee.as_str(),
                "http_get" | "http_post" | "http_status" | "http_mock_register"
            ) || args.iter().any(expr_uses_http)
        }
        ExprKind::Unary { expr, .. } | ExprKind::Field { target: expr, .. } | ExprKind::Try(expr) => {
            expr_uses_http(expr)
        }
        ExprKind::Binary { lhs, rhs, .. } => expr_uses_http(lhs) || expr_uses_http(rhs),
        ExprKind::Index { target, index } => expr_uses_http(target) || expr_uses_http(index),
        ExprKind::ListLit(elems) => elems.iter().any(expr_uses_http),
        ExprKind::StructInit { fields, .. } => fields.iter().any(|(_, v)| expr_uses_http(v)),
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            expr_uses_http(cond) || expr_uses_http(then_expr) || expr_uses_http(else_expr)
        }
        _ => false,
    }
}

fn stmts_use_http(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|st| match st {
        Stmt::Let { value, .. } | Stmt::Assign { value, .. } | Stmt::FieldAssign { value, .. } | Stmt::Fail { value, .. } => expr_uses_http(value),
        Stmt::IndexAssign { index, value, .. } => expr_uses_http(index) || expr_uses_http(value),
        Stmt::ExprStmt { expr, .. } => expr_uses_http(expr),
        Stmt::Return { value: Some(v), .. } => expr_uses_http(v),
        Stmt::If {
            cond,
            then_body,
            else_body,
            ..
        } => expr_uses_http(cond) || stmts_use_http(then_body) || stmts_use_http(else_body),
        Stmt::While { cond, body, .. } => expr_uses_http(cond) || stmts_use_http(body),
        Stmt::ForRange { start, end, body, .. } => {
            expr_uses_http(start) || expr_uses_http(end) || stmts_use_http(body)
        }
        Stmt::ForIn { iter, body, .. } => expr_uses_http(iter) || stmts_use_http(body),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::Match { scrutinee, arms, .. } => {
            expr_uses_http(scrutinee) || arms.iter().any(|a| stmts_use_http(&a.body))
        }
        Stmt::Guard { cond, else_stmt, .. } => {
            expr_uses_http(cond) || stmts_use_http(std::slice::from_ref(else_stmt.as_ref()))
        }
        Stmt::Return { value: None, .. } => false,
    })
}

fn expr_contains_try(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Try(_) => true,
        ExprKind::Unary { expr, .. } | ExprKind::Field { target: expr, .. } => expr_contains_try(expr),
        ExprKind::Binary { lhs, rhs, .. } => expr_contains_try(lhs) || expr_contains_try(rhs),
        ExprKind::Call { args, .. } => args.iter().any(expr_contains_try),
        ExprKind::Index { target, index } => expr_contains_try(target) || expr_contains_try(index),
        ExprKind::ListLit(elems) => elems.iter().any(expr_contains_try),
        ExprKind::StructInit { fields, .. } => fields.iter().any(|(_, v)| expr_contains_try(v)),
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            expr_contains_try(cond) || expr_contains_try(then_expr) || expr_contains_try(else_expr)
        }
        _ => false,
    }
}

pub fn emit_c(m: &Module, decisions: &[OptDecision], test_mode: bool) -> String {
    let ctx = CodegenCtx::from_module(m);

    // Collect all generic instantiations (List[T], Option[T], Result[T, E], Map[K, V], Channel[T], Task[T])
    let mut generics: Vec<GenericInst> = Vec::new();
    let mut seen_generics: HashSet<String> = HashSet::new();
    for s in &m.structs {
        for fld in &s.fields {
            ctx.collect_generics_in_ty(&fld.ty, &mut generics, &mut seen_generics);
        }
    }
    for e in &m.enums {
        for ptys in &e.variant_payloads {
            for t in ptys {
                ctx.collect_generics_in_ty(t, &mut generics, &mut seen_generics);
            }
        }
    }
    for f in &m.functions {
        let mut vars = HashMap::new();
        for p in &f.params {
            ctx.collect_generics_in_ty(&p.ty, &mut generics, &mut seen_generics);
            vars.insert(p.name.clone(), p.ty.clone());
        }
        ctx.collect_generics_in_ty(&f.ret_ty, &mut generics, &mut seen_generics);
        for pre in &f.pre_conds {
            ctx.collect_generics_in_expr(pre, None, &vars, &mut generics, &mut seen_generics);
        }
        ctx.collect_generics_in_stmts(&f.body, &f.ret_ty, &mut vars, &mut generics, &mut seen_generics);
    }
    for t in &m.tests {
        let mut vars = HashMap::new();
        ctx.collect_generics_in_stmts(&t.body, &TypeExpr::Void, &mut vars, &mut generics, &mut seen_generics);
    }

    let mut spawned_workers: Vec<String> = Vec::new();
    let mut seen_workers: HashSet<String> = HashSet::new();
    for f in &m.functions {
        collect_spawned_workers_stmts(&f.body, &mut spawned_workers, &mut seen_workers);
    }
    for t in &m.tests {
        collect_spawned_workers_stmts(&t.body, &mut spawned_workers, &mut seen_workers);
    }
    let uses_concurrency = !spawned_workers.is_empty()
        || generics
            .iter()
            .any(|g| matches!(g, GenericInst::Channel(_) | GenericInst::Task(_)));
    let uses_http = m.functions.iter().any(|f| stmts_use_http(&f.body))
        || m.tests.iter().any(|t| stmts_use_http(&t.body));
    if uses_http {
        let res_ss = TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]);
        ctx.collect_generics_in_ty(&res_ss, &mut generics, &mut seen_generics);
    }

    let mut out = String::new();
    out.push_str("/* Generated by vexil_codegen_c (Vexil v1.0.0) */\n");
    out.push_str("#ifndef _POSIX_C_SOURCE\n#define _POSIX_C_SOURCE 200809L\n#endif\n");
    out.push_str("#if defined(__GNUC__) || defined(__clang__)\n#define VXL_MAYBE_UNUSED __attribute__((unused))\n#define VXL_INLINE __attribute__((always_inline)) static inline\n#else\n#define VXL_MAYBE_UNUSED\n#define VXL_INLINE static inline\n#endif\n");
    out.push_str("#include <errno.h>\n#include <limits.h>\n#include <math.h>\n#include <stdint.h>\n#include <stdbool.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <time.h>\n");
    if uses_concurrency {
        out.push_str("#include <pthread.h>\n");
    }
    if uses_http || seen_generics.contains("vxl_res_str_str") {
        out.push_str("#include <netdb.h>\n#include <sys/socket.h>\n#include <sys/time.h>\n#include <sys/types.h>\n#include <unistd.h>\n");
    }
    out.push('\n');

    // Tracked runtime allocator with thread-safe atexit cleanup (0 LSan leaks, 0 UAF).
    out.push_str(
        r#"typedef struct vxl_alloc_hdr {
  struct vxl_alloc_hdr* prev;
  struct vxl_alloc_hdr* next;
  void (*dtor)(void*);
  size_t _pad;
} vxl_alloc_hdr;
static vxl_alloc_hdr* g_vxl_alloc_head = NULL;
static bool g_vxl_atexit_reg = false;
"#,
    );
    if uses_concurrency {
        out.push_str(
            r#"static pthread_mutex_t g_vxl_alloc_mu = PTHREAD_MUTEX_INITIALIZER;
#define VXL_ALLOC_LOCK() pthread_mutex_lock(&g_vxl_alloc_mu)
#define VXL_ALLOC_UNLOCK() pthread_mutex_unlock(&g_vxl_alloc_mu)
"#,
        );
    } else {
        out.push_str(
            r#"#define VXL_ALLOC_LOCK() ((void)0)
#define VXL_ALLOC_UNLOCK() ((void)0)
"#,
        );
    }
    out.push_str(
        r#"VXL_MAYBE_UNUSED static void vxl_runtime_cleanup(void) {
  VXL_ALLOC_LOCK();
  vxl_alloc_hdr* cur = g_vxl_alloc_head;
  g_vxl_alloc_head = NULL;
  VXL_ALLOC_UNLOCK();
  while (cur) {
    vxl_alloc_hdr* next = cur->next;
    if (cur->dtor) { cur->dtor((void*)(cur + 1)); }
    free(cur);
    cur = next;
  }
}
VXL_MAYBE_UNUSED static inline void* vxl_alloc_dtor(size_t sz, void (*dtor)(void*)) {
  if (sz == 0u) { sz = 1u; }
  if (sz > SIZE_MAX - sizeof(vxl_alloc_hdr)) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  vxl_alloc_hdr* h = (vxl_alloc_hdr*)malloc(sizeof(vxl_alloc_hdr) + sz);
  if (!h) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  h->prev = NULL;
  h->dtor = dtor;
  h->_pad = 0u;
  VXL_ALLOC_LOCK();
  if (!g_vxl_atexit_reg) {
    g_vxl_atexit_reg = true;
    atexit(vxl_runtime_cleanup);
  }
  h->next = g_vxl_alloc_head;
  if (g_vxl_alloc_head) { g_vxl_alloc_head->prev = h; }
  g_vxl_alloc_head = h;
  VXL_ALLOC_UNLOCK();
  return (void*)(h + 1);
}
VXL_MAYBE_UNUSED static inline void* vxl_alloc(size_t sz) {
  return vxl_alloc_dtor(sz, NULL);
}
typedef struct {
  struct { size_t len_hwm; size_t cap; uint64_t magic; uint64_t _pad; } hdr;
} VxlListHdrAligned;

VXL_MAYBE_UNUSED static inline void* vxl_list_alloc_buf(size_t n, size_t elem_sz, size_t cap) {
  if (cap < n) { cap = n; }
  if (elem_sz != 0u && cap > (SIZE_MAX - sizeof(VxlListHdrAligned)) / elem_sz) {
    fprintf(stderr, "VEXIL OUT OF MEMORY\n");
    exit(1);
  }
  unsigned char* raw = (unsigned char*)vxl_alloc(sizeof(VxlListHdrAligned) + cap * elem_sz);
  VxlListHdrAligned* h = (VxlListHdrAligned*)raw;
  h->hdr.len_hwm = n;
  h->hdr.cap = cap;
  h->hdr.magic = 0x56584C4C49535432ULL;
  h->hdr._pad = 0ULL;
  return (void*)(raw + sizeof(VxlListHdrAligned));
}

VXL_MAYBE_UNUSED static inline void* vxl_alloc_array(size_t n, size_t elem_sz) {
  if (elem_sz != 0u && n > (SIZE_MAX - sizeof(vxl_alloc_hdr)) / elem_sz) {
    fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1);
  }
  return vxl_alloc_dtor(n * elem_sz, NULL);
}
VXL_MAYBE_UNUSED static inline void* vxl_calloc_dtor(size_t n, size_t elem_sz, void (*dtor)(void*)) {
  if (elem_sz != 0u && n > (SIZE_MAX - sizeof(vxl_alloc_hdr)) / elem_sz) {
    fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1);
  }
  size_t total = n * elem_sz;
  void* p = vxl_alloc_dtor(total, dtor);
  if (total > 0u) { memset(p, 0, total); }
  return p;
}
VXL_MAYBE_UNUSED static inline void* vxl_calloc(size_t n, size_t elem_sz) {
  return vxl_calloc_dtor(n, elem_sz, NULL);
}
VXL_MAYBE_UNUSED static inline void vxl_free(void* p) {
  if (!p) { return; }
  vxl_alloc_hdr* h = ((vxl_alloc_hdr*)p) - 1;
  VXL_ALLOC_LOCK();
  if (h->prev) { h->prev->next = h->next; } else if (g_vxl_alloc_head == h) { g_vxl_alloc_head = h->next; }
  if (h->next) { h->next->prev = h->prev; }
  VXL_ALLOC_UNLOCK();
  if (h->dtor) { h->dtor(p); }
  free(h);
}
VXL_MAYBE_UNUSED static inline void* vxl_realloc(void* p, size_t sz) {
  if (!p) { return vxl_alloc(sz); }
  if (sz == 0u) { sz = 1u; }
  if (sz > SIZE_MAX - sizeof(vxl_alloc_hdr)) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  vxl_alloc_hdr* h = ((vxl_alloc_hdr*)p) - 1;
  VXL_ALLOC_LOCK();
  if (h->prev) { h->prev->next = h->next; } else if (g_vxl_alloc_head == h) { g_vxl_alloc_head = h->next; }
  if (h->next) { h->next->prev = h->prev; }
  vxl_alloc_hdr* nh = (vxl_alloc_hdr*)realloc(h, sizeof(vxl_alloc_hdr) + sz);
  if (!nh) {
    /* Re-link old block before exiting so cleanup stays consistent */
    h->prev = NULL;
    h->next = g_vxl_alloc_head;
    if (g_vxl_alloc_head) { g_vxl_alloc_head->prev = h; }
    g_vxl_alloc_head = h;
    VXL_ALLOC_UNLOCK();
    fprintf(stderr, "VEXIL OUT OF MEMORY\n");
    exit(1);
  }
  nh->prev = NULL;
  nh->next = g_vxl_alloc_head;
  if (g_vxl_alloc_head) { g_vxl_alloc_head->prev = nh; }
  g_vxl_alloc_head = nh;
  VXL_ALLOC_UNLOCK();
  return (void*)(nh + 1);
}

"#,
    );

    // UB-free integer & IEEE-754 float helpers (no -lm required).
    out.push_str(
        r#"VXL_MAYBE_UNUSED static inline int64_t vxl_add_i64(int64_t a, int64_t b) {
  return (int64_t)((uint64_t)a + (uint64_t)b);
}
VXL_MAYBE_UNUSED static inline int64_t vxl_sub_i64(int64_t a, int64_t b) {
  return (int64_t)((uint64_t)a - (uint64_t)b);
}
VXL_MAYBE_UNUSED static inline int64_t vxl_mul_i64(int64_t a, int64_t b) {
  return (int64_t)((uint64_t)a * (uint64_t)b);
}
VXL_MAYBE_UNUSED static inline int64_t vxl_neg_i64(int64_t a) {
  return (int64_t)(0ULL - (uint64_t)a);
}
VXL_MAYBE_UNUSED static inline int64_t vxl_div_i64(int64_t a, int64_t b) {
  if (b == 0LL) { fprintf(stderr, "VEXIL DIVISION BY ZERO\n"); exit(1); }
  if (a == (-9223372036854775807LL - 1LL) && b == -1LL) {
    fprintf(stderr, "VEXIL INTEGER OVERFLOW IN DIVISION\n"); exit(1);
  }
  return a / b;
}
VXL_MAYBE_UNUSED static inline int64_t vxl_mod_i64(int64_t a, int64_t b) {
  if (b == 0LL) { fprintf(stderr, "VEXIL MODULO BY ZERO\n"); exit(1); }
  if (a == (-9223372036854775807LL - 1LL) && b == -1LL) { return 0LL; }
  return a % b;
}
VXL_MAYBE_UNUSED static inline uint64_t vxl_div_u64(uint64_t a, uint64_t b) {
  if (b == 0ULL) { fprintf(stderr, "VEXIL DIVISION BY ZERO\n"); exit(1); }
  return a / b;
}
VXL_MAYBE_UNUSED static inline uint64_t vxl_mod_u64(uint64_t a, uint64_t b) {
  if (b == 0ULL) { fprintf(stderr, "VEXIL MODULO BY ZERO\n"); exit(1); }
  return a % b;
}
VXL_MAYBE_UNUSED static inline int64_t vxl_shl_i64(int64_t a, int64_t b) {
  return (int64_t)((uint64_t)a << ((uint64_t)b & 63ULL));
}
VXL_MAYBE_UNUSED static inline int64_t vxl_shr_i64(int64_t a, int64_t b) {
  return (a >> ((uint64_t)b & 63ULL));
}
VXL_MAYBE_UNUSED static inline uint64_t vxl_shl_u64(uint64_t a, uint64_t b) {
  return (a << (b & 63ULL));
}
VXL_MAYBE_UNUSED static inline uint64_t vxl_shr_u64(uint64_t a, uint64_t b) {
  return (a >> (b & 63ULL));
}
VXL_MAYBE_UNUSED static inline double vxl_bits_to_f64(uint64_t bits) {
  double d = 0.0;
  memcpy(&d, &bits, sizeof(d));
  return d;
}
VXL_MAYBE_UNUSED static inline double vxl_fmod(double x, double y) {
  uint64_t uxi = 0ULL, uyi = 0ULL;
  memcpy(&uxi, &x, sizeof(uxi));
  memcpy(&uyi, &y, sizeof(uyi));
  int ex = (int)((uxi >> 52) & 0x7ffULL);
  int ey = (int)((uyi >> 52) & 0x7ffULL);
  uint64_t sx = uxi & (1ULL << 63);
  uint64_t ax = uxi << 1;
  uint64_t ay = uyi << 1;
  if (ay == 0ULL || x != x || y != y || ex == 0x7ff) {
    return vxl_bits_to_f64(0x7ff8000000000000ULL);
  }
  if (ax <= ay) {
    if (ax == ay) { return 0.0 * x; }
    return x;
  }
  uint64_t i;
  if (ex == 0) {
    for (i = uxi << 12; (i >> 63) == 0ULL; ex--, i <<= 1) {}
    uxi <<= (unsigned)(1 - ex);
  } else {
    uxi &= (1ULL << 52) - 1ULL;
    uxi |= 1ULL << 52;
  }
  if (ey == 0) {
    for (i = uyi << 12; (i >> 63) == 0ULL; ey--, i <<= 1) {}
    uyi <<= (unsigned)(1 - ey);
  } else {
    uyi &= (1ULL << 52) - 1ULL;
    uyi |= 1ULL << 52;
  }
  for (; ex > ey; ex--) {
    i = uxi - uyi;
    if (i < (1ULL << 63)) {
      if (i == 0ULL) { return 0.0 * x; }
      uxi = i;
    }
    uxi <<= 1;
  }
  i = uxi - uyi;
  if (i < (1ULL << 63)) {
    if (i == 0ULL) { return 0.0 * x; }
    uxi = i;
  }
  for (; (uxi >> 52) == 0ULL; uxi <<= 1, ex--) {}
  if (ex > 0) {
    uxi -= 1ULL << 52;
    uxi |= ((uint64_t)(unsigned)ex) << 52;
  } else {
    int sh = 1 - ex;
    if (sh >= 64) { uxi = 0ULL; } else { uxi >>= (unsigned)sh; }
  }
  uxi |= sx;
  return vxl_bits_to_f64(uxi);
}

"#,
    );

    // Core I/O, float/int conversion, string, clock, fs, and JSON helpers.
    out.push_str(
        r#"VXL_MAYBE_UNUSED static inline void vxl_print(int64_t v) { printf("%lld\n", (long long)v); }
VXL_MAYBE_UNUSED static inline void vxl_print_f64(double v) { printf("%.17g\n", v); }
VXL_MAYBE_UNUSED static inline void vxl_println(const char* s) { printf("%s\n", s ? s : ""); }
VXL_MAYBE_UNUSED static inline void vxl_eprintln(const char* s) { fprintf(stderr, "%s\n", s ? s : ""); }
VXL_MAYBE_UNUSED static inline void vxl_eprint_str(const char* s) { fputs(s ? s : "", stderr); }
VXL_MAYBE_UNUSED static inline void vxl_eprint_i64(int64_t v) { fprintf(stderr, "%lld", (long long)v); }
VXL_MAYBE_UNUSED static inline void vxl_eprint_f64(double v) { fprintf(stderr, "%.17g", v); }
#define vxl_eprint(x) _Generic((x), \
  const char*: vxl_eprint_str, \
  char*: vxl_eprint_str, \
  double: vxl_eprint_f64, \
  default: vxl_eprint_i64)(x)
VXL_MAYBE_UNUSED static inline void vxl_assert(bool c) { if (!c) { fprintf(stderr, "VEXIL ASSERTION FAILED\n"); exit(1); } }
VXL_MAYBE_UNUSED static inline double vxl_int_to_float(int64_t v) { return (double)v; }
VXL_MAYBE_UNUSED static inline int64_t vxl_float_to_int(double v) {
  if (v != v) { return 0LL; }
  if (v >= 9223372036854775808.0) { return INT64_MAX; }
  if (v < -9223372036854775808.0) { return (-9223372036854775807LL - 1LL); }
  return (int64_t)v;
}
VXL_MAYBE_UNUSED static inline const char* vxl_float_to_str(double v) {
  uint64_t bits = 0ULL;
  memcpy(&bits, &v, sizeof(bits));
  uint64_t abs_bits = bits & 0x7fffffffffffffffULL;
  if (abs_bits > 0x7ff0000000000000ULL) { return "nan"; }
  if (abs_bits == 0x7ff0000000000000ULL) {
    return (bits >> 63) ? "-inf" : "inf";
  }
  if (abs_bits == 0ULL) {
    return (bits >> 63) ? "-0" : "0";
  }
  char buf[64];
  int pos = 0;
  double ax = v;
  if (bits >> 63) {
    buf[pos++] = '-';
    ax = -ax;
  }
  int use_exp = 0;
  int exp10 = 0;
  if (ax >= 1e17 || ax < 1e-4) {
    use_exp = 1;
    while (ax >= 10.0 && exp10 < 400) { ax /= 10.0; exp10++; }
    while (ax < 1.0 && exp10 > -400) { ax *= 10.0; exp10--; }
  }
  uint64_t int_part = (uint64_t)ax;
  double rem = ax - (double)int_part;
  uint64_t frac = (uint64_t)(rem * 1000000000.0 + 0.5);
  if (frac >= 1000000000ULL) {
    frac -= 1000000000ULL;
    int_part += 1ULL;
    if (use_exp && int_part >= 10ULL) {
      int_part = 1ULL;
      exp10 += 1;
    }
  }
  char digits[32];
  int dlen = 0;
  if (int_part == 0ULL) {
    digits[dlen++] = '0';
  } else {
    uint64_t u = int_part;
    while (u > 0ULL) {
      digits[dlen++] = (char)('0' + (u % 10ULL));
      u /= 10ULL;
    }
  }
  for (int i = dlen - 1; i >= 0; i--) {
    buf[pos++] = digits[i];
  }
  if (frac > 0ULL) {
    char fbuf[9];
    uint64_t f = frac;
    for (int i = 8; i >= 0; i--) {
      fbuf[i] = (char)('0' + (f % 10ULL));
      f /= 10ULL;
    }
    int fend = 9;
    while (fend > 0 && fbuf[fend - 1] == '0') { fend--; }
    if (fend > 0) {
      buf[pos++] = '.';
      for (int i = 0; i < fend; i++) {
        buf[pos++] = fbuf[i];
      }
    }
  }
  if (use_exp) {
    buf[pos++] = 'e';
    if (exp10 < 0) {
      buf[pos++] = '-';
      exp10 = -exp10;
    } else {
      buf[pos++] = '+';
    }
    if (exp10 < 10) {
      buf[pos++] = '0';
      buf[pos++] = (char)('0' + exp10);
    } else {
      char ebuf[16];
      int elen = 0;
      while (exp10 > 0) {
        ebuf[elen++] = (char)('0' + (exp10 % 10));
        exp10 /= 10;
      }
      for (int i = elen - 1; i >= 0; i--) {
        buf[pos++] = ebuf[i];
      }
    }
  }
  char* out = (char*)vxl_alloc((size_t)pos + 1u);
  memcpy(out, buf, (size_t)pos);
  out[pos] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static inline int64_t vxl_str_len(const char* s) { return s ? (int64_t)strlen(s) : 0LL; }
VXL_MAYBE_UNUSED static inline const char* vxl_str_concat(const char* a, const char* b) {
  size_t la = a ? strlen(a) : 0u;
  size_t lb = b ? strlen(b) : 0u;
  if (la > SIZE_MAX - lb - 1u) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  char* out = (char*)vxl_alloc(la + lb + 1u);
  if (la > 0u) { memcpy(out, a, la); }
  if (lb > 0u) { memcpy(out + la, b, lb); }
  out[la + lb] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static inline bool vxl_str_eq(const char* a, const char* b) {
  if (a == b) { return true; }
  if (!a || !b) { return false; }
  return strcmp(a, b) == 0;
}
VXL_MAYBE_UNUSED static inline bool vxl_str_contains(const char* s, const char* sub) {
  if (!s || !sub) { return false; }
  return strstr(s, sub) != NULL;
}
VXL_MAYBE_UNUSED static inline const char* vxl_str_slice(const char* s, int64_t start, int64_t end) {
  int64_t n = s ? (int64_t)strlen(s) : 0LL;
  if (start < 0LL) { start = 0LL; }
  if (start > n) { start = n; }
  if (end < start) { end = start; }
  if (end > n) { end = n; }
  size_t len = (size_t)(end - start);
  char* out = (char*)vxl_alloc(len + 1u);
  if (len > 0u && s) { memcpy(out, s + start, len); }
  out[len] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static int g_vxl_argc = 0;
VXL_MAYBE_UNUSED static char** g_vxl_argv = NULL;
VXL_MAYBE_UNUSED static inline int64_t vxl_arg_count(void) {
  return (int64_t)g_vxl_argc;
}
VXL_MAYBE_UNUSED static inline bool vxl_is_ws(char c) {
  return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}
VXL_MAYBE_UNUSED static inline const char* vxl_str_trim(const char* s) {
  if (!s) {
    char* empty = (char*)vxl_alloc(1u);
    empty[0] = '\0';
    return empty;
  }
  const char* start = s;
  while (*start && vxl_is_ws(*start)) { start++; }
  const char* end = start + strlen(start);
  while (end > start && vxl_is_ws(end[-1])) { end--; }
  size_t len = (size_t)(end - start);
  char* out = (char*)vxl_alloc(len + 1u);
  if (len > 0u) { memcpy(out, start, len); }
  out[len] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static inline bool vxl_str_starts_with(const char* s, const char* prefix) {
  if (!s || !prefix) { return false; }
  size_t plen = strlen(prefix);
  if (plen == 0u) { return true; }
  return strncmp(s, prefix, plen) == 0;
}
VXL_MAYBE_UNUSED static inline bool vxl_str_ends_with(const char* s, const char* suffix) {
  if (!s || !suffix) { return false; }
  size_t slen = strlen(s);
  size_t suflen = strlen(suffix);
  if (suflen == 0u) { return true; }
  if (suflen > slen) { return false; }
  return memcmp(s + (slen - suflen), suffix, suflen) == 0;
}
VXL_MAYBE_UNUSED static inline const char* vxl_str_replace(const char* s, const char* from, const char* to) {
  if (!s) { s = ""; }
  if (!from) { from = ""; }
  if (!to) { to = ""; }
  size_t slen = strlen(s);
  size_t flen = strlen(from);
  size_t tlen = strlen(to);
  if (flen == 0u) {
    char* copy = (char*)vxl_alloc(slen + 1u);
    memcpy(copy, s, slen + 1u);
    return copy;
  }
  size_t count = 0u;
  const char* p = s;
  while ((p = strstr(p, from)) != NULL) {
    count += 1u;
    p += flen;
  }
  if (count == 0u) {
    char* copy = (char*)vxl_alloc(slen + 1u);
    memcpy(copy, s, slen + 1u);
    return copy;
  }
  size_t out_len = slen;
  if (tlen >= flen) {
    size_t diff = tlen - flen;
    if (diff > 0u && count > (SIZE_MAX - slen - 1u) / diff) {
      fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1);
    }
    out_len = slen + count * diff;
  } else {
    out_len = slen - count * (flen - tlen);
  }
  char* out = (char*)vxl_alloc(out_len + 1u);
  size_t pos = 0u;
  const char* cur = s;
  for (;;) {
    const char* hit = strstr(cur, from);
    if (!hit) {
      size_t rem = strlen(cur);
      if (rem > 0u) { memcpy(out + pos, cur, rem); pos += rem; }
      break;
    }
    size_t pre = (size_t)(hit - cur);
    if (pre > 0u) { memcpy(out + pos, cur, pre); pos += pre; }
    if (tlen > 0u) { memcpy(out + pos, to, tlen); pos += tlen; }
    cur = hit + flen;
  }
  out[pos] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static inline const char* vxl_int_to_str(int64_t n) {
  char* out = (char*)vxl_alloc(32u);
  snprintf(out, 32u, "%lld", (long long)n);
  return out;
}
VXL_MAYBE_UNUSED static int64_t g_vxl_clock_mock = -1LL;
VXL_MAYBE_UNUSED static inline void vxl_clock_mock_set(int64_t ms) {
  g_vxl_clock_mock = ms;
}
VXL_MAYBE_UNUSED static inline int64_t vxl_now_ms(void) {
  if (g_vxl_clock_mock >= 0LL) { return g_vxl_clock_mock; }
  struct timespec ts;
  memset(&ts, 0, sizeof(ts));
  (void)clock_gettime(CLOCK_MONOTONIC, &ts);
  return vxl_add_i64(vxl_mul_i64((int64_t)ts.tv_sec, 1000LL), (int64_t)(ts.tv_nsec / 1000000L));
}
VXL_MAYBE_UNUSED static inline double vxl_sin(double x) { return sin(x); }
VXL_MAYBE_UNUSED static inline double vxl_tan(double x) { return tan(x); }
VXL_MAYBE_UNUSED static inline double vxl_exp(double x) { return exp(x); }
VXL_MAYBE_UNUSED static inline double vxl_log(double x) { return log(x); }
VXL_MAYBE_UNUSED static inline double vxl_log10(double x) { return log10(x); }
VXL_MAYBE_UNUSED static inline double vxl_asin(double x) { return asin(x); }
VXL_MAYBE_UNUSED static inline double vxl_acos(double x) { return acos(x); }
VXL_MAYBE_UNUSED static inline double vxl_atan(double x) { return atan(x); }
VXL_MAYBE_UNUSED static inline double vxl_atan2(double y, double x) { return atan2(y, x); }
VXL_MAYBE_UNUSED static inline double vxl_hypot(double x, double y) { return hypot(x, y); }
VXL_MAYBE_UNUSED static inline double vxl_cos(double x) { return cos(x); }
VXL_MAYBE_UNUSED static inline double vxl_sqrt(double x) { return sqrt(x); }
VXL_MAYBE_UNUSED static inline double vxl_floor(double x) { return floor(x); }
VXL_MAYBE_UNUSED static inline double vxl_ceil(double x) { return ceil(x); }
VXL_MAYBE_UNUSED static inline double vxl_fabs(double x) { return fabs(x); }
VXL_MAYBE_UNUSED static inline double vxl_fmin(double a, double b) { return fmin(a, b); }
VXL_MAYBE_UNUSED static inline double vxl_fmax(double a, double b) { return fmax(a, b); }
VXL_MAYBE_UNUSED static inline double vxl_pow(double a, double b) { return pow(a, b); }

#define VXL_FS_MOCK_MAX 64u
typedef struct { int used; char* path; char* data; } vxl_fs_mock_entry;
VXL_MAYBE_UNUSED static vxl_fs_mock_entry g_vxl_fs_mocks[VXL_FS_MOCK_MAX];
VXL_MAYBE_UNUSED static inline int64_t vxl_fs_mock_register(const char* path, const char* data) {
  if (!path || path[0] == '\0') { return 0LL; }
  if (!data) { data = ""; }
  size_t pl = strlen(path) + 1u;
  size_t dl = strlen(data) + 1u;
  for (size_t i = 0u; i < VXL_FS_MOCK_MAX; ++i) {
    if (g_vxl_fs_mocks[i].used && strcmp(g_vxl_fs_mocks[i].path, path) == 0) {
      char* dc = (char*)vxl_alloc(dl);
      memcpy(dc, data, dl);
      vxl_free(g_vxl_fs_mocks[i].data);
      g_vxl_fs_mocks[i].data = dc;
      return 1LL;
    }
  }
  for (size_t i = 0u; i < VXL_FS_MOCK_MAX; ++i) {
    if (!g_vxl_fs_mocks[i].used) {
      char* pc = (char*)vxl_alloc(pl);
      char* dc = (char*)vxl_alloc(dl);
      memcpy(pc, path, pl);
      memcpy(dc, data, dl);
      g_vxl_fs_mocks[i].used = 1;
      g_vxl_fs_mocks[i].path = pc;
      g_vxl_fs_mocks[i].data = dc;
      return 1LL;
    }
  }
  return 0LL;
}

#define VXL_FB_MAX 32u
typedef struct { uint32_t* px; size_t count; } vxl_fb_slot;
VXL_MAYBE_UNUSED static vxl_fb_slot g_vxl_fbs[VXL_FB_MAX];
VXL_MAYBE_UNUSED static inline int64_t vxl_fb_alloc(int64_t w, int64_t h) {
  if (w <= 0LL || h <= 0LL) { return 0LL; }
  size_t uw = (size_t)w;
  size_t uh = (size_t)h;
  if (uw > SIZE_MAX / uh) { return 0LL; }
  size_t n = uw * uh;
  if (n > SIZE_MAX / sizeof(uint32_t)) { return 0LL; }
  for (size_t i = 0u; i < VXL_FB_MAX; ++i) {
    if (!g_vxl_fbs[i].px) {
      uint32_t* buf = (uint32_t*)vxl_calloc(n, sizeof(uint32_t));
      g_vxl_fbs[i].px = buf;
      g_vxl_fbs[i].count = n;
      return (int64_t)(i + 1u);
    }
  }
  return 0LL;
}
VXL_MAYBE_UNUSED static inline void vxl_fb_set_px(int64_t fb, int64_t idx, int64_t rgba) {
  if (fb < 1LL || (size_t)fb > VXL_FB_MAX || idx < 0LL) { return; }
  vxl_fb_slot* s = &g_vxl_fbs[(size_t)(fb - 1LL)];
  if (!s->px || (size_t)idx >= s->count) { return; }
  s->px[(size_t)idx] = (uint32_t)((uint64_t)rgba & 0xFFFFFFFFULL);
}
VXL_MAYBE_UNUSED static inline int64_t vxl_fb_get_px(int64_t fb, int64_t idx) {
  if (fb < 1LL || (size_t)fb > VXL_FB_MAX || idx < 0LL) { return 0LL; }
  vxl_fb_slot* s = &g_vxl_fbs[(size_t)(fb - 1LL)];
  if (!s->px || (size_t)idx >= s->count) { return 0LL; }
  return (int64_t)(uint64_t)s->px[(size_t)idx];
}
VXL_MAYBE_UNUSED static inline int64_t vxl_fb_write_ppm(const char* path, int64_t fb, int64_t w, int64_t h) {
  if (!path || fb < 1LL || (size_t)fb > VXL_FB_MAX || w <= 0LL || h <= 0LL) { return -1LL; }
  vxl_fb_slot* s = &g_vxl_fbs[(size_t)(fb - 1LL)];
  if (!s->px || (size_t)w > s->count / (size_t)h) { return -1LL; }
  size_t n = (size_t)w * (size_t)h;
  FILE* f = fopen(path, "wb");
  if (!f) { return -1LL; }
  int hdr = fprintf(f, "P6\n%lld %lld\n255\n", (long long)w, (long long)h);
  if (hdr < 0) { fclose(f); return -1LL; }
  unsigned char* rgb = (unsigned char*)vxl_alloc(n * 3u);
  for (size_t i = 0u; i < n; ++i) {
    uint32_t p = s->px[i];
    rgb[i * 3u + 0u] = (unsigned char)(p & 0xFFu);
    rgb[i * 3u + 1u] = (unsigned char)((p >> 8u) & 0xFFu);
    rgb[i * 3u + 2u] = (unsigned char)((p >> 16u) & 0xFFu);
  }
  size_t nw = fwrite(rgb, 1u, n * 3u, f);
  vxl_free(rgb);
  int rc = fclose(f);
  if (nw != n * 3u || rc != 0) { return -1LL; }
  return (int64_t)((size_t)hdr + nw);
}
VXL_MAYBE_UNUSED static inline bool vxl_fs_exists(const char* path) {
  if (!path) { return false; }
  FILE* f = fopen(path, "rb");
  if (!f) { return false; }
  fclose(f);
  return true;
}
VXL_MAYBE_UNUSED static inline const char* vxl_json_escape(const char* s) {
  if (!s) {
    char* empty = (char*)vxl_alloc(1u);
    empty[0] = '\0';
    return empty;
  }
  size_t cap = 0u;
  for (const unsigned char* p = (const unsigned char*)s; *p; p++) {
    unsigned char c = *p;
    size_t add = (c == '"' || c == '\\' || c == '\n' || c == '\r' || c == '\t' || c == '\b' || c == '\f') ? 2u : ((c < 0x20u) ? 6u : 1u);
    if (cap > SIZE_MAX - add - 1u) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
    cap += add;
  }
  char* out = (char*)vxl_alloc(cap + 1u);
  size_t j = 0u;
  for (const unsigned char* p = (const unsigned char*)s; *p; p++) {
    unsigned char c = *p;
    if (c == '"') { out[j++] = '\\'; out[j++] = '"'; }
    else if (c == '\\') { out[j++] = '\\'; out[j++] = '\\'; }
    else if (c == '\n') { out[j++] = '\\'; out[j++] = 'n'; }
    else if (c == '\r') { out[j++] = '\\'; out[j++] = 'r'; }
    else if (c == '\t') { out[j++] = '\\'; out[j++] = 't'; }
    else if (c == '\b') { out[j++] = '\\'; out[j++] = 'b'; }
    else if (c == '\f') { out[j++] = '\\'; out[j++] = 'f'; }
    else if (c < 0x20u) { snprintf(out + j, 7u, "\\u%04x", (unsigned int)c); j += 6u; }
    else { out[j++] = (char)c; }
  }
  out[j] = '\0';
  return out;
}
VXL_MAYBE_UNUSED static inline const char* vxl_json_kv_str(const char* k, const char* v) {
  const char* ek = vxl_json_escape(k);
  const char* ev = vxl_json_escape(v);
  size_t lk = strlen(ek);
  size_t lv = strlen(ev);
  if (lk > SIZE_MAX - lv - 6u) { vxl_free((void*)ek); vxl_free((void*)ev); fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  char* out = (char*)vxl_alloc(lk + lv + 6u);
  snprintf(out, lk + lv + 6u, "\"%s\":\"%s\"", ek, ev);
  vxl_free((void*)ek);
  vxl_free((void*)ev);
  return out;
}
VXL_MAYBE_UNUSED static inline const char* vxl_json_kv_int(const char* k, int64_t v) {
  const char* ek = vxl_json_escape(k);
  size_t lk = strlen(ek);
  if (lk > SIZE_MAX - 36u) { vxl_free((void*)ek); fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
  char* out = (char*)vxl_alloc(lk + 36u);
  snprintf(out, lk + 36u, "\"%s\":%lld", ek, (long long)v);
  vxl_free((void*)ek);
  return out;
}

"#,
    );

    // 1. Emit unit-only enums
    for e in &m.enums {
        if !e.has_payloads() {
            out.push_str(&format!("typedef enum vxl_{} {{\n", e.name));
            for (idx, v) in e.variants.iter().enumerate() {
                let comma = if idx + 1 < e.variants.len() { "," } else { "" };
                out.push_str(&format!("  vxl_{}_{} = {}{}\n", e.name, v, idx, comma));
            }
            out.push_str(&format!("}} vxl_{};\n\n", e.name));
        }
    }

    // 2. Unified topological emission of structs, payload enums, and generic instantiations
    let generic_map: HashMap<String, GenericInst> = generics.iter().map(|g| (g.key(), g.clone())).collect();
    let mut emitted_types: HashSet<String> = HashSet::new();
    let mut visiting_types: HashSet<String> = HashSet::new();
    for inst in &generics {
        emit_generic_topo(inst, &ctx, &generic_map, &mut emitted_types, &mut visiting_types, &mut out);
    }
    for s in &m.structs {
        emit_struct_topo(s, &ctx, &generic_map, &mut emitted_types, &mut visiting_types, &mut out);
    }
    for e in &m.enums {
        if e.has_payloads() {
            emit_enum_topo(e, &ctx, &generic_map, &mut emitted_types, &mut visiting_types, &mut out);
        }
    }

    // 3. Builtin list_int / fs / http helpers
    if seen_generics.contains("vxl_list_int") {
        out.push_str("VXL_MAYBE_UNUSED static inline int64_t vxl_list_sum(vxl_list_int xs) {\n  if (xs.len <= 0LL || !xs.data) { return 0LL; }\n  int64_t total = 0LL;\n  for (int64_t i = 0LL; i < xs.len; i++) { total = vxl_add_i64(total, xs.data[i]); }\n  return total;\n}\n\n");
    }
    if seen_generics.contains("vxl_list_int") && seen_generics.contains("vxl_opt_int") {
        out.push_str("VXL_MAYBE_UNUSED static inline vxl_opt_int vxl_list_min(vxl_list_int xs) {\n  if (xs.len <= 0LL || !xs.data) { return (vxl_opt_int){ .is_some = 0 }; }\n  int64_t m = xs.data[0];\n  for (int64_t i = 1LL; i < xs.len; i++) { if (xs.data[i] < m) { m = xs.data[i]; } }\n  return (vxl_opt_int){ .is_some = 1, .val = m };\n}\n");
        out.push_str("VXL_MAYBE_UNUSED static inline vxl_opt_int vxl_list_max(vxl_list_int xs) {\n  if (xs.len <= 0LL || !xs.data) { return (vxl_opt_int){ .is_some = 0 }; }\n  int64_t m = xs.data[0];\n  for (int64_t i = 1LL; i < xs.len; i++) { if (xs.data[i] > m) { m = xs.data[i]; } }\n  return (vxl_opt_int){ .is_some = 1, .val = m };\n}\n\n");
    }
    if seen_generics.contains("vxl_list_float") {
        out.push_str("VXL_MAYBE_UNUSED static inline double vxl_list_sum_float(vxl_list_float xs) {\n  if (xs.len <= 0LL || !xs.data) { return 0.0; }\n  double total = 0.0;\n  for (int64_t i = 0LL; i < xs.len; i++) { total += xs.data[i]; }\n  return total;\n}\n\n");
    }
    if seen_generics.contains("vxl_list_float") && seen_generics.contains("vxl_opt_float") {
        out.push_str("VXL_MAYBE_UNUSED static inline vxl_opt_float vxl_list_min_float(vxl_list_float xs) {\n  if (xs.len <= 0LL || !xs.data) { return (vxl_opt_float){ .is_some = 0 }; }\n  double m = xs.data[0];\n  for (int64_t i = 1LL; i < xs.len; i++) { if (xs.data[i] < m) { m = xs.data[i]; } }\n  return (vxl_opt_float){ .is_some = 1, .val = m };\n}\n");
        out.push_str("VXL_MAYBE_UNUSED static inline vxl_opt_float vxl_list_max_float(vxl_list_float xs) {\n  if (xs.len <= 0LL || !xs.data) { return (vxl_opt_float){ .is_some = 0 }; }\n  double m = xs.data[0];\n  for (int64_t i = 1LL; i < xs.len; i++) { if (xs.data[i] > m) { m = xs.data[i]; } }\n  return (vxl_opt_float){ .is_some = 1, .val = m };\n}\n\n");
    }
    if uses_http || seen_generics.contains("vxl_res_str_str") {
        if uses_concurrency {
            out.push_str(
                r#"static pthread_mutex_t g_vxl_http_mu = PTHREAD_MUTEX_INITIALIZER;
#define VXL_HTTP_LOCK() pthread_mutex_lock(&g_vxl_http_mu)
#define VXL_HTTP_UNLOCK() pthread_mutex_unlock(&g_vxl_http_mu)
"#,
            );
        } else {
            out.push_str(
                r#"#define VXL_HTTP_LOCK() ((void)0)
#define VXL_HTTP_UNLOCK() ((void)0)
"#,
            );
        }
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline vxl_res_str_str vxl_fs_read(const char* path) {
  if (!path) { return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: null path" }; }
  for (size_t i = 0u; i < VXL_FS_MOCK_MAX; ++i) {
    if (g_vxl_fs_mocks[i].used && strcmp(g_vxl_fs_mocks[i].path, path) == 0) {
      size_t dl = strlen(g_vxl_fs_mocks[i].data) + 1u;
      char* copy = (char*)vxl_alloc(dl);
      memcpy(copy, g_vxl_fs_mocks[i].data, dl);
      return (vxl_res_str_str){ .is_ok = 1, .ok = copy };
    }
  }
  FILE* f = fopen(path, "rb");
  if (!f) { return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: failed to open file" }; }
  if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: fseek failed" }; }
  long sz = ftell(f);
  if (sz < 0L) { fclose(f); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: ftell failed" }; }
  unsigned long usz = (unsigned long)sz;
  if (usz > (unsigned long)(SIZE_MAX - 1u)) { fclose(f); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: file too large" }; }
  rewind(f);
  char* buf = (char*)vxl_alloc((size_t)sz + 1u);
  size_t nread = (sz > 0L) ? fread(buf, 1u, (size_t)sz, f) : 0u;
  int read_err = ferror(f);
  fclose(f);
  if (read_err) { vxl_free(buf); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: read error" }; }
  buf[nread] = '\0';
  return (vxl_res_str_str){ .is_ok = 1, .ok = buf };
}

#define VXL_HTTP_MOCK_MAX 64u
#define VXL_HTTP_MAX_RESP_BYTES (4u * 1024u * 1024u)
typedef struct { int used; char* url; char* body; } vxl_http_mock_entry;
VXL_MAYBE_UNUSED static vxl_http_mock_entry g_vxl_http_mocks[VXL_HTTP_MOCK_MAX];

VXL_MAYBE_UNUSED static inline char* vxl_strdup_net(const char* s) {
  if (!s) { s = ""; }
  size_t len = strlen(s);
  char* copy = (char*)vxl_alloc(len + 1u);
  memcpy(copy, s, len + 1u);
  return copy;
}

VXL_MAYBE_UNUSED static inline int64_t vxl_http_mock_register(const char* url, const char* body) {
  if (!url || url[0] == '\0') { return 0LL; }
  if (!body) { body = ""; }
  VXL_HTTP_LOCK();
  for (size_t i = 0u; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (g_vxl_http_mocks[i].used && strcmp(g_vxl_http_mocks[i].url, url) == 0) {
      char* bc = vxl_strdup_net(body);
      vxl_free(g_vxl_http_mocks[i].body);
      g_vxl_http_mocks[i].body = bc;
      VXL_HTTP_UNLOCK();
      return 1LL;
    }
  }
  for (size_t i = 0u; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (!g_vxl_http_mocks[i].used) {
      char* uc = vxl_strdup_net(url);
      char* bc = vxl_strdup_net(body);
      g_vxl_http_mocks[i].used = 1;
      g_vxl_http_mocks[i].url = uc;
      g_vxl_http_mocks[i].body = bc;
      VXL_HTTP_UNLOCK();
      return 1LL;
    }
  }
  VXL_HTTP_UNLOCK();
  return 0LL;
}

VXL_MAYBE_UNUSED static inline int vxl_http_mock_lookup(const char* url, vxl_res_str_str* out) {
  if (!url || !out) { return 0; }
  VXL_HTTP_LOCK();
  for (size_t i = 0u; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (g_vxl_http_mocks[i].used && strcmp(g_vxl_http_mocks[i].url, url) == 0) {
      const char* b = g_vxl_http_mocks[i].body;
      if (strncmp(b, "__ERR__:", 8u) == 0) {
        char* ec = vxl_strdup_net(b + 8u);
        *out = (vxl_res_str_str){ .is_ok = 0, .err = ec };
      } else {
        char* oc = vxl_strdup_net(b);
        *out = (vxl_res_str_str){ .is_ok = 1, .ok = oc };
      }
      VXL_HTTP_UNLOCK();
      return 1;
    }
  }
  VXL_HTTP_UNLOCK();
  return 0;
}

VXL_MAYBE_UNUSED static inline int64_t vxl_http_status(const char* resp) {
  if (!resp || resp[0] == '\0') { return 0LL; }
  if (strncmp(resp, "HTTP/", 5u) == 0) {
    const char* p = strchr(resp, ' ');
    if (!p) { return 0LL; }
    while (*p == ' ') { ++p; }
    int64_t code = 0LL;
    int digits = 0;
    while (*p >= '0' && *p <= '9' && digits < 3) {
      code = code * 10LL + (int64_t)(*p - '0');
      ++p; ++digits;
    }
    return (digits == 3) ? code : 0LL;
  }
  if (strncmp(resp, "__ERR__:", 8u) == 0) { return 500LL; }
  return 200LL;
}

VXL_MAYBE_UNUSED static inline vxl_res_str_str vxl_http_request_posix(const char* method, const char* url, const char* body) {
  if (!url || strncmp(url, "http://", 7u) != 0) {
    return (vxl_res_str_str){ .is_ok = 0, .err = "invalid or unsupported URL (use http:// or http_mock_register)" };
  }
  const char* rest = url + 7u;
  const char* slash = strchr(rest, '/');
  size_t auth_len = slash ? (size_t)(slash - rest) : strlen(rest);
  if (auth_len == 0u || auth_len >= 250u) {
    return (vxl_res_str_str){ .is_ok = 0, .err = "invalid host" };
  }
  char host[256];
  char port[16];
  const char* colon = (const char*)memchr(rest, ':', auth_len);
  if (colon) {
    size_t hl = (size_t)(colon - rest);
    size_t pl = auth_len - hl - 1u;
    if (hl == 0u || pl == 0u || pl >= sizeof(port)) { return (vxl_res_str_str){ .is_ok = 0, .err = "invalid host:port" }; }
    memcpy(host, rest, hl); host[hl] = '\0';
    memcpy(port, colon + 1, pl); port[pl] = '\0';
  } else {
    memcpy(host, rest, auth_len); host[auth_len] = '\0';
    strcpy(port, "80");
  }
  const char* path = slash ? slash : "/";
  struct addrinfo hints;
  memset(&hints, 0, sizeof(hints));
  hints.ai_family = AF_UNSPEC;
  hints.ai_socktype = SOCK_STREAM;
  struct addrinfo* res = NULL;
  if (getaddrinfo(host, port, &hints, &res) != 0 || !res) {
    return (vxl_res_str_str){ .is_ok = 0, .err = "DNS resolution failed" };
  }
  int fd = -1;
  for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
    fd = socket(rp->ai_family, rp->ai_socktype, rp->ai_protocol);
    if (fd < 0) { continue; }
    struct timeval tv; tv.tv_sec = 5; tv.tv_usec = 0;
    (void)setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    (void)setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    if (connect(fd, rp->ai_addr, rp->ai_addrlen) == 0) { break; }
    close(fd); fd = -1;
  }
  freeaddrinfo(res);
  if (fd < 0) { return (vxl_res_str_str){ .is_ok = 0, .err = "TCP connect failed" }; }
  size_t blen = body ? strlen(body) : 0u;
  size_t rcap = 512u + strlen(host) + strlen(port) + strlen(path) + blen;
  char* rbuf = (char*)vxl_alloc(rcap);
  int rlen = body
    ? snprintf(rbuf, rcap, "%s %s HTTP/1.1\r\nHost: %s:%s\r\nContent-Type: application/json\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s", method, path, host, port, blen, body)
    : snprintf(rbuf, rcap, "%s %s HTTP/1.1\r\nHost: %s:%s\r\nConnection: close\r\n\r\n", method, path, host, port);
  if (rlen <= 0 || (size_t)rlen >= rcap) {
    vxl_free(rbuf); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "HTTP request format error" };
  }
  size_t sent = 0u;
  while (sent < (size_t)rlen) {
    ssize_t wn = send(fd, rbuf + sent, (size_t)rlen - sent, 0);
    if (wn < 0) {
      if (errno == EINTR) { continue; }
      vxl_free(rbuf); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "TCP send failed" };
    }
    if (wn == 0) { vxl_free(rbuf); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "TCP send closed" }; }
    sent += (size_t)wn;
  }
  vxl_free(rbuf);
  size_t cap = 4096u, len = 0u;
  char* resp = (char*)vxl_alloc(cap);
  for (;;) {
    if (len + 1024u >= cap) {
      size_t ncap = cap * 2u;
      if (ncap > VXL_HTTP_MAX_RESP_BYTES) { vxl_free(resp); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "response too large" }; }
      resp = (char*)vxl_realloc(resp, ncap);
      cap = ncap;
    }
    ssize_t n = recv(fd, resp + len, cap - len - 1u, 0);
    if (n < 0) { if (errno == EINTR) { continue; } vxl_free(resp); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "TCP recv failed" }; }
    if (n == 0) { break; }
    len += (size_t)n;
  }
  close(fd);
  resp[len] = '\0';
  return (vxl_res_str_str){ .is_ok = 1, .ok = resp };
}

VXL_MAYBE_UNUSED static inline vxl_res_str_str vxl_http_get(const char* url) {
  vxl_res_str_str mocked = {0};
  if (vxl_http_mock_lookup(url, &mocked)) { return mocked; }
  return vxl_http_request_posix("GET", url, NULL);
}

VXL_MAYBE_UNUSED static inline vxl_res_str_str vxl_http_post(const char* url, const char* body) {
  vxl_res_str_str mocked = {0};
  if (vxl_http_mock_lookup(url, &mocked)) { return mocked; }
  return vxl_http_request_posix("POST", url, body ? body : "");
}

"#,
        );
    }
    if emitted_types.contains("vxl_opt_str") {
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline vxl_opt_str vxl_arg_get(int64_t idx) {
  if (idx < 0LL || idx >= (int64_t)g_vxl_argc || !g_vxl_argv || !g_vxl_argv[idx]) {
    return (vxl_opt_str){ .is_some = 0 };
  }
  return (vxl_opt_str){ .is_some = 1, .val = g_vxl_argv[idx] };
}
VXL_MAYBE_UNUSED static inline vxl_opt_str vxl_env_get(const char* key) {
  if (!key || key[0] == '\0') { return (vxl_opt_str){ .is_some = 0 }; }
  const char* val = getenv(key);
  if (!val) { return (vxl_opt_str){ .is_some = 0 }; }
  return (vxl_opt_str){ .is_some = 1, .val = val };
}
VXL_MAYBE_UNUSED static inline vxl_opt_str vxl_read_line(void) {
  size_t cap = 128u;
  size_t len = 0u;
  char* buf = (char*)vxl_alloc(cap);
  int ch = 0;
  int got_any = 0;
  while ((ch = fgetc(stdin)) != EOF) {
    got_any = 1;
    if (ch == '\n') { break; }
    if (len + 1u >= cap) {
      if (cap > SIZE_MAX / 2u) { vxl_free(buf); fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
      cap *= 2u;
      buf = (char*)vxl_realloc(buf, cap);
    }
    buf[len++] = (char)ch;
  }
  if (!got_any) {
    vxl_free(buf);
    return (vxl_opt_str){ .is_some = 0 };
  }
  if (len > 0u && buf[len - 1u] == '\r') {
    len -= 1u;
  }
  buf[len] = '\0';
  return (vxl_opt_str){ .is_some = 1, .val = buf };
}

"#,
        );
    }
    if emitted_types.contains("vxl_list_str") {
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline vxl_list_str vxl_str_split(const char* s, const char* delim) {
  if (!s) { s = ""; }
  if (!delim) { delim = ""; }
  size_t slen = strlen(s);
  size_t dlen = strlen(delim);
  if (dlen == 0u) {
    if (slen == 0u) {
      return (vxl_list_str){ .data = NULL, .len = 0LL };
    }
    const char** arr = (const char**)vxl_list_alloc_buf(1u, sizeof(const char*), 1u);
    char* copy = (char*)vxl_alloc(slen + 1u);
    memcpy(copy, s, slen + 1u);
    arr[0] = copy;
    return (vxl_list_str){ .data = arr, .len = 1LL };
  }
  int64_t count = 1LL;
  const char* p = s;
  while ((p = strstr(p, delim)) != NULL) {
    count += 1LL;
    p += dlen;
  }
  const char** arr = (const char**)vxl_list_alloc_buf((size_t)count, sizeof(const char*), (size_t)count);
  int64_t idx = 0LL;
  const char* start = s;
  while (idx < count) {
    const char* hit = strstr(start, delim);
    size_t part_len = hit ? (size_t)(hit - start) : strlen(start);
    char* part = (char*)vxl_alloc(part_len + 1u);
    if (part_len > 0u) { memcpy(part, start, part_len); }
    part[part_len] = '\0';
    arr[idx++] = part;
    if (!hit) { break; }
    start = hit + dlen;
  }
  return (vxl_list_str){ .data = arr, .len = count };
}
VXL_MAYBE_UNUSED static inline const char* vxl_str_join(vxl_list_str parts, const char* sep) {
  if (parts.len <= 0LL || !parts.data) {
    char* empty = (char*)vxl_alloc(1u);
    empty[0] = '\0';
    return empty;
  }
  if (!sep) { sep = ""; }
  size_t sep_len = strlen(sep);
  size_t total = 0u;
  for (int64_t i = 0LL; i < parts.len; i++) {
    const char* item = parts.data[i] ? parts.data[i] : "";
    size_t ilen = strlen(item);
    if (total > SIZE_MAX - ilen - 1u) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
    total += ilen;
    if (i + 1LL < parts.len) {
      if (total > SIZE_MAX - sep_len - 1u) { fprintf(stderr, "VEXIL OUT OF MEMORY\n"); exit(1); }
      total += sep_len;
    }
  }
  char* out = (char*)vxl_alloc(total + 1u);
  size_t pos = 0u;
  for (int64_t i = 0LL; i < parts.len; i++) {
    const char* item = parts.data[i] ? parts.data[i] : "";
    size_t ilen = strlen(item);
    if (ilen > 0u) { memcpy(out + pos, item, ilen); pos += ilen; }
    if (i + 1LL < parts.len && sep_len > 0u) { memcpy(out + pos, sep, sep_len); pos += sep_len; }
  }
  out[pos] = '\0';
  return out;
}

"#,
        );
    }
    if emitted_types.contains("vxl_list_int") {
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline int64_t vxl_fs_write_bytes(const char* path, vxl_list_int bytes) {
  if (!path) { return -1LL; }
  FILE* f = fopen(path, "wb");
  if (!f) { return -1LL; }
  size_t n = (bytes.len > 0LL && bytes.data) ? (size_t)bytes.len : 0u;
  if (n > 0u) {
    unsigned char* raw = (unsigned char*)vxl_alloc(n);
    for (size_t i = 0u; i < n; ++i) {
      raw[i] = (unsigned char)((uint64_t)bytes.data[i] & 0xFFu);
    }
    size_t nw = fwrite(raw, 1u, n, f);
    vxl_free(raw);
    if (nw != n) { fclose(f); return -1LL; }
  }
  if (fclose(f) != 0) { return -1LL; }
  return (int64_t)n;
}
"#,
        );
    }
    if emitted_types.contains("vxl_res_int_str") {
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline vxl_res_int_str vxl_fs_write(const char* path, const char* content) {
  if (!path) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: null path" }; }
  FILE* f = fopen(path, "wb");
  if (!f) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: failed to open file" }; }
  size_t len = content ? strlen(content) : 0u;
  size_t nwritten = (len > 0u) ? fwrite(content, 1u, len, f) : 0u;
  int rc = fclose(f);
  if (nwritten != len || rc != 0) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: write failed" }; }
  return (vxl_res_int_str){ .is_ok = 1, .ok = (int64_t)nwritten };
}
VXL_MAYBE_UNUSED static inline vxl_res_int_str vxl_fs_append(const char* path, const char* data) {
  if (!path) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_append failed" }; }
  FILE* f = fopen(path, "ab");
  if (!f) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_append failed" }; }
  size_t len = data ? strlen(data) : 0u;
  size_t nwritten = (len > 0u) ? fwrite(data, 1u, len, f) : 0u;
  int rc = fclose(f);
  if (nwritten != len || rc != 0) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_append failed" }; }
  return (vxl_res_int_str){ .is_ok = 1, .ok = (int64_t)nwritten };
}
VXL_MAYBE_UNUSED static inline vxl_res_int_str vxl_str_to_int(const char* s) {
  if (!s) { return (vxl_res_int_str){ .is_ok = 0, .err = "str_to_int: invalid integer" }; }
  const char* p = s;
  while (*p && vxl_is_ws(*p)) { p++; }
  if (*p == '\0') { return (vxl_res_int_str){ .is_ok = 0, .err = "str_to_int: empty string" }; }
  const char* check = p;
  if (*check == '+' || *check == '-') { check++; }
  if (*check < '0' || *check > '9') {
    return (vxl_res_int_str){ .is_ok = 0, .err = "str_to_int: invalid integer" };
  }
  errno = 0;
  char* end = NULL;
  long long val = strtoll(p, &end, 10);
  if (end == p || errno == ERANGE) {
    return (vxl_res_int_str){ .is_ok = 0, .err = "str_to_int: integer out of range" };
  }
  while (*end && vxl_is_ws(*end)) { end++; }
  if (*end != '\0') {
    return (vxl_res_int_str){ .is_ok = 0, .err = "str_to_int: trailing characters" };
  }
  return (vxl_res_int_str){ .is_ok = 1, .ok = (int64_t)val };
}

"#,
        );
    }
    if emitted_types.contains("vxl_res_float_str") {
        out.push_str(
            r#"VXL_MAYBE_UNUSED static inline vxl_res_float_str vxl_str_to_float(const char* s) {
  if (!s) { return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: invalid float" }; }
  const char* p = s;
  while (*p && vxl_is_ws(*p)) { p++; }
  if (*p == '\0') { return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: empty string" }; }
  const char* check = p;
  if (*check == '+' || *check == '-') { check++; }
  if (!((*check >= '0' && *check <= '9') || *check == '.')) {
    return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: invalid float" };
  }
  if (*check == '0' && (check[1] == 'x' || check[1] == 'X')) {
    return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: hex float not supported" };
  }
  errno = 0;
  char* end = NULL;
  double val = strtod(p, &end);
  if (end == p) {
    return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: invalid float" };
  }
  uint64_t bits = 0ULL;
  memcpy(&bits, &val, sizeof(bits));
  if ((bits & 0x7ff0000000000000ULL) == 0x7ff0000000000000ULL) {
    return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: non-finite or overflow" };
  }
  while (*end && vxl_is_ws(*end)) { end++; }
  if (*end != '\0') {
    return (vxl_res_float_str){ .is_ok = 0, .err = "str_to_float: trailing characters" };
  }
  return (vxl_res_float_str){ .is_ok = 1, .ok = val };
}

"#,
        );
    }
    // Generic list_pop and map_keys helpers (emitted once all generic typedefs exist)
    for inst in &generics {
        match inst {
            GenericInst::List(elem_ty) => {
                let m = c_mangle(elem_ty);
                let opt_name = format!("vxl_opt_{}", m);
                if emitted_types.contains(&opt_name) {
                    let lname = format!("vxl_list_{}", m);
                    out.push_str(&format!(
                        "VXL_MAYBE_UNUSED static inline {opt} {lname}_pop({lname}* xs) {{\n  if (!xs || xs->len <= 0LL || !xs->data) {{ return ({opt}){{ .is_some = 0 }}; }}\n  xs->len -= 1LL;\n  return ({opt}){{ .is_some = 1, .val = xs->data[xs->len] }};\n}}\n",
                        opt = opt_name,
                        lname = lname
                    ));
                    out.push_str(&format!(
                        "VXL_MAYBE_UNUSED static inline {opt} {lname}_pop_val({lname} xs) {{\n  return {lname}_pop(&xs);\n}}\n\n",
                        opt = opt_name,
                        lname = lname
                    ));
                }
            }
            GenericInst::Map(k_ty, v_ty) => {
                let km = c_mangle(k_ty);
                let list_k = format!("vxl_list_{}", km);
                if emitted_types.contains(&list_k) {
                    let vm = c_mangle(v_ty);
                    let mname = format!("vxl_map_{}_{}", km, vm);
                    let k_ct = c_storage_type(k_ty);
                    out.push_str(&format!(
                        "VXL_MAYBE_UNUSED static inline {lk} {mname}_keys({mname} m) {{\n  if (!m.inner || m.inner->len <= 0LL) {{ return ({lk}){{ .data = NULL, .len = 0LL }}; }}\n  int64_t n = m.inner->len;\n  {k_ct}* buf = ({k_ct}*)vxl_list_alloc_buf((size_t)n, sizeof({k_ct}), (size_t)n);\n  for (int64_t i = 0LL; i < n; i++) {{ buf[i] = m.inner->entries[i].key; }}\n  return ({lk}){{ .data = buf, .len = n }};\n}}\n\n",
                        lk = list_k,
                        mname = mname,
                        k_ct = k_ct
                    ));
                }
            }
            _ => {}
        }
    }

    let dec_map: HashMap<&str, &OptDecision> = decisions.iter().map(|d| (d.fn_name.as_str(), d)).collect();

    // 4. Forward declarations
    for f in &m.functions {
        if f.name == "main" {
            continue;
        }
        let params = emit_params(&f.params);
        let inline_kw = if dec_map.get(f.name.as_str()).map(|d| d.inline_hint).unwrap_or(false) {
            "VXL_MAYBE_UNUSED VXL_INLINE "
        } else {
            "VXL_MAYBE_UNUSED static "
        };
        out.push_str(&format!("{}{} {}({});\n", inline_kw, c_type(&f.ret_ty), c_fn_name(&f.name), params));
    }
    out.push('\n');

    // 4b. Typed pthread spawn trampolines for `spawn_task(worker, arg)`
    for w in &spawned_workers {
        if let (Some(ret_ty), Some(ptys)) = (ctx.fn_ret_types.get(w), ctx.fn_param_types.get(w)) {
            if let Some(arg_ty) = ptys.first() {
                let arg_ct = c_storage_type(arg_ty);
                let ret_m = c_mangle(ret_ty);
                let tname = format!("vxl_task_{}", ret_m);
                out.push_str(&format!(
                    "typedef struct vxl_spawn_ctx_{w} {{ {act} arg; {t}_state* state; }} vxl_spawn_ctx_{w};\n",
                    w = w,
                    act = arg_ct,
                    t = tname
                ));
                if matches!(ret_ty, TypeExpr::Void) {
                    out.push_str(&format!(
                        "VXL_MAYBE_UNUSED static void* vxl_spawn_trampoline_{w}(void* raw) {{\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)raw;\n  {cfn}(ctx->arg);\n  vxl_free(ctx);\n  return NULL;\n}}\n",
                        w = w,
                        cfn = c_fn_name(w)
                    ));
                } else {
                    out.push_str(&format!(
                        "VXL_MAYBE_UNUSED static void* vxl_spawn_trampoline_{w}(void* raw) {{\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)raw;\n  ctx->state->result = {cfn}(ctx->arg);\n  vxl_free(ctx);\n  return NULL;\n}}\n",
                        w = w,
                        cfn = c_fn_name(w)
                    ));
                }
                out.push_str(&format!(
                    "VXL_MAYBE_UNUSED static inline {t} vxl_spawn_{w}({act} arg) {{\n  {t}_state* st = ({t}_state*)vxl_calloc(1u, sizeof({t}_state));\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)vxl_alloc(sizeof(vxl_spawn_ctx_{w}));\n  ctx->arg = arg;\n  ctx->state = st;\n  if (pthread_create(&st->tid, NULL, vxl_spawn_trampoline_{w}, ctx) != 0) {{ vxl_free(ctx); fprintf(stderr, \"VEXIL SPAWN FAILED\\n\"); exit(1); }}\n  return ({t}){{ .state = st }};\n}}\n\n",
                    t = tname,
                    w = w,
                    act = arg_ct
                ));
            }
        }
    }

    // 5. Function definitions
    for f in &m.functions {
        let is_main = f.name == "main";
        let params = emit_params(&f.params);
        if is_main && test_mode {
            continue;
        }
        if is_main {
            out.push_str("int main(int argc, char** argv) {\n  g_vxl_argc = argc;\n  g_vxl_argv = argv;\n");
        } else {
            let inline_kw = if dec_map.get(f.name.as_str()).map(|d| d.inline_hint).unwrap_or(false) {
                "VXL_MAYBE_UNUSED VXL_INLINE "
            } else {
                "VXL_MAYBE_UNUSED static "
            };
            out.push_str(&format!("{}{} {}({}) {{\n", inline_kw, c_type(&f.ret_ty), c_fn_name(&f.name), params));
        }
        let mut vars: HashMap<String, TypeExpr> = HashMap::new();
        for p in &f.params {
            vars.insert(p.name.clone(), p.ty.clone());
        }
        let mut tmp_id = 0usize;
        // Emit pre-condition runtime guards
        for pre in &f.pre_conds {
            let pre_c = emit_expr_with_tries(pre, None, &f.ret_ty, "  ", &mut tmp_id, &ctx, &vars, &mut out);
            out.push_str(&format!("  vxl_assert({});\n", pre_c));
        }
        emit_stmts(&f.body, &f.ret_ty, is_main, 1, &mut tmp_id, &ctx, &mut vars, &mut out);
        if is_main && !matches!(f.body.last(), Some(Stmt::Return { .. })) {
            out.push_str("  return 0;\n");
        }
        out.push_str("}\n\n");
    }

    if test_mode {
        out.push_str("int main(int argc, char** argv) {\n  g_vxl_argc = argc;\n  g_vxl_argv = argv;\n");
        for (idx, t) in m.tests.iter().enumerate() {
            let safe_comment = t.name.replace("*/", "* /");
            let safe_name = c_escape_string(&t.name);
            out.push_str(&format!("  {{ /* test {} */\n", safe_comment));
            let mut tmp_id = 0usize;
            let mut vars: HashMap<String, TypeExpr> = HashMap::new();
            emit_stmts(&t.body, &TypeExpr::Void, false, 2, &mut tmp_id, &ctx, &mut vars, &mut out);
            out.push_str(&format!(
                "    printf(\"[PASS] test %zu: %s\\n\", (size_t){}, \"{}\");\n  }}\n",
                idx + 1,
                safe_name
            ));
        }
        out.push_str(&format!(
            "  printf(\"All %zu Vexil tests passed.\\n\", (size_t){});\n  return 0;\n}}\n",
            m.tests.len()
        ));
    }

    out
}

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        if trimmed.len() >= 2 && trimmed.starts_with('(') && trimmed.ends_with(')') {
            let mut depth = 0i32;
            let mut in_str = false;
            let mut escape = false;
            let mut wraps_all = true;
            for (idx, ch) in trimmed.char_indices() {
                if in_str {
                    if escape {
                        escape = false;
                    } else if ch == '\\' {
                        escape = true;
                    } else if ch == '"' {
                        in_str = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_str = true,
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 && idx + 1 < trimmed.len() {
                            wraps_all = false;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if wraps_all && depth == 0 {
                s = &trimmed[1..trimmed.len() - 1];
                continue;
            }
        }
        return trimmed;
    }
}

fn emit_params(params: &[Param]) -> String {
    if params.is_empty() {
        return "void".into();
    }
    params
        .iter()
        .map(|p| format!("VXL_MAYBE_UNUSED {} {}", c_storage_type(&p.ty), c_var_name(&p.name)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn emit_stmts(
    stmts: &[Stmt],
    ret_ty: &TypeExpr,
    is_main: bool,
    depth: usize,
    tmp_id: &mut usize,
    ctx: &CodegenCtx,
    vars: &mut HashMap<String, TypeExpr>,
    out: &mut String,
) {
    for (idx, st) in stmts.iter().enumerate() {
        emit_stmt(st, &stmts[idx + 1..], ret_ty, is_main, depth, tmp_id, ctx, vars, out);
    }
}

fn emit_stmt(
    st: &Stmt,
    rest: &[Stmt],
    ret_ty: &TypeExpr,
    is_main: bool,
    depth: usize,
    tmp_id: &mut usize,
    ctx: &CodegenCtx,
    vars: &mut HashMap<String, TypeExpr>,
    out: &mut String,
) {
    let ind = "  ".repeat(depth);
    match st {
        Stmt::Let { name, ty, value, .. } => {
            let resolved_ty = if let Some(t) = ty {
                Some(t.clone())
            } else if matches!(&value.kind, ExprKind::Call { callee, .. } if callee == "map_new") {
                ctx.infer_unannotated_map_ty(name, rest, vars)
                    .or_else(|| Some(TypeExpr::Named("Map".into(), vec![TypeExpr::Int, TypeExpr::Int])))
            } else {
                ctx.infer_expr_ty(value, vars)
            };
            let val_code = emit_expr_with_tries(value, resolved_ty.as_ref(), ret_ty, &ind, tmp_id, ctx, vars, out);
            if matches!(resolved_ty, Some(TypeExpr::Void)) {
                out.push_str(&format!("{}{};\n", ind, val_code));
                if name != "_" {
                    out.push_str(&format!("{}VXL_MAYBE_UNUSED uint8_t {} = 0;\n", ind, c_var_name(name)));
                }
            } else {
                let ct = resolved_ty
                    .as_ref()
                    .map(c_storage_type)
                    .unwrap_or_else(|| "__auto_type".into());
                out.push_str(&format!("{}VXL_MAYBE_UNUSED {} {} = {};\n", ind, ct, c_var_name(name), val_code));
            }
            if let Some(t) = resolved_ty {
                vars.insert(name.clone(), t);
            }
        }
        Stmt::Assign { name, value, .. } => {
            let expected = vars.get(name).cloned();
            let val_code = emit_expr_with_tries(value, expected.as_ref(), ret_ty, &ind, tmp_id, ctx, vars, out);
            if matches!(expected, Some(TypeExpr::Void)) {
                out.push_str(&format!("{}{};\n", ind, val_code));
            } else {
                out.push_str(&format!("{}{} = {};\n", ind, c_var_name(name), val_code));
            }
        }
        Stmt::FieldAssign { target, fields, value, .. } => {
            let mut expected = vars.get(target).cloned();
            for f in fields {
                expected = expected.and_then(|t| match t {
                    TypeExpr::Named(sn, _) => ctx.struct_fields.get(&sn).and_then(|m| m.get(f)).cloned(),
                    _ => None,
                });
            }
            let val_c = emit_expr_with_tries(value, expected.as_ref(), ret_ty, &ind, tmp_id, ctx, vars, out);
            let mut place = c_var_name(target);
            for f in fields {
                place.push('.');
                place.push_str(&c_field_name(f));
            }
            out.push_str(&format!("{}{} = {};\n", ind, place, val_c));
        }
        Stmt::IndexAssign { target, index, value, .. } => {
            let elem_ty = vars.get(target).and_then(as_list).cloned();
            let tid = *tmp_id;
            *tmp_id += 1;
            let idx_c = emit_expr_with_tries(index, Some(&TypeExpr::Int), ret_ty, &ind, tmp_id, ctx, vars, out);
            let val_c = emit_expr_with_tries(value, elem_ty.as_ref(), ret_ty, &ind, tmp_id, ctx, vars, out);
            let tname = c_var_name(target);
            out.push_str(&format!("{}int64_t _vxl_wi{} = {};\n", ind, tid, idx_c));
            out.push_str(&format!(
                "{}if ((uint64_t)_vxl_wi{} >= (uint64_t){}.len || !{}.data) {{ fprintf(stderr, \"VEXIL INDEX OUT OF BOUNDS\\n\"); exit(1); }}\n",
                ind, tid, tname, tname
            ));
            out.push_str(&format!("{}{}.data[_vxl_wi{}] = {};\n", ind, tname, tid, val_c));
        }
        Stmt::Guard { cond, else_stmt, .. } => {
            let cond_c = emit_expr_with_tries(cond, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}if (!({})) {{\n", ind, strip_outer_parens(&cond_c)));
            emit_stmt(else_stmt, &[], ret_ty, is_main, depth + 1, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::If {
            cond,
            then_body,
            else_body,
            ..
        } => {
            let cond_c = emit_expr_with_tries(cond, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}if ({}) {{\n", ind, strip_outer_parens(&cond_c)));
            let mut v_then = vars.clone();
            emit_stmts(then_body, ret_ty, is_main, depth + 1, tmp_id, ctx, &mut v_then, out);
            if !else_body.is_empty() {
                out.push_str(&format!("{}}} else {{\n", ind));
                let mut v_else = vars.clone();
                emit_stmts(else_body, ret_ty, is_main, depth + 1, tmp_id, ctx, &mut v_else, out);
            }
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::While { cond, body, .. } => {
            if expr_contains_try(cond) {
                let inner_ind = "  ".repeat(depth + 1);
                out.push_str(&format!("{}while (1) {{\n", ind));
                let cond_c = emit_expr_with_tries(cond, None, ret_ty, &inner_ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}if (!({})) {{ break; }}\n", inner_ind, strip_outer_parens(&cond_c)));
                let mut v_body = vars.clone();
                emit_stmts(body, ret_ty, is_main, depth + 1, tmp_id, ctx, &mut v_body, out);
                out.push_str(&format!("{}}}\n", ind));
            } else {
                let cond_c = emit_expr_with_tries(cond, None, ret_ty, &ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}while ({}) {{\n", ind, strip_outer_parens(&cond_c)));
                let mut v_body = vars.clone();
                emit_stmts(body, ret_ty, is_main, depth + 1, tmp_id, ctx, &mut v_body, out);
                out.push_str(&format!("{}}}\n", ind));
            }
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        } => {
            let tid = *tmp_id;
            *tmp_id += 1;
            let start_c = emit_expr_with_tries(start, Some(&TypeExpr::Int), ret_ty, &ind, tmp_id, ctx, vars, out);
            let end_c = emit_expr_with_tries(end, Some(&TypeExpr::Int), ret_ty, &ind, tmp_id, ctx, vars, out);
            let vname = c_var_name(var);
            out.push_str(&format!("{}{{\n", ind));
            out.push_str(&format!("{}  int64_t _vxl_end{} = {};\n", ind, tid, end_c));
            if let (ExprKind::Int(s), ExprKind::Int(e)) = (&start.kind, &end.kind) {
                if let Some(t) = e.checked_sub(*s) {
                    if (0..=16).contains(&t) {
                        out.push_str(&format!("{}  #if defined(__GNUC__) && !defined(__clang__) && (__GNUC__ >= 8)\n", ind));
                        out.push_str(&format!("{}  _Pragma(\"GCC unroll 16\")\n", ind));
                        out.push_str(&format!("{}  #elif defined(__clang__)\n", ind));
                        out.push_str(&format!("{}  _Pragma(\"clang loop unroll(full)\")\n", ind));
                        out.push_str(&format!("{}  #endif\n", ind));
                    }
                }
            }
            out.push_str(&format!(
                "{}  for (int64_t {} = {}; {} < _vxl_end{}; {} += 1LL) {{\n",
                ind, vname, start_c, vname, tid, vname
            ));
            let mut v_body = vars.clone();
            v_body.insert(var.clone(), TypeExpr::Int);
            emit_stmts(body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_body, out);
            out.push_str(&format!("{}  }}\n", ind));
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::ForIn { var, iter, body, .. } => {
            let tid = *tmp_id;
            *tmp_id += 1;
            let iter_ty = ctx.infer_expr_ty(iter, vars);
            let elem_ty = iter_ty
                .as_ref()
                .and_then(as_list)
                .cloned()
                .unwrap_or(TypeExpr::Int);
            let list_ty = iter_ty.unwrap_or_else(|| TypeExpr::Named("List".into(), vec![elem_ty.clone()]));
            let iter_ct = c_storage_type(&list_ty);
            let elem_ct = c_storage_type(&elem_ty);
            let inner_ind = format!("{}  ", ind);
            out.push_str(&format!("{}{{\n", ind));
            let iter_c = emit_expr_with_tries(iter, Some(&list_ty), ret_ty, &inner_ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}{} _vxl_iter_{} = {};\n", inner_ind, iter_ct, tid, iter_c));
            out.push_str(&format!(
                "{}for (int64_t _vxl_idx_{} = 0LL; _vxl_idx_{} < _vxl_iter_{}.len; _vxl_idx_{} += 1LL) {{\n",
                inner_ind, tid, tid, tid, tid
            ));
            let mut v_body = vars.clone();
            if var != "_" {
                let vname = c_var_name(var);
                out.push_str(&format!(
                    "{}  VXL_MAYBE_UNUSED {} {} = _vxl_iter_{}.data[_vxl_idx_{}];\n",
                    inner_ind, elem_ct, vname, tid, tid
                ));
                v_body.insert(var.clone(), elem_ty);
            }
            emit_stmts(body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_body, out);
            out.push_str(&format!("{}}}\n", inner_ind));
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::Break { .. } => {
            out.push_str(&format!("{}break;\n", ind));
        }
        Stmt::Continue { .. } => {
            out.push_str(&format!("{}continue;\n", ind));
        }
        Stmt::Match { scrutinee, arms, .. } => {
            let scrut_ty = ctx.infer_expr_ty(scrutinee, vars);
            let is_opt = scrut_ty.as_ref().and_then(as_option).is_some()
                || arms.iter().any(|a| matches!(a.pattern, MatchPattern::OptionSome(_) | MatchPattern::OptionNone));
            let is_res = !is_opt
                && (scrut_ty.as_ref().and_then(as_result).is_some()
                    || arms.iter().any(|a| matches!(a.pattern, MatchPattern::ResultOk(_) | MatchPattern::ResultErr(_))));
            if is_opt {
                let tid = *tmp_id;
                *tmp_id += 1;
                let inner_ty = scrut_ty
                    .as_ref()
                    .and_then(as_option)
                    .cloned()
                    .unwrap_or(TypeExpr::Int);
                let opt_ty = TypeExpr::Named("Option".into(), vec![inner_ty.clone()]);
                let opt_ct = c_storage_type(&opt_ty);
                let elem_ct = c_storage_type(&inner_ty);
                let inner_ind = format!("{}  ", ind);
                out.push_str(&format!("{}{{\n", ind));
                let sc_c = emit_expr_with_tries(scrutinee, Some(&opt_ty), ret_ty, &inner_ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}VXL_MAYBE_UNUSED {} _vxl_m_{} = {};\n", inner_ind, opt_ct, tid, sc_c));
                let mut emitted_any = false;
                let mut hit_wildcard = false;
                for arm in arms {
                    if hit_wildcard {
                        break;
                    }
                    let mut v_arm = vars.clone();
                    match &arm.pattern {
                        MatchPattern::OptionSome(name) => {
                            let kw = if emitted_any { "} else if" } else { "if" };
                            out.push_str(&format!("{}{} (_vxl_m_{}.is_some != 0) {{\n", inner_ind, kw, tid));
                            if name != "_" {
                                out.push_str(&format!(
                                    "{}  VXL_MAYBE_UNUSED {} {} = _vxl_m_{}.val;\n",
                                    inner_ind,
                                    elem_ct,
                                    c_var_name(name),
                                    tid
                                ));
                                v_arm.insert(name.clone(), inner_ty.clone());
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                        }
                        MatchPattern::OptionNone => {
                            let kw = if emitted_any { "} else if" } else { "if" };
                            out.push_str(&format!("{}{} (_vxl_m_{}.is_some == 0) {{\n", inner_ind, kw, tid));
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                        }
                        MatchPattern::Wildcard => {
                            if emitted_any {
                                out.push_str(&format!("{}}} else {{\n", inner_ind));
                            } else {
                                out.push_str(&format!("{}{{\n", inner_ind));
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                            hit_wildcard = true;
                        }
                        _ => {}
                    }
                }
                if emitted_any {
                    if !hit_wildcard {
                        out.push_str(&format!(
                            "{}}} else {{\n{}  fprintf(stderr, \"VEXIL UNREACHABLE MATCH\\n\"); exit(1);\n",
                            inner_ind, inner_ind
                        ));
                    }
                    out.push_str(&format!("{}}}\n", inner_ind));
                }
                out.push_str(&format!("{}}}\n", ind));
            } else if is_res {
                let tid = *tmp_id;
                *tmp_id += 1;
                let (ok_ty, err_ty) = scrut_ty
                    .as_ref()
                    .and_then(as_result)
                    .map(|(o, e)| (o.clone(), e.clone()))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Str));
                let res_ty = TypeExpr::Named("Result".into(), vec![ok_ty.clone(), err_ty.clone()]);
                let res_ct = c_storage_type(&res_ty);
                let ok_ct = c_storage_type(&ok_ty);
                let err_ct = c_storage_type(&err_ty);
                let inner_ind = format!("{}  ", ind);
                out.push_str(&format!("{}{{\n", ind));
                let sc_c = emit_expr_with_tries(scrutinee, Some(&res_ty), ret_ty, &inner_ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}VXL_MAYBE_UNUSED {} _vxl_m_{} = {};\n", inner_ind, res_ct, tid, sc_c));
                let mut emitted_any = false;
                let mut hit_wildcard = false;
                for arm in arms {
                    if hit_wildcard {
                        break;
                    }
                    let mut v_arm = vars.clone();
                    match &arm.pattern {
                        MatchPattern::ResultOk(name) => {
                            let kw = if emitted_any { "} else if" } else { "if" };
                            out.push_str(&format!("{}{} (_vxl_m_{}.is_ok != 0) {{\n", inner_ind, kw, tid));
                            if name != "_" {
                                out.push_str(&format!(
                                    "{}  VXL_MAYBE_UNUSED {} {} = _vxl_m_{}.ok;\n",
                                    inner_ind,
                                    ok_ct,
                                    c_var_name(name),
                                    tid
                                ));
                                v_arm.insert(name.clone(), ok_ty.clone());
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                        }
                        MatchPattern::ResultErr(name) => {
                            let kw = if emitted_any { "} else if" } else { "if" };
                            out.push_str(&format!("{}{} (_vxl_m_{}.is_ok == 0) {{\n", inner_ind, kw, tid));
                            if name != "_" {
                                out.push_str(&format!(
                                    "{}  VXL_MAYBE_UNUSED {} {} = _vxl_m_{}.err;\n",
                                    inner_ind,
                                    err_ct,
                                    c_var_name(name),
                                    tid
                                ));
                                v_arm.insert(name.clone(), err_ty.clone());
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                        }
                        MatchPattern::Wildcard => {
                            if emitted_any {
                                out.push_str(&format!("{}}} else {{\n", inner_ind));
                            } else {
                                out.push_str(&format!("{}{{\n", inner_ind));
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                            hit_wildcard = true;
                        }
                        _ => {}
                    }
                }
                if emitted_any {
                    if !hit_wildcard {
                        out.push_str(&format!(
                            "{}}} else {{\n{}  fprintf(stderr, \"VEXIL UNREACHABLE MATCH\\n\"); exit(1);\n",
                            inner_ind, inner_ind
                        ));
                    }
                    out.push_str(&format!("{}}}\n", inner_ind));
                }
                out.push_str(&format!("{}}}\n", ind));
            } else if arms.iter().any(|a| stmts_contain_unscoped_break(&a.body)) {
                // Lower enum match to if/else chain when an arm uses `break` for an enclosing loop
                let tid = *tmp_id;
                *tmp_id += 1;
                let sc_ct = scrut_ty
                    .as_ref()
                    .map(c_storage_type)
                    .unwrap_or_else(|| "__auto_type".into());
                let inner_ind = format!("{}  ", ind);
                out.push_str(&format!("{}{{\n", ind));
                let sc_c = emit_expr_with_tries(scrutinee, None, ret_ty, &inner_ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}VXL_MAYBE_UNUSED {} _vxl_m_{} = {};\n", inner_ind, sc_ct, tid, sc_c));
                let mut emitted_any = false;
                let mut hit_wildcard = false;
                for arm in arms {
                    if hit_wildcard {
                        break;
                    }
                    let mut v_arm = vars.clone();
                    match &arm.pattern {
                        MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                            let kw = if emitted_any { "} else if" } else { "if" };
                            if ctx.enum_has_payloads(enum_name) {
                                out.push_str(&format!(
                                    "{}{} (_vxl_m_{}.tag == vxl_{}_tag_{}) {{\n",
                                    inner_ind, kw, tid, enum_name, variant
                                ));
                                for (bi, b) in bindings.iter().enumerate() {
                                    if b != "_" {
                                        if let Some(pty) = ctx.enum_variant_payload_ty(enum_name, variant, bi) {
                                            out.push_str(&format!(
                                                "{}  VXL_MAYBE_UNUSED {} {} = _vxl_m_{}.data.v_{}.f{};\n",
                                                inner_ind, c_storage_type(pty), c_var_name(b), tid, variant, bi
                                            ));
                                            v_arm.insert(b.clone(), pty.clone());
                                        }
                                    }
                                }
                            } else {
                                out.push_str(&format!(
                                    "{}{} (_vxl_m_{} == vxl_{}_{}) {{\n",
                                    inner_ind, kw, tid, enum_name, variant
                                ));
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                        }
                        MatchPattern::Wildcard => {
                            if emitted_any {
                                out.push_str(&format!("{}}} else {{\n", inner_ind));
                            } else {
                                out.push_str(&format!("{}{{\n", inner_ind));
                            }
                            emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                            emitted_any = true;
                            hit_wildcard = true;
                        }
                        _ => {}
                    }
                }
                if emitted_any {
                    if !hit_wildcard {
                        out.push_str(&format!(
                            "{}}} else {{\n{}  fprintf(stderr, \"VEXIL UNREACHABLE MATCH\\n\"); exit(1);\n",
                            inner_ind, inner_ind
                        ));
                    }
                    out.push_str(&format!("{}}}\n", inner_ind));
                }
                out.push_str(&format!("{}}}\n", ind));
            } else {
                let sc_ty = ctx.infer_expr_ty(scrutinee, vars);
                let is_payload_enum = match &sc_ty {
                    Some(TypeExpr::Named(en, a)) if a.is_empty() => ctx.enum_has_payloads(en),
                    _ => arms.iter().any(|a| matches!(&a.pattern, MatchPattern::EnumVariant { enum_name, .. } if ctx.enum_has_payloads(enum_name))),
                };
                if is_payload_enum {
                    let tid = *tmp_id;
                    *tmp_id += 1;
                    let sc_ct = sc_ty.as_ref().map(c_storage_type).unwrap_or_else(|| "__auto_type".into());
                    let inner_ind = format!("{}  ", ind);
                    out.push_str(&format!("{}{{\n", ind));
                    let sc_c = emit_expr_with_tries(scrutinee, None, ret_ty, &inner_ind, tmp_id, ctx, vars, out);
                    out.push_str(&format!("{}VXL_MAYBE_UNUSED {} _vxl_m_{} = {};\n", inner_ind, sc_ct, tid, sc_c));
                    let has_wildcard = arms.iter().any(|a| matches!(a.pattern, MatchPattern::Wildcard));
                    out.push_str(&format!("{}switch (_vxl_m_{}.tag) {{\n", inner_ind, tid));
                    for arm in arms {
                        let mut v_arm = vars.clone();
                        match &arm.pattern {
                            MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                                out.push_str(&format!("{}  case vxl_{}_tag_{}: {{\n", inner_ind, enum_name, variant));
                                for (bi, b) in bindings.iter().enumerate() {
                                    if b != "_" {
                                        if let Some(pty) = ctx.enum_variant_payload_ty(enum_name, variant, bi) {
                                            out.push_str(&format!(
                                                "{}    VXL_MAYBE_UNUSED {} {} = _vxl_m_{}.data.v_{}.f{};\n",
                                                inner_ind, c_storage_type(pty), c_var_name(b), tid, variant, bi
                                            ));
                                            v_arm.insert(b.clone(), pty.clone());
                                        }
                                    }
                                }
                            }
                            MatchPattern::Wildcard => {
                                out.push_str(&format!("{}  default: {{\n", inner_ind));
                            }
                            _ => continue,
                        }
                        emit_stmts(&arm.body, ret_ty, is_main, depth + 3, tmp_id, ctx, &mut v_arm, out);
                        out.push_str(&format!("{}    break;\n", inner_ind));
                        out.push_str(&format!("{}  }}\n", inner_ind));
                    }
                    if !has_wildcard {
                        out.push_str(&format!(
                            "{}  default: {{ fprintf(stderr, \"VEXIL UNREACHABLE MATCH\\n\"); exit(1); }}\n",
                            inner_ind
                        ));
                    }
                    out.push_str(&format!("{}}}\n", inner_ind));
                    out.push_str(&format!("{}}}\n", ind));
                } else {
                    let sc_c = emit_expr_with_tries(scrutinee, None, ret_ty, &ind, tmp_id, ctx, vars, out);
                    let has_wildcard = arms.iter().any(|a| matches!(a.pattern, MatchPattern::Wildcard));
                    out.push_str(&format!("{}switch ({}) {{\n", ind, strip_outer_parens(&sc_c)));
                    for arm in arms {
                        match &arm.pattern {
                            MatchPattern::EnumVariant { enum_name, variant, .. } => {
                                out.push_str(&format!("{}  case vxl_{}_{}: {{\n", ind, enum_name, variant));
                            }
                            MatchPattern::Wildcard => {
                                out.push_str(&format!("{}  default: {{\n", ind));
                            }
                            _ => continue,
                        }
                        let mut v_arm = vars.clone();
                        emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                        out.push_str(&format!("{}    break;\n", ind));
                        out.push_str(&format!("{}  }}\n", ind));
                    }
                    if !has_wildcard {
                        out.push_str(&format!(
                            "{}  default: {{ fprintf(stderr, \"VEXIL UNREACHABLE MATCH\\n\"); exit(1); }}\n",
                            ind
                        ));
                    }
                    out.push_str(&format!("{}}}\n", ind));
                }
            }
        }
        Stmt::Return { value, .. } => {
            if is_main {
                if let Some(v) = value {
                    let vc = emit_expr_with_tries(v, Some(ret_ty), ret_ty, &ind, tmp_id, ctx, vars, out);
                    if matches!(ret_ty, TypeExpr::Int | TypeExpr::Uint) {
                        out.push_str(&format!("{}return (int)({});\n", ind, vc));
                    } else {
                        out.push_str(&format!("{}(void)({});\n{}return 0;\n", ind, vc, ind));
                    }
                } else {
                    out.push_str(&format!("{}return 0;\n", ind));
                }
            } else if let Some((ok_ty, _)) = as_result(ret_ty) {
                let rname = c_type(ret_ty);
                if let Some(v) = value {
                    let is_already_result = match &v.kind {
                        ExprKind::Call { callee, .. } if callee == "Ok" || callee == "Err" => true,
                        _ => ctx.infer_expr_ty(v, vars).map(|t| as_result(&t).is_some()).unwrap_or(false),
                    };
                    if is_already_result {
                        let vc = emit_expr_with_tries(v, Some(ret_ty), ret_ty, &ind, tmp_id, ctx, vars, out);
                        out.push_str(&format!("{}return {};\n", ind, vc));
                    } else if matches!(ok_ty, TypeExpr::Void) {
                        let vc = emit_expr_with_tries(v, Some(ok_ty), ret_ty, &ind, tmp_id, ctx, vars, out);
                        out.push_str(&format!("{}{};\n{}return ({}){{ .is_ok = 1, .ok = 0 }};\n", ind, vc, ind, rname));
                    } else {
                        let vc = emit_expr_with_tries(v, Some(ok_ty), ret_ty, &ind, tmp_id, ctx, vars, out);
                        out.push_str(&format!("{}return ({}){{ .is_ok = 1, .ok = {} }};\n", ind, rname, vc));
                    }
                } else {
                    out.push_str(&format!("{}return ({}){{ .is_ok = 1, .ok = 0 }};\n", ind, rname));
                }
            } else if let Some(v) = value {
                let vc = emit_expr_with_tries(v, Some(ret_ty), ret_ty, &ind, tmp_id, ctx, vars, out);
                out.push_str(&format!("{}return {};\n", ind, vc));
            } else {
                out.push_str(&format!("{}return;\n", ind));
            }
        }
        Stmt::Fail { value, .. } => {
            let rname = c_type(ret_ty);
            let err_ty = as_result(ret_ty).map(|(_, e)| e);
            let vc = emit_expr_with_tries(value, err_ty, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}return ({}){{ .is_ok = 0, .err = {} }};\n", ind, rname, vc));
        }
        Stmt::ExprStmt { expr, .. } => {
            let ec = emit_expr_with_tries(expr, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}{};\n", ind, ec));
        }
    }
}

fn format_c_float(v: f64) -> String {
    if v.is_nan() {
        return "vxl_bits_to_f64(0x7ff8000000000000ULL)".into();
    }
    if v.is_infinite() {
        return if v.is_sign_positive() {
            "vxl_bits_to_f64(0x7ff0000000000000ULL)".into()
        } else {
            "vxl_bits_to_f64(0xfff0000000000000ULL)".into()
        };
    }
    let s = format!("{:?}", v);
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{}.0", s)
    }
}

fn emit_expr_with_tries(
    e: &Expr,
    expected_ty: Option<&TypeExpr>,
    ret_ty: &TypeExpr,
    ind: &str,
    tmp_id: &mut usize,
    ctx: &CodegenCtx,
    vars: &HashMap<String, TypeExpr>,
    pre_out: &mut String,
) -> String {
    match &e.kind {
        ExprKind::Int(v) => {
            if matches!(expected_ty, Some(TypeExpr::Uint)) && *v >= 0 {
                format!("{}ULL", v)
            } else if *v == i64::MIN {
                "(-9223372036854775807LL - 1LL)".into()
            } else {
                format!("{}LL", v)
            }
        }
        ExprKind::Float(v) => format_c_float(*v),
        ExprKind::Bool(b) => if *b { "true".into() } else { "false".into() },
        ExprKind::Str(s) => format!("\"{}\"", c_escape_string(s)),
        ExprKind::Var(n) => {
            if n == "None" && !vars.contains_key(n) {
                let inner = expected_ty.and_then(as_option).cloned().unwrap_or(TypeExpr::Int);
                return format!("((vxl_opt_{}){{ .is_some = 0 }})", c_mangle(&inner));
            }
            c_var_name(n)
        }
        ExprKind::Unary { op, expr } => {
            let inner_ty = ctx.infer_expr_ty(expr, vars).or_else(|| expected_ty.cloned());
            let inner_c = emit_expr_with_tries(expr, inner_ty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
            match op {
                UnOp::Neg => {
                    if matches!(inner_ty, Some(TypeExpr::Float)) {
                        format!("(-({}))", inner_c)
                    } else {
                        format!("vxl_neg_i64({})", inner_c)
                    }
                }
                UnOp::Not => format!("(!({}))", inner_c),
                UnOp::BitNot => {
                    if matches!(inner_ty, Some(TypeExpr::Uint)) {
                        format!("(~(uint64_t)({}))", inner_c)
                    } else {
                        format!("(~(int64_t)({}))", inner_c)
                    }
                }
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            // Preserve short-circuit semantics when RHS of `&&` / `||` contains `?`
            if matches!(op, BinOp::And | BinOp::Or) && expr_contains_try(rhs) {
                let tid = *tmp_id;
                *tmp_id += 1;
                let lc = emit_expr_with_tries(lhs, Some(&TypeExpr::Bool), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                pre_out.push_str(&format!("{}bool _vxl_sc{} = ({});\n", ind, tid, lc));
                let cond_check = if *op == BinOp::And {
                    format!("_vxl_sc{}", tid)
                } else {
                    format!("!_vxl_sc{}", tid)
                };
                pre_out.push_str(&format!("{}if ({}) {{\n", ind, cond_check));
                let inner_ind = format!("{}  ", ind);
                let rc = emit_expr_with_tries(rhs, Some(&TypeExpr::Bool), ret_ty, &inner_ind, tmp_id, ctx, vars, pre_out);
                pre_out.push_str(&format!("{}_vxl_sc{} = ({});\n{}}}\n", inner_ind, tid, rc, ind));
                return format!("_vxl_sc{}", tid);
            }

            let lhs_ty = ctx.infer_expr_ty(lhs, vars);
            let rhs_ty = ctx.infer_expr_ty(rhs, vars);
            let lhs_exp = if matches!(rhs_ty, Some(TypeExpr::Uint)) && matches!(lhs.kind, ExprKind::Int(_)) {
                Some(&TypeExpr::Uint)
            } else {
                None
            };
            let rhs_exp = if matches!(lhs_ty, Some(TypeExpr::Uint)) && matches!(rhs.kind, ExprKind::Int(_)) {
                Some(&TypeExpr::Uint)
            } else {
                None
            };

            let lc = emit_expr_with_tries(lhs, lhs_exp, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let rc = emit_expr_with_tries(rhs, rhs_exp, ret_ty, ind, tmp_id, ctx, vars, pre_out);

            if matches!(op, BinOp::Eq | BinOp::Ne) {
                let cmp_ty = lhs_ty.as_ref().or(rhs_ty.as_ref());
                if let Some(t) = cmp_ty {
                    if matches!(t, TypeExpr::Str) {
                        return if *op == BinOp::Eq {
                            format!("vxl_str_eq({}, {})", lc, rc)
                        } else {
                            format!("(!vxl_str_eq({}, {}))", lc, rc)
                        };
                    }
                    if let TypeExpr::Named(n, args) = t {
                        if n == "List" && args.len() == 1 {
                            let m = c_mangle(&args[0]);
                            return if *op == BinOp::Eq {
                                format!("vxl_list_{}_eq({}, {})", m, lc, rc)
                            } else {
                                format!("(!vxl_list_{}_eq({}, {}))", m, lc, rc)
                            };
                        }
                    }
                    if let TypeExpr::Named(sn, _) = t {
                        if ctx.struct_names.contains(sn) {
                            return if *op == BinOp::Eq {
                                format!("vxl_{}_eq({}, {})", sn, lc, rc)
                            } else {
                                format!("(!vxl_{}_eq({}, {}))", sn, lc, rc)
                            };
                        }
                    }
                }
            }

            if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod) {
                let op_ty = lhs_ty.as_ref().or(rhs_ty.as_ref()).or(expected_ty);
                match op_ty {
                    Some(TypeExpr::Float) => {
                        if *op == BinOp::Mod {
                            return format!("vxl_fmod({}, {})", lc, rc);
                        }
                        return format!("({} {} {})", lc, op.as_str(), rc);
                    }
                    Some(TypeExpr::Uint) => match op {
                        BinOp::Div => return format!("vxl_div_u64({}, {})", lc, rc),
                        BinOp::Mod => return format!("vxl_mod_u64({}, {})", lc, rc),
                        _ => return format!("({} {} {})", lc, op.as_str(), rc),
                    },
                    _ => match op {
                        BinOp::Add => return format!("vxl_add_i64({}, {})", lc, rc),
                        BinOp::Sub => return format!("vxl_sub_i64({}, {})", lc, rc),
                        BinOp::Mul => return format!("vxl_mul_i64({}, {})", lc, rc),
                        BinOp::Div => return format!("vxl_div_i64({}, {})", lc, rc),
                        BinOp::Mod => return format!("vxl_mod_i64({}, {})", lc, rc),
                        _ => {}
                    },
                }
            }

            if matches!(op, BinOp::Shl | BinOp::Shr) {
                let op_ty = lhs_ty.as_ref().or(rhs_ty.as_ref()).or(expected_ty);
                return match (matches!(op_ty, Some(TypeExpr::Uint)), op) {
                    (true, BinOp::Shl) => format!("vxl_shl_u64({}, {})", lc, rc),
                    (true, BinOp::Shr) => format!("vxl_shr_u64({}, {})", lc, rc),
                    (false, BinOp::Shl) => format!("vxl_shl_i64({}, {})", lc, rc),
                    _ => format!("vxl_shr_i64({}, {})", lc, rc),
                };
            }
            let cop = match op {
                BinOp::And => "&&",
                BinOp::Or => "||",
                other => other.as_str(),
            };
            format!("({} {} {})", lc, cop, rc)
        }
        ExprKind::Call { callee, args } => match callee.as_str() {
            "print" if args.len() == 1 => {
                let arg_ty = ctx.infer_expr_ty(&args[0], vars);
                let arg_c = emit_expr_with_tries(&args[0], arg_ty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                if matches!(arg_ty, Some(TypeExpr::Float)) {
                    format!("vxl_print_f64({})", arg_c)
                } else {
                    format!("vxl_print({})", arg_c)
                }
            }
            "len" if args.len() == 1 => {
                let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                if let Some(t) = ctx.infer_expr_ty(&args[0], vars) {
                    if matches!(t, TypeExpr::Str) {
                        return format!("vxl_str_len({})", arg_c);
                    }
                    if let Some((k, v)) = as_map(&t) {
                        return format!("vxl_map_{}_{}_len({})", c_mangle(k), c_mangle(v), arg_c);
                    }
                }
                format!("(({}).len)", arg_c)
            }
            "list_push" if args.len() == 2 => {
                let is_empty = matches!(&args[0].kind, ExprKind::ListLit(elems) if elems.is_empty());
                let elem_ty = expected_ty
                    .and_then(as_list)
                    .cloned()
                    .or_else(|| {
                        if is_empty {
                            ctx.infer_expr_ty(&args[1], vars)
                        } else {
                            ctx.infer_expr_ty(&args[0], vars)
                                .and_then(|t| as_list(&t).cloned())
                                .or_else(|| ctx.infer_expr_ty(&args[1], vars))
                        }
                    })
                    .unwrap_or(TypeExpr::Int);
                let list_ty = TypeExpr::Named("List".into(), vec![elem_ty.clone()]);
                let c0 = emit_expr_with_tries(&args[0], Some(&list_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&elem_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_list_{}_push({}, {})", c_mangle(&elem_ty), c0, c1)
            }
            "list_sum" | "list_min" | "list_max" if args.len() == 1 => {
                let elem = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_list(&t).cloned())
                    .or_else(|| {
                        if callee == "list_sum" {
                            expected_ty.cloned()
                        } else {
                            expected_ty.and_then(as_option).cloned()
                        }
                    })
                    .unwrap_or(TypeExpr::Int);
                let list_ty = TypeExpr::Named("List".into(), vec![elem.clone()]);
                let c0 = emit_expr_with_tries(&args[0], Some(&list_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                if matches!(elem, TypeExpr::Float) {
                    format!("vxl_{}_float({})", callee, c0)
                } else {
                    format!("vxl_{}({})", callee, c0)
                }
            }
            "Some" if args.len() == 1 => {
                let inner_ty = expected_ty
                    .and_then(as_option)
                    .cloned()
                    .or_else(|| ctx.infer_expr_ty(&args[0], vars))
                    .unwrap_or(TypeExpr::Int);
                let arg_c = emit_expr_with_tries(&args[0], Some(&inner_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("((vxl_opt_{}){{ .is_some = 1, .val = {} }})", c_mangle(&inner_ty), arg_c)
            }
            "None" if args.is_empty() => {
                let inner_ty = expected_ty.and_then(as_option).cloned().unwrap_or(TypeExpr::Int);
                format!("((vxl_opt_{}){{ .is_some = 0 }})", c_mangle(&inner_ty))
            }
            "Ok" if args.len() == 1 => {
                let (ok_ty, err_ty) = expected_ty
                    .and_then(as_result)
                    .map(|(o, er)| (o.clone(), er.clone()))
                    .unwrap_or_else(|| (ctx.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Int), TypeExpr::Str));
                let arg_c = emit_expr_with_tries(&args[0], Some(&ok_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!(
                    "((vxl_res_{}_{}){{ .is_ok = 1, .ok = {} }})",
                    c_mangle(&ok_ty),
                    c_mangle(&err_ty),
                    arg_c
                )
            }
            "Err" if args.len() == 1 => {
                let (ok_ty, err_ty) = expected_ty
                    .and_then(as_result)
                    .map(|(o, er)| (o.clone(), er.clone()))
                    .unwrap_or_else(|| (TypeExpr::Int, ctx.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Str)));
                let arg_c = emit_expr_with_tries(&args[0], Some(&err_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!(
                    "((vxl_res_{}_{}){{ .is_ok = 0, .err = {} }})",
                    c_mangle(&ok_ty),
                    c_mangle(&err_ty),
                    arg_c
                )
            }
            "is_some" if args.len() == 1 => {
                let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("(({}).is_some != 0)", arg_c)
            }
            "is_none" if args.len() == 1 => {
                let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("(({}).is_some == 0)", arg_c)
            }
            "is_ok" if args.len() == 1 => {
                let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("(({}).is_ok != 0)", arg_c)
            }
            "is_err" if args.len() == 1 => {
                let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("(({}).is_ok == 0)", arg_c)
            }
            "unwrap_or" if args.len() == 2 => {
                let def_ty = ctx.infer_expr_ty(&args[1], vars);
                let arg0_ty = ctx.infer_expr_ty(&args[0], vars);
                let opt_exp = arg0_ty
                    .clone()
                    .or_else(|| def_ty.clone().map(|d| TypeExpr::Named("Option".into(), vec![d])));
                let c0 = emit_expr_with_tries(&args[0], opt_exp.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], def_ty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                if let Some(t) = opt_exp {
                    if let Some(inner) = as_option(&t) {
                        return format!("vxl_opt_{}_unwrap_or({}, {})", c_mangle(inner), c0, c1);
                    }
                    if let Some((ok, err)) = as_result(&t) {
                        return format!("vxl_res_{}_{}_unwrap_or({}, {})", c_mangle(ok), c_mangle(err), c0, c1);
                    }
                }
                // Bind c0 once to avoid double-evaluation
                let tid = *tmp_id;
                *tmp_id += 1;
                pre_out.push_str(&format!("{}__auto_type _vxl_u{} = {};\n", ind, tid, c0));
                format!("(_vxl_u{}.is_some ? _vxl_u{}.val : ({}))", tid, tid, c1)
            }
            "map_new" if args.is_empty() => {
                let (k, v) = expected_ty
                    .and_then(as_map)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                format!("vxl_map_{}_{}_new()", c_mangle(&k), c_mangle(&v))
            }
            "map_set" if args.len() == 3 => {
                let (k, v) = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                    .unwrap_or_else(|| {
                        (
                            ctx.infer_expr_ty(&args[1], vars).unwrap_or(TypeExpr::Int),
                            ctx.infer_expr_ty(&args[2], vars).unwrap_or(TypeExpr::Int),
                        )
                    });
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c2 = emit_expr_with_tries(&args[2], Some(&v), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_map_{}_{}_set({}, {}, {})", c_mangle(&k), c_mangle(&v), c0, c1, c2)
            }
            "map_get" if args.len() == 2 => {
                let (k, v) = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_map_{}_{}_get({}, {})", c_mangle(&k), c_mangle(&v), c0, c1)
            }
            "map_has" if args.len() == 2 => {
                let (k, v) = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_map_{}_{}_has({}, {})", c_mangle(&k), c_mangle(&v), c0, c1)
            }
            "map_keys" if args.len() == 1 => {
                let (k, v) = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_map_{}_{}_keys({})", c_mangle(&k), c_mangle(&v), c0)
            }
            "map_remove" if args.len() == 2 => {
                let (k, v) = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                    .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_map_{}_{}_remove({}, {})", c_mangle(&k), c_mangle(&v), c0, c1)
            }
            "list_pop" if args.len() == 1 => {
                let elem_ty = expected_ty
                    .and_then(as_option)
                    .cloned()
                    .or_else(|| ctx.infer_expr_ty(&args[0], vars).and_then(|t| as_list(&t).cloned()))
                    .unwrap_or(TypeExpr::Int);
                let list_ty = TypeExpr::Named("List".into(), vec![elem_ty.clone()]);
                let c0 = emit_expr_with_tries(&args[0], Some(&list_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let m = c_mangle(&elem_ty);
                if is_c_lvalue(&args[0]) {
                    format!("vxl_list_{}_pop(&({}))", m, c0)
                } else {
                    format!("vxl_list_{}_pop_val({})", m, c0)
                }
            }
            "str_join" if args.len() == 2 => {
                let list_str = TypeExpr::Named("List".into(), vec![TypeExpr::Str]);
                let c0 = emit_expr_with_tries(&args[0], Some(&list_str), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&TypeExpr::Str), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_str_join({}, {})", c0, c1)
            }
            "chan_new" if args.len() == 1 => {
                let elem = expected_ty.and_then(as_channel).cloned().unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], Some(&TypeExpr::Int), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_chan_{}_new({})", c_mangle(&elem), c0)
            }
            "chan_send" if args.len() == 2 => {
                let elem = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_channel(&t).cloned())
                    .or_else(|| ctx.infer_expr_ty(&args[1], vars))
                    .unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let c1 = emit_expr_with_tries(&args[1], Some(&elem), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_chan_{}_send({}, {})", c_mangle(&elem), c0, c1)
            }
            "chan_recv" if args.len() == 1 => {
                let elem = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_channel(&t).cloned())
                    .unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_chan_{}_recv({})", c_mangle(&elem), c0)
            }
            "chan_len" if args.len() == 1 => {
                let elem = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_channel(&t).cloned())
                    .unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_chan_{}_len({})", c_mangle(&elem), c0)
            }
            "chan_close" if args.len() == 1 => {
                let elem = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_channel(&t).cloned())
                    .unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_chan_{}_close({})", c_mangle(&elem), c0)
            }
            "spawn_task" if args.len() == 2 => {
                if let ExprKind::Var(w) = &args[0].kind {
                    let pexp = ctx.fn_param_types.get(w).and_then(|ps| ps.first());
                    let c1 = emit_expr_with_tries(&args[1], pexp, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_spawn_{}({})", w, c1);
                }
                "0".into()
            }
            "join_task" if args.len() == 1 => {
                let ret = ctx
                    .infer_expr_ty(&args[0], vars)
                    .and_then(|t| as_task(&t).cloned())
                    .unwrap_or(TypeExpr::Int);
                let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("vxl_task_{}_join({})", c_mangle(&ret), c0)
            }
            _ => {
                let param_tys = ctx.fn_param_types.get(callee);
                let a: Vec<String> = args
                    .iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let pexp = param_tys.and_then(|ps| ps.get(i));
                        emit_expr_with_tries(x, pexp, ret_ty, ind, tmp_id, ctx, vars, pre_out)
                    })
                    .collect();
                format!("{}({})", c_fn_name(callee), a.join(", "))
            }
        },
        ExprKind::MethodCall { receiver, method, args } => {
            let rty = ctx.infer_expr_ty(receiver, vars);
            let ty_name = match rty {
                Some(TypeExpr::Named(ref n, _)) => n.clone(),
                _ => String::from("Unknown"),
            };
            let mut all_args = Vec::with_capacity(args.len() + 1);
            all_args.push(emit_expr_with_tries(receiver, rty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out));
            for a in args {
                all_args.push(emit_expr_with_tries(a, None, ret_ty, ind, tmp_id, ctx, vars, pre_out));
            }
            format!("vxl_{}__{}({})", ty_name, method, all_args.join(", "))
        }
        ExprKind::Field { target, field } => {
            let tc = emit_expr_with_tries(target, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            format!("({}).{}", tc, c_field_name(field))
        }
        ExprKind::StructInit { ty_name, fields } => {
            if fields.is_empty() {
                format!("((vxl_{}){{ ._empty = 0 }})", ty_name)
            } else {
                let f: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| {
                        let fexp = ctx.struct_fields.get(ty_name).and_then(|fm| fm.get(k));
                        let vc = emit_expr_with_tries(v, fexp, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                        format!(".{} = {}", c_field_name(k), vc)
                    })
                    .collect();
                format!("((vxl_{}){{ {} }})", ty_name, f.join(", "))
            }
        }
        ExprKind::ListLit(elems) => {
            let elem_ty = expected_ty
                .and_then(as_list)
                .cloned()
                .or_else(|| elems.first().and_then(|el| ctx.infer_expr_ty(el, vars)))
                .unwrap_or(TypeExpr::Int);
            let m = c_mangle(&elem_ty);
            let ct = c_storage_type(&elem_ty);
            if elems.is_empty() {
                format!("vxl_list_{}_new(0LL, NULL)", m)
            } else {
                let rendered: Vec<String> = elems
                    .iter()
                    .map(|el| emit_expr_with_tries(el, Some(&elem_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out))
                    .collect();
                let arr_ct = if ct.starts_with("const ") {
                    format!("{} const", ct)
                } else {
                    format!("const {}", ct)
                };
                format!(
                    "vxl_list_{}_new({}LL, ({}[]){{ {} }})",
                    m,
                    elems.len(),
                    arr_ct,
                    rendered.join(", ")
                )
            }
        }
        ExprKind::Index { target, index } => {
            let tc = emit_expr_with_tries(target, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let ic = emit_expr_with_tries(index, Some(&TypeExpr::Int), ret_ty, ind, tmp_id, ctx, vars, pre_out);
            if let Some(t) = ctx.infer_expr_ty(target, vars) {
                if let Some(elem) = as_list(&t) {
                    return format!("vxl_list_{}_get({}, {})", c_mangle(elem), tc, ic);
                }
            }
            // Safe bounds-checked fallback when element type could not be inferred
            let tid = *tmp_id;
            *tmp_id += 1;
            pre_out.push_str(&format!("{}__auto_type _vxl_arr{} = {};\n", ind, tid, tc));
            pre_out.push_str(&format!("{}int64_t _vxl_idx{} = {};\n", ind, tid, ic));
            pre_out.push_str(&format!(
                "{}if (_vxl_idx{} < 0LL || _vxl_idx{} >= _vxl_arr{}.len || !_vxl_arr{}.data) {{ fprintf(stderr, \"VEXIL INDEX OUT OF BOUNDS\\n\"); exit(1); }}\n",
                ind, tid, tid, tid, tid
            ));
            format!("(_vxl_arr{}.data[_vxl_idx{}])", tid, tid)
        }
        ExprKind::Closure { .. } => "0LL".into(),
        ExprKind::EnumVariant { enum_name, variant, args } => {
            if ctx.enum_has_payloads(enum_name) {
                let rendered: Vec<String> = args.iter().enumerate().map(|(i, a)| {
                    let exp = ctx.enum_variant_payload_ty(enum_name, variant, i);
                    emit_expr_with_tries(a, exp, ret_ty, ind, tmp_id, ctx, vars, pre_out)
                }).collect();
                format!("vxl_{}_{}({})", enum_name, variant, rendered.join(", "))
            } else {
                format!("vxl_{}_{}", enum_name, variant)
            }
        }
        ExprKind::Try(inner) => {
            let inner_c = emit_expr_with_tries(inner, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let tid = *tmp_id;
            *tmp_id += 1;
            let rname = c_type(ret_ty);
            let inner_ty_c = ctx
                .infer_expr_ty(inner, vars)
                .map(|t| c_storage_type(&t))
                .unwrap_or_else(|| "__auto_type".into());
            pre_out.push_str(&format!("{}{} _vxl_t{} = {};\n", ind, inner_ty_c, tid, inner_c));
            if as_option(ret_ty).is_some() {
                pre_out.push_str(&format!(
                    "{}if (!_vxl_t{}.is_some) {{ return ({}){{ .is_some = 0 }}; }}\n",
                    ind, tid, rname
                ));
                format!("(_vxl_t{}.val)", tid)
            } else {
                pre_out.push_str(&format!(
                    "{}if (!_vxl_t{}.is_ok) {{ return ({}){{ .is_ok = 0, .err = _vxl_t{}.err }}; }}\n",
                    ind, tid, rname, tid
                ));
                format!("(_vxl_t{}.ok)", tid)
            }
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            let branch_ty = expected_ty.cloned().or_else(|| ctx.infer_expr_ty(e, vars));
            let cc = emit_expr_with_tries(cond, Some(&TypeExpr::Bool), ret_ty, ind, tmp_id, ctx, vars, pre_out);
            if expr_contains_try(then_expr) || expr_contains_try(else_expr) {
                let tid = *tmp_id;
                *tmp_id += 1;
                let res_ct = branch_ty
                    .as_ref()
                    .map(c_storage_type)
                    .unwrap_or_else(|| "int64_t".into());
                let inner_ind = format!("{}  ", ind);
                pre_out.push_str(&format!("{}{} _vxl_ife_{};\n", ind, res_ct, tid));
                pre_out.push_str(&format!("{}if ({}) {{\n", ind, strip_outer_parens(&cc)));
                let tc = emit_expr_with_tries(then_expr, branch_ty.as_ref(), ret_ty, &inner_ind, tmp_id, ctx, vars, pre_out);
                pre_out.push_str(&format!("{}_vxl_ife_{} = {};\n", inner_ind, tid, tc));
                pre_out.push_str(&format!("{}}} else {{\n", ind));
                let ec = emit_expr_with_tries(else_expr, branch_ty.as_ref(), ret_ty, &inner_ind, tmp_id, ctx, vars, pre_out);
                pre_out.push_str(&format!("{}_vxl_ife_{} = {};\n", inner_ind, tid, ec));
                pre_out.push_str(&format!("{}}}\n", ind));
                format!("_vxl_ife_{}", tid)
            } else {
                let tc = emit_expr_with_tries(then_expr, branch_ty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                let ec = emit_expr_with_tries(else_expr, branch_ty.as_ref(), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                format!("(({}) ? ({}) : ({}))", strip_outer_parens(&cc), tc, ec)
            }
        }
    }
}

// =============================================================================
// Vexil-Science v3.0 Hardened C-ABI (`--target cdylib`) + Python `ctypes` Wrapper
// =============================================================================

fn is_cdylib_scalar(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::Float | TypeExpr::Int | TypeExpr::Bool)
}

fn c_abi_param_ty(t: &TypeExpr) -> &'static str {
    match t {
        TypeExpr::Float => "double",
        TypeExpr::Int => "int64_t",
        TypeExpr::Bool => "int32_t",
        _ => "double",
    }
}

fn py_ctype_name(t: &TypeExpr) -> &'static str {
    match t {
        TypeExpr::Float => "ctypes.c_double",
        TypeExpr::Int => "ctypes.c_int64",
        TypeExpr::Bool => "ctypes.c_int32",
        _ => "ctypes.c_double",
    }
}

/// Emits a hardened C11 shared library with `#pragma STDC FP_CONTRACT OFF` and
/// `int32_t`-status C-ABI wrappers (`vxl_abi_<fn>`) enforcing `ptr != NULL`,
/// `isfinite()` on inputs & outputs, and `pre(...)` bounds before invoking the kernel.
fn emit_cdylib_pre_expr(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Int(v) => Some(format!("{}LL", v)),
        ExprKind::Float(v) => Some(format!("{:?}", v)),
        ExprKind::Bool(b) => Some(if *b { "1".to_string() } else { "0".to_string() }),
        ExprKind::Var(n) => Some(c_var_name(n)),
        ExprKind::Unary { op, expr } => {
            let inner = emit_cdylib_pre_expr(expr)?;
            match op {
                UnOp::Neg => Some(format!("(-({}))", inner)),
                UnOp::Not => Some(format!("(!({}))", inner)),
                _ => None,
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let l = emit_cdylib_pre_expr(lhs)?;
            let r = emit_cdylib_pre_expr(rhs)?;
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Eq => "==",
                BinOp::Ne => "!=",
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                BinOp::And => "&&",
                BinOp::Or => "||",
                _ => return None,
            };
            Some(format!("(({}) {} ({}))", l, sym, r))
        }
        _ => None,
    }
}

pub fn emit_cdylib_c(m: &Module, decisions: &[OptDecision]) -> String {
    // Clone module without `main` so emit_c never emits a duplicate main symbol or truncates later functions
    let mut lib_mod = m.clone();
    lib_mod.functions.retain(|f| f.name != "main");
    let base = emit_c(&lib_mod, decisions, false);
    let mut out = String::with_capacity(base.len() + 2048);
    out.push_str("#pragma STDC FP_CONTRACT OFF\n");
    out.push_str(&base);
    out.push_str("\n/* === Vexil-Science v3.0 Hardened C-ABI Boundary Wrappers === */\n");
    for f in &lib_mod.functions {
        if !f.params.iter().all(|p| is_cdylib_scalar(&p.ty)) || !is_cdylib_scalar(&f.ret_ty) {
            continue;
        }
        let mut sig_params: Vec<String> = f.params.iter()
            .map(|p| format!("{} {}", c_abi_param_ty(&p.ty), c_var_name(&p.name)))
            .collect();
        sig_params.push(format!("{}* vxl_out", c_abi_param_ty(&f.ret_ty)));
        out.push_str(&format!("int32_t vxl_abi_{}({}) {{\n", f.name, sig_params.join(", ")));
        out.push_str("    if (!vxl_out) return 1;\n");
        for p in &f.params {
            if matches!(p.ty, TypeExpr::Float) {
                out.push_str(&format!("    if (!isfinite({})) return 3;\n", c_var_name(&p.name)));
            }
        }
        for pre in &f.pre_conds {
            if let Some(cond_c) = emit_cdylib_pre_expr(pre) {
                out.push_str(&format!("    if (!({})) return 4;\n", cond_c));
            }
        }
        let call_args: Vec<String> = f.params.iter()
            .map(|p| {
                let vn = c_var_name(&p.name);
                if matches!(p.ty, TypeExpr::Bool) { format!("({} != 0)", vn) } else { vn }
            })
            .collect();
        let ret_expr = format!("{}({})", c_fn_name(&f.name), call_args.join(", "));
        if matches!(f.ret_ty, TypeExpr::Bool) {
            out.push_str(&format!("    *vxl_out = ({}) ? 1 : 0;\n", ret_expr));
        } else {
            out.push_str(&format!("    {} vxl_res = {};\n", c_abi_param_ty(&f.ret_ty), ret_expr));
            if matches!(f.ret_ty, TypeExpr::Float) {
                out.push_str("    if (!isfinite(vxl_res)) return 3;\n");
            }
            out.push_str("    *vxl_out = vxl_res;\n");
        }
        out.push_str("    return 0;\n}\n\n");
    }
    out
}

/// Emits a zero-dependency Python `ctypes` wrapper with explicit `argtypes`/`restype`,
/// `isfinite()` + `ValueError` boundary guards, and `.proof_cert.v2.json` sidecar loading.
pub fn emit_python_ctypes(
    m: &Module,
    lib_filename: &str,
    cert_filename: &str,
    unit_scales: &std::collections::HashMap<String, (f64, f64)>,
) -> String {
    let is_scalar_or_unit = |t: &TypeExpr| -> bool {
        if is_cdylib_scalar(t) { return true; }
        matches!(t, TypeExpr::Named(n, args) if args.is_empty() && unit_scales.contains_key(n))
    };
    let ctype_for = |t: &TypeExpr| -> &'static str {
        if matches!(t, TypeExpr::Named(n, args) if args.is_empty() && unit_scales.contains_key(n)) {
            "ctypes.c_double"
        } else {
            py_ctype_name(t)
        }
    };
    let unit_info = |t: &TypeExpr| -> Option<(String, f64, f64)> {
        if let TypeExpr::Named(n, args) = t {
            if args.is_empty() {
                if let Some(&(factor, offset)) = unit_scales.get(n) {
                    return Some((n.clone(), factor, offset));
                }
            }
        }
        None
    };

    let mut py = String::new();
    py.push_str("# Auto-generated by Vexil-Science v3.0 (`vexil build --target cdylib`)\n");
    py.push_str("# Unit-aware C-ABI wrapper: inputs in declared units are automatically normalized to SI.\n");
    py.push_str("import ctypes\nimport json\nimport math\nimport os\n\n");
    py.push_str("_DIR = os.path.dirname(os.path.abspath(__file__))\n");
    py.push_str(&format!("_LIB = ctypes.CDLL(os.path.join(_DIR, {:?}))\n", lib_filename));
    py.push_str(&format!("with open(os.path.join(_DIR, {:?}), 'r', encoding='utf-8') as _f:\n", cert_filename));
    py.push_str("    CERT = json.load(_f)\n\n");
    py.push_str("_STATUS_ERR = {\n    1: 'NULL_PTR',\n    2: 'BAD_LEN',\n    3: 'NON_FINITE (NaN/Inf rejected at C-ABI boundary)',\n    4: 'PRE_VIOLATION',\n    5: 'UNIT_MISMATCH',\n}\n\n");
    for f in &m.functions {
        if f.name == "main" {
            continue;
        }
        if !f.params.iter().all(|p| is_scalar_or_unit(&p.ty)) || !is_scalar_or_unit(&f.ret_ty) {
            continue;
        }
        let mut argtypes: Vec<String> = f.params.iter().map(|p| ctype_for(&p.ty).to_string()).collect();
        argtypes.push(format!("ctypes.POINTER({})", ctype_for(&f.ret_ty)));
        py.push_str(&format!("_LIB.vxl_abi_{}.argtypes = [{}]\n", f.name, argtypes.join(", ")));
        py.push_str(&format!("_LIB.vxl_abi_{}.restype = ctypes.c_int32\n", f.name));
        let pnames: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
        let doc_params: Vec<String> = f.params.iter().map(|p| {
            if let Some((u, _, _)) = unit_info(&p.ty) {
                format!("{}: {}", p.name, u)
            } else {
                format!("{}: {}", p.name, p.ty.display_str())
            }
        }).collect();
        let doc_ret = if let Some((u, _, _)) = unit_info(&f.ret_ty) { u.to_string() } else { f.ret_ty.display_str() };
        py.push_str(&format!("def {}({}):\n", f.name, pnames.join(", ")));
        py.push_str(&format!("    \"\"\"Vexil-Science C-ABI kernel ({}) -> {}\"\"\"\n", doc_params.join(", "), doc_ret));
        for p in &f.params {
            if let Some((_, factor, offset)) = unit_info(&p.ty) {
                py.push_str(&format!("    {} = float({})\n    if not math.isfinite({}):\n        raise ValueError('Vexil C-ABI rejected non-finite argument `{}`')\n", p.name, p.name, p.name, p.name));
                if (factor - 1.0).abs() > 0.0 || offset != 0.0 {
                    py.push_str(&format!("    {} = ({} * {:?}) + {:?}\n", p.name, p.name, factor, offset));
                }
            } else if matches!(p.ty, TypeExpr::Float) {
                py.push_str(&format!("    {} = float({})\n    if not math.isfinite({}):\n        raise ValueError('Vexil C-ABI rejected non-finite argument `{}`')\n", p.name, p.name, p.name, p.name));
            } else if matches!(p.ty, TypeExpr::Int) {
                py.push_str(&format!("    {} = int({})\n", p.name, p.name));
            } else if matches!(p.ty, TypeExpr::Bool) {
                py.push_str(&format!("    {} = 1 if bool({}) else 0\n", p.name, p.name));
            }
        }
        py.push_str(&format!("    _out = {}()\n", ctype_for(&f.ret_ty)));
        let mut cargs = pnames.clone();
        cargs.push("ctypes.byref(_out)".to_string());
        py.push_str(&format!("    _rc = _LIB.vxl_abi_{}({})\n", f.name, cargs.join(", ")));
        py.push_str("    if _rc != 0:\n");
        py.push_str("        raise ValueError(f'Vexil C-ABI error {_rc}: {_STATUS_ERR.get(_rc, \"UNKNOWN\")}')\n");
        if matches!(f.ret_ty, TypeExpr::Bool) {
            py.push_str("    return bool(_out.value)\n\n");
        } else if let Some((_, factor, offset)) = unit_info(&f.ret_ty) {
            if (factor - 1.0).abs() > 0.0 || offset != 0.0 {
                py.push_str(&format!("    return (_out.value - {:?}) / {:?}\n\n", offset, factor));
            } else {
                py.push_str("    return _out.value\n\n");
            }
        } else {
            py.push_str("    return _out.value\n\n");
        }
    }
    py
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_c_contains_enum_switch_and_list_helpers() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("c_test".into()),
            structs: vec![],
            enums: vec![EnumDecl {
                name: "Color".into(),
                variants: vec!["Red".into(), "Green".into(), "Blue".into()],
                variant_payloads: vec![vec![], vec![], vec![]],
                span: sp,
            }],
            tests: vec![],
            functions: vec![FnDecl {
                name: "color_val".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "c".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Named("Color".into(), vec![]),
                    span: sp,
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
                        value: Expr {
                            kind: ExprKind::ListLit(vec![
                                Expr { kind: ExprKind::Int(10), span: sp },
                                Expr { kind: ExprKind::Int(20), span: sp },
                            ]),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Match {
                        scrutinee: Expr { kind: ExprKind::Var("c".into()), span: sp },
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::EnumVariant { enum_name: "Color".into(), variant: "Red".into() , bindings: vec![] },
                                body: vec![Stmt::Return {
                                    value: Some(Expr {
                                        kind: ExprKind::Index {
                                            target: Box::new(Expr { kind: ExprKind::Var("xs".into()), span: sp }),
                                            index: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                        },
                                        span: sp,
                                    }),
                                    span: sp,
                                }],
                                span: sp,
                            },
                            MatchArm {
                                pattern: MatchPattern::Wildcard,
                                body: vec![Stmt::Return {
                                    value: Some(Expr {
                                        kind: ExprKind::Call {
                                            callee: "len".into(),
                                            args: vec![Expr { kind: ExprKind::Var("xs".into()), span: sp }],
                                        },
                                        span: sp,
                                    }),
                                    span: sp,
                                }],
                                span: sp,
                            },
                        ],
                        span: sp,
                    },
                    Stmt::Return { value: Some(Expr { kind: ExprKind::Int(0), span: sp }), span: sp },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("typedef enum vxl_Color"));
        assert!(c.contains("vxl_Color_Red = 0"));
        assert!(c.contains("typedef struct vxl_list_int"));
        assert!(c.contains("switch (c)"));
        assert!(c.contains("case vxl_Color_Red:"));
        assert!(c.contains("vxl_list_int_get(xs, 0LL)"));
        assert!(c.contains("((xs).len)"));
    }

    #[test]
    fn emit_c_v03_option_result_try_and_map() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let res_ty = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let opt_ty = TypeExpr::Named("Option".into(), vec![TypeExpr::Int]);
        let map_ty = TypeExpr::Named("Map".into(), vec![TypeExpr::Str, TypeExpr::Int]);
        let m = Module {
            impls: vec![],
            name: Some("v03_c".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![
                FnDecl {
                    name: "safe_div".into(), type_params: Vec::new(),
                    params: vec![
                        Param { name: "a".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp },
                        Param { name: "b".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp },
                    ],
                    effects: vec![],
                    ret_ty: res_ty.clone(),
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        Stmt::If {
                            cond: Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Eq,
                                    lhs: Box::new(Expr { kind: ExprKind::Var("b".into()), span: sp }),
                                    rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                },
                                span: sp,
                            },
                            then_body: vec![Stmt::Return {
                                value: Some(Expr {
                                    kind: ExprKind::Call {
                                        callee: "Err".into(),
                                        args: vec![Expr { kind: ExprKind::Str("div0".into()), span: sp }],
                                    },
                                    span: sp,
                                }),
                                span: sp,
                            }],
                            else_body: vec![],
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Call {
                                    callee: "Ok".into(),
                                    args: vec![Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Div,
                                            lhs: Box::new(Expr { kind: ExprKind::Var("a".into()), span: sp }),
                                            rhs: Box::new(Expr { kind: ExprKind::Var("b".into()), span: sp }),
                                        },
                                        span: sp,
                                    }],
                                },
                                span: sp,
                            }),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
                FnDecl {
                    name: "chain".into(), type_params: Vec::new(),
                    params: vec![
                        Param { name: "a".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp },
                        Param { name: "b".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp },
                    ],
                    effects: vec![],
                    ret_ty: res_ty,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        Stmt::Let {
                            name: "q".into(),
                            ownership: Ownership::Let,
                            ty: None,
                            value: Expr {
                                kind: ExprKind::Try(Box::new(Expr {
                                    kind: ExprKind::Call {
                                        callee: "safe_div".into(),
                                        args: vec![
                                            Expr { kind: ExprKind::Var("a".into()), span: sp },
                                            Expr { kind: ExprKind::Var("b".into()), span: sp },
                                        ],
                                    },
                                    span: sp,
                                })),
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Call {
                                    callee: "Ok".into(),
                                    args: vec![Expr { kind: ExprKind::Var("q".into()), span: sp }],
                                },
                                span: sp,
                            }),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
                FnDecl {
                    name: "lookup".into(), type_params: Vec::new(),
                    params: vec![Param { name: "m".into(), ownership: Ownership::Let, ty: map_ty, span: sp }],
                    effects: vec![],
                    ret_ty: opt_ty,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        Stmt::Let {
                            name: "v".into(),
                            ownership: Ownership::Let,
                            ty: None,
                            value: Expr {
                                kind: ExprKind::Try(Box::new(Expr {
                                    kind: ExprKind::Call {
                                        callee: "map_get".into(),
                                        args: vec![
                                            Expr { kind: ExprKind::Var("m".into()), span: sp },
                                            Expr { kind: ExprKind::Str("a".into()), span: sp },
                                        ],
                                    },
                                    span: sp,
                                })),
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Call {
                                    callee: "Some".into(),
                                    args: vec![Expr { kind: ExprKind::Var("v".into()), span: sp }],
                                },
                                span: sp,
                            }),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
            ], units: Vec::new(), laws: Vec::new() };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("typedef struct { int is_some; int64_t val; } vxl_opt_int;"));
        assert!(c.contains("typedef struct { int is_ok; int64_t ok; const char* err; } vxl_res_int_str;"));
        assert!(c.contains("typedef struct vxl_map_str_int"));
        assert!(c.contains("vxl_str_eq(m.inner->entries[i].key, k)"));
        assert!(c.contains("if (!_vxl_t0.is_ok) { return (vxl_res_int_str){ .is_ok = 0, .err = _vxl_t0.err }; }"));
        assert!(c.contains("if (!_vxl_t0.is_some) { return (vxl_opt_int){ .is_some = 0 }; }"));
        assert!(c.contains("if (b == 0LL)"), "expected clean `if (b == 0LL)` without extra parens, got:\n{}", c);
        assert!(!c.contains("if ((b == 0LL))"));
    }

    #[test]
    fn emit_c_v05_strings_lists_clock_and_clean_if() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v05_c".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "demo".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec!["clock".into()],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "s".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "str_concat".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Str("v".into()), span: sp },
                                    Expr {
                                        kind: ExprKind::Call {
                                            callee: "int_to_str".into(),
                                            args: vec![Expr { kind: ExprKind::Int(5), span: sp }],
                                        },
                                        span: sp,
                                    },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::If {
                        cond: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(Expr {
                                    kind: ExprKind::Call {
                                        callee: "str_len".into(),
                                        args: vec![Expr { kind: ExprKind::Var("s".into()), span: sp }],
                                    },
                                    span: sp,
                                }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                            },
                            span: sp,
                        },
                        then_body: vec![Stmt::Let {
                            name: "xs".into(),
                            ownership: Ownership::Let,
                            ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Int])),
                            value: Expr {
                                kind: ExprKind::ListLit(vec![Expr { kind: ExprKind::Int(3), span: sp }]),
                                span: sp,
                            },
                            span: sp,
                        }],
                        else_body: vec![],
                        span: sp,
                    },
                    Stmt::Let {
                        name: "nums".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "list_push".into(),
                                args: vec![
                                    Expr {
                                        kind: ExprKind::ListLit(vec![Expr { kind: ExprKind::Int(10), span: sp }]),
                                        span: sp,
                                    },
                                    Expr { kind: ExprKind::Int(20), span: sp },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "lo".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "list_min".into(),
                                args: vec![Expr { kind: ExprKind::Var("nums".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "hi".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "list_max".into(),
                                args: vec![Expr { kind: ExprKind::Var("nums".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Add,
                                lhs: Box::new(Expr {
                                    kind: ExprKind::Call {
                                        callee: "list_sum".into(),
                                        args: vec![Expr { kind: ExprKind::Var("nums".into()), span: sp }],
                                    },
                                    span: sp,
                                }),
                                rhs: Box::new(Expr {
                                    kind: ExprKind::Call { callee: "now_ms".into(), args: vec![] },
                                    span: sp,
                                }),
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("#include <time.h>"));
        assert!(c.contains("clock_gettime(CLOCK_MONOTONIC, &ts)"));
        assert!(c.contains("vxl_str_concat(\"v\", vxl_int_to_str(5LL))"));
        assert!(c.contains("vxl_list_int_push("));
        assert!(c.contains("vxl_list_sum(nums)"));
        assert!(c.contains("vxl_list_min(nums)"));
        assert!(c.contains("vxl_list_max(nums)"));
        assert!(c.contains("vxl_now_ms()"));
        assert!(c.contains("if (vxl_str_len(s) == 2LL)"));
        assert!(!c.contains("if (("));
    }

    #[test]
    fn emit_c_v06_fs_io_and_json_builtins() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let res_str_str = TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]);
        let m = Module {
            impls: vec![],
            name: Some("v06_demo".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "save_and_load".into(), type_params: Vec::new(),
                params: vec![Param {
                    name: "path".into(),
                    ownership: Ownership::Let,
                    ty: TypeExpr::Str,
                    span: sp,
                }],
                effects: vec!["fs".into()],
                ret_ty: res_str_str,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "k1".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "json_kv_str".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Str("lang".into()), span: sp },
                                    Expr {
                                        kind: ExprKind::Call {
                                            callee: "json_escape".into(),
                                            args: vec![Expr { kind: ExprKind::Str("vexil".into()), span: sp }],
                                        },
                                        span: sp,
                                    },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "k2".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "json_kv_int".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Str("ver".into()), span: sp },
                                    Expr { kind: ExprKind::Int(6), span: sp },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "payload".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "str_concat".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Var("k1".into()), span: sp },
                                    Expr { kind: ExprKind::Var("k2".into()), span: sp },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "n".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Try(Box::new(Expr {
                                kind: ExprKind::Call {
                                    callee: "fs_write".into(),
                                    args: vec![
                                        Expr { kind: ExprKind::Var("path".into()), span: sp },
                                        Expr { kind: ExprKind::Var("payload".into()), span: sp },
                                    ],
                                },
                                span: sp,
                            })),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "exists".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "fs_exists".into(),
                                args: vec![Expr { kind: ExprKind::Var("path".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "assert".into(),
                                args: vec![Expr { kind: ExprKind::Var("exists".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "assert".into(),
                                args: vec![Expr {
                                    kind: ExprKind::Binary {
                                        op: BinOp::Ge,
                                        lhs: Box::new(Expr { kind: ExprKind::Var("n".into()), span: sp }),
                                        rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                    },
                                    span: sp,
                                }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "content".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Try(Box::new(Expr {
                                kind: ExprKind::Call {
                                    callee: "fs_read".into(),
                                    args: vec![Expr { kind: ExprKind::Var("path".into()), span: sp }],
                                },
                                span: sp,
                            })),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Call {
                                callee: "Ok".into(),
                                args: vec![Expr { kind: ExprKind::Var("content".into()), span: sp }],
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("static inline bool vxl_fs_exists(const char* path)"));
        assert!(c.contains("static inline vxl_res_str_str vxl_fs_read(const char* path)"));
        assert!(c.contains("static inline vxl_res_int_str vxl_fs_write(const char* path, const char* content)"));
        assert!(c.contains("static inline const char* vxl_json_escape(const char* s)"));
        assert!(c.contains("static inline const char* vxl_json_kv_str(const char* k, const char* v)"));
        assert!(c.contains("static inline const char* vxl_json_kv_int(const char* k, int64_t v)"));
        assert!(c.contains("vxl_fs_write(path, payload)"));
        assert!(c.contains("vxl_fs_exists(path)"));
        assert!(c.contains("vxl_fs_read(path)"));
        assert!(c.contains(r#"vxl_json_kv_str("lang", vxl_json_escape("vexil"))"#));
        assert!(c.contains(r#"vxl_json_kv_int("ver", 6LL)"#));
    }

    #[test]
    fn emit_c_v1_safety_floats_stderr_exit_code_and_format_escape() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v1_safety".into()),
            structs: vec![
                StructDecl {
                    name: "Outer".into(),
                    fields: vec![FieldDecl {
                        name: "items".into(),
                        ty: TypeExpr::Named("List".into(), vec![TypeExpr::Named("Inner".into(), vec![])]),
                        span: sp,
                    }],
                    span: sp,
                },
                StructDecl {
                    name: "Inner".into(),
                    fields: vec![FieldDecl {
                        name: "v".into(),
                        ty: TypeExpr::Int,
                        span: sp,
                    }],
                    span: sp,
                },
            ],
            enums: vec![],
            tests: vec![TestDecl {
                name: "100% %s %n */ pass".into(),
                body: vec![Stmt::ExprStmt {
                    expr: Expr {
                        kind: ExprKind::Call {
                            callee: "assert".into(),
                            args: vec![Expr { kind: ExprKind::Bool(true), span: sp }],
                        },
                        span: sp,
                    },
                    span: sp,
                }],
                span: sp,
            }],
            functions: vec![FnDecl {
                name: "main".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec!["io".into()],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "f".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "int_to_float".into(),
                                args: vec![Expr { kind: ExprKind::Int(42), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "s".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "float_to_str".into(),
                                args: vec![Expr { kind: ExprKind::Var("f".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "eprintln".into(),
                                args: vec![Expr { kind: ExprKind::Var("s".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "eprint".into(),
                                args: vec![Expr { kind: ExprKind::Str("err:".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "default".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Int(i64::MIN),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "tiny".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Float(1e-15),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Call {
                                callee: "float_to_int".into(),
                                args: vec![Expr { kind: ExprKind::Var("f".into()), span: sp }],
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };

        let c_main = emit_c(&m, &[], false);
        assert!(c_main.contains("VXL_MAYBE_UNUSED"));
        assert!(c_main.contains("vxl_int_to_float(42LL)"));
        assert!(c_main.contains("vxl_float_to_str(f)"));
        assert!(c_main.contains("vxl_float_to_int(f)"));
        assert!(c_main.contains("vxl_eprintln(s)"));
        assert!(c_main.contains("vxl_eprint(\"err:\")"));
        assert!(c_main.contains("%.17g"));
        assert!(c_main.contains("return (int)(vxl_float_to_int(f));"));
        assert!(c_main.contains("vxl_v_default = (-9223372036854775807LL - 1LL)"));
        assert!(c_main.contains("1e-15"));
        // Verify Inner and vxl_list_Inner are emitted before Outer
        let pos_inner = c_main.find("typedef struct vxl_Inner").expect("Inner missing");
        let pos_list = c_main.find("typedef struct vxl_list_Inner").expect("list_Inner missing");
        let pos_outer = c_main.find("typedef struct vxl_Outer").expect("Outer missing");
        assert!(pos_inner < pos_list && pos_list < pos_outer);

        let c_test = emit_c(&m, &[], true);
        assert!(c_test.contains("printf(\"[PASS] test %zu: %s\\n\", (size_t)1, \"100% %s %n */ pass\")"));
        assert!(!c_test.contains("/* test 100% %s %n */"));
    }

    #[test]
    fn emit_c_while_try_and_shortcircuit_and_try() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let res_bool = TypeExpr::Named("Result".into(), vec![TypeExpr::Bool, TypeExpr::Str]);
        let res_int = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let m = Module {
            impls: vec![],
            name: Some("try_cf".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![
                FnDecl {
                    name: "probe".into(), type_params: Vec::new(),
                    params: vec![],
                    effects: vec![],
                    ret_ty: res_bool,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Call {
                                callee: "Ok".into(),
                                args: vec![Expr { kind: ExprKind::Bool(false), span: sp }],
                            },
                            span: sp,
                        }),
                        span: sp,
                    }],
                    span: sp,
                },
                FnDecl {
                    name: "runner".into(), type_params: Vec::new(),
                    params: vec![Param { name: "flag".into(), ownership: Ownership::Let, ty: TypeExpr::Bool, span: sp }],
                    effects: vec![],
                    ret_ty: res_int,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        Stmt::While {
                            cond: Expr {
                                kind: ExprKind::Try(Box::new(Expr {
                                    kind: ExprKind::Call { callee: "probe".into(), args: vec![] },
                                    span: sp,
                                })),
                                span: sp,
                            },
                            body: vec![],
                            span: sp,
                        },
                        Stmt::If {
                            cond: Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::And,
                                    lhs: Box::new(Expr { kind: ExprKind::Var("flag".into()), span: sp }),
                                    rhs: Box::new(Expr {
                                        kind: ExprKind::Try(Box::new(Expr {
                                            kind: ExprKind::Call { callee: "probe".into(), args: vec![] },
                                            span: sp,
                                        })),
                                        span: sp,
                                    }),
                                },
                                span: sp,
                            },
                            then_body: vec![Stmt::Return {
                                value: Some(Expr {
                                    kind: ExprKind::Call {
                                        callee: "Ok".into(),
                                        args: vec![Expr { kind: ExprKind::Int(1), span: sp }],
                                    },
                                    span: sp,
                                }),
                                span: sp,
                            }],
                            else_body: vec![],
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Call {
                                    callee: "Ok".into(),
                                    args: vec![Expr { kind: ExprKind::Int(0), span: sp }],
                                },
                                span: sp,
                            }),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
            ], units: Vec::new(), laws: Vec::new() };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("while (1) {"));
        assert!(c.contains("if (!(_vxl_t0.ok)) { break; }"));
        assert!(c.contains("bool _vxl_sc1 = (flag);"));
        assert!(c.contains("if (_vxl_sc1) {"));
    }

    #[test]
    fn emit_c_compiles_strict_and_executes_wave2_builtins_and_exit_code() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let map_ty = TypeExpr::Named("Map".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let m = Module {
            impls: vec![],
            name: Some("w2_e2e".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "main".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec!["io".into()],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "f".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "int_to_float".into(),
                                args: vec![Expr { kind: ExprKind::Int(42), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "pi".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Float),
                        value: Expr { kind: ExprKind::Float(3.141592653589793), span: sp },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "pi_s".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Str),
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "float_to_str".into(),
                                args: vec![Expr { kind: ExprKind::Var("pi".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "m".into(),
                        ownership: Ownership::Mut,
                        ty: Some(map_ty),
                        value: Expr {
                            kind: ExprKind::Call { callee: "map_new".into(), args: vec![] },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "map_set".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Var("m".into()), span: sp },
                                    Expr { kind: ExprKind::Int(1), span: sp },
                                    Expr { kind: ExprKind::Var("pi_s".into()), span: sp },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "println".into(),
                                args: vec![Expr { kind: ExprKind::Var("pi_s".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "eprint".into(),
                                args: vec![Expr { kind: ExprKind::Str("E1:".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Call {
                                callee: "eprintln".into(),
                                args: vec![Expr { kind: ExprKind::Str("E2".into()), span: sp }],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Call {
                                callee: "float_to_int".into(),
                                args: vec![Expr { kind: ExprKind::Var("f".into()), span: sp }],
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };

        let c_code = emit_c(&m, &[], false);
        assert!(!c_code.contains("if (("));

        let pid = std::process::id();
        let c_path = std::env::temp_dir().join(format!("vxl_w2_ut_{}.c", pid));
        std::fs::write(&c_path, &c_code).expect("write temp c");

        for cc in ["gcc", "clang"] {
            let probe = std::process::Command::new(cc).arg("--version").output();
            if probe.map(|o| o.status.success()).unwrap_or(false) {
                let bin_path = std::env::temp_dir().join(format!("vxl_w2_ut_{}_{}", cc, pid));
                let comp = std::process::Command::new(cc)
                    .args([
                        "-std=gnu11",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        "-O2",
                        "-pthread",
                    ])
                    .arg(&c_path)
                    .arg("-o")
                    .arg(&bin_path)
                    .output()
                    .expect("run compiler");
                assert!(
                    comp.status.success(),
                    "{} strict compile failed:\n{}",
                    cc,
                    String::from_utf8_lossy(&comp.stderr)
                );
                let run = std::process::Command::new(&bin_path).output().expect("run bin");
                assert_eq!(run.status.code(), Some(42), "{} wrong exit code", cc);
                assert_eq!(
                    String::from_utf8_lossy(&run.stdout),
                    "3.141592654\n",
                    "{} wrong stdout",
                    cc
                );
                assert_eq!(
                    String::from_utf8_lossy(&run.stderr),
                    "E1:E2\n",
                    "{} wrong stderr",
                    cc
                );
                let _ = std::fs::remove_file(&bin_path);
            }
        }
        let _ = std::fs::remove_file(&c_path);
    }

    #[test]
    fn emit_c_v1_for_in_break_continue_if_expr_and_option_result_match() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let call = |name: &str, args: Vec<Expr>| Expr {
            kind: ExprKind::Call { callee: name.into(), args },
            span: sp,
        };
        let var = |name: &str| Expr { kind: ExprKind::Var(name.into()), span: sp };
        let int_e = |n: i64| Expr { kind: ExprKind::Int(n), span: sp };
        let str_e = |s: &str| Expr { kind: ExprKind::Str(s.into()), span: sp };
        let bool_e = |b: bool| Expr { kind: ExprKind::Bool(b), span: sp };
        let bin = |op: BinOp, l: Expr, r: Expr| Expr {
            kind: ExprKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) },
            span: sp,
        };

        let opt_str = TypeExpr::Named("Option".into(), vec![TypeExpr::Str]);
        let res_int = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let map_si = TypeExpr::Named("Map".into(), vec![TypeExpr::Str, TypeExpr::Int]);
        let list_str = TypeExpr::Named("List".into(), vec![TypeExpr::Str]);

        let m = Module {
            impls: vec![],
            name: Some("v1_cf_and_exprs".into()),
            structs: vec![],
            enums: vec![EnumDecl {
                name: "Action".into(),
                variants: vec!["Stop".into(), "Go".into()],
                variant_payloads: vec![vec![], vec![]],
                span: sp,
            }],
            tests: vec![TestDecl {
                name: "v1_smoke_test".into(),
                body: vec![Stmt::ExprStmt {
                    expr: call("assert", vec![bin(BinOp::Ge, call("arg_count", vec![]), int_e(1))]),
                    span: sp,
                }],
                span: sp,
            }],
            functions: vec![
                // Function exercising IfExpr with `?` short-circuiting
                FnDecl {
                    name: "cond_try".into(), type_params: Vec::new(),
                    params: vec![Param {
                        name: "use_ok".into(),
                        ownership: Ownership::Let,
                        ty: TypeExpr::Bool,
                        span: sp,
                    }],
                    effects: vec![],
                    ret_ty: res_int.clone(),
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        Stmt::Let {
                            name: "v".into(),
                            ownership: Ownership::Let,
                            ty: Some(TypeExpr::Int),
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(var("use_ok")),
                                    then_expr: Box::new(Expr {
                                        kind: ExprKind::Try(Box::new(call("str_to_int", vec![str_e("77")]))),
                                        span: sp,
                                    }),
                                    else_expr: Box::new(Expr {
                                        kind: ExprKind::Try(Box::new(call("str_to_int", vec![str_e("bad")]))),
                                        span: sp,
                                    }),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Return {
                            value: Some(call("Ok", vec![var("v")])),
                            span: sp,
                        },
                    ],
                    span: sp,
                },
                FnDecl {
                    name: "main".into(), type_params: Vec::new(),
                    params: vec![],
                    effects: vec!["io".into()],
                    ret_ty: TypeExpr::Int,
                    pre_conds: vec![],
                    post_conds: vec![],
                    body: vec![
                        // Nested ForIn + discard `_` + break + continue
                        Stmt::Let {
                            name: "total".into(),
                            ownership: Ownership::Mut,
                            ty: Some(TypeExpr::Int),
                            value: int_e(0),
                            span: sp,
                        },
                        Stmt::ForIn {
                            var: "x".into(),
                            iter: Expr {
                                kind: ExprKind::ListLit(vec![int_e(1), int_e(2), int_e(3), int_e(4), int_e(5)]),
                                span: sp,
                            },
                            body: vec![
                                Stmt::If {
                                    cond: bin(BinOp::Eq, var("x"), int_e(2)),
                                    then_body: vec![Stmt::Continue { span: sp }],
                                    else_body: vec![],
                                    span: sp,
                                },
                                Stmt::If {
                                    cond: bin(BinOp::Eq, var("x"), int_e(5)),
                                    then_body: vec![Stmt::Break { span: sp }],
                                    else_body: vec![],
                                    span: sp,
                                },
                                Stmt::ForIn {
                                    var: "_".into(),
                                    iter: Expr {
                                        kind: ExprKind::ListLit(vec![int_e(10), int_e(20)]),
                                        span: sp,
                                    },
                                    body: vec![Stmt::Assign {
                                        name: "total".into(),
                                        value: bin(BinOp::Add, var("total"), var("x")),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        // x in {1, 3, 4}, each added twice => 2 * (1 + 3 + 4) = 16
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, var("total"), int_e(16))]),
                            span: sp,
                        },
                        // IfExpr propagating expected types to [], None, Ok, Err, map_new()
                        Stmt::Let {
                            name: "empty_or_list".into(),
                            ownership: Ownership::Let,
                            ty: Some(list_str),
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(bool_e(true)),
                                    then_expr: Box::new(Expr { kind: ExprKind::ListLit(vec![]), span: sp }),
                                    else_expr: Box::new(Expr { kind: ExprKind::ListLit(vec![str_e("a")]), span: sp }),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("empty_or_list")]), int_e(0))]),
                            span: sp,
                        },
                        Stmt::Let {
                            name: "unannot_list".into(),
                            ownership: Ownership::Let,
                            ty: None,
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(bool_e(false)),
                                    then_expr: Box::new(Expr { kind: ExprKind::ListLit(vec![]), span: sp }),
                                    else_expr: Box::new(Expr { kind: ExprKind::ListLit(vec![str_e("hi")]), span: sp }),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("unannot_list")]), int_e(1))]),
                            span: sp,
                        },
                        Stmt::Let {
                            name: "maybe_s".into(),
                            ownership: Ownership::Let,
                            ty: Some(opt_str),
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(bool_e(false)),
                                    then_expr: Box::new(var("None")),
                                    else_expr: Box::new(call("Some", vec![str_e("vexil")])),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Let {
                            name: "opt_hit".into(),
                            ownership: Ownership::Mut,
                            ty: Some(TypeExpr::Int),
                            value: int_e(0),
                            span: sp,
                        },
                        Stmt::Match {
                            scrutinee: var("maybe_s"),
                            arms: vec![
                                MatchArm {
                                    pattern: MatchPattern::OptionSome("s".into()),
                                    body: vec![Stmt::Assign {
                                        name: "opt_hit".into(),
                                        value: call("str_len", vec![var("s")]),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                                MatchArm {
                                    pattern: MatchPattern::OptionNone,
                                    body: vec![Stmt::Assign { name: "opt_hit".into(), value: int_e(-1), span: sp }],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, var("opt_hit"), int_e(5))]),
                            span: sp,
                        },
                        // IfExpr with Ok/Err and Result match (including `_` binding)
                        Stmt::Let {
                            name: "res_val".into(),
                            ownership: Ownership::Let,
                            ty: None,
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(bool_e(true)),
                                    then_expr: Box::new(call("Ok", vec![int_e(42)])),
                                    else_expr: Box::new(call("Err", vec![str_e("fail")])),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Match {
                            scrutinee: var("res_val"),
                            arms: vec![
                                MatchArm {
                                    pattern: MatchPattern::ResultOk("n".into()),
                                    body: vec![Stmt::ExprStmt {
                                        expr: call("assert", vec![bin(BinOp::Eq, var("n"), int_e(42))]),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                                MatchArm {
                                    pattern: MatchPattern::ResultErr("_".into()),
                                    body: vec![Stmt::ExprStmt {
                                        expr: call("assert", vec![bool_e(false)]),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        // IfExpr with map_new()
                        Stmt::Let {
                            name: "m_if".into(),
                            ownership: Ownership::Mut,
                            ty: Some(map_si),
                            value: Expr {
                                kind: ExprKind::IfExpr {
                                    cond: Box::new(bool_e(true)),
                                    then_expr: Box::new(call("map_new", vec![])),
                                    else_expr: Box::new(call("map_new", vec![])),
                                },
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("m_if")]), int_e(0))]),
                            span: sp,
                        },
                        // Break inside Option match inside While loop + Enum match break inside loop
                        Stmt::Let {
                            name: "steps".into(),
                            ownership: Ownership::Mut,
                            ty: Some(TypeExpr::Int),
                            value: int_e(0),
                            span: sp,
                        },
                        Stmt::While {
                            cond: bool_e(true),
                            body: vec![
                                Stmt::Assign {
                                    name: "steps".into(),
                                    value: bin(BinOp::Add, var("steps"), int_e(1)),
                                    span: sp,
                                },
                                Stmt::Match {
                                    scrutinee: Expr {
                                        kind: ExprKind::IfExpr {
                                            cond: Box::new(bin(BinOp::Eq, var("steps"), int_e(3))),
                                            then_expr: Box::new(var("None")),
                                            else_expr: Box::new(call("Some", vec![var("steps")])),
                                        },
                                        span: sp,
                                    },
                                    arms: vec![
                                        MatchArm {
                                            pattern: MatchPattern::OptionNone,
                                            body: vec![Stmt::Break { span: sp }],
                                            span: sp,
                                        },
                                        MatchArm {
                                            pattern: MatchPattern::OptionSome("_".into()),
                                            body: vec![Stmt::Continue { span: sp }],
                                            span: sp,
                                        },
                                    ],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, var("steps"), int_e(3))]),
                            span: sp,
                        },
                        // Enum match with `break` inside loop
                        Stmt::Let {
                            name: "enum_loops".into(),
                            ownership: Ownership::Mut,
                            ty: Some(TypeExpr::Int),
                            value: int_e(0),
                            span: sp,
                        },
                        Stmt::While {
                            cond: bool_e(true),
                            body: vec![
                                Stmt::Assign {
                                    name: "enum_loops".into(),
                                    value: bin(BinOp::Add, var("enum_loops"), int_e(1)),
                                    span: sp,
                                },
                                Stmt::Match {
                                    scrutinee: Expr {
                                        kind: ExprKind::EnumVariant {
                                            enum_name: "Action".into(),
                                            variant: "Stop".into(), args: vec![] },
                                        span: sp,
                                    },
                                    arms: vec![
                                        MatchArm {
                                            pattern: MatchPattern::EnumVariant {
                                                enum_name: "Action".into(),
                                                variant: "Stop".into(), bindings: vec![] },
                                            body: vec![Stmt::Break { span: sp }],
                                            span: sp,
                                        },
                                        MatchArm {
                                            pattern: MatchPattern::Wildcard,
                                            body: vec![],
                                            span: sp,
                                        },
                                    ],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![bin(BinOp::Eq, var("enum_loops"), int_e(1))]),
                            span: sp,
                        },
                        // Verify IfExpr with `?` short-circuiting works
                        Stmt::Match {
                            scrutinee: call("cond_try", vec![bool_e(true)]),
                            arms: vec![
                                MatchArm {
                                    pattern: MatchPattern::ResultOk("v".into()),
                                    body: vec![Stmt::ExprStmt {
                                        expr: call("assert", vec![bin(BinOp::Eq, var("v"), int_e(77))]),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                                MatchArm {
                                    pattern: MatchPattern::Wildcard,
                                    body: vec![Stmt::ExprStmt {
                                        expr: call("assert", vec![bool_e(false)]),
                                        span: sp,
                                    }],
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: call("assert", vec![call("is_err", vec![call("cond_try", vec![bool_e(false)])])]),
                            span: sp,
                        },
                        Stmt::Return { value: Some(int_e(0)), span: sp },
                    ],
                    span: sp,
                },
            ], units: Vec::new(), laws: Vec::new() };

        let c_code = emit_c(&m, &[], false);
        assert!(c_code.contains("_vxl_iter_"));
        assert!(c_code.contains("_vxl_idx_"));
        assert!(c_code.contains("_vxl_m_"));
        assert!(c_code.contains("break;"));
        assert!(c_code.contains("continue;"));

        let pid = std::process::id();
        let c_path = std::env::temp_dir().join(format!("vxl_v1_cf_{}.c", pid));
        std::fs::write(&c_path, &c_code).expect("write temp c");

        // Compile & execute with GCC (ASan + UBSan + LSan) and Clang (-Werror)
        for (cc, extra_flags) in [
            ("gcc", vec!["-fsanitize=address,undefined"]),
            ("clang", vec![]),
        ] {
            let probe = std::process::Command::new(cc).arg("--version").output();
            if probe.map(|o| o.status.success()).unwrap_or(false) {
                let bin_path = std::env::temp_dir().join(format!("vxl_v1_cf_{}_{}", cc, pid));
                let mut cmd = std::process::Command::new(cc);
                cmd.args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O1"]);
                for fl in extra_flags {
                    cmd.arg(fl);
                }
                let comp = cmd.arg(&c_path).arg("-o").arg(&bin_path).output().expect("compile");
                assert!(
                    comp.status.success(),
                    "{} failed:\n{}\n--- C CODE ---\n{}",
                    cc,
                    String::from_utf8_lossy(&comp.stderr),
                    c_code
                );
                let run = std::process::Command::new(&bin_path)
                    .env("ASAN_OPTIONS", "detect_leaks=1")
                    .output()
                    .expect("run");
                assert!(
                    run.status.success(),
                    "{} runtime failed (code={:?}):\nstderr={}",
                    cc,
                    run.status.code(),
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&bin_path);
            }
        }
        let _ = std::fs::remove_file(&c_path);

        // Also check test_mode compiles cleanly under both compilers
        let c_test = emit_c(&m, &[], true);
        let ct_path = std::env::temp_dir().join(format!("vxl_v1_cft_{}.c", pid));
        std::fs::write(&ct_path, &c_test).expect("write temp test c");
        for cc in ["gcc", "clang"] {
            let probe = std::process::Command::new(cc).arg("--version").output();
            if probe.map(|o| o.status.success()).unwrap_or(false) {
                let bin_path = std::env::temp_dir().join(format!("vxl_v1_cft_{}_{}", cc, pid));
                let comp = std::process::Command::new(cc)
                    .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O1"])
                    .arg(&ct_path)
                    .arg("-o")
                    .arg(&bin_path)
                    .output()
                    .expect("compile test mode");
                assert!(
                    comp.status.success(),
                    "{} test_mode failed:\n{}",
                    cc,
                    String::from_utf8_lossy(&comp.stderr)
                );
                let run = std::process::Command::new(&bin_path).output().expect("run test mode");
                assert!(run.status.success());
                let _ = std::fs::remove_file(&bin_path);
            }
        }
        let _ = std::fs::remove_file(&ct_path);
    }

    #[test]
    fn emit_c_v1_all_16_builtins_e2e_gcc_asan_lsan_and_clang() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let call = |name: &str, args: Vec<Expr>| Expr {
            kind: ExprKind::Call { callee: name.into(), args },
            span: sp,
        };
        let var = |name: &str| Expr { kind: ExprKind::Var(name.into()), span: sp };
        let int_e = |n: i64| Expr { kind: ExprKind::Int(n), span: sp };
        let float_e = |f: f64| Expr { kind: ExprKind::Float(f), span: sp };
        let str_e = |s: &str| Expr { kind: ExprKind::Str(s.into()), span: sp };
        let bin = |op: BinOp, l: Expr, r: Expr| Expr {
            kind: ExprKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) },
            span: sp,
        };
        let idx = |t: Expr, i: Expr| Expr {
            kind: ExprKind::Index { target: Box::new(t), index: Box::new(i) },
            span: sp,
        };

        let pid = std::process::id();
        let append_file = std::env::temp_dir().join(format!("vxl_v1_append_{}.txt", pid));
        let _ = std::fs::remove_file(&append_file);
        let append_path_str = append_file.to_string_lossy().to_string();

        let map_si = TypeExpr::Named("Map".into(), vec![TypeExpr::Str, TypeExpr::Int]);
        let m = Module {
            impls: vec![],
            name: Some("v1_16_builtins".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "main".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec!["io".into(), "fs".into()],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    // 1 & 2: arg_count & arg_get
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("arg_count", vec![]), int_e(3))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("arg_get", vec![int_e(1)]), str_e("")]),
                                str_e("alpha"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("arg_get", vec![int_e(2)]), str_e("")]),
                                str_e("beta"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_none", vec![call("arg_get", vec![int_e(-1)])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_none", vec![call("arg_get", vec![int_e(99)])])]),
                        span: sp,
                    },
                    // 3: env_get
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("env_get", vec![str_e("VXL_TEST_ENV_KEY")]), str_e("")]),
                                str_e("secret_42"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_none", vec![call("env_get", vec![str_e("VXL_DOES_NOT_EXIST_999")])])]),
                        span: sp,
                    },
                    // 4: read_line (reads CRLF line, empty line, long line, final line without \n, then None)
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("read_line", vec![]), str_e("ERR")]),
                                str_e("line1"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("read_line", vec![]), str_e("ERR")]),
                                str_e(""),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::Let {
                        name: "long_line".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Str),
                        value: call("unwrap_or", vec![call("read_line", vec![]), str_e("")]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_len", vec![var("long_line")]), int_e(300))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("read_line", vec![]), str_e("ERR")]),
                                str_e("tail"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_none", vec![call("read_line", vec![])])]),
                        span: sp,
                    },
                    // 5: fs_append
                    Stmt::Let {
                        name: "w1".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: call("fs_append", vec![str_e(&append_path_str), str_e("hello ")]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![var("w1"), int_e(-1)]), int_e(6))]),
                        span: sp,
                    },
                    Stmt::Let {
                        name: "w2".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: call("fs_append", vec![str_e(&append_path_str), str_e("world")]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![var("w2"), int_e(-1)]), int_e(5))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call(
                            "assert",
                            vec![bin(
                                BinOp::Eq,
                                call("unwrap_or", vec![call("fs_read", vec![str_e(&append_path_str)]), str_e("")]),
                                str_e("hello world"),
                            )],
                        ),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("fs_append", vec![str_e("/nonexistent_dir_vxl_xyz/f.txt"), str_e("x")])])]),
                        span: sp,
                    },
                    // 6 & 7: str_split & str_join
                    Stmt::Let {
                        name: "parts".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: call("str_split", vec![str_e("a,b,"), str_e(",")]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("parts")]), int_e(3))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, idx(var("parts"), int_e(0)), str_e("a"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, idx(var("parts"), int_e(1)), str_e("b"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, idx(var("parts"), int_e(2)), str_e(""))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_join", vec![var("parts"), str_e("-")]), str_e("a-b-"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_join", vec![Expr { kind: ExprKind::ListLit(vec![]), span: sp }, str_e(",")]), str_e(""))]),
                        span: sp,
                    },
                    // Empty delim edge cases & empty string split
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![call("str_split", vec![str_e("abc"), str_e("")])]), int_e(1))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![call("str_split", vec![str_e(""), str_e("")])]), int_e(0))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![call("str_split", vec![str_e(""), str_e(",")])]), int_e(1))]),
                        span: sp,
                    },
                    // 8: str_replace
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_replace", vec![str_e("banana"), str_e("na"), str_e("NA")]), str_e("baNANA"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_replace", vec![str_e("abc"), str_e(""), str_e("X")]), str_e("abc"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_replace", vec![str_e("a-b-c"), str_e("-"), str_e("")]), str_e("abc"))]),
                        span: sp,
                    },
                    // 9: str_trim
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_trim", vec![str_e(" \t\r\n vexil \n\t ")]), str_e("vexil"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_trim", vec![str_e("   \t\r\n")]), str_e(""))]),
                        span: sp,
                    },
                    // 10 & 11: str_starts_with & str_ends_with
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("str_starts_with", vec![str_e("vexil"), str_e("vex")])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![Expr { kind: ExprKind::Unary { op: UnOp::Not, expr: Box::new(call("str_starts_with", vec![str_e("ve"), str_e("vex")])) }, span: sp }]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("str_ends_with", vec![str_e("vexil"), str_e("xil")])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![Expr { kind: ExprKind::Unary { op: UnOp::Not, expr: Box::new(call("str_ends_with", vec![str_e("il"), str_e("xil")])) }, span: sp }]),
                        span: sp,
                    },
                    // 12: str_to_int
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("str_to_int", vec![str_e(" -42\n")]), int_e(0)]), int_e(-42))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_int", vec![str_e("")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_int", vec![str_e("12abc")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_int", vec![str_e("99999999999999999999999999")])])]),
                        span: sp,
                    },
                    // 13: str_to_float
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("str_to_float", vec![str_e(" 2.5 ")]), float_e(0.0)]), float_e(2.5))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_float", vec![str_e("")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_float", vec![str_e("nan")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_float", vec![str_e("inf")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_float", vec![str_e("1e500")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_err", vec![call("str_to_float", vec![str_e("1.2x")])])]),
                        span: sp,
                    },
                    // 14: list_pop (mut lvalue + rvalue)
                    Stmt::Let {
                        name: "stack".into(),
                        ownership: Ownership::Mut,
                        ty: None,
                        value: Expr { kind: ExprKind::ListLit(vec![int_e(10), int_e(20), int_e(30)]), span: sp },
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("list_pop", vec![var("stack")]), int_e(-1)]), int_e(30))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("stack")]), int_e(2))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("list_pop", vec![var("stack")]), int_e(-1)]), int_e(20))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("list_pop", vec![var("stack")]), int_e(-1)]), int_e(10))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("is_none", vec![call("list_pop", vec![var("stack")])])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("stack")]), int_e(0))]),
                        span: sp,
                    },
                    // rvalue list_pop
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("unwrap_or", vec![call("list_pop", vec![Expr { kind: ExprKind::ListLit(vec![int_e(7), int_e(9)]), span: sp }]), int_e(-1)]), int_e(9))]),
                        span: sp,
                    },
                    // 15 & 16: map_keys & map_remove
                    Stmt::Let {
                        name: "mp".into(),
                        ownership: Ownership::Mut,
                        ty: Some(map_si),
                        value: call("map_new", vec![]),
                        span: sp,
                    },
                    Stmt::ExprStmt { expr: call("map_set", vec![var("mp"), str_e("k1"), int_e(1)]), span: sp },
                    Stmt::ExprStmt { expr: call("map_set", vec![var("mp"), str_e("k2"), int_e(2)]), span: sp },
                    Stmt::ExprStmt { expr: call("map_set", vec![var("mp"), str_e("k3"), int_e(3)]), span: sp },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![call("map_remove", vec![var("mp"), str_e("k2")])]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![Expr { kind: ExprKind::Unary { op: UnOp::Not, expr: Box::new(call("map_remove", vec![var("mp"), str_e("k2")])) }, span: sp }]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("len", vec![var("mp")]), int_e(2))]),
                        span: sp,
                    },
                    Stmt::Let {
                        name: "ks".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: call("map_keys", vec![var("mp")]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("assert", vec![bin(BinOp::Eq, call("str_join", vec![var("ks"), str_e(",")]), str_e("k1,k3"))]),
                        span: sp,
                    },
                    Stmt::ExprStmt {
                        expr: call("println", vec![str_e("ALL_16_OK")]),
                        span: sp,
                    },
                    Stmt::Return { value: Some(int_e(0)), span: sp },
                ],
                span: sp,
            }], units: Vec::new(), laws: Vec::new() };

        let c_code = emit_c(&m, &[], false);
        let c_path = std::env::temp_dir().join(format!("vxl_v1_16b_{}.c", pid));
        std::fs::write(&c_path, &c_code).expect("write temp c");

        let long_payload = "x".repeat(300);
        let stdin_data = format!("line1\r\n\n{}\ntail", long_payload);

        for (cc, extra_flags) in [
            ("gcc", vec!["-fsanitize=address,undefined"]),
            ("clang", vec![]),
        ] {
            let probe = std::process::Command::new(cc).arg("--version").output();
            if probe.map(|o| o.status.success()).unwrap_or(false) {
                let _ = std::fs::remove_file(&append_file);
                let bin_path = std::env::temp_dir().join(format!("vxl_v1_16b_{}_{}", cc, pid));
                let mut cmd = std::process::Command::new(cc);
                cmd.args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O1"]);
                for fl in extra_flags {
                    cmd.arg(fl);
                }
                let comp = cmd.arg(&c_path).arg("-o").arg(&bin_path).output().expect("compile");
                assert!(
                    comp.status.success(),
                    "{} failed:\n{}\n--- C CODE ---\n{}",
                    cc,
                    String::from_utf8_lossy(&comp.stderr),
                    c_code
                );
                let mut child = std::process::Command::new(&bin_path)
                    .args(["alpha", "beta"])
                    .env("VXL_TEST_ENV_KEY", "secret_42")
                    .env("ASAN_OPTIONS", "detect_leaks=1")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawn");
                {
                    use std::io::Write;
                    let stdin = child.stdin.as_mut().expect("stdin");
                    stdin.write_all(stdin_data.as_bytes()).expect("write stdin");
                }
                let run = child.wait_with_output().expect("wait");
                assert!(
                    run.status.success(),
                    "{} runtime failed (code={:?}):\nstdout={}\nstderr={}",
                    cc,
                    run.status.code(),
                    String::from_utf8_lossy(&run.stdout),
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(String::from_utf8_lossy(&run.stdout), "ALL_16_OK\n");
                let _ = std::fs::remove_file(&bin_path);
            }
        }
        let _ = std::fs::remove_file(&c_path);
        let _ = std::fs::remove_file(&append_file);
    }
}
