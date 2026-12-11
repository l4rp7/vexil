//! Vexil Type, Zero-'a Ownership & Algebraic Effect Checker (`Vexil-OME`),
//! Causal Error Graph (CEG) root-cause deduplication, and Speculative Patch Engine.

use std::collections::{HashMap, HashSet};
use vexil_ast::*;
use vexil_lexer::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,
    Uint,
    Float,
    Bool,
    Str,
    Void,
    Struct(String),
    Enum(String),
    List(Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Channel(Box<Ty>),
    Task(Box<Ty>),
    Any,           // Unconstrained polymorphic placeholder (e.g. `None`, `Ok`, `Err`, `map_new`)
    Poison(usize), // Causal Error Graph poison token referencing root diagnostic ID
}

impl Ty {
    pub fn from_ast(t: &TypeExpr, structs: &HashSet<String>, enums: &HashSet<String>) -> Result<Ty, String> {
        match t {
            TypeExpr::Int => Ok(Ty::Int),
            TypeExpr::Uint => Ok(Ty::Uint),
            TypeExpr::Float => Ok(Ty::Float),
            TypeExpr::Bool => Ok(Ty::Bool),
            TypeExpr::Str => Ok(Ty::Str),
            TypeExpr::Void => Ok(Ty::Void),
            TypeExpr::Named(n, args) => {
                if n == "List" {
                    if args.len() != 1 {
                        return Err(format!("`List` expects 1 type argument, found {}", args.len()));
                    }
                    let elem = Ty::from_ast(&args[0], structs, enums)?;
                    Ok(Ty::List(Box::new(elem)))
                } else if n == "Option" {
                    if args.len() != 1 {
                        return Err(format!("`Option` expects 1 type argument, found {}", args.len()));
                    }
                    let inner = Ty::from_ast(&args[0], structs, enums)?;
                    Ok(Ty::Option(Box::new(inner)))
                } else if n == "Result" {
                    if args.len() != 2 {
                        return Err(format!("`Result` expects 2 type arguments, found {}", args.len()));
                    }
                    let ok = Ty::from_ast(&args[0], structs, enums)?;
                    let err = Ty::from_ast(&args[1], structs, enums)?;
                    Ok(Ty::Result(Box::new(ok), Box::new(err)))
                } else if n == "Map" {
                    if args.len() != 2 {
                        return Err(format!("`Map` expects 2 type arguments, found {}", args.len()));
                    }
                    let k = Ty::from_ast(&args[0], structs, enums)?;
                    let v = Ty::from_ast(&args[1], structs, enums)?;
                    Ok(Ty::Map(Box::new(k), Box::new(v)))
                } else if n == "Channel" {
                    if args.len() != 1 {
                        return Err(format!("VXL-C002:`Channel` expects 1 type argument, found {}", args.len()));
                    }
                    let elem = Ty::from_ast(&args[0], structs, enums)?;
                    if elem == Ty::Void {
                        return Err("VXL-C002:invalid channel element type `void`".into());
                    }
                    Ok(Ty::Channel(Box::new(elem)))
                } else if n == "Task" {
                    if args.len() != 1 {
                        return Err(format!("VXL-C002:`Task` expects 1 type argument, found {}", args.len()));
                    }
                    let ret = Ty::from_ast(&args[0], structs, enums)?;
                    Ok(Ty::Task(Box::new(ret)))
                } else if structs.contains(n) {
                    Ok(Ty::Struct(n.clone()))
                } else if enums.contains(n) {
                    Ok(Ty::Enum(n.clone()))
                } else {
                    Err(format!("unknown type `{}`", n))
                }
            }
            TypeExpr::Result(ok, err) => Ok(Ty::Result(
                Box::new(Ty::from_ast(ok, structs, enums)?),
                Box::new(Ty::from_ast(err, structs, enums)?),
            )),
        }
    }

    pub fn display_str(&self) -> String {
        match self {
            Ty::Int => "int".into(),
            Ty::Uint => "uint".into(),
            Ty::Float => "float".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "str".into(),
            Ty::Void => "void".into(),
            Ty::Struct(s) | Ty::Enum(s) => s.clone(),
            Ty::List(elem) => format!("List[{}]", elem.display_str()),
            Ty::Option(inner) => format!("Option[{}]", inner.display_str()),
            Ty::Result(o, e) => format!("Result[{}, {}]", o.display_str(), e.display_str()),
            Ty::Map(k, v) => format!("Map[{}, {}]", k.display_str(), v.display_str()),
            Ty::Channel(elem) => format!("Channel[{}]", elem.display_str()),
            Ty::Task(ret) => format!("Task[{}]", ret.display_str()),
            Ty::Any => "_".into(),
            Ty::Poison(_) => "<poison>".into(),
        }
    }

    pub fn is_poison(&self) -> bool {
        matches!(self, Ty::Poison(_))
    }

    pub fn matches(&self, other: &Ty) -> bool {
        match (self, other) {
            (Ty::Any, _) | (_, Ty::Any) => true,
            (Ty::List(a), Ty::List(b)) => a.matches(b),
            (Ty::Option(a), Ty::Option(b)) => a.matches(b),
            (Ty::Result(o1, e1), Ty::Result(o2, e2)) => o1.matches(o2) && e1.matches(e2),
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => k1.matches(k2) && v1.matches(v2),
            (Ty::Channel(a), Ty::Channel(b)) => a.matches(b),
            (Ty::Task(a), Ty::Task(b)) => a.matches(b),
            _ => self == other,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedPatch {
    pub description: String,
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    pub verified_resolves_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub id: usize,
    pub code: String,
    pub message: String,
    pub span: Span,
    pub cascades_suppressed: usize,
    pub patches: Vec<VerifiedPatch>,
}

#[derive(Debug, Clone)]
struct FnSig {
    params: Vec<(String, Ownership, Ty)>,
    effects: HashSet<String>,
    ret_ty: Ty,
}

#[derive(Debug, Clone)]
struct VarInfo {
    ty: Ty,
    ownership: Ownership,
    moved: bool,
    closed: bool,
    joined: bool,
    decl_span: Span,
}

pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    pub total_cascades_suppressed: usize,
}

pub fn check_module(m: &Module) -> CheckResult {
    let mut structs_set = HashSet::new();
    let mut enums_set = HashSet::new();
    let mut enum_variants: HashMap<String, Vec<String>> = HashMap::new();
    for s in &m.structs { structs_set.insert(s.name.clone()); }
    for e in &m.enums {
        enums_set.insert(e.name.clone());
        enum_variants.insert(e.name.clone(), e.variants.clone());
    }

    let mut struct_fields: HashMap<String, HashMap<String, Ty>> = HashMap::new();
    let mut diagnostics = Vec::new();

    for s in &m.structs {
        let mut fmap = HashMap::new();
        for f in &s.fields {
            match Ty::from_ast(&f.ty, &structs_set, &enums_set) {
                Ok(ty) => { fmap.insert(f.name.clone(), ty); }
                Err(msg) => {
                    let id = diagnostics.len();
                    diagnostics.push(Diagnostic {
                        id, code: "VXL-T001".into(), message: msg, span: f.span,
                        cascades_suppressed: 0, patches: Vec::new(),
                    });
                }
            }
        }
        struct_fields.insert(s.name.clone(), fmap);
    }

    let mut fn_sigs: HashMap<String, FnSig> = HashMap::new();
    // Built-in stdlib functions with explicit algebraic effects
    fn_sigs.insert("print".into(), FnSig {
        params: vec![("v".into(), Ownership::Let, Ty::Int)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Void,
    });
    fn_sigs.insert("println".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Void,
    });
    fn_sigs.insert("assert".into(), FnSig {
        params: vec![("cond".into(), Ownership::Let, Ty::Bool)],
        effects: HashSet::new(),
        ret_ty: Ty::Void,
    });
    // v0.5 String builtins
    fn_sigs.insert("str_len".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("str_concat".into(), FnSig {
        params: vec![
            ("a".into(), Ownership::Let, Ty::Str),
            ("b".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("str_eq".into(), FnSig {
        params: vec![
            ("a".into(), Ownership::Let, Ty::Str),
            ("b".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Bool,
    });
    fn_sigs.insert("str_contains".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("sub".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Bool,
    });
    fn_sigs.insert("str_slice".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("start".into(), Ownership::Let, Ty::Int),
            ("end".into(), Ownership::Let, Ty::Int),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("int_to_str".into(), FnSig {
        params: vec![("n".into(), Ownership::Let, Ty::Int)],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    // v0.5 List[int] builtins
    fn_sigs.insert("list_sum".into(), FnSig {
        params: vec![("xs".into(), Ownership::Let, Ty::List(Box::new(Ty::Int)))],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("list_min".into(), FnSig {
        params: vec![("xs".into(), Ownership::Let, Ty::List(Box::new(Ty::Int)))],
        effects: HashSet::new(),
        ret_ty: Ty::Option(Box::new(Ty::Int)),
    });
    fn_sigs.insert("list_max".into(), FnSig {
        params: vec![("xs".into(), Ownership::Let, Ty::List(Box::new(Ty::Int)))],
        effects: HashSet::new(),
        ret_ty: Ty::Option(Box::new(Ty::Int)),
    });
    // v0.5 Effect-checked clock builtin
    fn_sigs.insert("now_ms".into(), FnSig {
        params: vec![],
        effects: ["clock".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    // v0.6 Effect-checked @[fs] File I/O builtins
    fn_sigs.insert("fs_read".into(), FnSig {
        params: vec![("path".into(), Ownership::Let, Ty::Str)],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str)),
    });
    fn_sigs.insert("fs_write".into(), FnSig {
        params: vec![
            ("path".into(), Ownership::Let, Ty::Str),
            ("content".into(), Ownership::Let, Ty::Str),
        ],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Result(Box::new(Ty::Int), Box::new(Ty::Str)),
    });
    fn_sigs.insert("fs_exists".into(), FnSig {
        params: vec![("path".into(), Ownership::Let, Ty::Str)],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Bool,
    });
    // v0.6 Pure JSON formatting builtins
    fn_sigs.insert("json_escape".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("json_kv_str".into(), FnSig {
        params: vec![
            ("k".into(), Ownership::Let, Ty::Str),
            ("v".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("json_kv_int".into(), FnSig {
        params: vec![
            ("k".into(), Ownership::Let, Ty::Str),
            ("v".into(), Ownership::Let, Ty::Int),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    // v0.7 Effect-checked @[net] HTTP builtins + pure status inspector
    fn_sigs.insert("http_get".into(), FnSig {
        params: vec![("url".into(), Ownership::Let, Ty::Str)],
        effects: ["net".to_string()].into_iter().collect(),
        ret_ty: Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str)),
    });
    fn_sigs.insert("http_post".into(), FnSig {
        params: vec![
            ("url".into(), Ownership::Let, Ty::Str),
            ("body".into(), Ownership::Let, Ty::Str),
        ],
        effects: ["net".to_string()].into_iter().collect(),
        ret_ty: Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str)),
    });
    fn_sigs.insert("http_status".into(), FnSig {
        params: vec![("resp".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("http_mock_register".into(), FnSig {
        params: vec![
            ("url".into(), Ownership::Let, Ty::Str),
            ("body".into(), Ownership::Let, Ty::Str),
        ],
        effects: ["net".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });

    for f in &m.functions {
        let mut params = Vec::new();
        for p in &f.params {
            let ty = match Ty::from_ast(&p.ty, &structs_set, &enums_set) {
                Ok(t) => t,
                Err(msg) => {
                    let id = diagnostics.len();
                    diagnostics.push(Diagnostic {
                        id, code: "VXL-T001".into(), message: msg, span: p.span,
                        cascades_suppressed: 0, patches: Vec::new(),
                    });
                    Ty::Poison(id)
                }
            };
            params.push((p.name.clone(), p.ownership, ty));
        }
        let ret_ty = match Ty::from_ast(&f.ret_ty, &structs_set, &enums_set) {
            Ok(t) => t,
            Err(msg) => {
                let id = diagnostics.len();
                diagnostics.push(Diagnostic {
                    id, code: "VXL-T001".into(), message: msg, span: f.span,
                    cascades_suppressed: 0, patches: Vec::new(),
                });
                Ty::Poison(id)
            }
        };
        let effects: HashSet<String> = f.effects.iter().cloned().collect();
        fn_sigs.insert(f.name.clone(), FnSig { params, effects, ret_ty });
    }

    let mut checker = Checker {
        struct_fields,
        enum_variants,
        fn_sigs,
        diagnostics,
        total_cascades: 0,
        dedup_bindings: HashSet::new(),
    };

    for f in &m.functions {
        checker.check_fn(f);
    }
    for t in &m.tests {
        let mut env = HashMap::new();
        let all_effs: HashSet<String> = ["io", "alloc", "net", "dom", "ffi", "clock", "fs", "async"].iter().map(|s| s.to_string()).collect();
        checker.check_stmts(&t.body, &mut env, &Ty::Void, &all_effs);
        checker.check_unjoined_tasks(&env);
    }

    CheckResult {
        diagnostics: checker.diagnostics,
        total_cascades_suppressed: checker.total_cascades,
    }
}

struct Checker {
    struct_fields: HashMap<String, HashMap<String, Ty>>,
    enum_variants: HashMap<String, Vec<String>>,
    fn_sigs: HashMap<String, FnSig>,
    diagnostics: Vec<Diagnostic>,
    total_cascades: usize,
    dedup_bindings: HashSet<(String, String)>,
}

impl Checker {
    fn emit(&mut self, code: &str, message: String, span: Span) -> usize {
        let id = self.diagnostics.len();
        self.diagnostics.push(Diagnostic {
            id,
            code: code.to_string(),
            message,
            span,
            cascades_suppressed: 0,
            patches: Vec::new(),
        });
        id
    }

    fn suppress_cascade(&mut self, root_id: usize) {
        self.total_cascades += 1;
        if let Some(d) = self.diagnostics.get_mut(root_id) {
            d.cascades_suppressed += 1;
        }
    }

    fn check_fn(&mut self, f: &FnDecl) {
        let sig = self.fn_sigs.get(&f.name).cloned().unwrap();
        let mut env: HashMap<String, VarInfo> = HashMap::new();
        for (idx, (pname, own, ty)) in sig.params.iter().enumerate() {
            env.insert(pname.clone(), VarInfo {
                ty: ty.clone(),
                ownership: *own,
                moved: false,
                closed: false,
                joined: false,
                decl_span: f.params[idx].span,
            });
        }
        // Check pre-conditions (must be pure & bool)
        let pure = HashSet::new();
        for pre in &f.pre_conds {
            let t = self.check_expr(pre, &mut env, &sig.ret_ty, &pure);
            if !t.is_poison() && t != Ty::Bool {
                self.emit("VXL-K001", format!("`pre` contract must be `bool`, found `{}`", t.display_str()), pre.span);
            }
        }
        // Check post-conditions (with `result` bound to ok return type)
        let ok_ret = match &sig.ret_ty {
            Ty::Result(ok, _) => ok.as_ref().clone(),
            other => other.clone(),
        };
        let mut post_env = env.clone();
        post_env.insert("result".into(), VarInfo { ty: ok_ret, ownership: Ownership::Let, moved: false, closed: false, joined: false, decl_span: f.span });
        for post in &f.post_conds {
            let t = self.check_expr(post, &mut post_env, &sig.ret_ty, &pure);
            if !t.is_poison() && t != Ty::Bool {
                self.emit("VXL-K002", format!("`post` contract must be `bool`, found `{}`", t.display_str()), post.span);
            }
        }
        self.check_stmts(&f.body, &mut env, &sig.ret_ty, &sig.effects);
        self.check_unjoined_tasks(&env);
    }

    fn require_async_effect(&mut self, callee: &str, allowed_effects: &HashSet<String>, span: Span) {
        if !allowed_effects.contains("async") {
            self.emit(
                "VXL-C001",
                format!("concurrency primitive `{}` requires effect `@[async]` which is not declared in caller", callee),
                span,
            );
        }
    }

    fn check_unjoined_tasks(&mut self, env: &HashMap<String, VarInfo>) {
        let mut unjoined: Vec<(&String, Span)> = env
            .iter()
            .filter(|(_, info)| matches!(info.ty, Ty::Task(_)) && !info.joined && !info.moved)
            .map(|(name, info)| (name, info.decl_span))
            .collect();
        unjoined.sort_by_key(|(_, sp)| (sp.line, sp.col));
        for (name, sp) in unjoined {
            self.emit(
                "VXL-C002",
                format!("structured concurrency violation: spawned task `{}` must be joined via `join_task({})` before scope exit", name, name),
                sp,
            );
        }
    }

    fn check_stmts(&mut self, stmts: &[Stmt], env: &mut HashMap<String, VarInfo>, ret_ty: &Ty, allowed_effects: &HashSet<String>) {
        for st in stmts {
            match st {
                Stmt::Let { name, ownership, ty, value, span } => {
                    let is_empty_list = matches!(&value.kind, ExprKind::ListLit(elems) if elems.is_empty());
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    let final_ty = if let Some(ann) = ty {
                        let structs: HashSet<String> = self.struct_fields.keys().cloned().collect();
                        let enums: HashSet<String> = self.enum_variants.keys().cloned().collect();
                        let ann_ty = match Ty::from_ast(ann, &structs, &enums) {
                            Ok(t) => t,
                            Err(msg) => {
                                let id = self.emit("VXL-T001", msg, *span);
                                Ty::Poison(id)
                            }
                        };
                        if is_empty_list && matches!(ann_ty, Ty::List(_)) {
                            ann_ty
                        } else if !val_ty.is_poison() && !ann_ty.is_poison() && !val_ty.matches(&ann_ty) {
                            let id = self.emit("VXL-T002", format!("type mismatch for `{}`: expected `{}`, found `{}`", name, ann_ty.display_str(), val_ty.display_str()), *span);
                            Ty::Poison(id)
                        } else {
                            ann_ty
                        }
                    } else {
                        val_ty
                    };
                    env.insert(name.clone(), VarInfo { ty: final_ty, ownership: *ownership, moved: false, closed: false, joined: false, decl_span: *span });
                }
                Stmt::Assign { name, value, span } => {
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    if let Some(info) = env.get(name).cloned() {
                        if info.ty.is_poison() {
                            if let Ty::Poison(r) = info.ty { self.suppress_cascade(r); }
                        } else if info.ownership != Ownership::Mut {
                            let key = ("MUT".into(), name.clone());
                            if self.dedup_bindings.insert(key) {
                                self.emit(
                                    "VXL-O001",
                                    format!(
                                        "cannot assign to immutable binding `{}` (declared at L{}:{} with `let`; use `mut {}`)",
                                        name, info.decl_span.line, info.decl_span.col, name
                                    ),
                                    *span,
                                );
                            } else {
                                self.total_cascades += 1;
                            }
                        } else if !val_ty.is_poison() && !val_ty.matches(&info.ty) {
                            self.emit("VXL-T003", format!("cannot assign `{}` to `{}` of type `{}`", val_ty.display_str(), name, info.ty.display_str()), *span);
                        }
                    } else {
                        self.emit("VXL-N001", format!("undefined variable `{}`", name), *span);
                    }
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if !ct.is_poison() && ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`guard` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    self.check_stmts(std::slice::from_ref(else_stmt.as_ref()), env, ret_ty, allowed_effects);
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if !ct.is_poison() && ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`if` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    let mut env_t = env.clone();
                    let mut env_e = env.clone();
                    self.check_stmts(then_body, &mut env_t, ret_ty, allowed_effects);
                    self.check_stmts(else_body, &mut env_e, ret_ty, allowed_effects);
                }
                Stmt::While { cond, body, .. } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if !ct.is_poison() && ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`while` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    let mut env_b = env.clone();
                    self.check_stmts(body, &mut env_b, ret_ty, allowed_effects);
                }
                Stmt::ForRange { var, start, end, body, span } => {
                    let st_ty = self.check_expr(start, env, ret_ty, allowed_effects);
                    let en_ty = self.check_expr(end, env, ret_ty, allowed_effects);
                    if !st_ty.is_poison() && st_ty != Ty::Int && st_ty != Ty::Uint {
                        self.emit("VXL-T020", format!("`for` range start must be `int` or `uint`, found `{}`", st_ty.display_str()), start.span);
                    }
                    if !en_ty.is_poison() && en_ty != Ty::Int && en_ty != Ty::Uint {
                        self.emit("VXL-T020", format!("`for` range end must be `int` or `uint`, found `{}`", en_ty.display_str()), end.span);
                    }
                    if !st_ty.is_poison() && !en_ty.is_poison() && st_ty != en_ty {
                        self.emit("VXL-T020", format!("`for` range bounds type mismatch: `{}` vs `{}`", st_ty.display_str(), en_ty.display_str()), *span);
                    }
                    let loop_ty = if st_ty == Ty::Uint { Ty::Uint } else { Ty::Int };
                    let mut env_b = env.clone();
                    env_b.insert(var.clone(), VarInfo {
                        ty: loop_ty,
                        ownership: Ownership::Let,
                        moved: false, closed: false, joined: false,
                        decl_span: *span,
                    });
                    self.check_stmts(body, &mut env_b, ret_ty, allowed_effects);
                }
                Stmt::Match { scrutinee, arms, span } => {
                    let st = self.check_expr(scrutinee, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = st {
                        self.suppress_cascade(r);
                        continue;
                    }
                    let ename = match st {
                        Ty::Enum(name) => name,
                        other => {
                            self.emit(
                                "VXL-M002",
                                format!("`match` scrutinee must be an enum, found `{}`", other.display_str()),
                                scrutinee.span,
                            );
                            continue;
                        }
                    };
                    let all_variants = self.enum_variants.get(&ename).cloned().unwrap_or_default();
                    let mut covered: HashSet<String> = HashSet::new();
                    let mut has_wildcard = false;

                    for arm in arms {
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                has_wildcard = true;
                            }
                            MatchPattern::EnumVariant { enum_name, variant } => {
                                if enum_name != &ename {
                                    self.emit(
                                        "VXL-M003",
                                        format!("match arm enum `{}` does not match scrutinee enum `{}`", enum_name, ename),
                                        arm.span,
                                    );
                                } else if !all_variants.iter().any(|v| v == variant) {
                                    self.emit(
                                        "VXL-N004",
                                        format!("enum `{}` has no variant `{}`", ename, variant),
                                        arm.span,
                                    );
                                } else if !covered.insert(variant.clone()) {
                                    self.emit(
                                        "VXL-M004",
                                        format!("duplicate match arm for `{}::{}`", ename, variant),
                                        arm.span,
                                    );
                                }
                            }
                        }
                        let mut env_arm = env.clone();
                        self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                    }

                    if !has_wildcard {
                        let missing: Vec<String> = all_variants
                            .iter()
                            .filter(|v| !covered.contains(*v))
                            .map(|v| format!("{}::{}", ename, v))
                            .collect();
                        if !missing.is_empty() {
                            self.emit(
                                "VXL-M001",
                                format!("non-exhaustive match on enum `{}`: missing variants {}", ename, missing.join(", ")),
                                *span,
                            );
                        }
                    }
                }
                Stmt::Return { value, span } => {
                    let expected_ok = match ret_ty {
                        Ty::Result(ok, _) => ok.as_ref(),
                        other => other,
                    };
                    match value {
                        Some(v) => {
                            let is_empty_list = matches!(&v.kind, ExprKind::ListLit(elems) if elems.is_empty());
                            let vt = self.check_expr(v, env, ret_ty, allowed_effects);
                            if !vt.is_poison() && !ret_ty.is_poison() {
                                let ok_match = match ret_ty {
                                    Ty::Result(ok, _) => {
                                        if matches!(vt, Ty::Result(_, _)) {
                                            vt.matches(ret_ty)
                                        } else {
                                            (is_empty_list && matches!(ok.as_ref(), Ty::List(_))) || vt.matches(ok)
                                        }
                                    }
                                    _ => (is_empty_list && matches!(ret_ty, Ty::List(_))) || vt.matches(ret_ty),
                                };
                                if !ok_match {
                                    let exp_str = match ret_ty {
                                        Ty::Result(_, _) if matches!(vt, Ty::Result(_, _)) => ret_ty.display_str(),
                                        _ => expected_ok.display_str(),
                                    };
                                    self.emit("VXL-T005", format!("return type mismatch: expected `{}`, found `{}`", exp_str, vt.display_str()), *span);
                                }
                            }
                        }
                        None => {
                            if expected_ok != &Ty::Void {
                                self.emit("VXL-T005", format!("missing return value of type `{}`", expected_ok.display_str()), *span);
                            }
                        }
                    }
                }
                Stmt::Fail { value, span } => {
                    let vt = self.check_expr(value, env, ret_ty, allowed_effects);
                    match ret_ty {
                        Ty::Result(_, err_ty) => {
                            if !vt.is_poison() && &vt != err_ty.as_ref() {
                                self.emit("VXL-T006", format!("`fail` type mismatch: expected `{}`, found `{}`", err_ty.display_str(), vt.display_str()), *span);
                            }
                        }
                        _ => {
                            self.emit("VXL-E002", "`fail` used in non-fallible function (return type must be `T ! E`)".into(), *span);
                        }
                    }
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.check_expr(expr, env, ret_ty, allowed_effects);
                }
            }
        }
    }

    fn check_expr(&mut self, expr: &Expr, env: &mut HashMap<String, VarInfo>, ret_ty: &Ty, allowed_effects: &HashSet<String>) -> Ty {
        match &expr.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Str(_) => Ty::Str,
            ExprKind::Var(name) => {
                if name == "None" && !env.contains_key(name) {
                    return Ty::Option(Box::new(Ty::Any));
                }
                if let Some(info) = env.get_mut(name) {
                    if let Ty::Poison(r) = info.ty {
                        self.suppress_cascade(r);
                        return Ty::Poison(r);
                    }
                    if info.moved {
                        let id = self.emit("VXL-O002", format!("use of moved `own` value `{}`", name), expr.span);
                        return Ty::Poison(id);
                    }
                    info.ty.clone()
                } else {
                    let id = self.emit("VXL-N001", format!("undefined variable `{}`", name), expr.span);
                    env.insert(name.clone(), VarInfo { ty: Ty::Poison(id), ownership: Ownership::Let, moved: false, closed: false, joined: false, decl_span: expr.span });
                    Ty::Poison(id)
                }
            }
            ExprKind::Unary { op, expr: inner } => {
                let t = self.check_expr(inner, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = t { self.suppress_cascade(r); return Ty::Poison(r); }
                match op {
                    UnOp::Neg if t == Ty::Int || t == Ty::Float => t,
                    UnOp::Not if t == Ty::Bool => Ty::Bool,
                    _ => {
                        let id = self.emit("VXL-T007", format!("invalid unary operand `{}`", t.display_str()), expr.span);
                        Ty::Poison(id)
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let lt = self.check_expr(lhs, env, ret_ty, allowed_effects);
                let rt = self.check_expr(rhs, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = lt { self.suppress_cascade(r); return Ty::Poison(r); }
                if let Ty::Poison(r) = rt { self.suppress_cascade(r); return Ty::Poison(r); }
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                        if lt == rt && (lt == Ty::Int || lt == Ty::Uint || lt == Ty::Float) {
                            lt
                        } else {
                            let id = self.emit("VXL-T008", format!("arithmetic type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()), expr.span);
                            Ty::Poison(id)
                        }
                    }
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        if lt.matches(&rt) { Ty::Bool } else {
                            let id = self.emit("VXL-T009", format!("comparison type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()), expr.span);
                            Ty::Poison(id)
                        }
                    }
                    BinOp::And | BinOp::Or => {
                        if lt == Ty::Bool && rt == Ty::Bool { Ty::Bool } else {
                            let id = self.emit("VXL-T010", format!("logical op requires `bool`, found `{}` and `{}`", lt.display_str(), rt.display_str()), expr.span);
                            Ty::Poison(id)
                        }
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                // Polymorphic pure builtins: `len`, `Option`/`Result` constructors & helpers, `Map[K, V]`
                if callee == "len" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`len` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at {
                        self.suppress_cascade(r);
                        return Ty::Poison(r);
                    }
                    match at {
                        Ty::List(_) | Ty::Str | Ty::Map(_, _) => return Ty::Int,
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg `xs` to `len`: expected `List[T]`, `Map[K, V]`, or `str`, found `{}`", other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "list_push" {
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`list_push` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let is_empty_list = matches!(&args[0].kind, ExprKind::ListLit(elems) if elems.is_empty());
                    let lt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let vt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = lt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = vt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if is_empty_list {
                        return Ty::List(Box::new(vt));
                    }
                    match lt {
                        Ty::List(elem) => {
                            if !vt.matches(&elem) {
                                let id = self.emit(
                                    "VXL-T012",
                                    format!("value arg to `list_push`: expected `{}`, found `{}`", elem.display_str(), vt.display_str()),
                                    args[1].span,
                                );
                                return Ty::Poison(id);
                            }
                            let resolved = if *elem == Ty::Any { vt } else { *elem };
                            return Ty::List(Box::new(resolved));
                        }
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg 1 to `list_push`: expected `List[T]`, found `{}`", other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "Some" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`Some` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Option(Box::new(at));
                }
                if callee == "None" {
                    if !args.is_empty() {
                        let id = self.emit("VXL-T011", format!("`None` expects 0 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    return Ty::Option(Box::new(Ty::Any));
                }
                if callee == "Ok" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`Ok` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Result(Box::new(at), Box::new(Ty::Any));
                }
                if callee == "Err" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`Err` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Result(Box::new(Ty::Any), Box::new(at));
                }
                if callee == "is_some" || callee == "is_none" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`{}` expects 1 args, found {}", callee, args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if !matches!(at, Ty::Option(_)) {
                        let id = self.emit("VXL-T012", format!("arg to `{}`: expected `Option[T]`, found `{}`", callee, at.display_str()), args[0].span);
                        return Ty::Poison(id);
                    }
                    return Ty::Bool;
                }
                if callee == "is_ok" || callee == "is_err" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`{}` expects 1 args, found {}", callee, args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if !matches!(at, Ty::Result(_, _)) {
                        let id = self.emit("VXL-T012", format!("arg to `{}`: expected `Result[T, E]`, found `{}`", callee, at.display_str()), args[0].span);
                        return Ty::Poison(id);
                    }
                    return Ty::Bool;
                }
                if callee == "unwrap_or" {
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`unwrap_or` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let xt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let dt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = xt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = dt { self.suppress_cascade(r); return Ty::Poison(r); }
                    let inner = match xt {
                        Ty::Option(t) => *t,
                        Ty::Result(ok, _) => *ok,
                        other => {
                            let id = self.emit("VXL-T012", format!("arg 1 to `unwrap_or`: expected `Option[T]` or `Result[T, E]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    if !inner.matches(&dt) {
                        let id = self.emit("VXL-T012", format!("default arg to `unwrap_or`: expected `{}`, found `{}`", inner.display_str(), dt.display_str()), args[1].span);
                        return Ty::Poison(id);
                    }
                    return if inner == Ty::Any { dt } else { inner };
                }
                if callee == "map_new" {
                    if !args.is_empty() {
                        let id = self.emit("VXL-T011", format!("`map_new` expects 0 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    return Ty::Map(Box::new(Ty::Any), Box::new(Ty::Any));
                }
                if callee == "map_set" {
                    if args.len() != 3 {
                        let id = self.emit("VXL-T011", format!("`map_set` expects 3 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let mt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let kt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    let vt = self.check_expr(&args[2], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = mt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = kt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = vt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match mt {
                        Ty::Map(mk, mv) => {
                            if !kt.matches(&mk) {
                                self.emit("VXL-T012", format!("key arg to `map_set`: expected `{}`, found `{}`", mk.display_str(), kt.display_str()), args[1].span);
                            }
                            if !vt.matches(&mv) {
                                self.emit("VXL-T012", format!("value arg to `map_set`: expected `{}`, found `{}`", mv.display_str(), vt.display_str()), args[2].span);
                            }
                            if (*mk == Ty::Any || *mv == Ty::Any) && !kt.is_poison() && !vt.is_poison() {
                                if let ExprKind::Var(mname) = &args[0].kind {
                                    if let Some(vi) = env.get_mut(mname) {
                                        let rk = if *mk == Ty::Any { kt } else { *mk };
                                        let rv = if *mv == Ty::Any { vt } else { *mv };
                                        vi.ty = Ty::Map(Box::new(rk), Box::new(rv));
                                    }
                                }
                            }
                            return Ty::Void;
                        }
                        other => {
                            let id = self.emit("VXL-T012", format!("arg 1 to `map_set`: expected `Map[K, V]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "map_get" {
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`map_get` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let mt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let kt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = mt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = kt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match mt {
                        Ty::Map(mk, mv) => {
                            if !kt.matches(&mk) {
                                self.emit("VXL-T012", format!("key arg to `map_get`: expected `{}`, found `{}`", mk.display_str(), kt.display_str()), args[1].span);
                            }
                            return Ty::Option(mv);
                        }
                        other => {
                            let id = self.emit("VXL-T012", format!("arg 1 to `map_get`: expected `Map[K, V]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "map_has" {
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`map_has` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let mt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let kt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = mt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = kt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match mt {
                        Ty::Map(mk, _) => {
                            if !kt.matches(&mk) {
                                self.emit("VXL-T012", format!("key arg to `map_has`: expected `{}`, found `{}`", mk.display_str(), kt.display_str()), args[1].span);
                            }
                            return Ty::Bool;
                        }
                        other => {
                            let id = self.emit("VXL-T012", format!("arg 1 to `map_has`: expected `Map[K, V]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                // v0.7 Structured Concurrency & Channels builtins (require `@[async]`)
                if callee == "chan_new" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`chan_new` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let ct = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ct { self.suppress_cascade(r); return Ty::Poison(r); }
                    if ct != Ty::Int {
                        let id = self.emit("VXL-C002", format!("capacity arg to `chan_new`: expected `int`, found `{}`", ct.display_str()), args[0].span);
                        return Ty::Poison(id);
                    }
                    let non_positive = match &args[0].kind {
                        ExprKind::Int(n) => *n <= 0,
                        ExprKind::Unary { op: UnOp::Neg, .. } => true,
                        _ => false,
                    };
                    if non_positive {
                        self.emit("VXL-C002", "channel capacity passed to `chan_new` must be > 0".into(), args[0].span);
                    }
                    return Ty::Channel(Box::new(Ty::Any));
                }
                if callee == "chan_send" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`chan_send` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let cht = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let vt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = cht { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = vt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let ExprKind::Var(cname) = &args[0].kind {
                        if env.get(cname).map(|v| v.closed).unwrap_or(false) {
                            self.emit("VXL-C002", format!("cannot send on closed channel `{}`", cname), args[0].span);
                        }
                    }
                    match cht {
                        Ty::Channel(elem) => {
                            if vt == Ty::Void {
                                self.emit("VXL-C002", "cannot send `void` value on a channel".into(), args[1].span);
                            } else if !vt.matches(&elem) {
                                self.emit("VXL-C002", format!("value arg to `chan_send`: expected `{}`, found `{}`", elem.display_str(), vt.display_str()), args[1].span);
                            } else if *elem == Ty::Any {
                                if let ExprKind::Var(cname) = &args[0].kind {
                                    if let Some(vi) = env.get_mut(cname) {
                                        vi.ty = Ty::Channel(Box::new(vt));
                                    }
                                }
                            }
                            return Ty::Bool;
                        }
                        other => {
                            let id = self.emit("VXL-C002", format!("arg 1 to `chan_send`: expected `Channel[T]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "chan_recv" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`chan_recv` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let cht = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = cht { self.suppress_cascade(r); return Ty::Poison(r); }
                    match cht {
                        Ty::Channel(elem) => return Ty::Option(elem),
                        other => {
                            let id = self.emit("VXL-C002", format!("arg 1 to `chan_recv`: expected `Channel[T]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "chan_len" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`chan_len` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let cht = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = cht { self.suppress_cascade(r); return Ty::Poison(r); }
                    match cht {
                        Ty::Channel(_) => return Ty::Int,
                        other => {
                            let id = self.emit("VXL-C002", format!("arg 1 to `chan_len`: expected `Channel[T]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "chan_close" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`chan_close` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let cht = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = cht { self.suppress_cascade(r); return Ty::Poison(r); }
                    match cht {
                        Ty::Channel(_) => {
                            if let ExprKind::Var(cname) = &args[0].kind {
                                if let Some(vi) = env.get_mut(cname) {
                                    if vi.closed {
                                        self.emit("VXL-C002", format!("channel `{}` is already closed", cname), args[0].span);
                                    } else {
                                        vi.closed = true;
                                    }
                                }
                            }
                            return Ty::Void;
                        }
                        other => {
                            let id = self.emit("VXL-C002", format!("arg 1 to `chan_close`: expected `Channel[T]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "spawn_task" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 2 {
                        let id = self.emit("VXL-T011", format!("`spawn_task` expects 2 args (worker_fn, arg), found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let fn_name = match &args[0].kind {
                        ExprKind::Var(name) => name.clone(),
                        _ => {
                            let id = self.emit("VXL-C002", "arg 1 to `spawn_task` must be a top-level function name".into(), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    let worker_sig = match self.fn_sigs.get(&fn_name).cloned() {
                        Some(s) => s,
                        None => {
                            let id = self.emit("VXL-N002", format!("undefined worker function `{}` in `spawn_task`", fn_name), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    if worker_sig.params.len() != 1 {
                        let id = self.emit("VXL-C002", format!("worker function `{}` passed to `spawn_task` must take exactly 1 parameter, found {}", fn_name, worker_sig.params.len()), args[0].span);
                        return Ty::Poison(id);
                    }
                    for eff in &worker_sig.effects {
                        if eff != "async" && !allowed_effects.contains(eff) {
                            self.emit("VXL-E001", format!("spawned worker `{}` requires effect `@[{}]` which is not declared in caller", fn_name, eff), expr.span);
                        }
                    }
                    let (pname, pown, pty) = &worker_sig.params[0];
                    let at = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if !at.matches(pty) {
                        self.emit("VXL-T012", format!("arg `{}` to spawned worker `{}`: expected `{}`, found `{}`", pname, fn_name, pty.display_str(), at.display_str()), args[1].span);
                    }
                    if *pown == Ownership::Own {
                        if let ExprKind::Var(vname) = &args[1].kind {
                            if let Some(vi) = env.get_mut(vname) {
                                vi.moved = true;
                            }
                        }
                    }
                    return Ty::Task(Box::new(worker_sig.ret_ty));
                }
                if callee == "join_task" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", format!("`join_task` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let tt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = tt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match tt {
                        Ty::Task(ret) => {
                            if let ExprKind::Var(tname) = &args[0].kind {
                                if let Some(vi) = env.get_mut(tname) {
                                    if vi.joined {
                                        self.emit("VXL-C002", format!("task handle `{}` has already been joined", tname), args[0].span);
                                    } else {
                                        vi.joined = true;
                                    }
                                }
                            }
                            return *ret;
                        }
                        other => {
                            let id = self.emit("VXL-C002", format!("arg 1 to `join_task`: expected `Task[T]`, found `{}`", other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                let sig = match self.fn_sigs.get(callee).cloned() {
                    Some(s) => s,
                    None => {
                        let id = self.emit("VXL-N002", format!("undefined function `{}`", callee), expr.span);
                        return Ty::Poison(id);
                    }
                };
                // Algebraic Effect Row Check!
                for eff in &sig.effects {
                    if !allowed_effects.contains(eff) {
                        let code = if eff == "async" { "VXL-C001" } else { "VXL-E001" };
                        self.emit(code, format!("function `{}` requires effect `@[{}]` which is not declared in caller", callee, eff), expr.span);
                    }
                }
                if args.len() != sig.params.len() {
                    let id = self.emit("VXL-T011", format!("`{}` expects {} args, found {}", callee, sig.params.len(), args.len()), expr.span);
                    return Ty::Poison(id);
                }
                for (arg, (pname, pown, pty)) in args.iter().zip(sig.params.iter()) {
                    let is_empty_list = matches!(&arg.kind, ExprKind::ListLit(elems) if elems.is_empty());
                    let at = self.check_expr(arg, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); continue; }
                    if !(is_empty_list && matches!(pty, Ty::List(_))) && !at.matches(pty) {
                        self.emit("VXL-T012", format!("arg `{}` to `{}`: expected `{}`, found `{}`", pname, callee, pty.display_str(), at.display_str()), arg.span);
                    }
                    // Affine move tracking for `own` parameters
                    if *pown == Ownership::Own {
                        if let ExprKind::Var(vname) = &arg.kind {
                            if let Some(vi) = env.get_mut(vname) {
                                vi.moved = true;
                            }
                        }
                    }
                }
                sig.ret_ty
            }
            ExprKind::Field { target, field } => {
                let tt = self.check_expr(target, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = tt { self.suppress_cascade(r); return Ty::Poison(r); }
                if let Ty::Struct(sname) = tt {
                    if let Some(fmap) = self.struct_fields.get(&sname) {
                        if let Some(fty) = fmap.get(field) {
                            return fty.clone();
                        }
                    }
                    let id = self.emit("VXL-N003", format!("struct `{}` has no field `{}`", sname, field), expr.span);
                    Ty::Poison(id)
                } else {
                    let id = self.emit("VXL-T013", format!("field access `.{}` on non-struct `{}`", field, tt.display_str()), expr.span);
                    Ty::Poison(id)
                }
            }
            ExprKind::StructInit { ty_name, fields } => {
                let fmap = match self.struct_fields.get(ty_name).cloned() {
                    Some(m) => m,
                    None => {
                        let id = self.emit("VXL-T001", format!("unknown struct `{}`", ty_name), expr.span);
                        return Ty::Poison(id);
                    }
                };
                for (fname, fexpr) in fields {
                    let ft = self.check_expr(fexpr, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ft { self.suppress_cascade(r); continue; }
                    if let Some(exp) = fmap.get(fname) {
                        if &ft != exp {
                            self.emit("VXL-T014", format!("field `{}` of `{}`: expected `{}`, found `{}`", fname, ty_name, exp.display_str(), ft.display_str()), fexpr.span);
                        }
                    } else {
                        self.emit("VXL-N003", format!("struct `{}` has no field `{}`", ty_name, fname), fexpr.span);
                    }
                }
                Ty::Struct(ty_name.clone())
            }
            ExprKind::ListLit(elems) => {
                if elems.is_empty() {
                    return Ty::List(Box::new(Ty::Int));
                }
                let first_ty = self.check_expr(&elems[0], env, ret_ty, allowed_effects);
                for el in elems.iter().skip(1) {
                    let et = self.check_expr(el, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = et {
                        self.suppress_cascade(r);
                        continue;
                    }
                    if !first_ty.is_poison() && et != first_ty {
                        self.emit(
                            "VXL-T017",
                            format!("list element type mismatch: expected `{}`, found `{}`", first_ty.display_str(), et.display_str()),
                            el.span,
                        );
                    }
                }
                if first_ty.is_poison() {
                    first_ty
                } else {
                    Ty::List(Box::new(first_ty))
                }
            }
            ExprKind::Index { target, index } => {
                let tt = self.check_expr(target, env, ret_ty, allowed_effects);
                let it = self.check_expr(index, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = tt {
                    self.suppress_cascade(r);
                    return Ty::Poison(r);
                }
                if !it.is_poison() && it != Ty::Int && it != Ty::Uint {
                    self.emit(
                        "VXL-T018",
                        format!("list index must be `int` or `uint`, found `{}`", it.display_str()),
                        index.span,
                    );
                }
                match tt {
                    Ty::List(elem) => *elem,
                    other => {
                        let id = self.emit(
                            "VXL-T019",
                            format!("cannot index into non-list type `{}`", other.display_str()),
                            expr.span,
                        );
                        Ty::Poison(id)
                    }
                }
            }
            ExprKind::EnumVariant { enum_name, variant } => {
                match self.enum_variants.get(enum_name) {
                    Some(variants) => {
                        if variants.iter().any(|v| v == variant) {
                            Ty::Enum(enum_name.clone())
                        } else {
                            let id = self.emit(
                                "VXL-N004",
                                format!("enum `{}` has no variant `{}`", enum_name, variant),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    None => {
                        let id = self.emit("VXL-T001", format!("unknown enum `{}`", enum_name), expr.span);
                        Ty::Poison(id)
                    }
                }
            }
            ExprKind::Try(inner) => {
                let it = self.check_expr(inner, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = it { self.suppress_cascade(r); return Ty::Poison(r); }
                match (it, ret_ty) {
                    (Ty::Result(ok, err), Ty::Result(_, fn_err)) => {
                        if !err.matches(fn_err) {
                            self.emit(
                                "VXL-R002",
                                format!("`?` error type `{}` does not match caller error type `{}`", err.display_str(), fn_err.display_str()),
                                expr.span,
                            );
                        }
                        *ok
                    }
                    (Ty::Option(inner_ty), Ty::Option(_)) => *inner_ty,
                    (Ty::Result(ok, _), _) => {
                        self.emit(
                            "VXL-R001",
                            "`?` operator on `Result` requires enclosing function to return `Result[T, E]`".into(),
                            expr.span,
                        );
                        *ok
                    }
                    (Ty::Option(inner_ty), _) => {
                        self.emit(
                            "VXL-R001",
                            "`?` operator on `Option` requires enclosing function to return `Option[T]`".into(),
                            expr.span,
                        );
                        *inner_ty
                    }
                    (other, _) => {
                        let id = self.emit(
                            "VXL-T016",
                            format!("`?` requires `Option[T]` or `Result[T, E]`, found `{}`", other.display_str()),
                            expr.span,
                        );
                        Ty::Poison(id)
                    }
                }
            }
        }
    }
}

// ============================================================================
// Speculative Patch Engine & Token-Minimal JSON Self-Repair Oracle
// ============================================================================

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() { dp[i][0] = i; }
    for j in 0..=b.len() { dp[0][j] = j; }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            dp[i][j] = (dp[i - 1][j] + 1).min(dp[i][j - 1] + 1).min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[a.len()][b.len()]
}

fn try_speculative_patch(src: &str, start: usize, end: usize, replacement: &str, orig_err_count: usize) -> bool {
    if start > end || end > src.len() {
        return false;
    }
    let mut patched = String::with_capacity(src.len() + replacement.len());
    patched.push_str(&src[..start]);
    patched.push_str(replacement);
    patched.push_str(&src[end..]);
    let (toks, lerrs) = vexil_lexer::tokenize(&patched);
    if !lerrs.is_empty() { return false; }
    let (module, perrs) = vexil_parser::parse(&toks);
    if !perrs.is_empty() { return false; }
    let res = check_module(&module);
    res.diagnostics.len() < orig_err_count
}

pub fn check_with_speculative_patches(src: &str) -> (Module, CheckResult, Vec<String>) {
    let (toks, lerrs) = vexil_lexer::tokenize(src);
    let mut pre_errors: Vec<String> = lerrs.iter().map(|e| format!("lex L{}:{}: {}", e.span.line, e.span.col, e.message)).collect();
    let (module, perrs) = vexil_parser::parse(&toks);
    for e in &perrs {
        pre_errors.push(format!("parse L{}:{}: {}", e.span.line, e.span.col, e.message));
    }
    let mut res = check_module(&module);
    if !pre_errors.is_empty() {
        return (module, res, pre_errors);
    }

    // Collect known variable/function names for Levenshtein typo speculation
    let mut known_names: Vec<String> = module.functions.iter().map(|f| f.name.clone()).collect();
    for f in &module.functions {
        for p in &f.params { known_names.push(p.name.clone()); }
        for st in &f.body {
            if let Stmt::Let { name, .. } = st { known_names.push(name.clone()); }
        }
    }
    known_names.sort();
    known_names.dedup();

    let orig_count = res.diagnostics.len();
    let mut emitted_effect_patches: HashSet<(usize, usize, String)> = HashSet::new();
    for d in &mut res.diagnostics {
        // 1. Typo speculation (VXL-N001 / VXL-N002)
        if d.code == "VXL-N001" || d.code == "VXL-N002" {
            let bad = &src[d.span.start..d.span.end.min(src.len())];
            let mut cands: Vec<(usize, &String)> = known_names.iter()
                .map(|k| (levenshtein(bad, k), k))
                .filter(|(dist, _)| *dist > 0 && *dist <= 2)
                .collect();
            cands.sort_by_key(|(dist, _)| *dist);
            for (_, cand) in cands.into_iter().take(3) {
                if try_speculative_patch(src, d.span.start, d.span.end, cand, orig_count) {
                    d.patches.push(VerifiedPatch {
                        description: format!("replace `{}` with `{}`", bad, cand),
                        start: d.span.start,
                        end: d.span.end,
                        replacement: cand.clone(),
                        verified_resolves_error: true,
                    });
                    break;
                }
            }
        }
        // 2. Immutability fix (`let x` -> `mut x`)
        if d.code == "VXL-O001" {
            if let Some(pos) = src[..d.span.start].rfind("let ") {
                if try_speculative_patch(src, pos, pos + 3, "mut", orig_count) {
                    d.patches.push(VerifiedPatch {
                        description: "change `let` binding to `mut`".into(),
                        start: pos,
                        end: pos + 3,
                        replacement: "mut".into(),
                        verified_resolves_error: true,
                    });
                }
            }
        }
        // 3. Missing `?` unwrap on Result mismatch (VXL-T008 / VXL-T005)
        if d.code == "VXL-T008" || d.code == "VXL-T005" {
            if try_speculative_patch(src, d.span.end, d.span.end, "?", orig_count) {
                d.patches.push(VerifiedPatch {
                    description: "propagate Result with `?`".into(),
                    start: d.span.end,
                    end: d.span.end,
                    replacement: "?".into(),
                    verified_resolves_error: true,
                });
            }
        }
        // 4. Missing effect annotation `@[eff]` (VXL-E001 / VXL-C001)
        if d.code == "VXL-E001" || d.code == "VXL-C001" {
            if let Some(aidx) = d.message.find("@[") {
                let rest = &d.message[aidx + 2..];
                if let Some(bidx) = rest.find(']') {
                    let eff_name = &rest[..bidx];
                    if let Some(f) = module.functions.iter().find(|f| d.span.start >= f.span.start && d.span.end <= f.span.end) {
                        let hdr_end = src[f.span.start..f.span.end.min(src.len())].find('{').map(|i| f.span.start + i).unwrap_or(f.span.start);
                        let hdr = &src[f.span.start..hdr_end];
                        let candidate = if let Some(existing_at) = hdr.find("@[") {
                            if let Some(close_br) = hdr[existing_at..].find(']') {
                                let pos = f.span.start + existing_at + close_br;
                                Some((pos, pos, format!(", {}", eff_name)))
                            } else {
                                None
                            }
                        } else if let Some(arrow) = hdr.find("->") {
                            let pos = f.span.start + arrow;
                            Some((pos, pos, format!("@[{}] ", eff_name)))
                        } else {
                            Some((hdr_end, hdr_end, format!("@[{}] ", eff_name)))
                        };
                        if let Some((ps, pe, repl)) = candidate {
                            let key = (ps, pe, repl.clone());
                            if !emitted_effect_patches.contains(&key) && try_speculative_patch(src, ps, pe, &repl, orig_count) {
                                emitted_effect_patches.insert(key);
                                d.patches.push(VerifiedPatch {
                                    description: format!("declare `@[{}]` effect on `{}`", eff_name, f.name),
                                    start: ps,
                                    end: pe,
                                    replacement: repl,
                                    verified_resolves_error: true,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    (module, res, pre_errors)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

pub fn format_oracle_json(src: &str, res: &CheckResult, pre_errors: &[String]) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let ok = pre_errors.is_empty() && res.diagnostics.is_empty();
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"schema\":\"vexil.oracle.v1\",\"ok\":{},\"roots\":{},\"cascades_suppressed\":{},\"diagnostics\":[",
        ok,
        pre_errors.len() + res.diagnostics.len(),
        res.total_cascades_suppressed
    ));
    let mut first = true;
    for pe in pre_errors {
        if !first { out.push(','); }
        first = false;
        out.push_str(&format!("{{\"code\":\"VXL-SYN\",\"msg\":\"{}\"}}", json_escape(pe)));
    }
    for d in &res.diagnostics {
        if !first { out.push(','); }
        first = false;
        let l_idx = d.span.line.saturating_sub(1);
        let lo = l_idx.saturating_sub(1);
        let hi = (l_idx + 2).min(lines.len());
        let slice = lines[lo..hi].join("\n");
        out.push_str(&format!(
            "{{\"id\":{},\"code\":\"{}\",\"line\":{},\"col\":{},\"msg\":\"{}\",\"cascades\":{},\"slice\":\"{}\",\"patches\":[",
            d.id, d.code, d.span.line, d.span.col, json_escape(&d.message), d.cascades_suppressed, json_escape(&slice)
        ));
        for (pi, p) in d.patches.iter().enumerate() {
            if pi > 0 { out.push(','); }
            out.push_str(&format!(
                "{{\"desc\":\"{}\",\"span\":[{},{}],\"replace\":\"{}\",\"verified\":{}}}",
                json_escape(&p.description), p.start, p.end, json_escape(&p.replacement), p.verified_resolves_error
            ));
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_indexing_len_and_for_range_check_ok() {
        let src = r#"
            fn sum(xs: List[int]) -> int {
                mut total = 0;
                for i in 0..len(xs) {
                    total = total + xs[i];
                }
                return total;
            }
            fn demo() -> int {
                let nums: List[int] = [10, 20, 30];
                return sum(nums);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diagnostics: {:?}", res.diagnostics);
    }

    #[test]
    fn exhaustive_enum_match_checks_ok() {
        let src = r#"
            enum Color { Red, Green, Blue }
            fn code(c: Color) -> int {
                match c {
                    Color::Red => { return 1; }
                    Color::Green => { return 2; }
                    Color::Blue => { return 3; }
                }
                return 0;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diagnostics: {:?}", res.diagnostics);
    }

    #[test]
    fn non_exhaustive_enum_match_emits_vxl_m001() {
        let src = r#"
            enum Color { Red, Green, Blue }
            fn code(c: Color) -> int {
                match c {
                    Color::Red => { return 1; }
                }
                return 0;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert_eq!(res.diagnostics.len(), 1);
        assert_eq!(res.diagnostics[0].code, "VXL-M001");
        assert!(res.diagnostics[0].message.contains("Color::Green"));
        assert!(res.diagnostics[0].message.contains("Color::Blue"));
    }

    #[test]
    fn list_type_mismatch_and_bad_index_emit_errors() {
        let src = r#"
            fn bad() -> int {
                let xs = [1, true];
                return xs[true];
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T017"));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T018"));
    }

    #[test]
    fn v03_option_result_try_and_map_check_ok() {
        let src = r#"
            fn safe_div(a: int, b: int) -> Result[int, str] {
                if b == 0 {
                    return Err("div by zero");
                }
                return Ok(a / b);
            }
            fn compute(a: int, b: int) -> Result[int, str] {
                let q = safe_div(a, b)?;
                return Ok(q + 1);
            }
            fn lookup_add(m: Map[int, int], k: int) -> Option[int] {
                let v = map_get(m, k)?;
                return Some(v + 10);
            }
            fn demo() -> int {
                let o: Option[int] = Some(42);
                let n: Option[int] = None;
                assert(is_some(o));
                assert(is_none(n));
                let r = compute(20, 4);
                assert(is_ok(r));
                assert(not is_err(r));
                let m: Map[int, int] = map_new();
                map_set(m, 1, 100);
                assert(map_has(m, 1));
                assert(len(m) == 1);
                let found = lookup_add(m, 1);
                return unwrap_or(found, 0) + unwrap_or(n, 5);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diagnostics: {:?}", res.diagnostics);
    }

    #[test]
    fn v03_try_in_non_result_fn_emits_vxl_r001() {
        let src = r#"
            fn safe_div(a: int, b: int) -> Result[int, str] {
                if b == 0 { return Err("zero"); }
                return Ok(a / b);
            }
            fn bad(a: int, b: int) -> int {
                let x = safe_div(a, b)?;
                return x;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-R001"), "got: {:?}", res.diagnostics);
    }

    #[test]
    fn v03_try_error_mismatch_emits_vxl_r002() {
        let src = r#"
            fn safe_div(a: int, b: int) -> Result[int, str] {
                if b == 0 { return Err("zero"); }
                return Ok(a / b);
            }
            fn bad(a: int, b: int) -> Result[int, int] {
                let x = safe_div(a, b)?;
                return Ok(x);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-R002"), "got: {:?}", res.diagnostics);
    }

    #[test]
    fn v05_string_list_and_clock_builtins_check_ok() {
        let src = r#"
            fn demo() @[clock] -> int {
                let a = str_concat("vex", "il");
                assert(str_len(a) == 5);
                assert(str_eq(a, "vexil"));
                assert(str_contains(a, "ex"));
                let sub = str_slice(a, 0, 3);
                assert(str_eq(sub, "vex"));
                let s = int_to_str(42);
                assert(str_eq(s, "42"));

                let xs: List[int] = [1, 5, 3];
                let ys = list_push(xs, 9);
                let total = list_sum(ys);
                let lo = unwrap_or(list_min(ys), 0);
                let hi = unwrap_or(list_max(ys), 0);

                let words: List[str] = ["a"];
                let words2 = list_push(words, "b");
                assert(len(words2) == 2);

                let t = now_ms();
                return total + lo + hi + t;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diagnostics: {:?}", res.diagnostics);
    }

    #[test]
    fn v05_now_ms_without_clock_effect_emits_vxl_e001() {
        let src = r#"
            fn pure_caller() -> int {
                return now_ms();
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(
            res.diagnostics.iter().any(|d| d.code == "VXL-E001" && d.message.contains("@[clock]")),
            "expected VXL-E001 mentioning @[clock], got: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn v05_list_push_type_mismatch_emits_vxl_t012() {
        let src = r#"
            fn bad() -> List[int] {
                let xs: List[int] = [1, 2];
                return list_push(xs, "oops");
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(
            res.diagnostics.iter().any(|d| d.code == "VXL-T012"),
            "expected VXL-T012, got: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn v06_fs_and_json_builtins_check_ok() {
        let src = r#"
            fn format_entry(name: str, ver: int) -> str {
                let esc = json_escape(name);
                let a = json_kv_str("name", esc);
                let b = json_kv_int("version", ver);
                return str_concat(str_concat("{", a), str_concat(",", str_concat(b, "}")));
            }

            fn roundtrip(path: str, payload: str) @[fs] -> Result[str, str] {
                let written = fs_write(path, payload)?;
                assert(written >= 0);
                assert(fs_exists(path));
                let body = fs_read(path)?;
                return Ok(body);
            }

            test "v06_fs_allowed_in_tests" {
                let p = format_entry("vexil", 6);
                let _r = roundtrip("/tmp/v06_test.json", p);
                assert(fs_exists("/tmp/v06_test.json"));
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diagnostics: {:?}", res.diagnostics);
    }

    #[test]
    fn v06_fs_read_without_fs_effect_emits_vxl_e001() {
        let src = r#"
            fn pure_reader(path: str) -> Result[str, str] {
                return fs_read(path);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(
            res.diagnostics.iter().any(|d| d.code == "VXL-E001" && d.message.contains("@[fs]")),
            "expected VXL-E001 mentioning @[fs], got: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn v06_fs_write_and_exists_without_fs_effect_emit_vxl_e001() {
        let src = r#"
            fn pure_writer(path: str) -> bool {
                let _w = fs_write(path, "hi");
                return fs_exists(path);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        let fs_e001_count = res
            .diagnostics
            .iter()
            .filter(|d| d.code == "VXL-E001" && d.message.contains("@[fs]"))
            .count();
        assert_eq!(fs_e001_count, 2, "expected 2 VXL-E001 diagnostics for @[fs], got: {:?}", res.diagnostics);
    }

    #[test]
    fn v07_concurrency_without_async_emits_vxl_c001_with_patch() {
        let src = r#"
            fn worker(x: int) -> int { return x * 2; }
            fn bad_sync(n: int) -> int {
                let ch: Channel[int] = chan_new(4);
                let _ok = chan_send(ch, n);
                let t: Task[int] = spawn_task(worker, n);
                return join_task(t);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-C001" && d.message.contains("@[async]")));
        assert!(res.diagnostics.iter().any(|d| !d.patches.is_empty() && d.patches[0].verified_resolves_error));
    }

    #[test]
    fn v07_concurrency_with_async_and_net_effects_pass() {
        let src = r#"
            fn worker(x: int) -> int { return x + 1; }
            fn run_async(n: int) -> int @[async] {
                let ch: Channel[int] = chan_new(4);
                let _s = chan_send(ch, n);
                let _v = chan_recv(ch);
                chan_close(ch);
                let t: Task[int] = spawn_task(worker, n);
                return join_task(t);
            }
            fn fetch_ok(url: str) @[net] -> Result[str, str] {
                let _m = http_mock_register(url, "ok");
                let body = http_get(url)?;
                let _code = http_status(body);
                return Ok(body);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "expected 0 diagnostics, got: {:?}", res.diagnostics);
    }

    #[test]
    fn v07_http_get_without_net_emits_vxl_e001_and_unjoined_task_emits_vxl_c002() {
        let src = r#"
            fn worker(x: int) -> int { return x; }
            fn bad_net(url: str) -> Result[str, str] {
                return http_get(url);
            }
            fn leak_task(n: int) @[async] -> int {
                let _t: Task[int] = spawn_task(worker, n);
                return n;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre errors: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-E001" && d.message.contains("@[net]")));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-C002" && d.message.contains("join_task")));
    }
}
