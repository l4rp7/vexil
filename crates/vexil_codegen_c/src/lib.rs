//! Modular C11/C23 native code generator for Vexil (.vxl).
//! Emits clean, fast C with inline hints from `vexil_ir` decision policy,
//! `List[T]` runtime slices, `Option[T]` / `Result[T, E]` tagged structs, `?` early-return lowering,
//! `Map[K, V]` runtime tables, `enum` + `switch`, and optional `vexil test` runner harness.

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

struct CodegenCtx {
    fn_ret_types: HashMap<String, TypeExpr>,
    fn_param_types: HashMap<String, Vec<TypeExpr>>,
    struct_fields: HashMap<String, HashMap<String, TypeExpr>>,
    struct_names: HashSet<String>,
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
        let mut struct_names = HashSet::new();
        for s in &m.structs {
            struct_names.insert(s.name.clone());
            let mut fmap = HashMap::new();
            for fld in &s.fields {
                fmap.insert(fld.name.clone(), fld.ty.clone());
            }
            struct_fields.insert(s.name.clone(), fmap);
        }
        CodegenCtx { fn_ret_types, fn_param_types, struct_fields, struct_names }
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
            ExprKind::Unary { op: UnOp::Neg, expr } => self.infer_expr_ty(expr, vars),
            ExprKind::Binary { op, lhs, .. } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(TypeExpr::Bool)
                }
                _ => self.infer_expr_ty(lhs, vars),
            },
            ExprKind::Call { callee, args } => {
                match callee.as_str() {
                    "len" | "str_len" | "list_sum" | "now_ms" | "chan_len" | "http_status" | "http_mock_register" => Some(TypeExpr::Int),
                    "str_concat" | "str_slice" | "int_to_str" | "json_escape" | "json_kv_str" | "json_kv_int" => Some(TypeExpr::Str),
                    "is_some" | "is_none" | "is_ok" | "is_err" | "map_has" | "str_eq" | "str_contains" | "fs_exists" | "chan_send" => Some(TypeExpr::Bool),
                    "fs_read" | "http_get" | "http_post" => Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str])),
                    "fs_write" => Some(TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str])),
                    "chan_recv" if args.len() == 1 => {
                        self.infer_expr_ty(&args[0], vars)
                            .and_then(|t| as_channel(&t).cloned())
                            .map(|elem| TypeExpr::Named("Option".into(), vec![elem]))
                    }
                    "spawn_task" if args.len() == 2 => {
                        if let ExprKind::Var(fn_name) = &args[0].kind {
                            self.fn_ret_types.get(fn_name).cloned().map(|r| TypeExpr::Named("Task".into(), vec![r]))
                        } else {
                            None
                        }
                    }
                    "join_task" if args.len() == 1 => {
                        self.infer_expr_ty(&args[0], vars)
                            .and_then(|t| as_task(&t).cloned())
                    }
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
                    "list_min" | "list_max" => Some(TypeExpr::Named("Option".into(), vec![TypeExpr::Int])),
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
                    "map_set" => Some(TypeExpr::Void),
                    "map_get" if args.len() == 2 => {
                        if let Some(t) = self.infer_expr_ty(&args[0], vars) {
                            if let Some((_, v)) = as_map(&t) {
                                return Some(TypeExpr::Named("Option".into(), vec![v.clone()]));
                            }
                        }
                        None
                    }
                    _ => self.fn_ret_types.get(callee).cloned(),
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
                    let list_int = TypeExpr::Named("List".into(), vec![TypeExpr::Int]);
                    self.collect_generics_in_expr(&args[0], Some(&list_int), vars, out, seen);
                    self.collect_generics_in_ty(&list_int, out, seen);
                    return;
                }
                if (callee == "list_min" || callee == "list_max") && args.len() == 1 {
                    let list_int = TypeExpr::Named("List".into(), vec![TypeExpr::Int]);
                    let opt_int = TypeExpr::Named("Option".into(), vec![TypeExpr::Int]);
                    self.collect_generics_in_expr(&args[0], Some(&list_int), vars, out, seen);
                    self.collect_generics_in_ty(&list_int, out, seen);
                    self.collect_generics_in_ty(&opt_int, out, seen);
                    return;
                }
                if (callee == "fs_read" || callee == "http_get") && args.len() == 1 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    let res_ss = TypeExpr::Named("Result".into(), vec![TypeExpr::Str, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_ss, out, seen);
                    return;
                }
                if callee == "http_post" && args.len() == 2 {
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
                if callee == "fs_write" && args.len() == 2 {
                    self.collect_generics_in_expr(&args[0], Some(&TypeExpr::Str), vars, out, seen);
                    self.collect_generics_in_expr(&args[1], Some(&TypeExpr::Str), vars, out, seen);
                    let res_is = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
                    self.collect_generics_in_ty(&res_is, out, seen);
                    return;
                }
                let param_tys = self.fn_param_types.get(callee);
                for (i, a) in args.iter().enumerate() {
                    let pexp = param_tys.and_then(|ps| ps.get(i));
                    self.collect_generics_in_expr(a, pexp, vars, out, seen);
                }
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, v) in fields {
                    self.collect_generics_in_expr(v, None, vars, out, seen);
                }
            }
            _ => {}
        }
    }

    fn infer_unannotated_map_ty(&self, var_name: &str, rest: &[Stmt], vars: &HashMap<String, TypeExpr>) -> Option<TypeExpr> {
        for st in rest {
            if let Stmt::ExprStmt { expr: Expr { kind: ExprKind::Call { callee, args }, .. }, .. } = st {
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
                Stmt::If { cond, then_body, else_body, .. } => {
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
                Stmt::ForRange { var, start, end, body, .. } => {
                    self.collect_generics_in_expr(start, None, vars, out, seen);
                    self.collect_generics_in_expr(end, None, vars, out, seen);
                    let mut vb = vars.clone();
                    vb.insert(var.clone(), TypeExpr::Int);
                    self.collect_generics_in_stmts(body, ret_ty, &mut vb, out, seen);
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    self.collect_generics_in_expr(scrutinee, None, vars, out, seen);
                    for arm in arms {
                        let mut va = vars.clone();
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

    fn depends_on_struct(&self, ty: &TypeExpr) -> bool {
        if let Some(elem) = as_list(ty) {
            return self.depends_on_struct(elem);
        }
        if let Some(inner) = as_option(ty) {
            return self.depends_on_struct(inner);
        }
        if let Some((ok, err)) = as_result(ty) {
            return self.depends_on_struct(ok) || self.depends_on_struct(err);
        }
        if let Some((k, v)) = as_map(ty) {
            return self.depends_on_struct(k) || self.depends_on_struct(v);
        }
        match ty {
            TypeExpr::Named(n, _) => self.struct_names.contains(n),
            _ => false,
        }
    }

    fn inst_depends_on_struct(&self, inst: &GenericInst) -> bool {
        match inst {
            GenericInst::List(t) | GenericInst::Option(t) | GenericInst::Channel(t) | GenericInst::Task(t) => self.depends_on_struct(t),
            GenericInst::Result(a, b) | GenericInst::Map(a, b) => {
                self.depends_on_struct(a) || self.depends_on_struct(b)
            }
        }
    }
}

fn emit_list_helper(elem_ty: &TypeExpr, out: &mut String) {
    let m = c_mangle(elem_ty);
    let ct = c_type(elem_ty);
    let src_ct = if ct.starts_with("const ") {
        format!("{} const", ct)
    } else {
        format!("const {}", ct)
    };
    let lname = format!("vxl_list_{}", m);
    out.push_str(&format!(
        "typedef struct {lname} {{\n  {ct}* data;\n  int64_t len;\n}} {lname};\n",
        lname = lname, ct = ct
    ));
    out.push_str(&format!(
        "static inline {lname} {lname}_new(int64_t n, {src_ct}* src) {{\n  {ct}* buf = (n > 0) ? ({ct}*)malloc((size_t)n * sizeof({ct})) : NULL;\n  if (buf && src) {{ memcpy(buf, src, (size_t)n * sizeof({ct})); }}\n  return ({lname}){{ .data = buf, .len = n }};\n}}\n",
        lname = lname, ct = ct, src_ct = src_ct
    ));
    out.push_str(&format!(
        "static inline {ct} {lname}_get({lname} xs, int64_t idx) {{\n  if (idx < 0 || idx >= xs.len) {{ fprintf(stderr, \"VEXIL INDEX OUT OF BOUNDS: %lld (len=%lld)\\n\", (long long)idx, (long long)xs.len); exit(1); }}\n  return xs.data[idx];\n}}\n",
        lname = lname, ct = ct
    ));
    out.push_str(&format!(
        "static inline {lname} {lname}_push({lname} xs, {ct} val) {{\n  int64_t n = xs.len + 1;\n  {ct}* buf = ({ct}*)malloc((size_t)n * sizeof({ct}));\n  if (!buf) {{ exit(1); }}\n  if (xs.len > 0 && xs.data) {{ memcpy(buf, xs.data, (size_t)xs.len * sizeof({ct})); }}\n  buf[xs.len] = val;\n  return ({lname}){{ .data = buf, .len = n }};\n}}\n\n",
        lname = lname, ct = ct
    ));
}

fn emit_option_helper(inner_ty: &TypeExpr, out: &mut String) {
    let m = c_mangle(inner_ty);
    let ct = c_type(inner_ty);
    let oname = format!("vxl_opt_{}", m);
    out.push_str(&format!(
        "typedef struct {{ int is_some; {ct} val; }} {oname};\n",
        ct = ct, oname = oname
    ));
    out.push_str(&format!(
        "static inline {ct} {oname}_unwrap_or({oname} o, {ct} def) {{ return o.is_some ? o.val : def; }}\n\n",
        ct = ct, oname = oname
    ));
}

fn emit_result_helper(ok_ty: &TypeExpr, err_ty: &TypeExpr, out: &mut String) {
    let rname = format!("vxl_res_{}_{}", c_mangle(ok_ty), c_mangle(err_ty));
    let ok_ct = c_type(ok_ty);
    let err_ct = c_type(err_ty);
    out.push_str(&format!(
        "typedef struct {{ int is_ok; {ok_ct} ok; {err_ct} err; }} {rname};\n",
        ok_ct = ok_ct, err_ct = err_ct, rname = rname
    ));
    out.push_str(&format!(
        "static inline {ok_ct} {rname}_unwrap_or({rname} r, {ok_ct} def) {{ return r.is_ok ? r.ok : def; }}\n\n",
        ok_ct = ok_ct, rname = rname
    ));
}

fn emit_map_helper(k_ty: &TypeExpr, v_ty: &TypeExpr, ctx: &CodegenCtx, out: &mut String) {
    let mname = format!("vxl_map_{}_{}", c_mangle(k_ty), c_mangle(v_ty));
    let k_ct = c_type(k_ty);
    let v_ct = c_type(v_ty);
    let opt_v = format!("vxl_opt_{}", c_mangle(v_ty));
    let key_eq = match k_ty {
        TypeExpr::Str => "strcmp(m.inner->entries[i].key, k) == 0".to_string(),
        TypeExpr::Named(n, _) if ctx.struct_names.contains(n) => {
            format!("memcmp(&m.inner->entries[i].key, &k, sizeof({})) == 0", k_ct)
        }
        _ => "m.inner->entries[i].key == k".to_string(),
    };
    out.push_str(&format!(
        "typedef struct {mname}_entry {{ {k_ct} key; {v_ct} val; }} {mname}_entry;\n",
        mname = mname, k_ct = k_ct, v_ct = v_ct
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
        "static inline {mname} {mname}_new(void) {{\n  {mname}_data* d = ({mname}_data*)calloc(1, sizeof({mname}_data));\n  return ({mname}){{ .inner = d }};\n}}\n",
        mname = mname
    ));
    out.push_str(&format!(
        "static inline void {mname}_set({mname} m, {k_ct} k, {v_ct} v) {{\n  for (int64_t i = 0; i < m.inner->len; i++) {{\n    if ({key_eq}) {{ m.inner->entries[i].val = v; return; }}\n  }}\n  if (m.inner->len >= m.inner->cap) {{\n    int64_t ncap = (m.inner->cap == 0) ? 8 : m.inner->cap * 2;\n    m.inner->entries = ({mname}_entry*)realloc(m.inner->entries, (size_t)ncap * sizeof({mname}_entry));\n    m.inner->cap = ncap;\n  }}\n  m.inner->entries[m.inner->len].key = k;\n  m.inner->entries[m.inner->len].val = v;\n  m.inner->len += 1;\n}}\n",
        mname = mname, k_ct = k_ct, v_ct = v_ct, key_eq = key_eq
    ));
    out.push_str(&format!(
        "static inline {opt_v} {mname}_get({mname} m, {k_ct} k) {{\n  for (int64_t i = 0; i < m.inner->len; i++) {{\n    if ({key_eq}) {{ return ({opt_v}){{ .is_some = 1, .val = m.inner->entries[i].val }}; }}\n  }}\n  return ({opt_v}){{ .is_some = 0 }};\n}}\n",
        opt_v = opt_v, mname = mname, k_ct = k_ct, key_eq = key_eq
    ));
    out.push_str(&format!(
        "static inline bool {mname}_has({mname} m, {k_ct} k) {{\n  for (int64_t i = 0; i < m.inner->len; i++) {{\n    if ({key_eq}) {{ return true; }}\n  }}\n  return false;\n}}\n",
        mname = mname, k_ct = k_ct, key_eq = key_eq
    ));
    out.push_str(&format!(
        "static inline int64_t {mname}_len({mname} m) {{ return m.inner ? m.inner->len : 0LL; }}\n\n",
        mname = mname
    ));
}

fn emit_channel_helper(elem_ty: &TypeExpr, out: &mut String) {
    let ct = c_type(elem_ty);
    let m = c_mangle(elem_ty);
    let cname = format!("vxl_chan_{}", m);
    let opt_name = format!("vxl_opt_{}", m);
    out.push_str(&format!(
        "typedef struct {c}_data {{\n  {ct}* buf;\n  int64_t cap;\n  int64_t head;\n  int64_t tail;\n  int64_t len;\n  bool closed;\n  pthread_mutex_t mu;\n  pthread_cond_t not_empty;\n  pthread_cond_t not_full;\n}} {c}_data;\n",
        c = cname, ct = ct
    ));
    out.push_str(&format!("typedef struct {c} {{ {c}_data* inner; }} {c};\n", c = cname));
    out.push_str(&format!(
        "static inline {c} {c}_new(int64_t cap) {{\n  if (cap < 1) {{ cap = 1; }}\n  {c}_data* d = ({c}_data*)calloc(1, sizeof({c}_data));\n  if (!d) {{ exit(1); }}\n  d->buf = ({ct}*)malloc((size_t)cap * sizeof({ct}));\n  if (!d->buf) {{ exit(1); }}\n  d->cap = cap;\n  pthread_mutex_init(&d->mu, NULL);\n  pthread_cond_init(&d->not_empty, NULL);\n  pthread_cond_init(&d->not_full, NULL);\n  return ({c}){{ .inner = d }};\n}}\n",
        c = cname, ct = ct
    ));
    out.push_str(&format!(
        "static inline bool {c}_send({c} ch, {ct} val) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return false; }}\n  pthread_mutex_lock(&d->mu);\n  while (d->len == d->cap && !d->closed) {{ pthread_cond_wait(&d->not_full, &d->mu); }}\n  if (d->closed) {{ pthread_mutex_unlock(&d->mu); return false; }}\n  d->buf[d->tail] = val;\n  d->tail = (d->tail + 1) % d->cap;\n  d->len += 1;\n  pthread_cond_signal(&d->not_empty);\n  pthread_mutex_unlock(&d->mu);\n  return true;\n}}\n",
        c = cname, ct = ct
    ));
    out.push_str(&format!(
        "static inline {opt} {c}_recv({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return ({opt}){{ .is_some = 0 }}; }}\n  pthread_mutex_lock(&d->mu);\n  while (d->len == 0 && !d->closed) {{ pthread_cond_wait(&d->not_empty, &d->mu); }}\n  if (d->len == 0 && d->closed) {{ pthread_mutex_unlock(&d->mu); return ({opt}){{ .is_some = 0 }}; }}\n  {ct} val = d->buf[d->head];\n  d->head = (d->head + 1) % d->cap;\n  d->len -= 1;\n  pthread_cond_signal(&d->not_full);\n  pthread_mutex_unlock(&d->mu);\n  return ({opt}){{ .is_some = 1, .val = val }};\n}}\n",
        c = cname, ct = ct, opt = opt_name
    ));
    out.push_str(&format!(
        "static inline int64_t {c}_len({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return 0LL; }}\n  pthread_mutex_lock(&d->mu);\n  int64_t n = d->len;\n  pthread_mutex_unlock(&d->mu);\n  return n;\n}}\n",
        c = cname
    ));
    out.push_str(&format!(
        "static inline void {c}_close({c} ch) {{\n  {c}_data* d = ch.inner;\n  if (!d) {{ return; }}\n  pthread_mutex_lock(&d->mu);\n  d->closed = true;\n  pthread_cond_broadcast(&d->not_empty);\n  pthread_cond_broadcast(&d->not_full);\n  pthread_mutex_unlock(&d->mu);\n}}\n\n",
        c = cname
    ));
}

fn emit_task_helper(ret_ty: &TypeExpr, out: &mut String) {
    let ct = c_type(ret_ty);
    let m = c_mangle(ret_ty);
    let tname = format!("vxl_task_{}", m);
    if matches!(ret_ty, TypeExpr::Void) {
        out.push_str(&format!(
            "typedef struct {t}_state {{\n  pthread_t tid;\n  bool joined;\n}} {t}_state;\ntypedef struct {t} {{ {t}_state* state; }} {t};\nstatic inline void {t}_join({t} t) {{\n  if (!t.state || t.state->joined) {{ fprintf(stderr, \"VEXIL TASK ALREADY JOINED\\n\"); exit(1); }}\n  if (pthread_join(t.state->tid, NULL) != 0) {{ fprintf(stderr, \"VEXIL TASK JOIN FAILED\\n\"); exit(1); }}\n  t.state->joined = true;\n  free(t.state);\n}}\n\n",
            t = tname
        ));
    } else {
        out.push_str(&format!(
            "typedef struct {t}_state {{\n  pthread_t tid;\n  bool joined;\n  {ct} result;\n}} {t}_state;\ntypedef struct {t} {{ {t}_state* state; }} {t};\nstatic inline {ct} {t}_join({t} t) {{\n  if (!t.state || t.state->joined) {{ fprintf(stderr, \"VEXIL TASK ALREADY JOINED\\n\"); exit(1); }}\n  if (pthread_join(t.state->tid, NULL) != 0) {{ fprintf(stderr, \"VEXIL TASK JOIN FAILED\\n\"); exit(1); }}\n  t.state->joined = true;\n  {ct} res = t.state->result;\n  free(t.state);\n  return res;\n}}\n\n",
            t = tname, ct = ct
        ));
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
            for el in elems { collect_spawned_workers_expr(el, out, seen); }
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields { collect_spawned_workers_expr(v, out, seen); }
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
            Stmt::If { cond, then_body, else_body, .. } => {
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
            Stmt::Match { scrutinee, arms, .. } => {
                collect_spawned_workers_expr(scrutinee, out, seen);
                for arm in arms { collect_spawned_workers_stmts(&arm.body, out, seen); }
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                collect_spawned_workers_expr(cond, out, seen);
                collect_spawned_workers_stmts(&[*else_stmt.clone()], out, seen);
            }
            _ => {}
        }
    }
}

fn emit_generic_inst(inst: &GenericInst, ctx: &CodegenCtx, out: &mut String) {
    match inst {
        GenericInst::List(t) => emit_list_helper(t, out),
        GenericInst::Option(t) => emit_option_helper(t, out),
        GenericInst::Result(ok, err) => emit_result_helper(ok, err, out),
        GenericInst::Map(k, v) => emit_map_helper(k, v, ctx, out),
        GenericInst::Channel(t) => emit_channel_helper(t, out),
        GenericInst::Task(t) => emit_task_helper(t, out),
    }
}

pub fn emit_c(m: &Module, decisions: &[OptDecision], test_mode: bool) -> String {
    let ctx = CodegenCtx::from_module(m);

    // Collect all generic instantiations (List[T], Option[T], Result[T, E], Map[K, V]) in dependency order
    let mut generics: Vec<GenericInst> = Vec::new();
    let mut seen_generics: HashSet<String> = HashSet::new();
    for s in &m.structs {
        for fld in &s.fields {
            ctx.collect_generics_in_ty(&fld.ty, &mut generics, &mut seen_generics);
        }
    }
    for f in &m.functions {
        let mut vars = HashMap::new();
        for p in &f.params {
            ctx.collect_generics_in_ty(&p.ty, &mut generics, &mut seen_generics);
            vars.insert(p.name.clone(), p.ty.clone());
        }
        ctx.collect_generics_in_ty(&f.ret_ty, &mut generics, &mut seen_generics);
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
        || generics.iter().any(|g| matches!(g, GenericInst::Channel(_) | GenericInst::Task(_)));

    let mut out = String::new();
    out.push_str("/* Generated by vexil_codegen_c (Vexil v0.7) */\n");
    out.push_str("#ifndef _POSIX_C_SOURCE\n#define _POSIX_C_SOURCE 200809L\n#endif\n");
    out.push_str("#include <stdint.h>\n#include <stdbool.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <time.h>\n");
    if uses_concurrency {
        out.push_str("#include <pthread.h>\n");
    }
    if seen_generics.contains("vxl_res_str_str") {
        out.push_str("#include <errno.h>\n#include <netdb.h>\n#include <sys/socket.h>\n#include <sys/time.h>\n#include <sys/types.h>\n#include <unistd.h>\n");
    }
    out.push_str("\n");
    out.push_str("static inline void vxl_print(int64_t v) { printf(\"%lld\\n\", (long long)v); }\n");
    out.push_str("static inline void vxl_println(const char* s) { printf(\"%s\\n\", s ? s : \"\"); }\n");
    out.push_str("static inline void vxl_assert(bool c) { if (!c) { fprintf(stderr, \"VEXIL ASSERTION FAILED\\n\"); exit(1); } }\n");
    out.push_str("static inline int64_t vxl_str_len(const char* s) { return s ? (int64_t)strlen(s) : 0LL; }\n");
    out.push_str("static inline const char* vxl_str_concat(const char* a, const char* b) {\n  size_t la = a ? strlen(a) : 0;\n  size_t lb = b ? strlen(b) : 0;\n  char* out = (char*)malloc(la + lb + 1);\n  if (!out) { exit(1); }\n  if (la > 0) { memcpy(out, a, la); }\n  if (lb > 0) { memcpy(out + la, b, lb); }\n  out[la + lb] = '\\0';\n  return out;\n}\n");
    out.push_str("static inline bool vxl_str_eq(const char* a, const char* b) {\n  if (a == b) { return true; }\n  if (!a || !b) { return false; }\n  return strcmp(a, b) == 0;\n}\n");
    out.push_str("static inline bool vxl_str_contains(const char* s, const char* sub) {\n  if (!s || !sub) { return false; }\n  return strstr(s, sub) != NULL;\n}\n");
    out.push_str("static inline const char* vxl_str_slice(const char* s, int64_t start, int64_t end) {\n  int64_t n = s ? (int64_t)strlen(s) : 0LL;\n  if (start < 0) { start = 0; }\n  if (start > n) { start = n; }\n  if (end < start) { end = start; }\n  if (end > n) { end = n; }\n  size_t len = (size_t)(end - start);\n  char* out = (char*)malloc(len + 1);\n  if (!out) { exit(1); }\n  if (len > 0) { memcpy(out, s + start, len); }\n  out[len] = '\\0';\n  return out;\n}\n");
    out.push_str("static inline const char* vxl_int_to_str(int64_t n) {\n  char* out = (char*)malloc(32);\n  if (!out) { exit(1); }\n  snprintf(out, 32, \"%lld\", (long long)n);\n  return out;\n}\n");
    out.push_str("static inline int64_t vxl_now_ms(void) {\n  struct timespec ts;\n  clock_gettime(CLOCK_MONOTONIC, &ts);\n  return (int64_t)ts.tv_sec * 1000LL + (int64_t)(ts.tv_nsec / 1000000L);\n}\n");
    out.push_str(r#"static inline bool vxl_fs_exists(const char* path) {
  if (!path) { return false; }
  FILE* f = fopen(path, "rb");
  if (!f) { return false; }
  fclose(f);
  return true;
}
static inline const char* vxl_json_escape(const char* s) {
  if (!s) {
    char* empty = (char*)malloc(1);
    if (!empty) { exit(1); }
    empty[0] = '\0';
    return empty;
  }
  size_t cap = 0;
  for (const unsigned char* p = (const unsigned char*)s; *p; p++) {
    unsigned char c = *p;
    if (c == '"' || c == '\\' || c == '\n' || c == '\r' || c == '\t' || c == '\b' || c == '\f') { cap += 2; }
    else if (c < 0x20) { cap += 6; }
    else { cap += 1; }
  }
  char* out = (char*)malloc(cap + 1);
  if (!out) { exit(1); }
  size_t j = 0;
  for (const unsigned char* p = (const unsigned char*)s; *p; p++) {
    unsigned char c = *p;
    if (c == '"') { out[j++] = '\\'; out[j++] = '"'; }
    else if (c == '\\') { out[j++] = '\\'; out[j++] = '\\'; }
    else if (c == '\n') { out[j++] = '\\'; out[j++] = 'n'; }
    else if (c == '\r') { out[j++] = '\\'; out[j++] = 'r'; }
    else if (c == '\t') { out[j++] = '\\'; out[j++] = 't'; }
    else if (c == '\b') { out[j++] = '\\'; out[j++] = 'b'; }
    else if (c == '\f') { out[j++] = '\\'; out[j++] = 'f'; }
    else if (c < 0x20) { snprintf(out + j, 7, "\\u%04x", (unsigned int)c); j += 6; }
    else { out[j++] = (char)c; }
  }
  out[j] = '\0';
  return out;
}
static inline const char* vxl_json_kv_str(const char* k, const char* v) {
  const char* ek = vxl_json_escape(k);
  const char* ev = vxl_json_escape(v);
  size_t lk = strlen(ek);
  size_t lv = strlen(ev);
  char* out = (char*)malloc(lk + lv + 6);
  if (!out) { exit(1); }
  snprintf(out, lk + lv + 6, "\"%s\":\"%s\"", ek, ev);
  return out;
}
static inline const char* vxl_json_kv_int(const char* k, int64_t v) {
  const char* ek = vxl_json_escape(k);
  size_t lk = strlen(ek);
  char* out = (char*)malloc(lk + 36);
  if (!out) { exit(1); }
  snprintf(out, lk + 36, "\"%s\":%lld", ek, (long long)v);
  return out;
}

"#);

    // 1. Emit enums
    for e in &m.enums {
        out.push_str(&format!("typedef enum vxl_{} {{\n", e.name));
        for (idx, v) in e.variants.iter().enumerate() {
            let comma = if idx + 1 < e.variants.len() { "," } else { "" };
            out.push_str(&format!("  vxl_{}_{} = {}{}\n", e.name, v, idx, comma));
        }
        out.push_str(&format!("}} vxl_{};\n\n", e.name));
    }

    // 2. Emit non-struct-dependent generic helpers (List, Option, Result, Map)
    for inst in &generics {
        if !ctx.inst_depends_on_struct(inst) {
            emit_generic_inst(inst, &ctx, &mut out);
        }
    }
    if seen_generics.contains("vxl_list_int") {
        out.push_str("static inline int64_t vxl_list_sum(vxl_list_int xs) {\n  int64_t total = 0;\n  for (int64_t i = 0; i < xs.len; i++) { total += xs.data[i]; }\n  return total;\n}\n\n");
    }
    if seen_generics.contains("vxl_list_int") && seen_generics.contains("vxl_opt_int") {
        out.push_str("static inline vxl_opt_int vxl_list_min(vxl_list_int xs) {\n  if (xs.len <= 0) { return (vxl_opt_int){ .is_some = 0 }; }\n  int64_t m = xs.data[0];\n  for (int64_t i = 1; i < xs.len; i++) { if (xs.data[i] < m) { m = xs.data[i]; } }\n  return (vxl_opt_int){ .is_some = 1, .val = m };\n}\n");
        out.push_str("static inline vxl_opt_int vxl_list_max(vxl_list_int xs) {\n  if (xs.len <= 0) { return (vxl_opt_int){ .is_some = 0 }; }\n  int64_t m = xs.data[0];\n  for (int64_t i = 1; i < xs.len; i++) { if (xs.data[i] > m) { m = xs.data[i]; } }\n  return (vxl_opt_int){ .is_some = 1, .val = m };\n}\n\n");
    }
    if seen_generics.contains("vxl_res_str_str") {
        out.push_str(r#"static inline vxl_res_str_str vxl_fs_read(const char* path) {
  if (!path) { return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: null path" }; }
  FILE* f = fopen(path, "rb");
  if (!f) { return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: failed to open file" }; }
  if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: fseek failed" }; }
  long sz = ftell(f);
  if (sz < 0) { fclose(f); return (vxl_res_str_str){ .is_ok = 0, .err = "fs_read: ftell failed" }; }
  rewind(f);
  char* buf = (char*)malloc((size_t)sz + 1);
  if (!buf) { fclose(f); exit(1); }
  size_t nread = (sz > 0) ? fread(buf, 1, (size_t)sz, f) : 0;
  fclose(f);
  buf[nread] = '\0';
  return (vxl_res_str_str){ .is_ok = 1, .ok = buf };
}

#define VXL_HTTP_MOCK_MAX 64
#define VXL_HTTP_MAX_RESP_BYTES (4u * 1024u * 1024u)
typedef struct { int used; char* url; char* body; } vxl_http_mock_entry;
static vxl_http_mock_entry g_vxl_http_mocks[VXL_HTTP_MOCK_MAX];

static inline char* vxl_strdup_net(const char* s) {
  if (!s) { s = ""; }
  size_t len = strlen(s);
  char* copy = (char*)malloc(len + 1u);
  if (!copy) { return NULL; }
  memcpy(copy, s, len + 1u);
  return copy;
}

static inline int64_t vxl_http_mock_register(const char* url, const char* body) {
  if (!url || url[0] == '\0') { return 0LL; }
  if (!body) { body = ""; }
  for (size_t i = 0; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (g_vxl_http_mocks[i].used && strcmp(g_vxl_http_mocks[i].url, url) == 0) {
      char* bc = vxl_strdup_net(body);
      if (!bc) { return 0LL; }
      free(g_vxl_http_mocks[i].body);
      g_vxl_http_mocks[i].body = bc;
      return 1LL;
    }
  }
  for (size_t i = 0; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (!g_vxl_http_mocks[i].used) {
      char* uc = vxl_strdup_net(url);
      char* bc = vxl_strdup_net(body);
      if (!uc || !bc) { free(uc); free(bc); return 0LL; }
      g_vxl_http_mocks[i].used = 1;
      g_vxl_http_mocks[i].url = uc;
      g_vxl_http_mocks[i].body = bc;
      return 1LL;
    }
  }
  return 0LL;
}

static inline int vxl_http_mock_lookup(const char* url, vxl_res_str_str* out) {
  if (!url || !out) { return 0; }
  for (size_t i = 0; i < VXL_HTTP_MOCK_MAX; ++i) {
    if (g_vxl_http_mocks[i].used && strcmp(g_vxl_http_mocks[i].url, url) == 0) {
      const char* b = g_vxl_http_mocks[i].body;
      if (strncmp(b, "__ERR__:", 8u) == 0) {
        char* ec = vxl_strdup_net(b + 8u);
        *out = (vxl_res_str_str){ .is_ok = 0, .err = ec ? ec : "mock error" };
      } else {
        char* oc = vxl_strdup_net(b);
        *out = oc ? (vxl_res_str_str){ .is_ok = 1, .ok = oc } : (vxl_res_str_str){ .is_ok = 0, .err = "oom" };
      }
      return 1;
    }
  }
  return 0;
}

static inline int64_t vxl_http_status(const char* resp) {
  if (!resp || resp[0] == '\0') { return 0LL; }
  if (strncmp(resp, "HTTP/", 5u) == 0) {
    const char* p = strchr(resp, ' ');
    if (!p) { return 0LL; }
    while (*p == ' ') { ++p; }
    int64_t code = 0;
    int digits = 0;
    while (*p >= '0' && *p <= '9' && digits < 3) {
      code = code * 10 + (int64_t)(*p - '0');
      ++p; ++digits;
    }
    return (digits == 3) ? code : 0LL;
  }
  if (strncmp(resp, "__ERR__:", 8u) == 0) { return 500LL; }
  return 200LL;
}

static inline vxl_res_str_str vxl_http_request_posix(const char* method, const char* url, const char* body) {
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
  char* rbuf = (char*)malloc(rcap);
  if (!rbuf) { close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "oom" }; }
  int rlen = body
    ? snprintf(rbuf, rcap, "%s %s HTTP/1.1\r\nHost: %s:%s\r\nContent-Type: application/json\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s", method, path, host, port, blen, body)
    : snprintf(rbuf, rcap, "%s %s HTTP/1.1\r\nHost: %s:%s\r\nConnection: close\r\n\r\n", method, path, host, port);
  if (rlen <= 0 || send(fd, rbuf, (size_t)rlen, 0) < 0) {
    free(rbuf); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "TCP send failed" };
  }
  free(rbuf);
  size_t cap = 4096u, len = 0u;
  char* resp = (char*)malloc(cap);
  if (!resp) { close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "oom" }; }
  for (;;) {
    if (len + 1024u >= cap) {
      size_t ncap = cap * 2u;
      if (ncap > VXL_HTTP_MAX_RESP_BYTES) { free(resp); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "response too large" }; }
      char* g = (char*)realloc(resp, ncap);
      if (!g) { free(resp); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "oom" }; }
      resp = g; cap = ncap;
    }
    ssize_t n = recv(fd, resp + len, cap - len - 1u, 0);
    if (n < 0) { if (errno == EINTR) { continue; } free(resp); close(fd); return (vxl_res_str_str){ .is_ok = 0, .err = "TCP recv failed" }; }
    if (n == 0) { break; }
    len += (size_t)n;
  }
  close(fd);
  resp[len] = '\0';
  return (vxl_res_str_str){ .is_ok = 1, .ok = resp };
}

static inline vxl_res_str_str vxl_http_get(const char* url) {
  vxl_res_str_str mocked;
  if (vxl_http_mock_lookup(url, &mocked)) { return mocked; }
  return vxl_http_request_posix("GET", url, NULL);
}

static inline vxl_res_str_str vxl_http_post(const char* url, const char* body) {
  vxl_res_str_str mocked;
  if (vxl_http_mock_lookup(url, &mocked)) { return mocked; }
  return vxl_http_request_posix("POST", url, body ? body : "");
}

"#);
    }
    if seen_generics.contains("vxl_res_int_str") {
        out.push_str(r#"static inline vxl_res_int_str vxl_fs_write(const char* path, const char* content) {
  if (!path) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: null path" }; }
  FILE* f = fopen(path, "wb");
  if (!f) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: failed to open file" }; }
  size_t len = content ? strlen(content) : 0;
  size_t nwritten = (len > 0) ? fwrite(content, 1, len, f) : 0;
  int rc = fclose(f);
  if (nwritten != len || rc != 0) { return (vxl_res_int_str){ .is_ok = 0, .err = "fs_write: write failed" }; }
  return (vxl_res_int_str){ .is_ok = 1, .ok = (int64_t)nwritten };
}

"#);
    }

    // 3. Emit structs
    for s in &m.structs {
        out.push_str(&format!("typedef struct vxl_{} {{\n", s.name));
        for f in &s.fields {
            out.push_str(&format!("  {} {};\n", c_type(&f.ty), f.name));
        }
        out.push_str(&format!("}} vxl_{};\n\n", s.name));
    }

    // 4. Emit struct-dependent generic helpers
    for inst in &generics {
        if ctx.inst_depends_on_struct(inst) {
            emit_generic_inst(inst, &ctx, &mut out);
        }
    }

    let dec_map: HashMap<&str, &OptDecision> = decisions.iter().map(|d| (d.fn_name.as_str(), d)).collect();

    // 5. Forward declarations
    for f in &m.functions {
        if f.name == "main" { continue; }
        let params = emit_params(&f.params);
        let inline_kw = if dec_map.get(f.name.as_str()).map(|d| d.inline_hint).unwrap_or(false) {
            "static inline "
        } else {
            "static "
        };
        out.push_str(&format!("{}{} vxl_{}({});\n", inline_kw, c_type(&f.ret_ty), f.name, params));
    }
    out.push('\n');

    // 5b. Typed pthread spawn trampolines for `spawn_task(worker, arg)`
    for w in &spawned_workers {
        if let (Some(ret_ty), Some(ptys)) = (ctx.fn_ret_types.get(w), ctx.fn_param_types.get(w)) {
            if let Some(arg_ty) = ptys.first() {
                let arg_ct = c_type(arg_ty);
                let ret_m = c_mangle(ret_ty);
                let tname = format!("vxl_task_{}", ret_m);
                out.push_str(&format!("typedef struct vxl_spawn_ctx_{w} {{ {act} arg; {t}_state* state; }} vxl_spawn_ctx_{w};\n", w = w, act = arg_ct, t = tname));
                if matches!(ret_ty, TypeExpr::Void) {
                    out.push_str(&format!("static void* vxl_spawn_trampoline_{w}(void* raw) {{\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)raw;\n  vxl_{w}(ctx->arg);\n  free(ctx);\n  return NULL;\n}}\n", w = w));
                } else {
                    out.push_str(&format!("static void* vxl_spawn_trampoline_{w}(void* raw) {{\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)raw;\n  ctx->state->result = vxl_{w}(ctx->arg);\n  free(ctx);\n  return NULL;\n}}\n", w = w));
                }
                out.push_str(&format!("static inline {t} vxl_spawn_{w}({act} arg) {{\n  {t}_state* st = ({t}_state*)calloc(1, sizeof({t}_state));\n  if (!st) {{ exit(1); }}\n  vxl_spawn_ctx_{w}* ctx = (vxl_spawn_ctx_{w}*)malloc(sizeof(vxl_spawn_ctx_{w}));\n  if (!ctx) {{ exit(1); }}\n  ctx->arg = arg;\n  ctx->state = st;\n  if (pthread_create(&st->tid, NULL, vxl_spawn_trampoline_{w}, ctx) != 0) {{ fprintf(stderr, \"VEXIL SPAWN FAILED\\n\"); exit(1); }}\n  return ({t}){{ .state = st }};\n}}\n\n", t = tname, w = w, act = arg_ct));
            }
        }
    }

    // 6. Function definitions
    for f in &m.functions {
        let is_main = f.name == "main";
        let params = emit_params(&f.params);
        if is_main && test_mode {
            continue;
        }
        if is_main {
            out.push_str("int main(void) {\n");
        } else {
            let inline_kw = if dec_map.get(f.name.as_str()).map(|d| d.inline_hint).unwrap_or(false) {
                "static inline "
            } else {
                "static "
            };
            out.push_str(&format!("{}{} vxl_{}({}) {{\n", inline_kw, c_type(&f.ret_ty), f.name, params));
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
        if is_main {
            out.push_str("  return 0;\n");
        }
        out.push_str("}\n\n");
    }

    if test_mode {
        out.push_str("int main(void) {\n");
        for (idx, t) in m.tests.iter().enumerate() {
            out.push_str(&format!("  {{ /* test {} */\n", t.name));
            let mut tmp_id = 0usize;
            let mut vars: HashMap<String, TypeExpr> = HashMap::new();
            emit_stmts(&t.body, &TypeExpr::Void, false, 2, &mut tmp_id, &ctx, &mut vars, &mut out);
            out.push_str(&format!("    printf(\"[PASS] test {}: {}\\n\");\n  }}\n", idx + 1, t.name));
        }
        out.push_str(&format!("  printf(\"All {} Vexil tests passed.\\n\");\n  return 0;\n}}\n", m.tests.len()));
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
    params.iter().map(|p| format!("{} {}", c_type(&p.ty), p.name)).collect::<Vec<_>>().join(", ")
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
            let ct = resolved_ty.as_ref().map(c_type).unwrap_or_else(|| "__auto_type".into());
            out.push_str(&format!("{}{} {} = {};\n", ind, ct, name, val_code));
            if let Some(t) = resolved_ty {
                vars.insert(name.clone(), t);
            }
        }
        Stmt::Assign { name, value, .. } => {
            let expected = vars.get(name).cloned();
            let val_code = emit_expr_with_tries(value, expected.as_ref(), ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}{} = {};\n", ind, name, val_code));
        }
        Stmt::Guard { cond, else_stmt, .. } => {
            let cond_c = emit_expr_with_tries(cond, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}if (!({})) {{\n", ind, strip_outer_parens(&cond_c)));
            emit_stmt(else_stmt, &[], ret_ty, is_main, depth + 1, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::If { cond, then_body, else_body, .. } => {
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
            let cond_c = emit_expr_with_tries(cond, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}while ({}) {{\n", ind, strip_outer_parens(&cond_c)));
            let mut v_body = vars.clone();
            emit_stmts(body, ret_ty, is_main, depth + 1, tmp_id, ctx, &mut v_body, out);
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::ForRange { var, start, end, body, .. } => {
            let tid = *tmp_id;
            *tmp_id += 1;
            let start_c = emit_expr_with_tries(start, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            let end_c = emit_expr_with_tries(end, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}{{\n", ind));
            out.push_str(&format!("{}  int64_t _vxl_end{} = {};\n", ind, tid, end_c));
            out.push_str(&format!("{}  for (int64_t {} = {}; {} < _vxl_end{}; {} += 1) {{\n", ind, var, start_c, var, tid, var));
            let mut v_body = vars.clone();
            v_body.insert(var.clone(), TypeExpr::Int);
            emit_stmts(body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_body, out);
            out.push_str(&format!("{}  }}\n", ind));
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::Match { scrutinee, arms, .. } => {
            let sc_c = emit_expr_with_tries(scrutinee, None, ret_ty, &ind, tmp_id, ctx, vars, out);
            out.push_str(&format!("{}switch ({}) {{\n", ind, strip_outer_parens(&sc_c)));
            for arm in arms {
                match &arm.pattern {
                    MatchPattern::EnumVariant { enum_name, variant } => {
                        out.push_str(&format!("{}  case vxl_{}_{}: {{\n", ind, enum_name, variant));
                    }
                    MatchPattern::Wildcard => {
                        out.push_str(&format!("{}  default: {{\n", ind));
                    }
                }
                let mut v_arm = vars.clone();
                emit_stmts(&arm.body, ret_ty, is_main, depth + 2, tmp_id, ctx, &mut v_arm, out);
                out.push_str(&format!("{}    break;\n", ind));
                out.push_str(&format!("{}  }}\n", ind));
            }
            out.push_str(&format!("{}}}\n", ind));
        }
        Stmt::Return { value, .. } => {
            if is_main {
                out.push_str(&format!("{}return 0;\n", ind));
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
        ExprKind::Int(v) => format!("{}LL", v),
        ExprKind::Float(v) => format!("{:.12}", v),
        ExprKind::Bool(b) => if *b { "true".into() } else { "false".into() },
        ExprKind::Str(s) => format!(
            "\"{}\"",
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t")
        ),
        ExprKind::Var(n) => {
            if n == "None" && !vars.contains_key(n) {
                let inner = expected_ty.and_then(as_option).cloned().unwrap_or(TypeExpr::Int);
                return format!("((vxl_opt_{}){{ .is_some = 0 }})", c_mangle(&inner));
            }
            n.clone()
        }
        ExprKind::Unary { op, expr } => {
            let inner_c = emit_expr_with_tries(expr, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            match op {
                UnOp::Neg => format!("(-({}))", inner_c),
                UnOp::Not => format!("(!({}))", inner_c),
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let lc = emit_expr_with_tries(lhs, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let rc = emit_expr_with_tries(rhs, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            if matches!(op, BinOp::Eq | BinOp::Ne)
                && matches!(ctx.infer_expr_ty(lhs, vars), Some(TypeExpr::Str))
            {
                let cmp = if *op == BinOp::Eq { "== 0" } else { "!= 0" };
                return format!("(strcmp({}, {}) {})", lc, rc, cmp);
            }
            let cop = match op {
                BinOp::And => "&&",
                BinOp::Or => "||",
                other => other.as_str(),
            };
            format!("({} {} {})", lc, cop, rc)
        }
        ExprKind::Call { callee, args } => {
            match callee.as_str() {
                "len" if args.len() == 1 => {
                    let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    if let Some(t) = ctx.infer_expr_ty(&args[0], vars) {
                        if matches!(t, TypeExpr::Str) {
                            return format!("((int64_t)strlen({}))", arg_c);
                        }
                        if let Some((k, v)) = as_map(&t) {
                            return format!("vxl_map_{}_{}_len({})", c_mangle(k), c_mangle(v), arg_c);
                        }
                    }
                    return format!("(({}).len)", arg_c);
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
                    return format!("vxl_list_{}_push({}, {})", c_mangle(&elem_ty), c0, c1);
                }
                "list_sum" | "list_min" | "list_max" if args.len() == 1 => {
                    let list_int = TypeExpr::Named("List".into(), vec![TypeExpr::Int]);
                    let c0 = emit_expr_with_tries(&args[0], Some(&list_int), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_{}({})", callee, c0);
                }
                "Some" if args.len() == 1 => {
                    let inner_ty = expected_ty
                        .and_then(as_option)
                        .cloned()
                        .or_else(|| ctx.infer_expr_ty(&args[0], vars))
                        .unwrap_or(TypeExpr::Int);
                    let arg_c = emit_expr_with_tries(&args[0], Some(&inner_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("((vxl_opt_{}){{ .is_some = 1, .val = {} }})", c_mangle(&inner_ty), arg_c);
                }
                "None" if args.is_empty() => {
                    let inner_ty = expected_ty.and_then(as_option).cloned().unwrap_or(TypeExpr::Int);
                    return format!("((vxl_opt_{}){{ .is_some = 0 }})", c_mangle(&inner_ty));
                }
                "Ok" if args.len() == 1 => {
                    let (ok_ty, err_ty) = expected_ty
                        .and_then(as_result)
                        .map(|(o, er)| (o.clone(), er.clone()))
                        .unwrap_or_else(|| (ctx.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Int), TypeExpr::Str));
                    let arg_c = emit_expr_with_tries(&args[0], Some(&ok_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!(
                        "((vxl_res_{}_{}){{ .is_ok = 1, .ok = {} }})",
                        c_mangle(&ok_ty), c_mangle(&err_ty), arg_c
                    );
                }
                "Err" if args.len() == 1 => {
                    let (ok_ty, err_ty) = expected_ty
                        .and_then(as_result)
                        .map(|(o, er)| (o.clone(), er.clone()))
                        .unwrap_or_else(|| (TypeExpr::Int, ctx.infer_expr_ty(&args[0], vars).unwrap_or(TypeExpr::Str)));
                    let arg_c = emit_expr_with_tries(&args[0], Some(&err_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!(
                        "((vxl_res_{}_{}){{ .is_ok = 0, .err = {} }})",
                        c_mangle(&ok_ty), c_mangle(&err_ty), arg_c
                    );
                }
                "is_some" if args.len() == 1 => {
                    let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("(({}).is_some != 0)", arg_c);
                }
                "is_none" if args.len() == 1 => {
                    let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("(({}).is_some == 0)", arg_c);
                }
                "is_ok" if args.len() == 1 => {
                    let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("(({}).is_ok != 0)", arg_c);
                }
                "is_err" if args.len() == 1 => {
                    let arg_c = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("(({}).is_ok == 0)", arg_c);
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
                    return format!("(({}).is_some ? ({}).val : ({}))", c0, c0, c1);
                }
                "map_new" if args.is_empty() => {
                    let (k, v) = expected_ty
                        .and_then(as_map)
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                    return format!("vxl_map_{}_{}_new()", c_mangle(&k), c_mangle(&v));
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
                    return format!("vxl_map_{}_{}_set({}, {}, {})", c_mangle(&k), c_mangle(&v), c0, c1, c2);
                }
                "map_get" if args.len() == 2 => {
                    let (k, v) = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                        .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_map_{}_{}_get({}, {})", c_mangle(&k), c_mangle(&v), c0, c1);
                }
                "map_has" if args.len() == 2 => {
                    let (k, v) = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_map(&t).map(|(k, v)| (k.clone(), v.clone())))
                        .unwrap_or((TypeExpr::Int, TypeExpr::Int));
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    let c1 = emit_expr_with_tries(&args[1], Some(&k), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_map_{}_{}_has({}, {})", c_mangle(&k), c_mangle(&v), c0, c1);
                }
                "chan_new" if args.len() == 1 => {
                    let elem = expected_ty
                        .and_then(as_channel)
                        .cloned()
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], Some(&TypeExpr::Int), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_chan_{}_new({})", c_mangle(&elem), c0);
                }
                "chan_send" if args.len() == 2 => {
                    let elem = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_channel(&t).cloned())
                        .or_else(|| ctx.infer_expr_ty(&args[1], vars))
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    let c1 = emit_expr_with_tries(&args[1], Some(&elem), ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_chan_{}_send({}, {})", c_mangle(&elem), c0, c1);
                }
                "chan_recv" if args.len() == 1 => {
                    let elem = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_channel(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_chan_{}_recv({})", c_mangle(&elem), c0);
                }
                "chan_len" if args.len() == 1 => {
                    let elem = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_channel(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_chan_{}_len({})", c_mangle(&elem), c0);
                }
                "chan_close" if args.len() == 1 => {
                    let elem = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_channel(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_chan_{}_close({})", c_mangle(&elem), c0);
                }
                "spawn_task" if args.len() == 2 => {
                    if let ExprKind::Var(w) = &args[0].kind {
                        let pexp = ctx.fn_param_types.get(w).and_then(|ps| ps.first());
                        let c1 = emit_expr_with_tries(&args[1], pexp, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                        return format!("vxl_spawn_{}({})", w, c1);
                    }
                    return "0".into();
                }
                "join_task" if args.len() == 1 => {
                    let ret = ctx
                        .infer_expr_ty(&args[0], vars)
                        .and_then(|t| as_task(&t).cloned())
                        .unwrap_or(TypeExpr::Int);
                    let c0 = emit_expr_with_tries(&args[0], None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    return format!("vxl_task_{}_join({})", c_mangle(&ret), c0);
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
                    format!("vxl_{}({})", callee, a.join(", "))
                }
            }
        }
        ExprKind::Field { target, field } => {
            let tc = emit_expr_with_tries(target, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            format!("({}).{}", tc, field)
        }
        ExprKind::StructInit { ty_name, fields } => {
            let f: Vec<String> = fields
                .iter()
                .map(|(k, v)| {
                    let fexp = ctx.struct_fields.get(ty_name).and_then(|fm| fm.get(k));
                    let vc = emit_expr_with_tries(v, fexp, ret_ty, ind, tmp_id, ctx, vars, pre_out);
                    format!(".{} = {}", k, vc)
                })
                .collect();
            format!("((vxl_{}){{ {} }})", ty_name, f.join(", "))
        }
        ExprKind::ListLit(elems) => {
            let elem_ty = expected_ty
                .and_then(as_list)
                .cloned()
                .or_else(|| elems.first().and_then(|el| ctx.infer_expr_ty(el, vars)))
                .unwrap_or(TypeExpr::Int);
            let m = c_mangle(&elem_ty);
            let ct = c_type(&elem_ty);
            if elems.is_empty() {
                format!("vxl_list_{}_new(0LL, NULL)", m)
            } else {
                let rendered: Vec<String> = elems
                    .iter()
                    .map(|el| emit_expr_with_tries(el, Some(&elem_ty), ret_ty, ind, tmp_id, ctx, vars, pre_out))
                    .collect();
                {
                    let arr_ct = if ct.starts_with("const ") {
                        format!("{} const", ct)
                    } else {
                        format!("const {}", ct)
                    };
                    format!("vxl_list_{}_new({}LL, ({}[]){{ {} }})", m, elems.len(), arr_ct, rendered.join(", "))
                }
            }
        }
        ExprKind::Index { target, index } => {
            let tc = emit_expr_with_tries(target, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let ic = emit_expr_with_tries(index, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            if let Some(t) = ctx.infer_expr_ty(target, vars) {
                if let Some(elem) = as_list(&t) {
                    return format!("vxl_list_{}_get({}, {})", c_mangle(elem), tc, ic);
                }
            }
            format!("(({}).data[({})])", tc, ic)
        }
        ExprKind::EnumVariant { enum_name, variant } => {
            format!("vxl_{}_{}", enum_name, variant)
        }
        ExprKind::Try(inner) => {
            let inner_c = emit_expr_with_tries(inner, None, ret_ty, ind, tmp_id, ctx, vars, pre_out);
            let tid = *tmp_id;
            *tmp_id += 1;
            let rname = c_type(ret_ty);
            let inner_ty_c = ctx
                .infer_expr_ty(inner, vars)
                .map(|t| c_type(&t))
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_c_contains_enum_switch_and_list_helpers() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            name: Some("c_test".into()),
            structs: vec![],
            enums: vec![EnumDecl {
                name: "Color".into(),
                variants: vec!["Red".into(), "Green".into(), "Blue".into()],
                span: sp,
            }],
            tests: vec![],
            functions: vec![FnDecl {
                name: "color_val".into(),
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
                                pattern: MatchPattern::EnumVariant { enum_name: "Color".into(), variant: "Red".into() },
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
            }],
        };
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
            name: Some("v03_c".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![
                FnDecl {
                    name: "safe_div".into(),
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
                    name: "chain".into(),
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
                    name: "lookup".into(),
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
            ],
        };
        let c = emit_c(&m, &[], false);
        assert!(c.contains("typedef struct { int is_some; int64_t val; } vxl_opt_int;"));
        assert!(c.contains("typedef struct { int is_ok; int64_t ok; const char* err; } vxl_res_int_str;"));
        assert!(c.contains("typedef struct vxl_map_str_int"));
        assert!(c.contains("strcmp(m.inner->entries[i].key, k) == 0"));
        assert!(c.contains("if (!_vxl_t0.is_ok) { return (vxl_res_int_str){ .is_ok = 0, .err = _vxl_t0.err }; }"));
        assert!(c.contains("if (!_vxl_t0.is_some) { return (vxl_opt_int){ .is_some = 0 }; }"));
        // v0.5 zero-warning polish: no double-parenthesized equality in if (...)
        assert!(c.contains("if (b == 0LL)"), "expected clean `if (b == 0LL)` without extra parens, got:
{}", c);
        assert!(!c.contains("if ((b == 0LL))"));
    }

    #[test]
    fn emit_c_v05_strings_lists_clock_and_clean_if() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            name: Some("v05_c".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "demo".into(),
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
            }],
        };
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
            name: Some("v06_demo".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "save_and_load".into(),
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
            }],
        };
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
}
