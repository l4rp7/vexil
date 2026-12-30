//! Vexil Type, Zero-'a Ownership & Algebraic Effect Checker (`Vexil-OME`),
//! Causal Error Graph (CEG) root-cause deduplication, and Speculative Patch Engine.

use std::collections::{HashMap, HashSet};
use vexil_ast::*;
use vexil_lexer::Span;

const MAX_CHECK_DEPTH: usize = 256;

const VALID_EFFECTS: &[&str] = &["io", "alloc", "net", "dom", "ffi", "clock", "fs", "async", "rand", "assumed"];

const POLYMORPHIC_BUILTINS: &[&str] = &[
    "len",
    "list_push",
    "list_pop",
    "list_map",
    "list_filter",
    "list_reduce",
    "list_sum",
    "list_min",
    "list_max",
    "Some",
    "None",
    "Ok",
    "Err",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "unwrap_or",
    "map_new",
    "map_set",
    "map_get",
    "map_has",
    "map_keys",
    "map_remove",
    "chan_new",
    "chan_send",
    "chan_recv",
    "chan_len",
    "chan_close",
    "spawn_task",
    "join_task",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rational16 {
    pub num: i16,
    pub den: u16,
}

impl Rational16 {
    pub const ZERO: Rational16 = Rational16 { num: 0, den: 1 };
    pub const ONE: Rational16 = Rational16 { num: 1, den: 1 };

    fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        if a == 0 { 1 } else { a }
    }

    pub fn from_ratio(num: i32, den: i32) -> Option<Rational16> {
        if den <= 0 {
            return None;
        }
        if num == 0 {
            return Some(Rational16::ZERO);
        }
        let abs_n = num.checked_abs()? as u32;
        let g = Self::gcd_u32(abs_n, den as u32);
        let rn = num / (g as i32);
        let rd = (den as u32) / g;
        let n16 = i16::try_from(rn).ok()?;
        let d16 = u16::try_from(rd).ok()?;
        Some(Rational16 { num: n16, den: d16 })
    }

    pub fn checked_add(self, rhs: Rational16) -> Option<Rational16> {
        let num = (self.num as i32).checked_mul(rhs.den as i32)?
            .checked_add((rhs.num as i32).checked_mul(self.den as i32)?)?;
        let den = (self.den as i32).checked_mul(rhs.den as i32)?;
        Self::from_ratio(num, den)
    }

    pub fn checked_sub(self, rhs: Rational16) -> Option<Rational16> {
        let neg = Rational16 { num: rhs.num.checked_neg()?, den: rhs.den };
        self.checked_add(neg)
    }

    pub fn checked_mul(self, rhs: Rational16) -> Option<Rational16> {
        let num = (self.num as i32).checked_mul(rhs.num as i32)?;
        let den = (self.den as i32).checked_mul(rhs.den as i32)?;
        Self::from_ratio(num, den)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NominalTag {
    None,
    Rad,
    Deg,
    Ph,
    Custom(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QtySpec {
    pub dim: [Rational16; 7], // (L, M, T, I, Theta, N, J)
    pub is_affine: bool,
    pub tag: NominalTag,
}

impl QtySpec {
    pub const DIMENSIONLESS: QtySpec = QtySpec {
        dim: [Rational16::ZERO; 7],
        is_affine: false,
        tag: NominalTag::None,
    };

    pub fn base(idx: usize) -> QtySpec {
        let mut dim = [Rational16::ZERO; 7];
        dim[idx] = Rational16::ONE;
        QtySpec { dim, is_affine: false, tag: NominalTag::None }
    }

    pub fn checked_mul(self, rhs: QtySpec) -> Option<QtySpec> {
        let mut dim = [Rational16::ZERO; 7];
        for i in 0..7 {
            dim[i] = self.dim[i].checked_add(rhs.dim[i])?;
        }
        Some(QtySpec { dim, is_affine: false, tag: NominalTag::None })
    }

    pub fn checked_div(self, rhs: QtySpec) -> Option<QtySpec> {
        let mut dim = [Rational16::ZERO; 7];
        for i in 0..7 {
            dim[i] = self.dim[i].checked_sub(rhs.dim[i])?;
        }
        Some(QtySpec { dim, is_affine: false, tag: NominalTag::None })
    }

    pub fn checked_pow(self, exp: Rational16) -> Option<QtySpec> {
        let mut dim = [Rational16::ZERO; 7];
        for i in 0..7 {
            dim[i] = self.dim[i].checked_mul(exp)?;
        }
        Some(QtySpec { dim, is_affine: false, tag: NominalTag::None })
    }

    pub fn format_dim(&self) -> String {
        if self.tag == NominalTag::Rad { return "rad".into(); }
        if self.tag == NominalTag::Deg { return "deg".into(); }
        if self.tag == NominalTag::Ph { return "pH".into(); }
        let names = ["m", "kg", "s", "A", "K", "mol", "cd"];
        let mut parts = Vec::new();
        for i in 0..7 {
            let r = self.dim[i];
            if r.num != 0 {
                if r.den == 1 && r.num == 1 {
                    parts.push(names[i].to_string());
                } else if r.den == 1 {
                    parts.push(format!("{}^{}", names[i], r.num));
                } else {
                    parts.push(format!("{}^({}/{})", names[i], r.num, r.den));
                }
            }
        }
        let core = if parts.is_empty() { "1".to_string() } else { parts.join("*") };
        if self.is_affine { format!("{}(Affine)", core) } else { core }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UnitDef {
    pub spec: QtySpec,
    pub factor_bits: u64,
    pub offset_bits: u64,
}

impl UnitDef {
    pub fn new(spec: QtySpec, factor: f64, offset: f64) -> UnitDef {
        UnitDef { spec, factor_bits: factor.to_bits(), offset_bits: offset.to_bits() }
    }
    pub fn factor(self) -> f64 { f64::from_bits(self.factor_bits) }
    pub fn offset(self) -> f64 { f64::from_bits(self.offset_bits) }
}

pub fn builtin_unit_defs() -> HashMap<String, UnitDef> {
    let mut map = HashMap::new();
    let bases = [("m", 0), ("kg", 1), ("s", 2), ("A", 3), ("K", 4), ("mol", 5), ("cd", 6)];
    for (name, idx) in bases {
        map.insert(name.to_string(), UnitDef::new(QtySpec::base(idx), 1.0, 0.0));
    }
    map.insert("degC".to_string(), UnitDef::new(
        QtySpec { dim: QtySpec::base(4).dim, is_affine: true, tag: NominalTag::None },
        1.0,
        273.15,
    ));
    map.insert("rad".to_string(), UnitDef::new(
        QtySpec { dim: [Rational16::ZERO; 7], is_affine: false, tag: NominalTag::Rad },
        1.0,
        0.0,
    ));
    map.insert("deg".to_string(), UnitDef::new(
        QtySpec { dim: [Rational16::ZERO; 7], is_affine: false, tag: NominalTag::Deg },
        std::f64::consts::PI / 180.0,
        0.0,
    ));
    map.insert("pH".to_string(), UnitDef::new(
        QtySpec { dim: [Rational16::ZERO; 7], is_affine: false, tag: NominalTag::Ph },
        1.0,
        0.0,
    ));
    map
}

pub fn eval_unit_expr(expr: &UnitExpr, defs: &HashMap<String, UnitDef>) -> Result<(QtySpec, f64), String> {
    match expr {
        UnitExpr::Base(name) => {
            if let Some(d) = defs.get(name) {
                if d.spec.is_affine {
                    return Err(format!("cannot use affine unit `{}` inside compound unit expression", name));
                }
                Ok((d.spec, d.factor()))
            } else {
                Err(format!("unknown base unit `{}`", name))
            }
        }
        UnitExpr::Pow(name, num, den) => {
            let d = defs.get(name).ok_or_else(|| format!("unknown unit `{}`", name))?;
            if d.spec.is_affine {
                return Err(format!("cannot exponentiate affine unit `{}`", name));
            }
            let r = Rational16::from_ratio(*num, *den).ok_or_else(|| "VXL-S002: rational exponent overflow".to_string())?;
            let spec = d.spec.checked_pow(r).ok_or_else(|| "VXL-S002: unit exponent overflow".to_string())?;
            let fac = d.factor().powf((*num as f64) / (*den as f64));
            Ok((spec, fac))
        }
        UnitExpr::Scale(k, inner) => {
            let (spec, fac) = eval_unit_expr(inner, defs)?;
            Ok((spec, k * fac))
        }
        UnitExpr::Mul(a, b) => {
            let (sa, fa) = eval_unit_expr(a, defs)?;
            let (sb, fb) = eval_unit_expr(b, defs)?;
            let spec = sa.checked_mul(sb).ok_or_else(|| "VXL-S002: unit exponent overflow in `*`".to_string())?;
            Ok((spec, fa * fb))
        }
        UnitExpr::Div(a, b) => {
            let (sa, fa) = eval_unit_expr(a, defs)?;
            let (sb, fb) = eval_unit_expr(b, defs)?;
            let spec = sa.checked_div(sb).ok_or_else(|| "VXL-S002: unit exponent overflow in `/`".to_string())?;
            Ok((spec, fa / fb))
        }
    }
}

pub fn collect_unit_defs(m: &Module) -> (HashMap<String, UnitDef>, Vec<(String, Span)>) {
    let mut defs = builtin_unit_defs();
    let mut pending: Vec<&vexil_ast::UnitDecl> = m.units.iter().collect();
    for _ in 0..=m.units.len() {
        let mut next_pending = Vec::new();
        let mut progressed = false;
        for u in pending {
            match eval_unit_expr(&u.expr, &defs) {
                Ok((mut spec, factor)) => {
                    if u.affine_offset != 0.0 {
                        spec.is_affine = true;
                    }
                    defs.insert(u.name.clone(), UnitDef::new(spec, factor, u.affine_offset));
                    progressed = true;
                }
                Err(_) => next_pending.push(u),
            }
        }
        pending = next_pending;
        if pending.is_empty() || !progressed {
            break;
        }
    }
    let mut errs = Vec::new();
    for u in pending {
        if let Err(msg) = eval_unit_expr(&u.expr, &defs) {
            errs.push((msg, u.span));
        }
    }
    (defs, errs)
}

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
    Qty(QtySpec),
    Any,           // Unconstrained polymorphic placeholder (e.g. `None`, `Ok`, `Err`, `[]`, `map_new`)
    Poison(usize), // Causal Error Graph poison token referencing root diagnostic ID
}

impl Ty {
    pub fn from_ast_with_units(
        t: &TypeExpr,
        structs: &HashSet<String>,
        enums: &HashSet<String>,
        units: &HashMap<String, UnitDef>,
    ) -> Result<Ty, String> {
        match t {
            TypeExpr::Named(n, args) => {
                if args.is_empty() && !structs.contains(n) && !enums.contains(n) {
                    if let Some(ud) = units.get(n) {
                        return Ok(Ty::Qty(ud.spec));
                    }
                }
                if n == "List" && args.len() == 1 {
                    return Ok(Ty::List(Box::new(Self::from_ast_with_units(&args[0], structs, enums, units)?)));
                }
                if n == "Option" && args.len() == 1 {
                    return Ok(Ty::Option(Box::new(Self::from_ast_with_units(&args[0], structs, enums, units)?)));
                }
                if n == "Result" && args.len() == 2 {
                    return Ok(Ty::Result(
                        Box::new(Self::from_ast_with_units(&args[0], structs, enums, units)?),
                        Box::new(Self::from_ast_with_units(&args[1], structs, enums, units)?),
                    ));
                }
                if n == "Map" && args.len() == 2 {
                    return Ok(Ty::Map(
                        Box::new(Self::from_ast_with_units(&args[0], structs, enums, units)?),
                        Box::new(Self::from_ast_with_units(&args[1], structs, enums, units)?),
                    ));
                }
            }
            TypeExpr::Result(ok, err) => {
                return Ok(Ty::Result(
                    Box::new(Self::from_ast_with_units(ok, structs, enums, units)?),
                    Box::new(Self::from_ast_with_units(err, structs, enums, units)?),
                ));
            }
            _ => {}
        }
        Self::from_ast(t, structs, enums)
    }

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
                    if !args.is_empty() {
                        return Err(format!("struct `{}` does not accept type arguments, found {}", n, args.len()));
                    }
                    Ok(Ty::Struct(n.clone()))
                } else if enums.contains(n) {
                    if !args.is_empty() {
                        return Err(format!("enum `{}` does not accept type arguments, found {}", n, args.len()));
                    }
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
            Ty::Qty(q) => format!("Qty[{}]", q.format_dim()),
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

    /// Recursively unifies two compatible types, refining `Ty::Any` placeholders
    /// into concrete types where available.
    pub fn unify(&self, other: &Ty) -> Option<Ty> {
        match (self, other) {
            (Ty::Any, b) => Some(b.clone()),
            (a, Ty::Any) => Some(a.clone()),
            (Ty::List(a), Ty::List(b)) => Some(Ty::List(Box::new(a.unify(b)?))),
            (Ty::Option(a), Ty::Option(b)) => Some(Ty::Option(Box::new(a.unify(b)?))),
            (Ty::Result(o1, e1), Ty::Result(o2, e2)) => {
                Some(Ty::Result(Box::new(o1.unify(o2)?), Box::new(e1.unify(e2)?)))
            }
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => {
                Some(Ty::Map(Box::new(k1.unify(k2)?), Box::new(v1.unify(v2)?)))
            }
            (Ty::Channel(a), Ty::Channel(b)) => Some(Ty::Channel(Box::new(a.unify(b)?))),
            (Ty::Task(a), Ty::Task(b)) => Some(Ty::Task(Box::new(a.unify(b)?))),
            (a, b) if a == b => Some(a.clone()),
            _ => None,
        }
    }
}

fn split_type_err(msg: String) -> (&'static str, String) {
    if let Some(rest) = msg.strip_prefix("VXL-C002:") {
        ("VXL-C002", rest.to_string())
    } else {
        ("VXL-T001", msg)
    }
}

fn is_non_neg_int_lit(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(n) => *n >= 0,
        ExprKind::IfExpr { then_expr, else_expr, .. } => {
            is_non_neg_int_lit(then_expr) && is_non_neg_int_lit(else_expr)
        }
        _ => false,
    }
}

fn matches_with_lit(val_ty: &Ty, expected: &Ty, expr: &Expr) -> bool {
    val_ty.matches(expected) || (*expected == Ty::Uint && is_non_neg_int_lit(expr))
}

fn const_eval_int(e: &Expr) -> Option<i64> {
    match &e.kind {
        ExprKind::Int(n) => Some(*n),
        ExprKind::Unary { op: UnOp::Neg, expr } => const_eval_int(expr)?.checked_neg(),
        ExprKind::Unary { op: UnOp::BitNot, expr } => Some(!const_eval_int(expr)?),
        ExprKind::Binary { op, lhs, rhs } => {
            let l = const_eval_int(lhs)?;
            let r = const_eval_int(rhs)?;
            match op {
                BinOp::Add => l.checked_add(r),
                BinOp::Sub => l.checked_sub(r),
                BinOp::Mul => l.checked_mul(r),
                BinOp::Div => if r == 0 { None } else { l.checked_div(r) },
                BinOp::Mod => if r == 0 { None } else { l.checked_rem(r) },
                _ => None,
            }
        }
        _ => None,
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

fn push_diag(diagnostics: &mut Vec<Diagnostic>, code: &str, message: String, span: Span) -> usize {
    let id = diagnostics.len();
    diagnostics.push(Diagnostic {
        id,
        code: code.to_string(),
        message,
        span,
        cascades_suppressed: 0,
        patches: Vec::new(),
    });
    id
}

fn collect_value_struct_deps(ty: &Ty, out: &mut Vec<String>) {
    match ty {
        Ty::Struct(name) => out.push(name.clone()),
        Ty::Option(inner) => collect_value_struct_deps(inner, out),
        Ty::Result(ok, err) => {
            collect_value_struct_deps(ok, out);
            collect_value_struct_deps(err, out);
        }
        // List, Map, Channel, Task are heap/handle-backed indirections
        _ => {}
    }
}

fn detect_struct_cycles(
    m: &Module,
    struct_fields: &HashMap<String, HashMap<String, Ty>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // 0 = unvisited, 1 = visiting (on stack), 2 = visited
    let mut state: HashMap<String, u8> = HashMap::new();
    let mut reported: HashSet<String> = HashSet::new();

    fn dfs(
        cur: &str,
        struct_fields: &HashMap<String, HashMap<String, Ty>>,
        state: &mut HashMap<String, u8>,
        stack: &mut Vec<String>,
        cycle_nodes: &mut Vec<String>,
    ) {
        state.insert(cur.to_string(), 1);
        stack.push(cur.to_string());
        if let Some(fmap) = struct_fields.get(cur) {
            let mut deps = Vec::new();
            let mut keys: Vec<&String> = fmap.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(fty) = fmap.get(k) {
                    collect_value_struct_deps(fty, &mut deps);
                }
            }
            for dep in deps {
                match state.get(&dep).copied().unwrap_or(0) {
                    1 => {
                        cycle_nodes.push(cur.to_string());
                        cycle_nodes.push(dep);
                    }
                    0 => {
                        if struct_fields.contains_key(&dep) {
                            dfs(&dep, struct_fields, state, stack, cycle_nodes);
                        }
                    }
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(cur.to_string(), 2);
    }

    let mut cycle_nodes = Vec::new();
    let mut stack = Vec::new();
    for s in &m.structs {
        if s.name == "<error>" {
            continue;
        }
        if state.get(&s.name).copied().unwrap_or(0) == 0 {
            dfs(&s.name, struct_fields, &mut state, &mut stack, &mut cycle_nodes);
        }
    }
    let cycle_set: HashSet<String> = cycle_nodes.into_iter().collect();
    for s in &m.structs {
        if cycle_set.contains(&s.name) && reported.insert(s.name.clone()) {
            push_diag(
                diagnostics,
                "VXL-T022",
                format!("recursive value struct `{}` has infinite size (use `List[{}]` for indirection)", s.name, s.name),
                s.span,
            );
        }
    }
}

fn builtin_fn_sigs() -> HashMap<String, FnSig> {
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
    fn_sigs.insert("eprint".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Void,
    });
    fn_sigs.insert("eprintln".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Void,
    });
    // v1.0.0 @[io] CLI, env, and stdin builtins
    fn_sigs.insert("arg_count".into(), FnSig {
        params: vec![],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("arg_get".into(), FnSig {
        params: vec![("idx".into(), Ownership::Let, Ty::Int)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Option(Box::new(Ty::Str)),
    });
    fn_sigs.insert("env_get".into(), FnSig {
        params: vec![("key".into(), Ownership::Let, Ty::Str)],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Option(Box::new(Ty::Str)),
    });
    fn_sigs.insert("read_line".into(), FnSig {
        params: vec![],
        effects: ["io".to_string()].into_iter().collect(),
        ret_ty: Ty::Option(Box::new(Ty::Str)),
    });
    fn_sigs.insert("assert".into(), FnSig {
        params: vec![("cond".into(), Ownership::Let, Ty::Bool)],
        effects: HashSet::new(),
        ret_ty: Ty::Void,
    });
    // v0.5 & v1.0.0 String & conversion builtins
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
    fn_sigs.insert("str_split".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("delim".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::List(Box::new(Ty::Str)),
    });
    fn_sigs.insert("str_join".into(), FnSig {
        params: vec![
            ("parts".into(), Ownership::Let, Ty::List(Box::new(Ty::Str))),
            ("sep".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("str_replace".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("from".into(), Ownership::Let, Ty::Str),
            ("to".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("str_trim".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    fn_sigs.insert("str_starts_with".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("prefix".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Bool,
    });
    fn_sigs.insert("str_ends_with".into(), FnSig {
        params: vec![
            ("s".into(), Ownership::Let, Ty::Str),
            ("suffix".into(), Ownership::Let, Ty::Str),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Bool,
    });
    fn_sigs.insert("str_to_int".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Result(Box::new(Ty::Int), Box::new(Ty::Str)),
    });
    fn_sigs.insert("str_to_float".into(), FnSig {
        params: vec![("s".into(), Ownership::Let, Ty::Str)],
        effects: HashSet::new(),
        ret_ty: Ty::Result(Box::new(Ty::Float), Box::new(Ty::Str)),
    });
    fn_sigs.insert("int_to_str".into(), FnSig {
        params: vec![("n".into(), Ownership::Let, Ty::Int)],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });
    // v1.0 Float conversion builtins (SA2/SA3 parity)
    fn_sigs.insert("int_to_float".into(), FnSig {
        params: vec![("n".into(), Ownership::Let, Ty::Int)],
        effects: HashSet::new(),
        ret_ty: Ty::Float,
    });
    fn_sigs.insert("float_to_int".into(), FnSig {
        params: vec![("x".into(), Ownership::Let, Ty::Float)],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("float_to_str".into(), FnSig {
        params: vec![("x".into(), Ownership::Let, Ty::Float)],
        effects: HashSet::new(),
        ret_ty: Ty::Str,
    });

    // v0.5 Effect-checked clock builtin
    fn_sigs.insert("now_ms".into(), FnSig {
        params: vec![],
        effects: ["clock".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    // v0.6 & v1.0.0 Effect-checked @[fs] File I/O builtins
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
    fn_sigs.insert("fs_append".into(), FnSig {
        params: vec![
            ("path".into(), Ownership::Let, Ty::Str),
            ("data".into(), Ownership::Let, Ty::Str),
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
    // v2.1 [G03] Mockable clock & fs test handlers
    fn_sigs.insert("clock_mock_set".into(), FnSig {
        params: vec![("ms".into(), Ownership::Let, Ty::Int)],
        effects: ["clock".to_string()].into_iter().collect(),
        ret_ty: Ty::Void,
    });
    fn_sigs.insert("fs_mock_register".into(), FnSig {
        params: vec![
            ("path".into(), Ownership::Let, Ty::Str),
            ("data".into(), Ownership::Let, Ty::Str),
        ],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    // v2.1 [G01] Pure float math builtins
    for &m1 in &["sin", "cos", "tan", "exp", "log", "log10", "asin", "acos", "atan", "sqrt", "floor", "ceil", "fabs"] {
        fn_sigs.insert(m1.into(), FnSig {
            params: vec![("x".into(), Ownership::Let, Ty::Float)],
            effects: HashSet::new(),
            ret_ty: Ty::Float,
        });
    }
    for &m2 in &["fmin", "fmax", "pow", "atan2", "hypot"] {
        fn_sigs.insert(m2.into(), FnSig {
            params: vec![
                ("a".into(), Ownership::Let, Ty::Float),
                ("b".into(), Ownership::Let, Ty::Float),
            ],
            effects: HashSet::new(),
            ret_ty: Ty::Float,
        });
    }
    // v2.1 [G02] Binary output & packed RGBA framebuffer builtins
    fn_sigs.insert("fs_write_bytes".into(), FnSig {
        params: vec![
            ("path".into(), Ownership::Let, Ty::Str),
            ("bytes".into(), Ownership::Let, Ty::List(Box::new(Ty::Int))),
        ],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("fb_alloc".into(), FnSig {
        params: vec![
            ("w".into(), Ownership::Let, Ty::Int),
            ("h".into(), Ownership::Let, Ty::Int),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("fb_set_px".into(), FnSig {
        params: vec![
            ("fb".into(), Ownership::Let, Ty::Int),
            ("idx".into(), Ownership::Let, Ty::Int),
            ("rgba".into(), Ownership::Let, Ty::Int),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Void,
    });
    fn_sigs.insert("fb_get_px".into(), FnSig {
        params: vec![
            ("fb".into(), Ownership::Let, Ty::Int),
            ("idx".into(), Ownership::Let, Ty::Int),
        ],
        effects: HashSet::new(),
        ret_ty: Ty::Int,
    });
    fn_sigs.insert("fb_write_ppm".into(), FnSig {
        params: vec![
            ("path".into(), Ownership::Let, Ty::Str),
            ("fb".into(), Ownership::Let, Ty::Int),
            ("w".into(), Ownership::Let, Ty::Int),
            ("h".into(), Ownership::Let, Ty::Int),
        ],
        effects: ["fs".to_string()].into_iter().collect(),
        ret_ty: Ty::Int,
    });
    fn_sigs
}

pub fn check_module(m: &Module) -> CheckResult {
    let owned_mono;
    let m = if m.functions.iter().any(|f| !f.type_params.is_empty()) {
        let mut c = m.clone();
        monomorphize_generics(&mut c);
        owned_mono = c;
        &owned_mono
    } else {
        m
    };
    let mut structs_set = HashSet::new();
    let mut enums_set = HashSet::new();
    let mut enum_variants: HashMap<String, Vec<String>> = HashMap::new();
    let mut enum_payloads: HashMap<(String, String), Vec<Ty>> = HashMap::new();
    let mut diagnostics = Vec::new();
    let (unit_defs, unit_errs) = collect_unit_defs(m);
    for (msg, sp) in unit_errs {
        push_diag(&mut diagnostics, "VXL-S002", msg, sp);
    }

    for s in &m.structs {
        if s.name == "<error>" {
            continue;
        }
        if !structs_set.insert(s.name.clone()) {
            push_diag(
                &mut diagnostics,
                "VXL-N005",
                format!("duplicate struct declaration `{}`", s.name),
                s.span,
            );
        }
    }
    for e in &m.enums {
        if e.name == "<error>" {
            continue;
        }
        if structs_set.contains(&e.name) {
            push_diag(
                &mut diagnostics,
                "VXL-N005",
                format!("enum `{}` conflicts with struct of the same name", e.name),
                e.span,
            );
            continue;
        }
        if !enums_set.insert(e.name.clone()) {
            push_diag(
                &mut diagnostics,
                "VXL-N005",
                format!("duplicate enum declaration `{}`", e.name),
                e.span,
            );
            continue;
        }
        let mut seen_v = HashSet::new();
        let mut dedup_variants = Vec::new();
        for v in &e.variants {
            if v == "<error>" {
                continue;
            }
            if !seen_v.insert(v.clone()) {
                push_diag(
                    &mut diagnostics,
                    "VXL-N005",
                    format!("duplicate variant `{}` in enum `{}`", v, e.name),
                    e.span,
                );
            } else {
                dedup_variants.push(v.clone());
            }
        }
        enum_variants.insert(e.name.clone(), dedup_variants);
    }
    for e in &m.enums {
        for (vi, v) in e.variants.iter().enumerate() {
            let mut ptys = Vec::new();
            if let Some(raw_ptys) = e.variant_payloads.get(vi) {
                for pty in raw_ptys {
                    let ty = match Ty::from_ast_with_units(pty, &structs_set, &enums_set, &unit_defs) {
                        Ok(t) => t,
                        Err(msg) => {
                            let (code, cm) = split_type_err(msg);
                            Ty::Poison(push_diag(&mut diagnostics, code, cm, e.span))
                        }
                    };
                    ptys.push(ty);
                }
            }
            enum_payloads.insert((e.name.clone(), v.clone()), ptys);
        }
    }

    let mut struct_fields: HashMap<String, HashMap<String, Ty>> = HashMap::new();
    for s in &m.structs {
        if s.name == "<error>" || struct_fields.contains_key(&s.name) {
            continue;
        }
        let mut fmap = HashMap::new();
        for f in &s.fields {
            if f.name == "<error>" {
                continue;
            }
            if fmap.contains_key(&f.name) {
                push_diag(
                    &mut diagnostics,
                    "VXL-N005",
                    format!("duplicate field `{}` in struct `{}`", f.name, s.name),
                    f.span,
                );
                continue;
            }
            match Ty::from_ast_with_units(&f.ty, &structs_set, &enums_set, &unit_defs) {
                Ok(ty) => { fmap.insert(f.name.clone(), ty); }
                Err(msg) => {
                    let (code, clean_msg) = split_type_err(msg);
                    push_diag(&mut diagnostics, code, clean_msg, f.span);
                }
            }
        }
        struct_fields.insert(s.name.clone(), fmap);
    }

    detect_struct_cycles(m, &struct_fields, &mut diagnostics);

    let mut fn_sigs: HashMap<String, FnSig> = builtin_fn_sigs();

    let builtin_names: HashSet<String> = fn_sigs
        .keys()
        .cloned()
        .chain(POLYMORPHIC_BUILTINS.iter().map(|s| s.to_string()))
        .collect();
    let mut user_fn_names: HashSet<String> = HashSet::new();
    let mut per_fn_sigs: Vec<FnSig> = Vec::with_capacity(m.functions.len());

    for f in &m.functions {
        let mut params = Vec::new();
        let mut seen_params = HashSet::new();
        for p in &f.params {
            if p.name != "<error>" && !seen_params.insert(p.name.clone()) {
                push_diag(
                    &mut diagnostics,
                    "VXL-N005",
                    format!("duplicate parameter `{}` in function `{}`", p.name, f.name),
                    p.span,
                );
            }
            let ty = match Ty::from_ast_with_units(&p.ty, &structs_set, &enums_set, &unit_defs) {
                Ok(t) => t,
                Err(msg) => {
                    let (code, clean_msg) = split_type_err(msg);
                    let id = push_diag(&mut diagnostics, code, clean_msg, p.span);
                    Ty::Poison(id)
                }
            };
            params.push((p.name.clone(), p.ownership, ty));
        }
        let ret_ty = match Ty::from_ast_with_units(&f.ret_ty, &structs_set, &enums_set, &unit_defs) {
            Ok(t) => t,
            Err(msg) => {
                let (code, clean_msg) = split_type_err(msg);
                let id = push_diag(&mut diagnostics, code, clean_msg, f.span);
                Ty::Poison(id)
            }
        };
        let mut effects = HashSet::new();
        for eff in &f.effects {
            if eff == "<error>" {
                continue;
            }
            if !VALID_EFFECTS.contains(&eff.as_str()) {
                let suggestion = VALID_EFFECTS
                    .iter()
                    .map(|v| (levenshtein(eff, v), *v))
                    .filter(|(d, _)| *d <= 2)
                    .min_by_key(|(d, _)| *d)
                    .map(|(_, v)| format!("; did you mean `@[{}]`?", v))
                    .unwrap_or_else(|| {
                        format!("; valid effects are: pure, {}", VALID_EFFECTS.join(", "))
                    });
                push_diag(
                    &mut diagnostics,
                    "VXL-E003",
                    format!("unknown effect `@[{}]` on function `{}`{}", eff, f.name, suggestion),
                    f.span,
                );
            } else if !effects.insert(eff.clone()) {
                push_diag(
                    &mut diagnostics,
                    "VXL-E004",
                    format!("duplicate effect `@[{}]` on function `{}`", eff, f.name),
                    f.span,
                );
            }
        }
        let sig = FnSig { params, effects, ret_ty };
        per_fn_sigs.push(sig.clone());

        if f.name == "<error>" {
            continue;
        }
        if builtin_names.contains(&f.name) {
            push_diag(
                &mut diagnostics,
                "VXL-N006",
                format!("cannot redefine built-in function `{}`", f.name),
                f.span,
            );
        } else if !user_fn_names.insert(f.name.clone()) {
            push_diag(
                &mut diagnostics,
                "VXL-N005",
                format!("duplicate function declaration `{}`", f.name),
                f.span,
            );
        } else {
            fn_sigs.insert(f.name.clone(), sig);
        }
    }

    let mut per_impl_sigs: Vec<(&FnDecl, FnSig)> = Vec::new();
    for imp in &m.impls {
        if !structs_set.contains(&imp.target) && !enums_set.contains(&imp.target) {
            push_diag(&mut diagnostics, "VXL-T001", format!("unknown type `{}` in `impl` block", imp.target), imp.span);
            continue;
        }
        for f in &imp.methods {
            let mangled = format!("{}__{}", imp.target, f.name);
            let mut params = Vec::new();
            for p in &f.params {
                let ty = Ty::from_ast_with_units(&p.ty, &structs_set, &enums_set, &unit_defs).unwrap_or_else(|msg| {
                    let (code, cm) = split_type_err(msg);
                    Ty::Poison(push_diag(&mut diagnostics, code, cm, p.span))
                });
                params.push((p.name.clone(), p.ownership, ty));
            }
            let ret_ty = Ty::from_ast_with_units(&f.ret_ty, &structs_set, &enums_set, &unit_defs).unwrap_or_else(|msg| {
                let (code, cm) = split_type_err(msg);
                Ty::Poison(push_diag(&mut diagnostics, code, cm, f.span))
            });
            let effects: HashSet<String> = f.effects.iter().filter(|e| VALID_EFFECTS.contains(&e.as_str())).cloned().collect();
            let sig = FnSig { params, effects, ret_ty };
            if f.name != "<error>" && !user_fn_names.insert(mangled.clone()) {
                push_diag(&mut diagnostics, "VXL-N005", format!("duplicate method `{}` on `{}`", f.name, imp.target), f.span);
            } else if f.name != "<error>" {
                fn_sigs.insert(mangled, sig.clone());
            }
            per_impl_sigs.push((f, sig));
        }
    }

    let mut checker = Checker {
        unit_defs: unit_defs.clone(),
        struct_fields,
        enum_variants,
        enum_payloads,
        fn_sigs,
        diagnostics,
        total_cascades: 0,
        dedup_bindings: HashSet::new(),
        in_contract: false,
        loop_depth: 0,
        depth: 0,
    };

    for (f, sig) in m.functions.iter().zip(per_fn_sigs.iter()) {
        if f.name == "<error>" {
            continue;
        }
        checker.check_fn(f, sig);
    }
    for (f, sig) in &per_impl_sigs {
        if f.name == "<error>" { continue; }
        checker.check_fn(f, sig);
    }
    for t in &m.tests {
        checker.dedup_bindings.clear();
        checker.in_contract = false;
        checker.loop_depth = 0;
        let mut env = HashMap::new();
        let all_effs: HashSet<String> = VALID_EFFECTS.iter().map(|s| s.to_string()).collect();
        checker.check_stmts(&t.body, &mut env, &Ty::Void, &all_effs);
        checker.check_unjoined_tasks(&env);
    }
    for l in &m.laws {
        checker.dedup_bindings.clear();
        checker.in_contract = false;
        checker.loop_depth = 0;
        let mut lenv: HashMap<String, VarInfo> = HashMap::new();
        for p in &l.params {
            let pty = match Ty::from_ast_with_units(&p.ty, &structs_set, &enums_set, &unit_defs) {
                    Ok(t) => t,
                    Err(msg) => { let id = checker.emit("VXL-T001", msg, p.span); Ty::Poison(id) }
                };
            lenv.insert(p.name.clone(), VarInfo {
                ty: pty,
                ownership: p.ownership,
                moved: false,
                closed: false,
                joined: false,
                decl_span: p.span,
            });
        }
        let leffs: HashSet<String> = l.effects.iter().cloned().collect();
        checker.check_stmts(&l.body, &mut lenv, &Ty::Void, &leffs);
    }

    CheckResult {
        diagnostics: checker.diagnostics,
        total_cascades_suppressed: checker.total_cascades,
    }
}

struct Checker {
    unit_defs: HashMap<String, UnitDef>,
    struct_fields: HashMap<String, HashMap<String, Ty>>,
    enum_variants: HashMap<String, Vec<String>>,
    enum_payloads: HashMap<(String, String), Vec<Ty>>,
    fn_sigs: HashMap<String, FnSig>,
    diagnostics: Vec<Diagnostic>,
    total_cascades: usize,
    dedup_bindings: HashSet<(String, String, usize)>,
    in_contract: bool,
    loop_depth: usize,
    depth: usize,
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

    fn emit_effect_violation(&mut self, code: &str, callee: &str, eff: &str, span: Span) {
        let msg = if self.in_contract {
            format!(
                "contract (`pre`/`post`) must be pure; cannot call `{}` which requires `@[{}]`",
                callee, eff
            )
        } else if code == "VXL-C001" && POLYMORPHIC_BUILTINS.contains(&callee) {
            format!(
                "concurrency primitive `{}` requires effect `@[{}]` which is not declared in caller",
                callee, eff
            )
        } else {
            format!(
                "function `{}` requires effect `@[{}]` which is not declared in caller",
                callee, eff
            )
        };
        self.emit(code, msg, span);
    }

    fn check_fn(&mut self, f: &FnDecl, sig: &FnSig) {
        self.dedup_bindings.clear();
        self.loop_depth = 0;
        let mut env: HashMap<String, VarInfo> = HashMap::new();
        for (idx, (pname, own, ty)) in sig.params.iter().enumerate() {
            let decl_span = f.params.get(idx).map(|p| p.span).unwrap_or(f.span);
            env.insert(pname.clone(), VarInfo {
                ty: ty.clone(),
                ownership: *own,
                moved: false,
                closed: false,
                joined: false,
                decl_span,
            });
        }
        // Check pre-conditions (must be pure & bool)
        let pure = HashSet::new();
        self.in_contract = true;
        for pre in &f.pre_conds {
            let t = self.check_expr(pre, &mut env, &sig.ret_ty, &pure);
            if let Ty::Poison(r) = t {
                self.suppress_cascade(r);
            } else if t != Ty::Bool {
                self.emit("VXL-K001", format!("`pre` contract must be `bool`, found `{}`", t.display_str()), pre.span);
            }
        }
        // Check post-conditions (with `result` bound to ok return type)
        let ok_ret = match &sig.ret_ty {
            Ty::Result(ok, _) => ok.as_ref().clone(),
            other => other.clone(),
        };
        let mut post_env = env.clone();
        post_env.insert("result".into(), VarInfo {
            ty: ok_ret,
            ownership: Ownership::Let,
            moved: false,
            closed: false,
            joined: false,
            decl_span: f.span,
        });
        for post in &f.post_conds {
            let t = self.check_expr(post, &mut post_env, &sig.ret_ty, &pure);
            if let Ty::Poison(r) = t {
                self.suppress_cascade(r);
            } else if t != Ty::Bool {
                self.emit("VXL-K002", format!("`post` contract must be `bool`, found `{}`", t.display_str()), post.span);
            }
        }
        self.in_contract = false;

        self.check_stmts(&f.body, &mut env, &sig.ret_ty, &sig.effects);
        self.check_unjoined_tasks(&env);

        if sig.ret_ty != Ty::Void
            && !sig.ret_ty.is_poison()
            && !self.stmts_definitely_return(&f.body)
        {
            self.emit(
                "VXL-T021",
                format!(
                    "missing return statement in function `{}` returning `{}`",
                    f.name,
                    sig.ret_ty.display_str()
                ),
                f.span,
            );
        }
    }

    fn match_arms_exhaustive(&self, arms: &[MatchArm]) -> bool {
        if arms.is_empty() {
            return false;
        }
        let mut covered = HashSet::new();
        let mut inferred_enum: Option<&str> = None;
        let mut has_some = false;
        let mut has_none = false;
        let mut has_ok = false;
        let mut has_err = false;
        for arm in arms {
            match &arm.pattern {
                MatchPattern::Wildcard => return true,
                MatchPattern::OptionSome(_) => has_some = true,
                MatchPattern::OptionNone => has_none = true,
                MatchPattern::ResultOk(_) => has_ok = true,
                MatchPattern::ResultErr(_) => has_err = true,
                MatchPattern::EnumVariant { enum_name, variant, .. } => {
                    if inferred_enum.is_none() {
                        inferred_enum = Some(enum_name.as_str());
                    }
                    if inferred_enum == Some(enum_name.as_str()) {
                        covered.insert(variant.as_str());
                    }
                }
            }
        }
        if (has_some && has_none) || (has_ok && has_err) {
            return true;
        }
        if let Some(ename) = inferred_enum {
            if let Some(all) = self.enum_variants.get(ename) {
                return !all.is_empty() && all.iter().all(|v| covered.contains(v.as_str()));
            }
        }
        false
    }

    fn stmts_definitely_return(&self, stmts: &[Stmt]) -> bool {
        for st in stmts {
            match st {
                Stmt::Return { .. } | Stmt::Fail { .. } => return true,
                Stmt::Break { .. } | Stmt::Continue { .. } => return false,
                Stmt::If { then_body, else_body, .. } => {
                    if !else_body.is_empty()
                        && self.stmts_definitely_return(then_body)
                        && self.stmts_definitely_return(else_body)
                    {
                        return true;
                    }
                }
                Stmt::Match { arms, .. } => {
                    if self.match_arms_exhaustive(arms)
                        && arms.iter().all(|a| self.stmts_definitely_return(&a.body))
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn require_async_effect(&mut self, callee: &str, allowed_effects: &HashSet<String>, span: Span) {
        if !allowed_effects.contains("async") {
            self.emit_effect_violation("VXL-C001", callee, "async", span);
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

    fn check_inner_unjoined_tasks(
        &mut self,
        outer_keys: &HashSet<String>,
        inner_env: &HashMap<String, VarInfo>,
    ) {
        let mut unjoined: Vec<(&String, Span)> = inner_env
            .iter()
            .filter(|(name, info)| {
                !outer_keys.contains(*name)
                    && matches!(info.ty, Ty::Task(_))
                    && !info.joined
                    && !info.moved
            })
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

    fn check_stmts(
        &mut self,
        stmts: &[Stmt],
        env: &mut HashMap<String, VarInfo>,
        ret_ty: &Ty,
        allowed_effects: &HashSet<String>,
    ) {
        if self.depth >= MAX_CHECK_DEPTH {
            let _ = push_diag(&mut self.diagnostics, "VXL-T024", format!("maximum type-checking nesting depth ({}) exceeded", MAX_CHECK_DEPTH), Span { start: 0, end: 0, line: 1, col: 1 });
            return;
        }
        self.depth += 1;
        for st in stmts {
            match st {
                Stmt::Let { name, ownership, ty, value, span } => {
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    // Transfer ownership when moving a Task handle or explicit `own y = x;`
                    if let ExprKind::Var(src_name) = &value.kind {
                        if let Some(src_info) = env.get_mut(src_name) {
                            if matches!(src_info.ty, Ty::Task(_))
                                || (*ownership == Ownership::Own && src_info.ownership == Ownership::Own)
                            {
                                src_info.moved = true;
                            }
                        }
                    }
                    let final_ty = if let Some(ann) = ty {
                        let structs: HashSet<String> = self.struct_fields.keys().cloned().collect();
                        let enums: HashSet<String> = self.enum_variants.keys().cloned().collect();
                        let ann_ty = match Ty::from_ast_with_units(ann, &structs, &enums, &self.unit_defs) {
                            Ok(t) => t,
                            Err(msg) => {
                                let (code, clean_msg) = split_type_err(msg);
                                let id = self.emit(code, clean_msg, *span);
                                Ty::Poison(id)
                            }
                        };
                        if let Ty::Poison(r) = val_ty {
                            self.suppress_cascade(r);
                            ann_ty
                        } else if ann_ty.is_poison() {
                            ann_ty
                        } else if !matches_with_lit(&val_ty, &ann_ty, value) {
                            let id = self.emit(
                                "VXL-T002",
                                format!("type mismatch for `{}`: expected `{}`, found `{}`", name, ann_ty.display_str(), val_ty.display_str()),
                                *span,
                            );
                            Ty::Poison(id)
                        } else {
                            ann_ty
                        }
                    } else {
                        val_ty
                    };
                    if name != "<error>" {
                        if let Some(prev) = env.get(name) {
                            if matches!(prev.ty, Ty::Task(_)) && !prev.joined && !prev.moved {
                                let prev_span = prev.decl_span;
                                self.emit(
                                    "VXL-C002",
                                    format!("structured concurrency violation: task `{}` shadowed before calling `join_task({})`", name, name),
                                    prev_span,
                                );
                            }
                        }
                        env.insert(name.clone(), VarInfo {
                            ty: final_ty,
                            ownership: *ownership,
                            moved: false,
                            closed: false,
                            joined: false,
                            decl_span: *span,
                        });
                    }
                }
                Stmt::FieldAssign { target, fields, value, span } => {
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    if let Some(info) = env.get(target).cloned() {
                        if let Ty::Poison(r) = info.ty { self.suppress_cascade(r); }
                        else if info.ownership != Ownership::Mut {
                            let key = ("MUT".into(), target.clone(), info.decl_span.start);
                            if self.dedup_bindings.insert(key) {
                                self.emit("VXL-O001", format!("cannot assign to immutable binding `{}` (declared at L{}:{} with `let`; use `mut {}`)", target, info.decl_span.line, info.decl_span.col, target), *span);
                            } else { self.total_cascades += 1; }
                        } else {
                            let mut cur = info.ty;
                            for fld in fields {
                                match cur {
                                    Ty::Struct(sn) => match self.struct_fields.get(&sn).and_then(|m| m.get(fld)) {
                                        Some(ft) => cur = ft.clone(),
                                        None => { self.emit("VXL-N003", format!("struct `{}` has no field `{}`", sn, fld), *span); cur = Ty::Poison(usize::MAX); break; }
                                    },
                                    Ty::Poison(_) => break,
                                    other => { self.emit("VXL-T013", format!("field access `.{}` on non-struct `{}`", fld, other.display_str()), *span); cur = Ty::Poison(usize::MAX); break; }
                                }
                            }
                            if !cur.is_poison() && !val_ty.is_poison() && !matches_with_lit(&val_ty, &cur, value) {
                                self.emit("VXL-T003", format!("cannot assign `{}` to field of type `{}`", val_ty.display_str(), cur.display_str()), *span);
                            }
                        }
                    } else if target != "<error>" {
                        self.emit("VXL-N001", format!("undefined variable `{}`", target), *span);
                    }
                }
                Stmt::IndexAssign { target, index, value, span } => {
                    let idx_ty = self.check_expr(index, env, ret_ty, allowed_effects);
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    if let Some(info) = env.get(target).cloned() {
                        if let Ty::Poison(r) = info.ty { self.suppress_cascade(r); }
                        else if info.ownership != Ownership::Mut {
                            let key = ("MUT".into(), target.clone(), info.decl_span.start);
                            if self.dedup_bindings.insert(key) {
                                self.emit("VXL-O001", format!("cannot assign to immutable binding `{}` (declared at L{}:{} with `let`; use `mut {}`)", target, info.decl_span.line, info.decl_span.col, target), *span);
                            } else { self.total_cascades += 1; }
                        } else if let Ty::List(elem) = info.ty {
                            if !idx_ty.is_poison() && idx_ty != Ty::Int {
                                self.emit("VXL-T012", format!("list index must be `int`, found `{}`", idx_ty.display_str()), index.span);
                            }
                            if !val_ty.is_poison() && !matches_with_lit(&val_ty, &elem, value) {
                                self.emit("VXL-T003", format!("cannot assign `{}` to `List[{}]` element", val_ty.display_str(), elem.display_str()), *span);
                            }
                        } else {
                            self.emit("VXL-T014", format!("index assignment requires `List[T]`, found `{}`", info.ty.display_str()), *span);
                        }
                    } else if target != "<error>" {
                        self.emit("VXL-N001", format!("undefined variable `{}`", target), *span);
                    }
                }
                Stmt::Assign { name, value, span } => {
                    let val_ty = self.check_expr(value, env, ret_ty, allowed_effects);
                    if name == "<error>" {
                        continue;
                    }
                    if let Some(info) = env.get(name).cloned() {
                        if let Ty::Poison(r) = info.ty {
                            self.suppress_cascade(r);
                        } else if info.ownership != Ownership::Mut {
                            let key = ("MUT".into(), name.clone(), info.decl_span.start);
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
                        } else if let Ty::Poison(r) = val_ty {
                            self.suppress_cascade(r);
                        } else if !matches_with_lit(&val_ty, &info.ty, value) {
                            self.emit(
                                "VXL-T003",
                                format!("cannot assign `{}` to `{}` of type `{}`", val_ty.display_str(), name, info.ty.display_str()),
                                *span,
                            );
                        } else if matches!(info.ty, Ty::Task(_)) && !info.joined && !info.moved {
                            self.emit(
                                "VXL-C002",
                                format!("structured concurrency violation: overwriting unjoined task `{}` before calling `join_task({})`", name, name),
                                *span,
                            );
                        }
                    } else {
                        self.emit("VXL-N001", format!("undefined variable `{}`", name), *span);
                    }
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ct {
                        self.suppress_cascade(r);
                    } else if ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`guard` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    let mut env_g = env.clone();
                    self.check_stmts(std::slice::from_ref(else_stmt.as_ref()), &mut env_g, ret_ty, allowed_effects);
                    self.check_inner_unjoined_tasks(&outer_keys, &env_g);
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ct {
                        self.suppress_cascade(r);
                    } else if ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`if` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    let mut env_t = env.clone();
                    let mut env_e = env.clone();
                    self.check_stmts(then_body, &mut env_t, ret_ty, allowed_effects);
                    self.check_stmts(else_body, &mut env_e, ret_ty, allowed_effects);
                    self.check_inner_unjoined_tasks(&outer_keys, &env_t);
                    self.check_inner_unjoined_tasks(&outer_keys, &env_e);

                    let then_div = self.stmts_definitely_return(then_body);
                    let else_div = !else_body.is_empty() && self.stmts_definitely_return(else_body);
                    for k in &outer_keys {
                        if let Some(cur) = env.get_mut(k) {
                            let t_info = env_t.get(k);
                            let e_info = env_e.get(k);
                            let t_moved = t_info.map(|v| v.moved).unwrap_or(false);
                            let e_moved = e_info.map(|v| v.moved).unwrap_or(false);
                            let t_closed = t_info.map(|v| v.closed).unwrap_or(false);
                            let e_closed = e_info.map(|v| v.closed).unwrap_or(false);
                            let t_joined = t_info.map(|v| v.joined).unwrap_or(false);
                            let e_joined = e_info.map(|v| v.joined).unwrap_or(false);

                            if (!then_div && t_moved) || (!else_div && e_moved) {
                                cur.moved = true;
                            }
                            if (!then_div && t_closed) || (!else_div && e_closed) {
                                cur.closed = true;
                            }
                            if !else_body.is_empty() && t_joined && e_joined {
                                cur.joined = true;
                            }
                        }
                    }
                }
                Stmt::While { cond, body, span } => {
                    let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ct {
                        self.suppress_cascade(r);
                    } else if ct != Ty::Bool {
                        self.emit("VXL-T004", format!("`while` condition must be `bool`, found `{}`", ct.display_str()), cond.span);
                    }
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    let mut env_b = env.clone();
                    self.loop_depth += 1;
                    self.check_stmts(body, &mut env_b, ret_ty, allowed_effects);
                    self.loop_depth -= 1;
                    self.check_inner_unjoined_tasks(&outer_keys, &env_b);
                    for k in &outer_keys {
                        let moved_in_loop = env_b.get(k).map(|v| v.moved).unwrap_or(false)
                            && !env.get(k).map(|v| v.moved).unwrap_or(false);
                        let closed_in_loop = env_b.get(k).map(|v| v.closed).unwrap_or(false);
                        if moved_in_loop {
                            self.emit(
                                "VXL-O002",
                                format!("use of moved `own` value `{}` across loop iterations", k),
                                *span,
                            );
                            if let Some(cur) = env.get_mut(k) {
                                cur.moved = true;
                            }
                        }
                        if closed_in_loop {
                            if let Some(cur) = env.get_mut(k) {
                                cur.closed = true;
                            }
                        }
                    }
                }
                Stmt::ForRange { var, start, end, body, span } => {
                    let st_ty = self.check_expr(start, env, ret_ty, allowed_effects);
                    let en_ty = self.check_expr(end, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = st_ty {
                        self.suppress_cascade(r);
                    } else if st_ty != Ty::Int && st_ty != Ty::Uint {
                        self.emit("VXL-T020", format!("`for` range start must be `int` or `uint`, found `{}`", st_ty.display_str()), start.span);
                    }
                    if let Ty::Poison(r) = en_ty {
                        self.suppress_cascade(r);
                    } else if en_ty != Ty::Int && en_ty != Ty::Uint {
                        self.emit("VXL-T020", format!("`for` range end must be `int` or `uint`, found `{}`", en_ty.display_str()), end.span);
                    }
                    if !st_ty.is_poison() && !en_ty.is_poison() && st_ty != en_ty {
                        self.emit("VXL-T020", format!("`for` range bounds type mismatch: `{}` vs `{}`", st_ty.display_str(), en_ty.display_str()), *span);
                    }
                    let loop_ty = if st_ty == Ty::Uint { Ty::Uint } else { Ty::Int };
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    let mut env_b = env.clone();
                    env_b.insert(var.clone(), VarInfo {
                        ty: loop_ty,
                        ownership: Ownership::Let,
                        moved: false, closed: false, joined: false,
                        decl_span: *span,
                    });
                    self.loop_depth += 1;
                    self.check_stmts(body, &mut env_b, ret_ty, allowed_effects);
                    self.loop_depth -= 1;
                    self.check_inner_unjoined_tasks(&outer_keys, &env_b);
                    for k in &outer_keys {
                        if k == var {
                            continue;
                        }
                        let moved_in_loop = env_b.get(k).map(|v| v.moved).unwrap_or(false)
                            && !env.get(k).map(|v| v.moved).unwrap_or(false);
                        let closed_in_loop = env_b.get(k).map(|v| v.closed).unwrap_or(false);
                        if moved_in_loop {
                            self.emit(
                                "VXL-O002",
                                format!("use of moved `own` value `{}` across loop iterations", k),
                                *span,
                            );
                            if let Some(cur) = env.get_mut(k) {
                                cur.moved = true;
                            }
                        }
                        if closed_in_loop {
                            if let Some(cur) = env.get_mut(k) {
                                cur.closed = true;
                            }
                        }
                    }
                }
                Stmt::ForIn { var, iter, body, span } => {
                    let iter_ty = self.check_expr(iter, env, ret_ty, allowed_effects);
                    let elem_ty = match iter_ty {
                        Ty::List(elem) => *elem,
                        Ty::Poison(r) => {
                            self.suppress_cascade(r);
                            Ty::Poison(r)
                        }
                        other => {
                            let id = self.emit(
                                "VXL-T020",
                                format!("`for` loop iterable must be `List[T]`, found `{}`", other.display_str()),
                                iter.span,
                            );
                            Ty::Poison(id)
                        }
                    };
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    let mut env_b = env.clone();
                    if var != "<error>" {
                        env_b.insert(var.clone(), VarInfo {
                            ty: elem_ty,
                            ownership: Ownership::Let,
                            moved: false,
                            closed: false,
                            joined: false,
                            decl_span: *span,
                        });
                    }
                    self.loop_depth += 1;
                    self.check_stmts(body, &mut env_b, ret_ty, allowed_effects);
                    self.loop_depth -= 1;
                    self.check_inner_unjoined_tasks(&outer_keys, &env_b);
                    for k in &outer_keys {
                        if k == var {
                            continue;
                        }
                        let moved_in_loop = env_b.get(k).map(|v| v.moved).unwrap_or(false)
                            && !env.get(k).map(|v| v.moved).unwrap_or(false);
                        let closed_in_loop = env_b.get(k).map(|v| v.closed).unwrap_or(false);
                        if moved_in_loop {
                            self.emit(
                                "VXL-O002",
                                format!("use of moved `own` value `{}` across loop iterations", k),
                                *span,
                            );
                            if let Some(cur) = env.get_mut(k) {
                                cur.moved = true;
                            }
                        }
                        if closed_in_loop {
                            if let Some(cur) = env.get_mut(k) {
                                cur.closed = true;
                            }
                        }
                    }
                }
                Stmt::Break { span } => {
                    if self.loop_depth == 0 {
                        self.emit(
                            "VXL-T023",
                            "`break` statement cannot be used outside of a loop".into(),
                            *span,
                        );
                    }
                }
                Stmt::Continue { span } => {
                    if self.loop_depth == 0 {
                        self.emit(
                            "VXL-T023",
                            "`continue` statement cannot be used outside of a loop".into(),
                            *span,
                        );
                    }
                }
                Stmt::Match { scrutinee, arms, span } => {
                    let st = self.check_expr(scrutinee, env, ret_ty, allowed_effects);
                    let outer_keys: HashSet<String> = env.keys().cloned().collect();
                    if let Ty::Poison(r) = st {
                        self.suppress_cascade(r);
                        for arm in arms {
                            let mut env_arm = env.clone();
                            self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                            self.check_inner_unjoined_tasks(&outer_keys, &env_arm);
                        }
                        continue;
                    }
                    let mut arm_envs: Vec<(HashMap<String, VarInfo>, bool, Option<&str>)> = Vec::new();
                    let is_exhaustive = match st {
                        Ty::Option(inner_ty) => {
                            let mut has_some = false;
                            let mut has_none = false;
                            let mut has_wildcard = false;
                            for arm in arms {
                                let mut bound_var: Option<&str> = None;
                                let mut env_arm = env.clone();
                                match &arm.pattern {
                                    MatchPattern::Wildcard => {
                                        if has_wildcard {
                                            self.emit("VXL-M004", "duplicate wildcard `_` match arm".into(), arm.span);
                                        } else if has_some && has_none {
                                            self.emit("VXL-M005", "unreachable wildcard `_` arm: all variants of `Option` are already covered".into(), arm.span);
                                        }
                                        has_wildcard = true;
                                    }
                                    MatchPattern::OptionSome(var) => {
                                        if has_wildcard {
                                            self.emit("VXL-M005", "unreachable match arm `Some(...)` after wildcard `_`".into(), arm.span);
                                        } else if has_some {
                                            self.emit("VXL-M004", "duplicate match arm for `Option::Some`".into(), arm.span);
                                        }
                                        has_some = true;
                                        if var != "_" && var != "<error>" {
                                            bound_var = Some(var.as_str());
                                            env_arm.insert(var.clone(), VarInfo {
                                                ty: (*inner_ty).clone(),
                                                ownership: Ownership::Let,
                                                moved: false,
                                                closed: false,
                                                joined: false,
                                                decl_span: arm.span,
                                            });
                                        }
                                    }
                                    MatchPattern::OptionNone => {
                                        if has_wildcard {
                                            self.emit("VXL-M005", "unreachable match arm `None` after wildcard `_`".into(), arm.span);
                                        } else if has_none {
                                            self.emit("VXL-M004", "duplicate match arm for `Option::None`".into(), arm.span);
                                        }
                                        has_none = true;
                                    }
                                    _ => {
                                        self.emit(
                                            "VXL-M003",
                                            format!("match arm pattern does not match scrutinee type `Option[{}]`", inner_ty.display_str()),
                                            arm.span,
                                        );
                                    }
                                }
                                self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                                self.check_inner_unjoined_tasks(&outer_keys, &env_arm);
                                let arm_div = self.stmts_definitely_return(&arm.body);
                                arm_envs.push((env_arm, arm_div, bound_var));
                            }
                            let exh = has_wildcard || (has_some && has_none);
                            if !exh {
                                let mut missing = Vec::new();
                                if !has_some { missing.push("Some(_)"); }
                                if !has_none { missing.push("None"); }
                                self.emit(
                                    "VXL-M001",
                                    format!("non-exhaustive match on `Option`: missing {}", missing.join(", ")),
                                    *span,
                                );
                            }
                            exh
                        }
                        Ty::Result(ok_ty, err_ty) => {
                            let mut has_ok = false;
                            let mut has_err = false;
                            let mut has_wildcard = false;
                            for arm in arms {
                                let mut bound_var: Option<&str> = None;
                                let mut env_arm = env.clone();
                                match &arm.pattern {
                                    MatchPattern::Wildcard => {
                                        if has_wildcard {
                                            self.emit("VXL-M004", "duplicate wildcard `_` match arm".into(), arm.span);
                                        } else if has_ok && has_err {
                                            self.emit("VXL-M005", "unreachable wildcard `_` arm: all variants of `Result` are already covered".into(), arm.span);
                                        }
                                        has_wildcard = true;
                                    }
                                    MatchPattern::ResultOk(var) => {
                                        if has_wildcard {
                                            self.emit("VXL-M005", "unreachable match arm `Ok(...)` after wildcard `_`".into(), arm.span);
                                        } else if has_ok {
                                            self.emit("VXL-M004", "duplicate match arm for `Result::Ok`".into(), arm.span);
                                        }
                                        has_ok = true;
                                        if var != "_" && var != "<error>" {
                                            bound_var = Some(var.as_str());
                                            env_arm.insert(var.clone(), VarInfo {
                                                ty: (*ok_ty).clone(),
                                                ownership: Ownership::Let,
                                                moved: false,
                                                closed: false,
                                                joined: false,
                                                decl_span: arm.span,
                                            });
                                        }
                                    }
                                    MatchPattern::ResultErr(var) => {
                                        if has_wildcard {
                                            self.emit("VXL-M005", "unreachable match arm `Err(...)` after wildcard `_`".into(), arm.span);
                                        } else if has_err {
                                            self.emit("VXL-M004", "duplicate match arm for `Result::Err`".into(), arm.span);
                                        }
                                        has_err = true;
                                        if var != "_" && var != "<error>" {
                                            bound_var = Some(var.as_str());
                                            env_arm.insert(var.clone(), VarInfo {
                                                ty: (*err_ty).clone(),
                                                ownership: Ownership::Let,
                                                moved: false,
                                                closed: false,
                                                joined: false,
                                                decl_span: arm.span,
                                            });
                                        }
                                    }
                                    _ => {
                                        self.emit(
                                            "VXL-M003",
                                            format!(
                                                "match arm pattern does not match scrutinee type `Result[{}, {}]`",
                                                ok_ty.display_str(),
                                                err_ty.display_str()
                                            ),
                                            arm.span,
                                        );
                                    }
                                }
                                self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                                self.check_inner_unjoined_tasks(&outer_keys, &env_arm);
                                let arm_div = self.stmts_definitely_return(&arm.body);
                                arm_envs.push((env_arm, arm_div, bound_var));
                            }
                            let exh = has_wildcard || (has_ok && has_err);
                            if !exh {
                                let mut missing = Vec::new();
                                if !has_ok { missing.push("Ok(_)"); }
                                if !has_err { missing.push("Err(_)"); }
                                self.emit(
                                    "VXL-M001",
                                    format!("non-exhaustive match on `Result`: missing {}", missing.join(", ")),
                                    *span,
                                );
                            }
                            exh
                        }
                        Ty::Enum(ename) => {
                            let all_variants = self.enum_variants.get(&ename).cloned().unwrap_or_default();
                            let mut covered: HashSet<String> = HashSet::new();
                            let mut has_wildcard = false;
                            for arm in arms {
                                let mut env_arm = env.clone();
                                match &arm.pattern {
                                    MatchPattern::Wildcard => {
                                        if has_wildcard {
                                            self.emit(
                                                "VXL-M004",
                                                "duplicate wildcard `_` match arm".into(),
                                                arm.span,
                                            );
                                        } else if !all_variants.is_empty() && covered.len() == all_variants.len() {
                                            self.emit(
                                                "VXL-M005",
                                                format!("unreachable wildcard `_` arm: all variants of `{}` are already covered", ename),
                                                arm.span,
                                            );
                                        }
                                        has_wildcard = true;
                                    }
                                    MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                                        if has_wildcard {
                                            self.emit(
                                                "VXL-M005",
                                                format!("unreachable match arm `{}::{}` after wildcard `_`", enum_name, variant),
                                                arm.span,
                                            );
                                        } else if enum_name != &ename {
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
                                        } else {
                                            if !covered.insert(variant.clone()) {
                                                self.emit(
                                                    "VXL-M004",
                                                    format!("duplicate match arm for `{}::{}`", ename, variant),
                                                    arm.span,
                                                );
                                            }
                                            let expected = self.enum_payloads
                                                .get(&(enum_name.clone(), variant.clone()))
                                                .cloned()
                                                .unwrap_or_default();
                                            if bindings.len() != expected.len() {
                                                self.emit(
                                                    "VXL-T011",
                                                    format!("pattern `{}::{}` expects {} binding(s), found {}", enum_name, variant, expected.len(), bindings.len()),
                                                    arm.span,
                                                );
                                            }
                                            for (b, ty) in bindings.iter().zip(expected.iter()) {
                                                if b != "_" && b != "<error>" {
                                                    env_arm.insert(
                                                        b.clone(),
                                                        VarInfo {
                                                            ty: ty.clone(),
                                                            ownership: Ownership::Let,
                                                            moved: false,
                                                            closed: false,
                                                            joined: false,
                                                            decl_span: arm.span,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    _ => {
                                        self.emit(
                                            "VXL-M003",
                                            format!("match arm pattern does not match scrutinee enum `{}`", ename),
                                            arm.span,
                                        );
                                    }
                                }
                                self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                                self.check_inner_unjoined_tasks(&outer_keys, &env_arm);
                                let arm_div = self.stmts_definitely_return(&arm.body);
                                arm_envs.push((env_arm, arm_div, None));
                            }
                            let exh = has_wildcard
                                || all_variants.iter().all(|v| covered.contains(v));
                            if !exh {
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
                            exh
                        }
                        other => {
                            self.emit(
                                "VXL-M002",
                                format!("`match` scrutinee must be an enum, `Option[T]`, or `Result[T, E]`, found `{}`", other.display_str()),
                                scrutinee.span,
                            );
                            for arm in arms {
                                let mut env_arm = env.clone();
                                self.check_stmts(&arm.body, &mut env_arm, ret_ty, allowed_effects);
                                self.check_inner_unjoined_tasks(&outer_keys, &env_arm);
                            }
                            continue;
                        }
                    };

                    for k in &outer_keys {
                        if let Some(cur) = env.get_mut(k) {
                            if arm_envs.iter().any(|(ae, div, b)| {
                                !div && *b != Some(k.as_str()) && ae.get(k).map(|v| v.moved).unwrap_or(false)
                            }) {
                                cur.moved = true;
                            }
                            if arm_envs.iter().any(|(ae, div, b)| {
                                !div && *b != Some(k.as_str()) && ae.get(k).map(|v| v.closed).unwrap_or(false)
                            }) {
                                cur.closed = true;
                            }
                            if is_exhaustive
                                && !arm_envs.is_empty()
                                && arm_envs.iter().all(|(ae, _, b)| {
                                    *b != Some(k.as_str()) && ae.get(k).map(|v| v.joined).unwrap_or(false)
                                })
                            {
                                cur.joined = true;
                            }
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
                            let vt = self.check_expr(v, env, ret_ty, allowed_effects);
                            if let ExprKind::Var(rname) = &v.kind {
                                if let Some(ri) = env.get_mut(rname) {
                                    if matches!(ri.ty, Ty::Task(_)) {
                                        ri.moved = true;
                                    }
                                }
                            }
                            if let Ty::Poison(r) = vt {
                                self.suppress_cascade(r);
                            } else if !ret_ty.is_poison() {
                                let ok_match = match ret_ty {
                                    Ty::Result(ok, _) => {
                                        if matches!(vt, Ty::Result(_, _)) {
                                            vt.matches(ret_ty)
                                        } else {
                                            matches_with_lit(&vt, ok, v)
                                        }
                                    }
                                    _ => matches_with_lit(&vt, ret_ty, v),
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
                            if !ret_ty.is_poison() && expected_ok != &Ty::Void {
                                self.emit("VXL-T005", format!("missing return value of type `{}`", expected_ok.display_str()), *span);
                            }
                        }
                    }
                }
                Stmt::Fail { value, span } => {
                    let vt = self.check_expr(value, env, ret_ty, allowed_effects);
                    match ret_ty {
                        Ty::Result(_, err_ty) => {
                            if let Ty::Poison(r) = vt {
                                self.suppress_cascade(r);
                            } else if !matches_with_lit(&vt, err_ty, value) {
                                self.emit("VXL-T006", format!("`fail` type mismatch: expected `{}`, found `{}`", err_ty.display_str(), vt.display_str()), *span);
                            }
                        }
                        _ => {
                            if let Ty::Poison(r) = vt {
                                self.suppress_cascade(r);
                            } else if !ret_ty.is_poison() {
                                self.emit("VXL-E002", "`fail` used in non-fallible function (return type must be `T ! E`)".into(), *span);
                            }
                        }
                    }
                }
                Stmt::ExprStmt { expr, span } => {
                    let et = self.check_expr(expr, env, ret_ty, allowed_effects);
                    if matches!(et, Ty::Task(_)) {
                        self.emit(
                            "VXL-C002",
                            "structured concurrency violation: spawned task is discarded without calling `join_task`".into(),
                            *span,
                        );
                    }
                }
            }
        }
        self.depth -= 1;
    }

    fn check_unused_args(
        &mut self,
        args: &[Expr],
        env: &mut HashMap<String, VarInfo>,
        ret_ty: &Ty,
        allowed_effects: &HashSet<String>,
    ) {
        for a in args {
            let _ = self.check_expr(a, env, ret_ty, allowed_effects);
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        env: &mut HashMap<String, VarInfo>,
        ret_ty: &Ty,
        allowed_effects: &HashSet<String>,
    ) -> Ty {
        if self.depth >= MAX_CHECK_DEPTH {
            let id = push_diag(&mut self.diagnostics, "VXL-T024", format!("maximum type-checking nesting depth ({}) exceeded", MAX_CHECK_DEPTH), expr.span);
            return Ty::Poison(id);
        }
        self.depth += 1;
        let out = self.check_expr_inner(expr, env, ret_ty, allowed_effects);
        self.depth -= 1;
        out
    }

    fn check_expr_inner(
        &mut self,
        expr: &Expr,
        env: &mut HashMap<String, VarInfo>,
        ret_ty: &Ty,
        allowed_effects: &HashSet<String>,
    ) -> Ty {
        match &expr.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Str(_) => Ty::Str,
            ExprKind::Var(name) => {
                if name == "<error>" {
                    return Ty::Poison(usize::MAX);
                }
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
                    env.insert(name.clone(), VarInfo {
                        ty: Ty::Poison(id),
                        ownership: Ownership::Let,
                        moved: false,
                        closed: false,
                        joined: false,
                        decl_span: expr.span,
                    });
                    Ty::Poison(id)
                }
            }
            ExprKind::Unary { op, expr: inner } => {
                let t = self.check_expr(inner, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = t { self.suppress_cascade(r); return Ty::Poison(r); }
                match op {
                    UnOp::Neg if t == Ty::Int || t == Ty::Float => t,
                    UnOp::Neg => {
                        if let Ty::Qty(q) = t {
                            if q.is_affine {
                                let id = self.emit("VXL-S001", format!("cannot negate affine quantity `{}`", q.format_dim()), expr.span);
                                Ty::Poison(id)
                            } else {
                                Ty::Qty(q)
                            }
                        } else {
                            let id = self.emit("VXL-T007", format!("invalid unary operand `{}`", t.display_str()), expr.span);
                            Ty::Poison(id)
                        }
                    }
                    UnOp::Not if t == Ty::Bool => Ty::Bool,
                    UnOp::BitNot if t == Ty::Int || t == Ty::Uint => t,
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
                    BinOp::Mod => {
                        if lt == rt && (lt == Ty::Int || lt == Ty::Uint) {
                            lt
                        } else if lt == Ty::Float && rt == Ty::Float {
                            let id = self.emit(
                                "VXL-T008",
                                "modulo `%` is not supported for `float` operands".into(),
                                expr.span,
                            );
                            Ty::Poison(id)
                        } else {
                            let id = self.emit(
                                "VXL-T008",
                                format!("arithmetic type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        if lt == rt && (lt == Ty::Int || lt == Ty::Uint || lt == Ty::Float) {
                            lt
                        } else if let (Ty::Qty(a), Ty::Qty(b)) = (&lt, &rt) {
                            match op {
                                BinOp::Add => {
                                    if a.dim != b.dim || a.tag != b.tag {
                                        let id = self.emit("VXL-S001", format!("unit mismatch in `+`: `{}` + `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if a.is_affine && b.is_affine {
                                        let id = self.emit("VXL-S001", format!("cannot add two affine quantities `{}` + `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if a.tag == NominalTag::Ph {
                                        let id = self.emit("VXL-S004", "cannot add pH values directly; convert to molar concentration first".into(), expr.span);
                                        Ty::Poison(id)
                                    } else {
                                        Ty::Qty(QtySpec { dim: a.dim, is_affine: a.is_affine || b.is_affine, tag: a.tag })
                                    }
                                }
                                BinOp::Sub => {
                                    if a.dim != b.dim || a.tag != b.tag {
                                        let id = self.emit("VXL-S001", format!("unit mismatch in `-`: `{}` - `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if a.is_affine && b.is_affine {
                                        Ty::Qty(QtySpec { dim: a.dim, is_affine: false, tag: NominalTag::None })
                                    } else if !a.is_affine && b.is_affine {
                                        let id = self.emit("VXL-S001", format!("cannot subtract affine `{}` from ratio `{}`", b.format_dim(), a.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else {
                                        Ty::Qty(QtySpec { dim: a.dim, is_affine: a.is_affine, tag: a.tag })
                                    }
                                }
                                BinOp::Mul => {
                                    if a.is_affine || b.is_affine {
                                        let id = self.emit("VXL-S001", format!("cannot multiply affine quantity `{}` * `{}` (convert to Kelvin/ratio first)", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if a.tag != NominalTag::None || b.tag != NominalTag::None {
                                        let id = self.emit("VXL-S004", format!("cannot multiply tagged quantities `{}` * `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if let Some(spec) = a.checked_mul(*b) {
                                        Ty::Qty(spec)
                                    } else {
                                        let id = self.emit("VXL-S002", "rational unit exponent overflow in `*`".into(), expr.span);
                                        Ty::Poison(id)
                                    }
                                }
                                BinOp::Div => {
                                    if a.is_affine || b.is_affine {
                                        let id = self.emit("VXL-S001", format!("cannot divide affine quantity `{}` / `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if a.tag != NominalTag::None || b.tag != NominalTag::None {
                                        let id = self.emit("VXL-S004", format!("cannot divide tagged quantities `{}` / `{}`", a.format_dim(), b.format_dim()), expr.span);
                                        Ty::Poison(id)
                                    } else if let Some(spec) = a.checked_div(*b) {
                                        Ty::Qty(spec)
                                    } else {
                                        let id = self.emit("VXL-S002", "rational unit exponent overflow in `/`".into(), expr.span);
                                        Ty::Poison(id)
                                    }
                                }
                                _ => unreachable!(),
                            }
                        } else if matches!(op, BinOp::Mul | BinOp::Div) && matches!((&lt, &rt), (Ty::Qty(_), Ty::Float) | (Ty::Float, Ty::Qty(_))) {
                            let q = match (&lt, &rt) {
                                (Ty::Qty(q), _) | (_, Ty::Qty(q)) => *q,
                                _ => unreachable!(),
                            };
                            if q.is_affine {
                                let id = self.emit("VXL-S001", format!("cannot scale affine quantity `{}` by scalar", q.format_dim()), expr.span);
                                Ty::Poison(id)
                            } else if matches!(op, BinOp::Div) && matches!(lt, Ty::Float) {
                                if let Some(spec) = QtySpec::DIMENSIONLESS.checked_div(q) {
                                    Ty::Qty(spec)
                                } else {
                                    let id = self.emit("VXL-S002", "unit exponent overflow in scalar division".into(), expr.span);
                                    Ty::Poison(id)
                                }
                            } else {
                                Ty::Qty(q)
                            }
                        } else {
                            let id = self.emit(
                                "VXL-T008",
                                format!("arithmetic type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        let ordered = matches!(lt, Ty::Int | Ty::Uint | Ty::Float | Ty::Qty(_));
                        if ordered && lt == rt {
                            Ty::Bool
                        } else if lt.matches(&rt) && !ordered {
                            let id = self.emit(
                                "VXL-T009",
                                format!(
                                    "ordering operator `{}` requires numeric operands (`int`, `uint`, or `float`), found `{}`",
                                    op.as_str(),
                                    lt.display_str()
                                ),
                                expr.span,
                            );
                            Ty::Poison(id)
                        } else {
                            let id = self.emit(
                                "VXL-T009",
                                format!("comparison type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    BinOp::Eq | BinOp::Ne => {
                        let lt_payload_enum = matches!(&lt, Ty::Enum(n) if self.enum_payloads.iter().any(|((en, _), pts)| en == n && !pts.is_empty()));
                        let rt_payload_enum = matches!(&rt, Ty::Enum(n) if self.enum_payloads.iter().any(|((en, _), pts)| en == n && !pts.is_empty()));
                        let non_comparable = matches!(lt, Ty::Void | Ty::Channel(_) | Ty::Task(_))
                            || matches!(rt, Ty::Void | Ty::Channel(_) | Ty::Task(_))
                            || lt_payload_enum
                            || rt_payload_enum;
                        if non_comparable {
                            let id = self.emit(
                                "VXL-T009",
                                format!("cannot compare `{}` and `{}` with `{}`", lt.display_str(), rt.display_str(), op.as_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        } else if lt.matches(&rt) {
                            Ty::Bool
                        } else {
                            let id = self.emit(
                                "VXL-T009",
                                format!("comparison type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        if lt == rt && (lt == Ty::Int || lt == Ty::Uint) {
                            lt
                        } else if lt == Ty::Uint && rt == Ty::Int && is_non_neg_int_lit(rhs) {
                            Ty::Uint
                        } else if lt == Ty::Int && rt == Ty::Uint && is_non_neg_int_lit(lhs) && !matches!(op, BinOp::Shl | BinOp::Shr) {
                            Ty::Uint
                        } else {
                            let id = self.emit(
                                "VXL-T008",
                                format!("bitwise type mismatch: `{}` {} `{}`", lt.display_str(), op.as_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                    BinOp::And | BinOp::Or => {
                        if lt == Ty::Bool && rt == Ty::Bool { Ty::Bool } else {
                            let id = self.emit(
                                "VXL-T010",
                                format!("logical op requires `bool`, found `{}` and `{}`", lt.display_str(), rt.display_str()),
                                expr.span,
                            );
                            Ty::Poison(id)
                        }
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                if !self.fn_sigs.contains_key(callee) && self.unit_defs.contains_key(callee) { let ud = self.unit_defs[callee];
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("unit constructor `{}` expects 1 arg, found {}", callee, args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if at == Ty::Float || at == Ty::Int {
                        return Ty::Qty(ud.spec);
                    }
                    let id = self.emit("VXL-S001", format!("unit constructor `{}` expects `float` or `int`, found `{}`", callee, at.display_str()), args[0].span);
                    return Ty::Poison(id);
                }
                if callee == "strip_unit" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", "`strip_unit` expects 1 arg".into(), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if matches!(at, Ty::Qty(_) | Ty::Float) {
                        return Ty::Float;
                    }
                    let id = self.emit("VXL-S001", format!("`strip_unit` expects a unit quantity or `float`, found `{}`", at.display_str()), args[0].span);
                    return Ty::Poison(id);
                }
                if callee == "deg_to_rad" {
                    if args.len() != 1 {
                        let id = self.emit("VXL-T011", "`deg_to_rad` expects 1 arg".into(), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    if matches!(at, Ty::Qty(q) if q.tag == NominalTag::Deg) {
                        return Ty::Qty(QtySpec { dim: [Rational16::ZERO; 7], is_affine: false, tag: NominalTag::Rad });
                    }
                    let id = self.emit("VXL-S004", format!("`deg_to_rad` expects `deg`, found `{}`", at.display_str()), args[0].span);
                    return Ty::Poison(id);
                }
                if matches!(callee.as_str(), "sin" | "cos" | "tan") && args.len() == 1 {
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    match at {
                        Ty::Float => return Ty::Float,
                        Ty::Qty(q) if q.dim == [Rational16::ZERO; 7] && q.tag == NominalTag::Rad => return Ty::Float,
                        Ty::Qty(q) if q.tag == NominalTag::Deg => {
                            let id = self.emit("VXL-S004", format!("`{}` requires `rad`, found `deg` (hint: wrap with `deg_to_rad(...)`)", callee), args[0].span);
                            return Ty::Poison(id);
                        }
                        Ty::Qty(q) => {
                            let id = self.emit("VXL-S004", format!("`{}` requires dimensionless `rad`, found `{}`", callee, q.format_dim()), args[0].span);
                            return Ty::Poison(id);
                        }
                        other => {
                            let id = self.emit("VXL-T012", format!("`{}` expects `float` or `rad`, found `{}`", callee, other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "<error>" {
                    self.check_unused_args(args, env, ret_ty, allowed_effects);
                    return Ty::Poison(usize::MAX);
                }
                // Polymorphic pure builtins: `len`, `Option`/`Result` constructors & helpers, `Map[K, V]`
                if callee == "len" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                if matches!(callee.as_str(), "list_map" | "list_filter" | "list_reduce") {
                    let want = if callee == "list_reduce" { 3 } else { 2 };
                    if args.len() != want {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`{}` expects {} args, found {}", callee, want, args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let elem_ty = match self.check_expr(&args[0], env, ret_ty, allowed_effects) {
                        Ty::List(t) => *t,
                        Ty::Poison(r) => {
                            self.suppress_cascade(r);
                            return Ty::Poison(r);
                        }
                        other => {
                            let id = self.emit("VXL-T012", format!("arg 1 to `{}`: expected `List[T]`, found `{}`", callee, other.display_str()), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    let clo_idx = want - 1;
                    let (params, body) = match &args[clo_idx].kind {
                        ExprKind::Closure { params, body } => (params, body),
                        _ => {
                            let id = self.emit("VXL-T020", format!("arg {} to `{}` must be a closure `|...| expr`", want, callee), args[clo_idx].span);
                            return Ty::Poison(id);
                        }
                    };
                    let want_p = if callee == "list_reduce" { 2 } else { 1 };
                    if params.len() != want_p {
                        let id = self.emit("VXL-T011", format!("closure in `{}` expects {} param(s), found {}", callee, want_p, params.len()), args[clo_idx].span);
                        return Ty::Poison(id);
                    }
                    let mut cenv = env.clone();
                    if callee == "list_reduce" {
                        let acc_ty = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                        if let Ty::Poison(r) = acc_ty {
                            self.suppress_cascade(r);
                            return Ty::Poison(r);
                        }
                        cenv.insert(params[0].clone(), VarInfo { ty: acc_ty.clone(), ownership: Ownership::Let, moved: false, closed: false, joined: false, decl_span: args[clo_idx].span });
                        cenv.insert(params[1].clone(), VarInfo { ty: elem_ty, ownership: Ownership::Let, moved: false, closed: false, joined: false, decl_span: args[clo_idx].span });
                        let bt = self.check_expr(body, &mut cenv, ret_ty, allowed_effects);
                        if !bt.is_poison() && !matches_with_lit(&bt, &acc_ty, body) {
                            self.emit("VXL-T012", format!("`list_reduce` body must match accumulator `{}`, found `{}`", acc_ty.display_str(), bt.display_str()), body.span);
                        }
                        return acc_ty;
                    }
                    cenv.insert(params[0].clone(), VarInfo { ty: elem_ty.clone(), ownership: Ownership::Let, moved: false, closed: false, joined: false, decl_span: args[clo_idx].span });
                    let bt = self.check_expr(body, &mut cenv, ret_ty, allowed_effects);
                    if bt.is_poison() {
                        return bt;
                    }
                    if callee == "list_filter" {
                        if bt != Ty::Bool {
                            self.emit("VXL-T012", format!("`list_filter` predicate must be `bool`, found `{}`", bt.display_str()), body.span);
                        }
                        return Ty::List(Box::new(elem_ty));
                    }
                    return Ty::List(Box::new(bt));
                }
                if callee == "list_push" {
                    if args.len() != 2 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`list_push` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let lt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let vt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = lt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = vt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match lt {
                        Ty::List(elem) => {
                            if let Some(unified) = elem.unify(&vt) {
                                return Ty::List(Box::new(unified));
                            }
                            if *elem == Ty::Uint && is_non_neg_int_lit(&args[1]) {
                                return Ty::List(Box::new(Ty::Uint));
                            }
                            let id = self.emit(
                                "VXL-T012",
                                format!("value arg to `list_push`: expected `{}`, found `{}`", elem.display_str(), vt.display_str()),
                                args[1].span,
                            );
                            return Ty::Poison(id);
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
                if callee == "list_pop" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`list_pop` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let lt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = lt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match lt {
                        Ty::List(elem) => return Ty::Option(elem),
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg 1 to `list_pop`: expected `List[T]`, found `{}`", other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "list_sum" || callee == "list_min" || callee == "list_max" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`{}` expects 1 args, found {}", callee, args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let lt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = lt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match lt {
                        Ty::List(elem) => match *elem {
                            Ty::Int => {
                                return if callee == "list_sum" { Ty::Int } else { Ty::Option(Box::new(Ty::Int)) };
                            }
                            Ty::Float => {
                                return if callee == "list_sum" { Ty::Float } else { Ty::Option(Box::new(Ty::Float)) };
                            }
                            Ty::Any => {
                                return if callee == "list_sum" { Ty::Int } else { Ty::Option(Box::new(Ty::Int)) };
                            }
                            other => {
                                let id = self.emit(
                                    "VXL-T012",
                                    format!("arg `xs` to `{}`: expected `List[int]` or `List[float]`, found `List[{}]`", callee, other.display_str()),
                                    args[0].span,
                                );
                                return Ty::Poison(id);
                            }
                        },
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg `xs` to `{}`: expected `List[int]` or `List[float]`, found `{}`", callee, other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "Some" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`Some` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Option(Box::new(at));
                }
                if callee == "None" {
                    if !args.is_empty() {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`None` expects 0 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    return Ty::Option(Box::new(Ty::Any));
                }
                if callee == "Ok" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`Ok` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Result(Box::new(at), Box::new(Ty::Any));
                }
                if callee == "Err" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`Err` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let at = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); return Ty::Poison(r); }
                    return Ty::Result(Box::new(Ty::Any), Box::new(at));
                }
                if callee == "is_some" || callee == "is_none" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                    if let Some(unified) = inner.unify(&dt) {
                        return unified;
                    }
                    if inner == Ty::Uint && is_non_neg_int_lit(&args[1]) {
                        return Ty::Uint;
                    }
                    let id = self.emit("VXL-T012", format!("default arg to `unwrap_or`: expected `{}`, found `{}`", inner.display_str(), dt.display_str()), args[1].span);
                    return Ty::Poison(id);
                }
                if callee == "map_new" {
                    if !args.is_empty() {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`map_new` expects 0 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    return Ty::Map(Box::new(Ty::Any), Box::new(Ty::Any));
                }
                if callee == "map_set" {
                    if args.len() != 3 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                            let rk = match mk.unify(&kt) {
                                Some(u) => u,
                                None => {
                                    self.emit("VXL-T012", format!("key arg to `map_set`: expected `{}`, found `{}`", mk.display_str(), kt.display_str()), args[1].span);
                                    *mk.clone()
                                }
                            };
                            let rv = match mv.unify(&vt) {
                                Some(u) => u,
                                None => {
                                    self.emit("VXL-T012", format!("value arg to `map_set`: expected `{}`, found `{}`", mv.display_str(), vt.display_str()), args[2].span);
                                    *mv.clone()
                                }
                            };
                            if let ExprKind::Var(mname) = &args[0].kind {
                                if let Some(vi) = env.get_mut(mname) {
                                    vi.ty = Ty::Map(Box::new(rk), Box::new(rv));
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                if callee == "map_keys" {
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`map_keys` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let mt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = mt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match mt {
                        Ty::Map(mk, _) => return Ty::List(mk),
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg 1 to `map_keys`: expected `Map[K, V]`, found `{}`", other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                if callee == "map_remove" {
                    if args.len() != 2 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`map_remove` expects 2 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let mt = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    let kt = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = mt { self.suppress_cascade(r); return Ty::Poison(r); }
                    if let Ty::Poison(r) = kt { self.suppress_cascade(r); return Ty::Poison(r); }
                    match mt {
                        Ty::Map(mk, _) => {
                            if !matches_with_lit(&kt, &mk, &args[1]) {
                                self.emit(
                                    "VXL-T012",
                                    format!("key arg to `map_remove`: expected `{}`, found `{}`", mk.display_str(), kt.display_str()),
                                    args[1].span,
                                );
                            }
                            return Ty::Bool;
                        }
                        other => {
                            let id = self.emit(
                                "VXL-T012",
                                format!("arg 1 to `map_remove`: expected `Map[K, V]`, found `{}`", other.display_str()),
                                args[0].span,
                            );
                            return Ty::Poison(id);
                        }
                    }
                }
                // v0.7 Structured Concurrency & Channels builtins (require `@[async]`)
                if callee == "chan_new" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 1 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`chan_new` expects 1 args, found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let ct = self.check_expr(&args[0], env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = ct { self.suppress_cascade(r); return Ty::Poison(r); }
                    if ct != Ty::Int {
                        let id = self.emit("VXL-C002", format!("capacity arg to `chan_new`: expected `int`, found `{}`", ct.display_str()), args[0].span);
                        return Ty::Poison(id);
                    }
                    if let Some(cap) = const_eval_int(&args[0]) {
                        if cap <= 0 {
                            self.emit("VXL-C002", "channel capacity passed to `chan_new` must be > 0".into(), args[0].span);
                        }
                    }
                    return Ty::Channel(Box::new(Ty::Any));
                }
                if callee == "chan_send" {
                    self.require_async_effect(callee, allowed_effects, expr.span);
                    if args.len() != 2 {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                            } else if let Some(unified) = elem.unify(&vt) {
                                if let ExprKind::Var(cname) = &args[0].kind {
                                    if let Some(vi) = env.get_mut(cname) {
                                        vi.ty = Ty::Channel(Box::new(unified));
                                    }
                                }
                            } else {
                                self.emit("VXL-C002", format!("value arg to `chan_send`: expected `{}`, found `{}`", elem.display_str(), vt.display_str()), args[1].span);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-T011", format!("`spawn_task` expects 2 args (worker_fn, arg), found {}", args.len()), expr.span);
                        return Ty::Poison(id);
                    }
                    let fn_name = match &args[0].kind {
                        ExprKind::Var(name) => name.clone(),
                        _ => {
                            let _ = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                            let id = self.emit("VXL-C002", "arg 1 to `spawn_task` must be a top-level function name".into(), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    let worker_sig = match self.fn_sigs.get(&fn_name).cloned() {
                        Some(s) => s,
                        None => {
                            let _ = self.check_expr(&args[1], env, ret_ty, allowed_effects);
                            let id = self.emit("VXL-N002", format!("undefined worker function `{}` in `spawn_task`", fn_name), args[0].span);
                            return Ty::Poison(id);
                        }
                    };
                    if worker_sig.params.len() != 1 {
                        let _ = self.check_expr(&args[1], env, ret_ty, allowed_effects);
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
                    if !matches_with_lit(&at, pty, &args[1]) {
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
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
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        let id = self.emit("VXL-N002", format!("undefined function `{}`", callee), expr.span);
                        return Ty::Poison(id);
                    }
                };
                // Algebraic Effect Row Check!
                for eff in &sig.effects {
                    if !allowed_effects.contains(eff) {
                        let code = if eff == "async" { "VXL-C001" } else { "VXL-E001" };
                        self.emit_effect_violation(code, callee, eff, expr.span);
                    }
                }
                if args.len() != sig.params.len() {
                    self.check_unused_args(args, env, ret_ty, allowed_effects);
                    let id = self.emit("VXL-T011", format!("`{}` expects {} args, found {}", callee, sig.params.len(), args.len()), expr.span);
                    return Ty::Poison(id);
                }
                for (arg, (pname, pown, pty)) in args.iter().zip(sig.params.iter()) {
                    let at = self.check_expr(arg, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = at { self.suppress_cascade(r); continue; }
                    if !matches_with_lit(&at, pty, arg) {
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
            ExprKind::MethodCall { receiver, method, args } => {
                let recv_ty = self.check_expr(receiver, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = recv_ty { self.suppress_cascade(r); return Ty::Poison(r); }
                let tname = match recv_ty {
                    Ty::Struct(s) | Ty::Enum(s) => s,
                    other => {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        return Ty::Poison(self.emit("VXL-T013", format!("method `.{}` called on non-nominal type `{}`", method, other.display_str()), expr.span));
                    }
                };
                let mangled = format!("{}__{}", tname, method);
                let sig = match self.fn_sigs.get(&mangled).cloned() {
                    Some(s) => s,
                    None => {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        return Ty::Poison(self.emit("VXL-N002", format!("type `{}` has no method `{}`", tname, method), expr.span));
                    }
                };
                for eff in &sig.effects {
                    if !allowed_effects.contains(eff) {
                        self.emit_effect_violation(if eff == "async" { "VXL-C001" } else { "VXL-E001" }, &mangled, eff, expr.span);
                    }
                }
                let expected = if sig.params.is_empty() { &[][..] } else { &sig.params[1..] };
                if args.len() != expected.len() {
                    self.check_unused_args(args, env, ret_ty, allowed_effects);
                    return Ty::Poison(self.emit("VXL-T011", format!("method `{}.{}` expects {} args, found {}", tname, method, expected.len(), args.len()), expr.span));
                }
                for (arg, (pn, _, pt)) in args.iter().zip(expected.iter()) {
                    let at = self.check_expr(arg, env, ret_ty, allowed_effects);
                    if !at.is_poison() && !matches_with_lit(&at, pt, arg) {
                        self.emit("VXL-T012", format!("arg `{}` to `{}.{}`: expected `{}`, found `{}`", pn, tname, method, pt.display_str(), at.display_str()), arg.span);
                    }
                }
                sig.ret_ty
            }
            ExprKind::Field { target, field } => {
                let tt = self.check_expr(target, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = tt { self.suppress_cascade(r); return Ty::Poison(r); }
                if field == "<error>" {
                    return Ty::Poison(usize::MAX);
                }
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
                        for (_, fexpr) in fields {
                            let _ = self.check_expr(fexpr, env, ret_ty, allowed_effects);
                        }
                        if ty_name == "<error>" {
                            return Ty::Poison(usize::MAX);
                        }
                        let id = self.emit("VXL-T001", format!("unknown struct `{}`", ty_name), expr.span);
                        return Ty::Poison(id);
                    }
                };
                let mut seen_fields = HashSet::new();
                for (fname, fexpr) in fields {
                    let ft = self.check_expr(fexpr, env, ret_ty, allowed_effects);
                    if fname == "<error>" {
                        continue;
                    }
                    if !seen_fields.insert(fname.clone()) {
                        self.emit(
                            "VXL-T015",
                            format!("duplicate field `{}` in `{}` literal", fname, ty_name),
                            fexpr.span,
                        );
                    }
                    if let Ty::Poison(r) = ft { self.suppress_cascade(r); continue; }
                    if let Some(exp) = fmap.get(fname) {
                        if !matches_with_lit(&ft, exp, fexpr) {
                            self.emit(
                                "VXL-T014",
                                format!("field `{}` of `{}`: expected `{}`, found `{}`", fname, ty_name, exp.display_str(), ft.display_str()),
                                fexpr.span,
                            );
                        }
                    } else {
                        self.emit("VXL-N003", format!("struct `{}` has no field `{}`", ty_name, fname), fexpr.span);
                    }
                }
                let mut missing: Vec<String> = fmap
                    .keys()
                    .filter(|k| !seen_fields.contains(*k))
                    .cloned()
                    .collect();
                missing.sort();
                if !missing.is_empty() {
                    self.emit(
                        "VXL-T015",
                        format!("missing field(s) {} in `{}` literal", missing.join(", "), ty_name),
                        expr.span,
                    );
                }
                Ty::Struct(ty_name.clone())
            }
            ExprKind::ListLit(elems) => {
                if elems.is_empty() {
                    return Ty::List(Box::new(Ty::Any));
                }
                let mut acc_ty: Option<Ty> = None;
                let mut first_poison: Option<usize> = None;
                for el in elems {
                    let et = self.check_expr(el, env, ret_ty, allowed_effects);
                    if let Ty::Poison(r) = et {
                        if first_poison.is_none() {
                            first_poison = Some(r);
                        } else {
                            self.suppress_cascade(r);
                        }
                        continue;
                    }
                    match &acc_ty {
                        None => acc_ty = Some(et),
                        Some(cur) => {
                            if let Some(unified) = cur.unify(&et) {
                                acc_ty = Some(unified);
                            } else {
                                self.emit(
                                    "VXL-T017",
                                    format!("list element type mismatch: expected `{}`, found `{}`", cur.display_str(), et.display_str()),
                                    el.span,
                                );
                            }
                        }
                    }
                }
                match acc_ty {
                    Some(t) => Ty::List(Box::new(t)),
                    None => Ty::Poison(first_poison.unwrap_or(usize::MAX)),
                }
            }
            ExprKind::Index { target, index } => {
                let tt = self.check_expr(target, env, ret_ty, allowed_effects);
                let it = self.check_expr(index, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = tt {
                    self.suppress_cascade(r);
                    return Ty::Poison(r);
                }
                if let Ty::Poison(r) = it {
                    self.suppress_cascade(r);
                } else if it != Ty::Int && it != Ty::Uint {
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
            ExprKind::EnumVariant { enum_name, variant, args } => {
                if enum_name == "<error>" || variant == "<error>" {
                    self.check_unused_args(args, env, ret_ty, allowed_effects);
                    return Ty::Poison(usize::MAX);
                }
                match self.enum_variants.get(enum_name) {
                    Some(variants) if variants.iter().any(|v| v == variant) => {
                        let expected = self.enum_payloads
                            .get(&(enum_name.clone(), variant.clone()))
                            .cloned()
                            .unwrap_or_default();
                        if args.len() != expected.len() {
                            self.check_unused_args(args, env, ret_ty, allowed_effects);
                            self.emit(
                                "VXL-T011",
                                format!(
                                    "`{}::{}` expects {} args, found {}",
                                    enum_name, variant, expected.len(), args.len()
                                ),
                                expr.span,
                            );
                        } else {
                            for (arg, exp_ty) in args.iter().zip(expected.iter()) {
                                let at = self.check_expr(arg, env, ret_ty, allowed_effects);
                                if !at.is_poison() && !exp_ty.is_poison() && !matches_with_lit(&at, exp_ty, arg) {
                                    self.emit(
                                        "VXL-T012",
                                        format!(
                                            "arg to `{}::{}`: expected `{}`, found `{}`",
                                            enum_name, variant, exp_ty.display_str(), at.display_str()
                                        ),
                                        arg.span,
                                    );
                                }
                                if let ExprKind::Var(ref vname) = arg.kind {
                                    if let Some(info) = env.get_mut(vname) {
                                        if info.ownership == Ownership::Own || matches!(info.ty, Ty::Task(_)) {
                                            info.moved = true;
                                        }
                                    }
                                }
                            }
                        }
                        Ty::Enum(enum_name.clone())
                    }
                    Some(_) => {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        Ty::Poison(self.emit(
                            "VXL-N004",
                            format!("enum `{}` has no variant `{}`", enum_name, variant),
                            expr.span,
                        ))
                    }
                    None => {
                        self.check_unused_args(args, env, ret_ty, allowed_effects);
                        Ty::Poison(self.emit(
                            "VXL-T001",
                            format!("unknown enum `{}`", enum_name),
                            expr.span,
                        ))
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
            ExprKind::Closure { .. } => {
                let id = self.emit(
                    "VXL-T020",
                    "closures are only supported as arguments to `list_map`, `list_filter`, or `list_reduce`".into(),
                    expr.span,
                );
                Ty::Poison(id)
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                let ct = self.check_expr(cond, env, ret_ty, allowed_effects);
                if let Ty::Poison(r) = ct {
                    self.suppress_cascade(r);
                } else if ct != Ty::Bool {
                    self.emit(
                        "VXL-T004",
                        format!("`if` condition must be `bool`, found `{}`", ct.display_str()),
                        cond.span,
                    );
                }
                let outer_keys: HashSet<String> = env.keys().cloned().collect();
                let mut env_t = env.clone();
                let mut env_e = env.clone();
                let tt = self.check_expr(then_expr, &mut env_t, ret_ty, allowed_effects);
                let et = self.check_expr(else_expr, &mut env_e, ret_ty, allowed_effects);
                for k in &outer_keys {
                    if let Some(cur) = env.get_mut(k) {
                        let t_info = env_t.get(k);
                        let e_info = env_e.get(k);
                        let t_moved = t_info.map(|v| v.moved).unwrap_or(false);
                        let e_moved = e_info.map(|v| v.moved).unwrap_or(false);
                        let t_closed = t_info.map(|v| v.closed).unwrap_or(false);
                        let e_closed = e_info.map(|v| v.closed).unwrap_or(false);
                        let t_joined = t_info.map(|v| v.joined).unwrap_or(false);
                        let e_joined = e_info.map(|v| v.joined).unwrap_or(false);
                        if t_moved || e_moved {
                            cur.moved = true;
                        }
                        if t_closed || e_closed {
                            cur.closed = true;
                        }
                        if t_joined && e_joined {
                            cur.joined = true;
                        }
                    }
                }
                if let Ty::Poison(r) = tt {
                    self.suppress_cascade(r);
                    return Ty::Poison(r);
                }
                if let Ty::Poison(r) = et {
                    self.suppress_cascade(r);
                    return Ty::Poison(r);
                }
                if let Some(unified) = tt.unify(&et) {
                    unified
                } else if tt == Ty::Uint && is_non_neg_int_lit(else_expr) {
                    Ty::Uint
                } else if et == Ty::Uint && is_non_neg_int_lit(then_expr) {
                    Ty::Uint
                } else {
                    let id = self.emit(
                        "VXL-T002",
                        format!(
                            "`if` expression branches have incompatible types: `{}` vs `{}`",
                            tt.display_str(),
                            et.display_str()
                        ),
                        expr.span,
                    );
                    Ty::Poison(id)
                }
            }
        }
    }
}

// ============================================================================
// Speculative Patch Engine & Token-Minimal JSON Self-Repair Oracle
// ============================================================================

fn safe_slice(src: &str, start: usize, end: usize) -> Option<&str> {
    if start <= end
        && end <= src.len()
        && src.is_char_boundary(start)
        && src.is_char_boundary(end)
    {
        Some(&src[start..end])
    } else {
        None
    }
}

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

/// Apply all non-overlapping verified patches atomically in reverse byte-offset order.
/// Enforces a monotonic rollback gate: accepts ONLY if lex/parse succeed with 0 errors
/// and total diagnostics strictly decrease below `orig_err_count`.
pub fn apply_patches_atomic(
    src: &str,
    patches: &[&VerifiedPatch],
    orig_err_count: usize,
) -> Result<(String, usize), String> {
    let mut valid: Vec<&VerifiedPatch> = patches
        .iter()
        .copied()
        .filter(|p| {
            p.verified_resolves_error
                && p.start <= p.end
                && p.end <= src.len()
                && src.is_char_boundary(p.start)
                && src.is_char_boundary(p.end)
                && &src[p.start..p.end] != p.replacement.as_str()
        })
        .collect();
    valid.sort_by_key(|p| (p.start, p.end));

    let mut selected: Vec<&VerifiedPatch> = Vec::new();
    for p in valid {
        if let Some(prev) = selected.last() {
            let same_insert = p.start == prev.start && p.end == prev.end;
            if same_insert || p.start < prev.end {
                continue;
            }
        }
        selected.push(p);
    }
    if selected.is_empty() {
        return Err("no applicable non-overlapping patches".into());
    }
    selected.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut candidate = src.to_string();
    let applied = selected.len();
    for p in selected {
        candidate.replace_range(p.start..p.end, &p.replacement);
    }
    if candidate == src {
        return Err("no source change".into());
    }
    let (toks, lerrs) = vexil_lexer::tokenize(&candidate);
    if !lerrs.is_empty() {
        return Err("atomic batch introduced lex errors".into());
    }
    let (module, perrs) = vexil_parser::parse(&toks);
    if !perrs.is_empty() {
        return Err("atomic batch introduced parse errors".into());
    }
    let res = check_module(&module);
    if res.diagnostics.len() < orig_err_count {
        Ok((candidate, applied))
    } else {
        Err("atomic batch did not strictly reduce diagnostics".into())
    }
}

fn try_speculative_patch(src: &str, start: usize, end: usize, replacement: &str, orig_err_count: usize) -> bool {
    if start > end
        || end > src.len()
        || !src.is_char_boundary(start)
        || !src.is_char_boundary(end)
    {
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

fn find_fn_body_brace_offset(toks: &[vexil_lexer::Token], f_span: Span) -> Option<usize> {
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for t in toks {
        if t.span.start < f_span.start {
            continue;
        }
        if t.span.end > f_span.end {
            break;
        }
        match t.kind {
            vexil_lexer::TokenKind::LParen => paren_depth += 1,
            vexil_lexer::TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
            vexil_lexer::TokenKind::LBracket => bracket_depth += 1,
            vexil_lexer::TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
            vexil_lexer::TokenKind::LBrace if paren_depth == 0 && bracket_depth == 0 => {
                return Some(t.span.start);
            }
            _ => {}
        }
    }
    None
}



pub fn monomorphize_generics(module: &mut Module) {
    if !module.functions.iter().any(|f| !f.type_params.is_empty()) {
        return;
    }
    let mut templates: HashMap<String, FnDecl> = HashMap::new();
    let mut concrete: Vec<FnDecl> = Vec::new();
    for f in std::mem::take(&mut module.functions) {
        if !f.type_params.is_empty() {
            templates.insert(f.name.clone(), f);
        } else {
            concrete.push(f);
        }
    }

    let mut struct_fields: HashMap<String, HashMap<String, TypeExpr>> = HashMap::new();
    for s in &module.structs {
        let mut fm = HashMap::new();
        for f in &s.fields { fm.insert(f.name.clone(), f.ty.clone()); }
        struct_fields.insert(s.name.clone(), fm);
    }
    let mut enum_payloads_ast: HashMap<(String, String), Vec<TypeExpr>> = HashMap::new();
    for e in &module.enums {
        for (vi, v) in e.variants.iter().enumerate() {
            if let Some(pts) = e.variant_payloads.get(vi) {
                enum_payloads_ast.insert((e.name.clone(), v.clone()), pts.clone());
            }
        }
    }

    fn mangle_ty(ty: &TypeExpr) -> String {
        match ty {
            TypeExpr::Int => "int".into(),
            TypeExpr::Uint => "uint".into(),
            TypeExpr::Float => "float".into(),
            TypeExpr::Bool => "bool".into(),
            TypeExpr::Str => "str".into(),
            TypeExpr::Void => "void".into(),
            TypeExpr::Named(n, args) => {
                if args.is_empty() { n.clone() }
                else {
                    let s: Vec<String> = args.iter().map(mangle_ty).collect();
                    format!("{}_{}", n, s.join("_"))
                }
            }
            TypeExpr::Result(o, e) => format!("Res_{}_{}", mangle_ty(o), mangle_ty(e)),
        }
    }

    fn subst_ty(ty: &TypeExpr, map: &HashMap<String, TypeExpr>) -> TypeExpr {
        match ty {
            TypeExpr::Named(n, args) if args.is_empty() => {
                if let Some(c) = map.get(n) { c.clone() } else { ty.clone() }
            }
            TypeExpr::Named(n, args) => {
                TypeExpr::Named(n.clone(), args.iter().map(|a| subst_ty(a, map)).collect())
            }
            TypeExpr::Result(o, e) => {
                TypeExpr::Result(Box::new(subst_ty(o, map)), Box::new(subst_ty(e, map)))
            }
            _ => ty.clone(),
        }
    }

    fn subst_stmts(stmts: &mut [Stmt], map: &HashMap<String, TypeExpr>) {
        for s in stmts.iter_mut() {
            match s {
                Stmt::Let { ty: Some(t), .. } => { *t = subst_ty(t, map); }
                Stmt::If { then_body, else_body, .. } => {
                    subst_stmts(then_body, map);
                    subst_stmts(else_body, map);
                }
                Stmt::While { body, .. } | Stmt::ForRange { body, .. } | Stmt::ForIn { body, .. } => {
                    subst_stmts(body, map);
                }
                Stmt::Guard { else_stmt, .. } => {
                    subst_stmts(std::slice::from_mut(else_stmt.as_mut()), map);
                }
                Stmt::Match { arms, .. } => {
                    for a in arms { subst_stmts(&mut a.body, map); }
                }
                _ => {}
            }
        }
    }

    fn unify_ty(pat: &TypeExpr, arg: &TypeExpr, tps: &[String], map: &mut HashMap<String, TypeExpr>) {
        match pat {
            TypeExpr::Named(n, args) if args.is_empty() && tps.iter().any(|t| t == n) => {
                map.entry(n.clone()).or_insert_with(|| arg.clone());
            }
            TypeExpr::Named(n, pargs) => {
                if let TypeExpr::Named(an, aargs) = arg {
                    if n == an && pargs.len() == aargs.len() {
                        for (p, a) in pargs.iter().zip(aargs.iter()) {
                            unify_ty(p, a, tps, map);
                        }
                    }
                }
            }
            TypeExpr::Result(po, pe) => {
                if let TypeExpr::Result(ao, ae) = arg {
                    unify_ty(po, ao, tps, map);
                    unify_ty(pe, ae, tps, map);
                } else if let TypeExpr::Named(an, aargs) = arg {
                    if an == "Result" && aargs.len() == 2 {
                        unify_ty(po, &aargs[0], tps, map);
                        unify_ty(pe, &aargs[1], tps, map);
                    }
                }
            }
            _ => {}
        }
    }

    fn infer_expr_t(
        e: &Expr,
        env: &HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
    ) -> Option<TypeExpr> {
        match &e.kind {
            ExprKind::Int(_) => Some(TypeExpr::Int),
            ExprKind::Float(_) => Some(TypeExpr::Float),
            ExprKind::Bool(_) => Some(TypeExpr::Bool),
            ExprKind::Str(_) => Some(TypeExpr::Str),
            ExprKind::Var(n) => env.get(n).cloned(),
            ExprKind::StructInit { ty_name, .. } => Some(TypeExpr::Named(ty_name.clone(), Vec::new())),
            ExprKind::EnumVariant { enum_name, .. } => Some(TypeExpr::Named(enum_name.clone(), Vec::new())),
            ExprKind::ListLit(xs) => {
                xs.first().and_then(|x| infer_expr_t(x, env, struct_fields, fn_rets))
                    .map(|t| TypeExpr::Named("List".into(), vec![t]))
            }
            ExprKind::Field { target, field } => {
                if let Some(TypeExpr::Named(sn, _)) = infer_expr_t(target, env, struct_fields, fn_rets) {
                    struct_fields.get(&sn)?.get(field).cloned()
                } else { None }
            }
            ExprKind::Index { target, .. } => {
                if let Some(TypeExpr::Named(n, args)) = infer_expr_t(target, env, struct_fields, fn_rets) {
                    if n == "List" && !args.is_empty() { return Some(args[0].clone()); }
                }
                None
            }
            ExprKind::Call { callee, .. } => fn_rets.get(callee).cloned(),
            ExprKind::Unary { op: UnOp::Not, .. } => Some(TypeExpr::Bool),
            ExprKind::Unary { expr, .. } => infer_expr_t(expr, env, struct_fields, fn_rets),
            ExprKind::Binary { op, lhs, .. } => {
                match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => Some(TypeExpr::Bool),
                    _ => infer_expr_t(lhs, env, struct_fields, fn_rets),
                }
            }
            ExprKind::IfExpr { then_expr, .. } => infer_expr_t(then_expr, env, struct_fields, fn_rets),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mono_expr(
        e: &mut Expr,
        env: &HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &mut HashMap<String, TypeExpr>,
        templates: &HashMap<String, FnDecl>,
        instantiated: &mut HashSet<String>,
        new_fns: &mut Vec<FnDecl>,
    ) {
        match &mut e.kind {
            ExprKind::Call { callee, args } => {
                if matches!(callee.as_str(), "list_map" | "list_filter" | "list_reduce") {
                    let want = if callee == "list_reduce" { 3 } else { 2 };
                    if args.len() == want {
                        mono_expr(&mut args[0], env, struct_fields, fn_rets, templates, instantiated, new_fns);
                        if callee == "list_reduce" {
                            mono_expr(&mut args[1], env, struct_fields, fn_rets, templates, instantiated, new_fns);
                        }
                        let elem_ty = match infer_expr_t(&args[0], env, struct_fields, fn_rets) {
                            Some(TypeExpr::Named(ref n, ref targs)) if n == "List" && !targs.is_empty() => Some(targs[0].clone()),
                            _ => None,
                        };
                        let acc_ty = if callee == "list_reduce" {
                            infer_expr_t(&args[1], env, struct_fields, fn_rets)
                        } else {
                            None
                        };
                        let clo_idx = want - 1;
                        if let ExprKind::Closure { ref params, ref mut body } = args[clo_idx].kind {
                            let mut cenv = env.clone();
                            if callee == "list_reduce" && params.len() == 2 {
                                if let Some(at) = acc_ty { cenv.insert(params[0].clone(), at); }
                                if let Some(et) = elem_ty { cenv.insert(params[1].clone(), et); }
                            } else if params.len() == 1 {
                                if let Some(et) = elem_ty { cenv.insert(params[0].clone(), et); }
                            }
                            mono_expr(body, &cenv, struct_fields, fn_rets, templates, instantiated, new_fns);
                        }
                        return;
                    }
                }
                for a in args.iter_mut() {
                    mono_expr(a, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                }
                if let Some(tmpl) = templates.get(callee.as_str()) {
                    if args.len() == tmpl.params.len() {
                        let mut map: HashMap<String, TypeExpr> = HashMap::new();
                        for (p, a) in tmpl.params.iter().zip(args.iter()) {
                            if let Some(at) = infer_expr_t(a, env, struct_fields, fn_rets) {
                                unify_ty(&p.ty, &at, &tmpl.type_params, &mut map);
                            }
                        }
                        if tmpl.type_params.iter().all(|tp| map.contains_key(tp)) {
                            let suffix: Vec<String> = tmpl.type_params.iter().map(|tp| mangle_ty(&map[tp])).collect();
                            let mangled = format!("{}__{}", tmpl.name, suffix.join("__"));
                            if instantiated.insert(mangled.clone()) {
                                let mut inst = tmpl.clone();
                                inst.name = mangled.clone();
                                inst.type_params.clear();
                                for p in &mut inst.params { p.ty = subst_ty(&p.ty, &map); }
                                inst.ret_ty = subst_ty(&inst.ret_ty, &map);
                                subst_stmts(&mut inst.body, &map);
                                fn_rets.insert(mangled.clone(), inst.ret_ty.clone());
                                new_fns.push(inst);
                            }
                            *callee = mangled;
                        }
                    }
                }
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                mono_expr(receiver, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                for a in args.iter_mut() { mono_expr(a, env, struct_fields, fn_rets, templates, instantiated, new_fns); }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                mono_expr(lhs, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                mono_expr(rhs, env, struct_fields, fn_rets, templates, instantiated, new_fns);
            }
            ExprKind::Unary { expr, .. } => mono_expr(expr, env, struct_fields, fn_rets, templates, instantiated, new_fns),
            ExprKind::Field { target, .. } => mono_expr(target, env, struct_fields, fn_rets, templates, instantiated, new_fns),
            ExprKind::Index { target, index } => {
                mono_expr(target, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                mono_expr(index, env, struct_fields, fn_rets, templates, instantiated, new_fns);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fe) in fields { mono_expr(fe, env, struct_fields, fn_rets, templates, instantiated, new_fns); }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args { mono_expr(a, env, struct_fields, fn_rets, templates, instantiated, new_fns); }
            }
            ExprKind::ListLit(xs) => {
                for x in xs { mono_expr(x, env, struct_fields, fn_rets, templates, instantiated, new_fns); }
            }
            ExprKind::Try(inner) => mono_expr(inner, env, struct_fields, fn_rets, templates, instantiated, new_fns),
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                mono_expr(cond, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                mono_expr(then_expr, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                mono_expr(else_expr, env, struct_fields, fn_rets, templates, instantiated, new_fns);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mono_stmts(
        stmts: &mut [Stmt],
        env: &mut HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        enum_payloads_ast: &HashMap<(String, String), Vec<TypeExpr>>,
        fn_rets: &mut HashMap<String, TypeExpr>,
        templates: &HashMap<String, FnDecl>,
        instantiated: &mut HashSet<String>,
        new_fns: &mut Vec<FnDecl>,
    ) {
        for st in stmts.iter_mut() {
            match st {
                Stmt::Let { name, ty, value, .. } => {
                    mono_expr(value, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let inferred = ty.clone().or_else(|| infer_expr_t(value, env, struct_fields, fn_rets));
                    if let Some(t) = inferred { env.insert(name.clone(), t); }
                }
                Stmt::Assign { value, .. } | Stmt::FieldAssign { value, .. } => {
                    mono_expr(value, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::IndexAssign { index, value, .. } => {
                    mono_expr(index, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    mono_expr(value, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::Return { value: Some(v), .. } | Stmt::Fail { value: v, .. } | Stmt::ExprStmt { expr: v, .. } => {
                    mono_expr(v, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::If { cond, then_body, else_body, .. } => {
                    mono_expr(cond, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let mut te = env.clone();
                    mono_stmts(then_body, &mut te, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                    let mut ee = env.clone();
                    mono_stmts(else_body, &mut ee, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::While { cond, body, .. } => {
                    mono_expr(cond, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let mut be = env.clone();
                    mono_stmts(body, &mut be, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::ForRange { var, start, end, body, .. } => {
                    mono_expr(start, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    mono_expr(end, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let mut be = env.clone();
                    be.insert(var.clone(), TypeExpr::Int);
                    mono_stmts(body, &mut be, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::ForIn { var, iter, body, .. } => {
                    mono_expr(iter, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let mut be = env.clone();
                    if let Some(TypeExpr::Named(ref n, ref args)) = infer_expr_t(iter, env, struct_fields, fn_rets) {
                        if n == "List" && !args.is_empty() { be.insert(var.clone(), args[0].clone()); }
                    }
                    mono_stmts(body, &mut be, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    mono_expr(cond, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let mut ge = env.clone();
                    mono_stmts(std::slice::from_mut(else_stmt.as_mut()), &mut ge, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    mono_expr(scrutinee, env, struct_fields, fn_rets, templates, instantiated, new_fns);
                    let scr_ty = infer_expr_t(scrutinee, env, struct_fields, fn_rets);
                    for arm in arms {
                        let mut ae = env.clone();
                        if let MatchPattern::EnumVariant { enum_name, variant, bindings } = &arm.pattern {
                            if let Some(pts) = enum_payloads_ast.get(&(enum_name.clone(), variant.clone())) {
                                for (b, ty) in bindings.iter().zip(pts.iter()) {
                                    if b != "_" { ae.insert(b.clone(), ty.clone()); }
                                }
                            }
                        } else if let Some(TypeExpr::Named(ref n, ref targs)) = scr_ty {
                            match &arm.pattern {
                                MatchPattern::OptionSome(v) if n == "Option" && !targs.is_empty() && v != "_" => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultOk(v) if n == "Result" && !targs.is_empty() && v != "_" => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultErr(v) if n == "Result" && targs.len() >= 2 && v != "_" => {
                                    ae.insert(v.clone(), targs[1].clone());
                                }
                                _ => {}
                            }
                        }
                        mono_stmts(&mut arm.body, &mut ae, struct_fields, enum_payloads_ast, fn_rets, templates, instantiated, new_fns);
                    }
                }
            }
        }
    }

    let mut fn_rets: HashMap<String, TypeExpr> = HashMap::new();
    for f in &concrete { fn_rets.insert(f.name.clone(), f.ret_ty.clone()); }
    let mut instantiated: HashSet<String> = HashSet::new();

    for _pass in 0..8 {
        let mut new_fns: Vec<FnDecl> = Vec::new();
        for f in &mut concrete {
            let mut env = HashMap::new();
            for p in &f.params { env.insert(p.name.clone(), p.ty.clone()); }
            mono_stmts(&mut f.body, &mut env, &struct_fields, &enum_payloads_ast, &mut fn_rets, &templates, &mut instantiated, &mut new_fns);
        }
        for t in &mut module.tests {
            let mut env = HashMap::new();
            mono_stmts(&mut t.body, &mut env, &struct_fields, &enum_payloads_ast, &mut fn_rets, &templates, &mut instantiated, &mut new_fns);
        }
        if new_fns.is_empty() { break; }
        concrete.extend(new_fns);
    }
    module.functions = concrete;
}

pub fn erase_units(module: &mut Module) {
    let (mut unit_defs, _) = collect_unit_defs(module);
    for st in &module.structs { unit_defs.remove(&st.name); }
    for en in &module.enums { unit_defs.remove(&en.name); }
    for f in &module.functions { unit_defs.remove(&f.name); }
    if module.units.is_empty() && unit_defs.is_empty() {
        return;
    }
    fn rewrite_ty(ty: &mut TypeExpr, defs: &HashMap<String, UnitDef>) {
        match ty {
            TypeExpr::Named(n, args) => {
                if args.is_empty() && defs.contains_key(n) {
                    *ty = TypeExpr::Float;
                    return;
                }
                for a in args.iter_mut() {
                    rewrite_ty(a, defs);
                }
            }
            TypeExpr::Result(a, b) => {
                rewrite_ty(a, defs);
                rewrite_ty(b, defs);
            }
            _ => {}
        }
    }
    fn rewrite_expr(e: &mut Expr, defs: &HashMap<String, UnitDef>) {
        match &mut e.kind {
            ExprKind::Call { callee, args } => {
                for a in args.iter_mut() {
                    rewrite_expr(a, defs);
                }
                if (callee == "strip_unit" || callee == "deg_to_rad") && args.len() == 1 {
                    *e = args.remove(0);
                    return;
                }
                if let Some(ud) = defs.get(callee).copied() {
                    if args.len() == 1 {
                        let sp = e.span;
                        let mut arg = args.remove(0);
                        if let ExprKind::Int(i) = arg.kind {
                            arg.kind = ExprKind::Float(i as f64);
                        }
                        let f = ud.factor();
                        let off = ud.offset();
                        let mut res = if (f - 1.0).abs() > 0.0 {
                            Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Mul,
                                    lhs: Box::new(arg),
                                    rhs: Box::new(Expr { kind: ExprKind::Float(f), span: sp }),
                                },
                                span: sp,
                            }
                        } else {
                            arg
                        };
                        if off != 0.0 {
                            res = Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(res),
                                    rhs: Box::new(Expr { kind: ExprKind::Float(off), span: sp }),
                                },
                                span: sp,
                            };
                        }
                        *e = res;
                        return;
                    }
                }
            }
            ExprKind::Unary { expr: inner, .. } => rewrite_expr(inner, defs),
            ExprKind::Binary { lhs, rhs, .. } => {
                rewrite_expr(lhs, defs);
                rewrite_expr(rhs, defs);
            }
            ExprKind::Field { target, .. } => rewrite_expr(target, defs),
            ExprKind::Index { target, index } => {
                rewrite_expr(target, defs);
                rewrite_expr(index, defs);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                rewrite_expr(receiver, defs);
                for a in args.iter_mut() { rewrite_expr(a, defs); }
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fe) in fields.iter_mut() { rewrite_expr(fe, defs); }
            }
            ExprKind::EnumVariant { args, .. } | ExprKind::ListLit(args) => {
                for a in args.iter_mut() { rewrite_expr(a, defs); }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                rewrite_expr(cond, defs);
                rewrite_expr(then_expr, defs);
                rewrite_expr(else_expr, defs);
            }
            ExprKind::Closure { body, .. } => rewrite_expr(body, defs),
            ExprKind::Try(inner) => rewrite_expr(inner, defs),
            _ => {}
        }
    }
    fn rewrite_stmts(stmts: &mut [Stmt], defs: &HashMap<String, UnitDef>) {
        for st in stmts.iter_mut() {
            match st {
                Stmt::Let { ty, value, .. } => {
                    if let Some(t) = ty.as_mut() { rewrite_ty(t, defs); }
                    rewrite_expr(value, defs);
                }
                Stmt::Assign { value, .. } => rewrite_expr(value, defs),
                Stmt::FieldAssign { value, .. } => rewrite_expr(value, defs),
                Stmt::IndexAssign { index, value, .. } => {
                    rewrite_expr(index, defs);
                    rewrite_expr(value, defs);
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    rewrite_expr(cond, defs);
                    rewrite_stmts(then_body, defs);
                    rewrite_stmts(else_body, defs);
                }
                Stmt::While { cond, body, .. } => {
                    rewrite_expr(cond, defs);
                    rewrite_stmts(body, defs);
                }
                Stmt::ForRange { start, end, body, .. } => {
                    rewrite_expr(start, defs);
                    rewrite_expr(end, defs);
                    rewrite_stmts(body, defs);
                }
                Stmt::ForIn { iter, body, .. } => {
                    rewrite_expr(iter, defs);
                    rewrite_stmts(body, defs);
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    rewrite_expr(scrutinee, defs);
                    for arm in arms.iter_mut() { rewrite_stmts(&mut arm.body, defs); }
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    rewrite_expr(cond, defs);
                    rewrite_stmts(std::slice::from_mut(else_stmt.as_mut()), defs);
                }
                Stmt::Return { value: Some(e), .. } | Stmt::Fail { value: e, .. } | Stmt::ExprStmt { expr: e, .. } => {
                    rewrite_expr(e, defs);
                }
                _ => {}
            }
        }
    }
    for st in module.structs.iter_mut() {
        for fld in st.fields.iter_mut() { rewrite_ty(&mut fld.ty, &unit_defs); }
    }
    for en in module.enums.iter_mut() {
        for pts in en.variant_payloads.iter_mut() {
            for pt in pts.iter_mut() { rewrite_ty(pt, &unit_defs); }
        }
    }
    for f in module.functions.iter_mut() {
        let mut local_defs = unit_defs.clone();
        for tp in &f.type_params { local_defs.remove(tp); }
        for p in f.params.iter_mut() { rewrite_ty(&mut p.ty, &local_defs); }
        rewrite_ty(&mut f.ret_ty, &local_defs);
        for c in f.pre_conds.iter_mut() { rewrite_expr(c, &local_defs); }
        for c in f.post_conds.iter_mut() { rewrite_expr(c, &local_defs); }
        rewrite_stmts(&mut f.body, &local_defs);
    }
    for l in module.laws.iter_mut() {
        for p in l.params.iter_mut() { rewrite_ty(&mut p.ty, &unit_defs); }
        rewrite_stmts(&mut l.body, &unit_defs);
    }
    for t in module.tests.iter_mut() {
        rewrite_stmts(&mut t.body, &unit_defs);
    }
}

pub fn desugar_impls_and_methods(module: &mut Module) {
    let impls = std::mem::take(&mut module.impls);
    for imp in impls {
        for mut method in imp.methods {
            method.name = format!("{}__{}", imp.target, method.name);
            module.functions.push(method);
        }
    }
    erase_units(module);
    let mut struct_fields: HashMap<String, HashMap<String, TypeExpr>> = HashMap::new();
    for st in &module.structs {
        let mut fmap = HashMap::new();
        for fld in &st.fields { fmap.insert(fld.name.clone(), fld.ty.clone()); }
        struct_fields.insert(st.name.clone(), fmap);
    }
    let mut fn_rets: HashMap<String, TypeExpr> = HashMap::new();
    for f in &module.functions { fn_rets.insert(f.name.clone(), f.ret_ty.clone()); }
    let mut enum_payloads_ast: HashMap<(String, String), Vec<TypeExpr>> = HashMap::new();
    for e in &module.enums {
        for (vi, v) in e.variants.iter().enumerate() {
            if let Some(pts) = e.variant_payloads.get(vi) {
                enum_payloads_ast.insert((e.name.clone(), v.clone()), pts.clone());
            }
        }
    }

    fn infer_ty(
        e: &Expr,
        env: &HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
    ) -> Option<TypeExpr> {
        match &e.kind {
            ExprKind::Var(n) => env.get(n).cloned(),
            ExprKind::StructInit { ty_name, .. } => Some(TypeExpr::Named(ty_name.clone(), Vec::new())),
            ExprKind::EnumVariant { enum_name, .. } => Some(TypeExpr::Named(enum_name.clone(), Vec::new())),
            ExprKind::Field { target, field } => {
                let t = infer_ty(target, env, struct_fields, fn_rets)?;
                if let TypeExpr::Named(sn, _) = t { struct_fields.get(&sn)?.get(field).cloned() } else { None }
            }
            ExprKind::Index { target, .. } => {
                let t = infer_ty(target, env, struct_fields, fn_rets)?;
                if let TypeExpr::Named(ref n, ref args) = t {
                    if n == "List" && !args.is_empty() { return Some(args[0].clone()); }
                }
                None
            }
            ExprKind::Call { callee, .. } => fn_rets.get(callee).cloned(),
            ExprKind::MethodCall { receiver, method, .. } => {
                let rt = infer_ty(receiver, env, struct_fields, fn_rets)?;
                if let TypeExpr::Named(sn, _) = rt { fn_rets.get(&format!("{}__{}", sn, method)).cloned() } else { None }
            }
            ExprKind::Try(inner) => {
                let t = infer_ty(inner, env, struct_fields, fn_rets)?;
                if let TypeExpr::Named(ref n, ref args) = t {
                    if (n == "Result" || n == "Option") && !args.is_empty() { return Some(args[0].clone()); }
                }
                None
            }
            ExprKind::IfExpr { then_expr, .. } => infer_ty(then_expr, env, struct_fields, fn_rets),

            ExprKind::Unary { op, expr } => match op {
                UnOp::Not => Some(TypeExpr::Bool),
                UnOp::Neg | UnOp::BitNot => infer_ty(expr, env, struct_fields, fn_rets),
            },
            ExprKind::Binary { op, lhs, .. } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(TypeExpr::Bool)
                }
                _ => infer_ty(lhs, env, struct_fields, fn_rets),
            },
            ExprKind::ListLit(elems) => {
                if let Some(first) = elems.first() {
                    infer_ty(first, env, struct_fields, fn_rets)
                        .map(|et| TypeExpr::Named("List".into(), vec![et]))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn subst_var_expr(e: &mut Expr, repl: &HashMap<String, String>) {
        match &mut e.kind {
            ExprKind::Var(n) => {
                if let Some(r) = repl.get(n) {
                    *n = r.clone();
                }
            }
            ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => subst_var_expr(expr, repl),
            ExprKind::Binary { lhs, rhs, .. } => {
                subst_var_expr(lhs, repl);
                subst_var_expr(rhs, repl);
            }
            ExprKind::Call { args, .. } | ExprKind::EnumVariant { args, .. } | ExprKind::ListLit(args) => {
                for a in args { subst_var_expr(a, repl); }
            }
            ExprKind::Field { target, .. } => subst_var_expr(target, repl),
            ExprKind::MethodCall { receiver, args, .. } => {
                subst_var_expr(receiver, repl);
                for a in args { subst_var_expr(a, repl); }
            }
            ExprKind::Index { target, index } => {
                subst_var_expr(target, repl);
                subst_var_expr(index, repl);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fe) in fields { subst_var_expr(fe, repl); }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                subst_var_expr(cond, repl);
                subst_var_expr(then_expr, repl);
                subst_var_expr(else_expr, repl);
            }
            ExprKind::Closure { params, body } => {
                let mut inner = repl.clone();
                for p in params.iter() { inner.remove(p); }
                subst_var_expr(body, &inner);
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
        }
    }

    fn desugar_hof_expr(
        e: &mut Expr,
        hoist: &mut Vec<Stmt>,
        env: &mut HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
        counter: &mut usize,
    ) {
        let sp = e.span;
        match &mut e.kind {
            ExprKind::Call { callee, args } if matches!(callee.as_str(), "list_map" | "list_filter" | "list_reduce") => {
                let kind = callee.clone();
                let want = if kind == "list_reduce" { 3 } else { 2 };
                if args.len() != want { return; }
                desugar_hof_expr(&mut args[0], hoist, env, struct_fields, fn_rets, counter);
                if kind == "list_reduce" {
                    desugar_hof_expr(&mut args[1], hoist, env, struct_fields, fn_rets, counter);
                }
                let elem_ty = match infer_ty(&args[0], env, struct_fields, fn_rets) {
                    Some(TypeExpr::Named(ref n, ref targs)) if n == "List" && !targs.is_empty() => targs[0].clone(),
                    _ => TypeExpr::Int,
                };
                let clo_idx = want - 1;
                let (params, mut body_expr) = match &args[clo_idx].kind {
                    ExprKind::Closure { params, body } => (params.clone(), (**body).clone()),
                    _ => return,
                };
                let id = *counter;
                *counter += 1;
                let acc_name = format!("__hof_{}", id);
                let it_name = format!("__hof_it_{}", id);
                let xs_expr = args[0].clone();
                let mut body_hoist = Vec::new();
                if kind == "list_reduce" {
                    if params.len() != 2 { return; }
                    let init_expr = args[1].clone();
                    let acc_ty = infer_ty(&init_expr, env, struct_fields, fn_rets).unwrap_or(TypeExpr::Int);
                    let mut repl = HashMap::new();
                    repl.insert(params[0].clone(), acc_name.clone());
                    repl.insert(params[1].clone(), it_name.clone());
                    subst_var_expr(&mut body_expr, &repl);
                    let mut benv = env.clone();
                    benv.insert(acc_name.clone(), acc_ty.clone());
                    benv.insert(it_name.clone(), elem_ty.clone());
                    desugar_hof_expr(&mut body_expr, &mut body_hoist, &mut benv, struct_fields, fn_rets, counter);
                    hoist.push(Stmt::Let {
                        name: acc_name.clone(),
                        ownership: Ownership::Mut,
                        ty: Some(acc_ty.clone()),
                        value: init_expr,
                        span: sp,
                    });
                    body_hoist.push(Stmt::Assign {
                        name: acc_name.clone(),
                        value: body_expr,
                        span: sp,
                    });
                    hoist.push(Stmt::ForIn {
                        var: it_name,
                        iter: xs_expr,
                        body: body_hoist,
                        span: sp,
                    });
                    env.insert(acc_name.clone(), acc_ty);
                    e.kind = ExprKind::Var(acc_name);
                    return;
                }
                if params.len() != 1 { return; }
                let mut repl = HashMap::new();
                repl.insert(params[0].clone(), it_name.clone());
                subst_var_expr(&mut body_expr, &repl);
                let mut benv = env.clone();
                benv.insert(it_name.clone(), elem_ty.clone());
                desugar_hof_expr(&mut body_expr, &mut body_hoist, &mut benv, struct_fields, fn_rets, counter);
                let out_elem_ty = if kind == "list_filter" {
                    elem_ty.clone()
                } else {
                    infer_ty(&body_expr, &benv, struct_fields, fn_rets).unwrap_or(elem_ty.clone())
                };
                let out_list_ty = TypeExpr::Named("List".into(), vec![out_elem_ty]);
                hoist.push(Stmt::Let {
                    name: acc_name.clone(),
                    ownership: Ownership::Mut,
                    ty: Some(out_list_ty.clone()),
                    value: Expr { kind: ExprKind::ListLit(Vec::new()), span: sp },
                    span: sp,
                });
                let push_stmt = Stmt::Assign {
                    name: acc_name.clone(),
                    value: Expr {
                        kind: ExprKind::Call {
                            callee: "list_push".into(),
                            args: vec![
                                Expr { kind: ExprKind::Var(acc_name.clone()), span: sp },
                                if kind == "list_filter" {
                                    Expr { kind: ExprKind::Var(it_name.clone()), span: sp }
                                } else {
                                    body_expr.clone()
                                },
                            ],
                        },
                        span: sp,
                    },
                    span: sp,
                };
                if kind == "list_filter" {
                    body_hoist.push(Stmt::If {
                        cond: body_expr,
                        then_body: vec![push_stmt],
                        else_body: Vec::new(),
                        span: sp,
                    });
                } else {
                    body_hoist.push(push_stmt);
                }
                hoist.push(Stmt::ForIn {
                    var: it_name,
                    iter: xs_expr,
                    body: body_hoist,
                    span: sp,
                });
                env.insert(acc_name.clone(), out_list_ty);
                e.kind = ExprKind::Var(acc_name);
            }
            ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => {
                desugar_hof_expr(expr, hoist, env, struct_fields, fn_rets, counter);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                desugar_hof_expr(lhs, hoist, env, struct_fields, fn_rets, counter);
                desugar_hof_expr(rhs, hoist, env, struct_fields, fn_rets, counter);
            }
            ExprKind::Call { args, .. } | ExprKind::EnumVariant { args, .. } | ExprKind::ListLit(args) => {
                for a in args { desugar_hof_expr(a, hoist, env, struct_fields, fn_rets, counter); }
            }
            ExprKind::Field { target, .. } => {
                desugar_hof_expr(target, hoist, env, struct_fields, fn_rets, counter);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                desugar_hof_expr(receiver, hoist, env, struct_fields, fn_rets, counter);
                for a in args { desugar_hof_expr(a, hoist, env, struct_fields, fn_rets, counter); }
            }
            ExprKind::Index { target, index } => {
                desugar_hof_expr(target, hoist, env, struct_fields, fn_rets, counter);
                desugar_hof_expr(index, hoist, env, struct_fields, fn_rets, counter);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fe) in fields { desugar_hof_expr(fe, hoist, env, struct_fields, fn_rets, counter); }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                desugar_hof_expr(cond, hoist, env, struct_fields, fn_rets, counter);
                desugar_hof_expr(then_expr, hoist, env, struct_fields, fn_rets, counter);
                desugar_hof_expr(else_expr, hoist, env, struct_fields, fn_rets, counter);
            }
            ExprKind::Closure { .. }
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Var(_) => {}
        }
    }

    fn desugar_hof_stmts(
        stmts: &mut Vec<Stmt>,
        env: &mut HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
        enum_payloads_ast: &HashMap<(String, String), Vec<TypeExpr>>,
        counter: &mut usize,
    ) {
        let old = std::mem::take(stmts);
        let mut out = Vec::with_capacity(old.len());
        for mut s in old {
            let mut hoist = Vec::new();
            match &mut s {
                Stmt::Let { name, ty, value, .. } => {
                    desugar_hof_expr(value, &mut hoist, env, struct_fields, fn_rets, counter);
                    let t = ty.clone().or_else(|| infer_ty(value, env, struct_fields, fn_rets));
                    if let Some(t) = t { env.insert(name.clone(), t); }
                }
                Stmt::Assign { value, .. }
                | Stmt::FieldAssign { value, .. }
                | Stmt::Return { value: Some(value), .. }
                | Stmt::Fail { value, .. }
                | Stmt::ExprStmt { expr: value, .. } => {
                    desugar_hof_expr(value, &mut hoist, env, struct_fields, fn_rets, counter);
                }
                Stmt::IndexAssign { index, value, .. } => {
                    desugar_hof_expr(index, &mut hoist, env, struct_fields, fn_rets, counter);
                    desugar_hof_expr(value, &mut hoist, env, struct_fields, fn_rets, counter);
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::If { cond, then_body, else_body, .. } => {
                    desugar_hof_expr(cond, &mut hoist, env, struct_fields, fn_rets, counter);
                    let mut te = env.clone();
                    desugar_hof_stmts(then_body, &mut te, struct_fields, fn_rets, enum_payloads_ast, counter);
                    let mut ee = env.clone();
                    desugar_hof_stmts(else_body, &mut ee, struct_fields, fn_rets, enum_payloads_ast, counter);
                }
                Stmt::While { body, .. } => {
                    let mut be = env.clone();
                    desugar_hof_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast, counter);
                }
                Stmt::ForRange { var, start, end, body, .. } => {
                    desugar_hof_expr(start, &mut hoist, env, struct_fields, fn_rets, counter);
                    desugar_hof_expr(end, &mut hoist, env, struct_fields, fn_rets, counter);
                    let mut be = env.clone();
                    be.insert(var.clone(), TypeExpr::Int);
                    desugar_hof_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast, counter);
                }
                Stmt::ForIn { var, iter, body, .. } => {
                    desugar_hof_expr(iter, &mut hoist, env, struct_fields, fn_rets, counter);
                    let mut be = env.clone();
                    if let Some(TypeExpr::Named(ref n, ref args)) = infer_ty(iter, env, struct_fields, fn_rets) {
                        if n == "List" && !args.is_empty() { be.insert(var.clone(), args[0].clone()); }
                    }
                    desugar_hof_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast, counter);
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    desugar_hof_expr(cond, &mut hoist, env, struct_fields, fn_rets, counter);
                    let mut ge = env.clone();
                    let mut tmp = vec![(**else_stmt).clone()];
                    desugar_hof_stmts(&mut tmp, &mut ge, struct_fields, fn_rets, enum_payloads_ast, counter);
                    if tmp.len() == 1 { **else_stmt = tmp.remove(0); }
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    desugar_hof_expr(scrutinee, &mut hoist, env, struct_fields, fn_rets, counter);
                    let scr_ty = infer_ty(scrutinee, env, struct_fields, fn_rets);
                    for arm in arms {
                        let mut ae = env.clone();
                        if let MatchPattern::EnumVariant { enum_name, variant, bindings } = &arm.pattern {
                            if let Some(pts) = enum_payloads_ast.get(&(enum_name.clone(), variant.clone())) {
                                for (b, ty) in bindings.iter().zip(pts.iter()) {
                                    if b != "_" { ae.insert(b.clone(), ty.clone()); }
                                }
                            }
                        } else if let Some(TypeExpr::Named(ref n, ref targs)) = scr_ty {
                            match &arm.pattern {
                                MatchPattern::OptionSome(v) if n == "Option" && !targs.is_empty() && v != "_" => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultOk(v) if n == "Result" && !targs.is_empty() && v != "_" => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultErr(v) if n == "Result" && targs.len() >= 2 && v != "_" => {
                                    ae.insert(v.clone(), targs[1].clone());
                                }
                                _ => {}
                            }
                        }
                        desugar_hof_stmts(&mut arm.body, &mut ae, struct_fields, fn_rets, enum_payloads_ast, counter);
                    }
                }
            }
            out.extend(hoist);
            out.push(s);
        }
        *stmts = out;
    }

    fn rewrite_expr(
        e: &mut Expr,
        env: &HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
    ) {
        match &mut e.kind {
            ExprKind::MethodCall { receiver, method, args } => {
                rewrite_expr(receiver, env, struct_fields, fn_rets);
                for a in args.iter_mut() { rewrite_expr(a, env, struct_fields, fn_rets); }
                let ty_name = match infer_ty(receiver, env, struct_fields, fn_rets) {
                    Some(TypeExpr::Named(sn, _)) => sn,
                    _ => return,
                };
                let callee = format!("{}__{}", ty_name, method);
                let recv = std::mem::replace(receiver.as_mut(), Expr { kind: ExprKind::Int(0), span: e.span });
                let mut new_args = Vec::with_capacity(args.len() + 1);
                new_args.push(recv);
                new_args.append(args);
                e.kind = ExprKind::Call { callee, args: new_args };
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                rewrite_expr(lhs, env, struct_fields, fn_rets);
                rewrite_expr(rhs, env, struct_fields, fn_rets);
            }
            ExprKind::Unary { expr, .. } => rewrite_expr(expr, env, struct_fields, fn_rets),
            ExprKind::Call { args, .. } => { for a in args { rewrite_expr(a, env, struct_fields, fn_rets); } }
            ExprKind::Field { target, .. } => rewrite_expr(target, env, struct_fields, fn_rets),
            ExprKind::Index { target, index } => {
                rewrite_expr(target, env, struct_fields, fn_rets);
                rewrite_expr(index, env, struct_fields, fn_rets);
            }
            ExprKind::StructInit { fields, .. } => { for (_, fe) in fields { rewrite_expr(fe, env, struct_fields, fn_rets); } }
            ExprKind::EnumVariant { args, .. } => { for a in args { rewrite_expr(a, env, struct_fields, fn_rets); } }
            ExprKind::ListLit(xs) => { for x in xs { rewrite_expr(x, env, struct_fields, fn_rets); } }
            ExprKind::Try(inner) => rewrite_expr(inner, env, struct_fields, fn_rets),
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                rewrite_expr(cond, env, struct_fields, fn_rets);
                rewrite_expr(then_expr, env, struct_fields, fn_rets);
                rewrite_expr(else_expr, env, struct_fields, fn_rets);
            }
            _ => {}
        }
    }

    fn rewrite_stmts(
        stmts: &mut [Stmt],
        env: &mut HashMap<String, TypeExpr>,
        struct_fields: &HashMap<String, HashMap<String, TypeExpr>>,
        fn_rets: &HashMap<String, TypeExpr>,
        enum_payloads_ast: &HashMap<(String, String), Vec<TypeExpr>>,
    ) {
        for st in stmts.iter_mut() {
            match st {
                Stmt::Let { name, ty, value, .. } => {
                    rewrite_expr(value, env, struct_fields, fn_rets);
                    let inferred = ty.clone().or_else(|| infer_ty(value, env, struct_fields, fn_rets));
                    if let Some(t) = inferred { env.insert(name.clone(), t); }
                }
                Stmt::Assign { value, .. } | Stmt::FieldAssign { value, .. } => rewrite_expr(value, env, struct_fields, fn_rets),
                Stmt::IndexAssign { index, value, .. } => {
                    rewrite_expr(index, env, struct_fields, fn_rets);
                    rewrite_expr(value, env, struct_fields, fn_rets);
                }
                Stmt::Return { value: Some(v), .. } | Stmt::Fail { value: v, .. } | Stmt::ExprStmt { expr: v, .. } => {
                    rewrite_expr(v, env, struct_fields, fn_rets);
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::If { cond, then_body, else_body, .. } => {
                    rewrite_expr(cond, env, struct_fields, fn_rets);
                    let mut te = env.clone(); rewrite_stmts(then_body, &mut te, struct_fields, fn_rets, enum_payloads_ast);
                    let mut ee = env.clone(); rewrite_stmts(else_body, &mut ee, struct_fields, fn_rets, enum_payloads_ast);
                }
                Stmt::While { cond, body, .. } => {
                    rewrite_expr(cond, env, struct_fields, fn_rets);
                    let mut be = env.clone(); rewrite_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast);
                }
                Stmt::ForRange { var, start, end, body, .. } => {
                    rewrite_expr(start, env, struct_fields, fn_rets);
                    rewrite_expr(end, env, struct_fields, fn_rets);
                    let mut be = env.clone(); be.insert(var.clone(), TypeExpr::Int);
                    rewrite_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast);
                }
                Stmt::ForIn { var, iter, body, .. } => {
                    rewrite_expr(iter, env, struct_fields, fn_rets);
                    let mut be = env.clone();
                    if let Some(TypeExpr::Named(ref n, ref args)) = infer_ty(iter, env, struct_fields, fn_rets) {
                        if n == "List" && !args.is_empty() { be.insert(var.clone(), args[0].clone()); }
                    }
                    rewrite_stmts(body, &mut be, struct_fields, fn_rets, enum_payloads_ast);
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    rewrite_expr(cond, env, struct_fields, fn_rets);
                    let mut ge = env.clone();
                    rewrite_stmts(std::slice::from_mut(else_stmt.as_mut()), &mut ge, struct_fields, fn_rets, enum_payloads_ast);
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    rewrite_expr(scrutinee, env, struct_fields, fn_rets);
                    let scr_ty = infer_ty(scrutinee, env, struct_fields, fn_rets);
                    for arm in arms {
                        let mut ae = env.clone();
                        if let MatchPattern::EnumVariant { enum_name, variant, bindings } = &arm.pattern {
                            if let Some(pts) = enum_payloads_ast.get(&(enum_name.clone(), variant.clone())) {
                                for (b, ty) in bindings.iter().zip(pts.iter()) {
                                    if b != "_" {
                                        ae.insert(b.clone(), ty.clone());
                                    }
                                }
                            }
                        } else if let Some(TypeExpr::Named(ref n, ref targs)) = scr_ty {
                            match &arm.pattern {
                                MatchPattern::OptionSome(v) if n == "Option" && !targs.is_empty() => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultOk(v) if n == "Result" && !targs.is_empty() => {
                                    ae.insert(v.clone(), targs[0].clone());
                                }
                                MatchPattern::ResultErr(v) if n == "Result" && targs.len() >= 2 => {
                                    ae.insert(v.clone(), targs[1].clone());
                                }
                                _ => {}
                            }
                        }
                        rewrite_stmts(&mut arm.body, &mut ae, struct_fields, fn_rets, enum_payloads_ast);
                    }
                }
            }
        }
    }

    monomorphize_generics(module);
    for f in &module.functions {
        fn_rets.insert(f.name.clone(), f.ret_ty.clone());
    }
    let mut hof_counter: usize = 0;
    for f in &mut module.functions {
        let mut hof_env = HashMap::new();
        for p in &f.params { hof_env.insert(p.name.clone(), p.ty.clone()); }
        desugar_hof_stmts(&mut f.body, &mut hof_env, &struct_fields, &fn_rets, &enum_payloads_ast, &mut hof_counter);
        let mut env = HashMap::new();
        for p in &f.params { env.insert(p.name.clone(), p.ty.clone()); }
        for c in &mut f.pre_conds { rewrite_expr(c, &env, &struct_fields, &fn_rets); }
        for c in &mut f.post_conds { rewrite_expr(c, &env, &struct_fields, &fn_rets); }
        rewrite_stmts(&mut f.body, &mut env, &struct_fields, &fn_rets, &enum_payloads_ast);
    }
    for t in &mut module.tests {
        let mut hof_env = HashMap::new();
        desugar_hof_stmts(&mut t.body, &mut hof_env, &struct_fields, &fn_rets, &enum_payloads_ast, &mut hof_counter);
        let mut env = HashMap::new();
        rewrite_stmts(&mut t.body, &mut env, &struct_fields, &fn_rets, &enum_payloads_ast);
    }
    monomorphize_generics(module);
}

pub fn check_with_speculative_patches(src: &str) -> (Module, CheckResult, Vec<String>) {
    let (toks, lerrs) = vexil_lexer::tokenize(src);
    let mut pre_errors: Vec<String> = lerrs.iter().map(|e| format!("lex L{}:{}: {}", e.span.line, e.span.col, e.message)).collect();
    let (mut module, perrs) = vexil_parser::parse(&toks);
    for e in &perrs {
        pre_errors.push(format!("parse L{}:{}: {}", e.span.line, e.span.col, e.message));
    }
    let mut res = check_module(&module);
    if !pre_errors.is_empty() {
        return (module, res, pre_errors);
    }

    // Collect known variable names & callable (user fn + builtin) names for Levenshtein typo speculation
    fn collect_stmt_bindings(stmts: &[Stmt], out: &mut Vec<String>) {
        for st in stmts {
            match st {
                Stmt::Let { name, .. } => out.push(name.clone()),
                Stmt::ForRange { var, body, .. } | Stmt::ForIn { var, body, .. } => {
                    out.push(var.clone());
                    collect_stmt_bindings(body, out);
                }
                Stmt::If { then_body, else_body, .. } => {
                    collect_stmt_bindings(then_body, out);
                    collect_stmt_bindings(else_body, out);
                }
                Stmt::While { body, .. } => collect_stmt_bindings(body, out),
                Stmt::Guard { else_stmt, .. } => {
                    collect_stmt_bindings(std::slice::from_ref(else_stmt.as_ref()), out);
                }
                Stmt::Match { arms, .. } => {
                    for arm in arms {
                        match &arm.pattern {
                            MatchPattern::OptionSome(v)
                            | MatchPattern::ResultOk(v)
                            | MatchPattern::ResultErr(v)
                                if v != "_" =>
                            {
                                out.push(v.clone());
                            }
                            _ => {}
                        }
                        collect_stmt_bindings(&arm.body, out);
                    }
                }
                _ => {}
            }
        }
    }

    let mut known_var_names: Vec<String> = Vec::new();
    for f in &module.functions {
        for p in &f.params { known_var_names.push(p.name.clone()); }
        collect_stmt_bindings(&f.body, &mut known_var_names);
    }
    for t in &module.tests {
        collect_stmt_bindings(&t.body, &mut known_var_names);
    }
    known_var_names.sort();
    known_var_names.dedup();

    let mut known_fn_names: Vec<String> = module.functions.iter().map(|f| f.name.clone()).collect();
    for b in builtin_fn_sigs().into_keys() {
        known_fn_names.push(b);
    }
    for b in POLYMORPHIC_BUILTINS {
        known_fn_names.push((*b).to_string());
    }
    known_fn_names.sort();
    known_fn_names.dedup();

    let orig_count = res.diagnostics.len();
    let mut emitted_effect_patches: HashSet<(usize, usize, String)> = HashSet::new();
    for d in &mut res.diagnostics {
        // 1z. Common foreign type-name auto-fix (VXL-T001: f64/i32/etc. -> float/int/...)
        if d.code == "VXL-T001" && d.message.contains("unknown type `") {
            if let Some(bad) = d.message.split('`').nth(1) {
                let alias = match bad {
                    "f64" | "f32" | "double" | "float64" | "float32" => Some("float"),
                    "i64" | "i32" | "i16" | "i8" | "isize" | "int64" | "int32" => Some("int"),
                    "u64" | "u32" | "u16" | "u8" | "usize" | "uint64" | "uint32" => Some("uint"),
                    "String" | "string" | "&str" => Some("str"),
                    "boolean" => Some("bool"),
                    _ => None,
                };
                if let Some(cand) = alias {
                    if safe_slice(src, d.span.start, d.span.end) == Some(bad) {
                        if try_speculative_patch(src, d.span.start, d.span.end, cand, orig_count) {
                            d.patches.push(VerifiedPatch {
                                description: format!("replace `{}` with Vexil type `{}`", bad, cand),
                                start: d.span.start,
                                end: d.span.end,
                                replacement: cand.to_string(),
                                verified_resolves_error: true,
                            });
                        }
                    } else if let Some(slice) = safe_slice(src, d.span.start, d.span.end.min(src.len())) {
                        if let Some(rel) = slice.find(bad) {
                            let ps = d.span.start + rel;
                            let pe = ps + bad.len();
                            if try_speculative_patch(src, ps, pe, cand, orig_count) {
                                d.patches.push(VerifiedPatch {
                                    description: format!("replace `{}` with Vexil type `{}`", bad, cand),
                                    start: ps,
                                    end: pe,
                                    replacement: cand.to_string(),
                                    verified_resolves_error: true,
                                });
                            }
                        }
                    }
                }
            }
        }
        // 1a. Variable typo speculation (VXL-N001)
        if d.code == "VXL-N001" {
            if let Some(bad) = safe_slice(src, d.span.start, d.span.end.min(src.len())) {
                let mut cands: Vec<(usize, &String)> = known_var_names.iter()
                    .map(|k| (levenshtein(bad, k), k))
                    .filter(|(dist, _)| *dist > 0 && *dist <= 2)
                    .collect();
                cands.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                for (_, cand) in cands.into_iter().take(5) {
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
        }
        // 1b. Callee typo speculation (VXL-N002): replace ONLY the callee identifier span
        if d.code == "VXL-N002" {
            if let Some(bad) = d.message.split('`').nth(1) {
                let callee_start = d.span.start;
                let callee_end = callee_start.saturating_add(bad.len());
                if safe_slice(src, callee_start, callee_end) == Some(bad) {
                    let mut cands: Vec<(usize, &String)> = known_fn_names.iter()
                        .map(|k| (levenshtein(bad, k), k))
                        .filter(|(dist, _)| *dist > 0 && *dist <= 2)
                        .collect();
                    cands.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                    for (_, cand) in cands.into_iter().take(5) {
                        if try_speculative_patch(src, callee_start, callee_end, cand, orig_count) {
                            d.patches.push(VerifiedPatch {
                                description: format!("replace `{}` with `{}`", bad, cand),
                                start: callee_start,
                                end: callee_end,
                                replacement: cand.clone(),
                                verified_resolves_error: true,
                            });
                            break;
                        }
                    }
                }
            }
        }
        // 2. Immutability fix (`let x` -> `mut x`)
        if d.code == "VXL-O001" {
            if let Some(prefix) = safe_slice(src, 0, d.span.start) {
                let target_var = d.message
                    .split('`')
                    .nth(1)
                    .map(|v| format!("let {}", v));
                let pos_opt = target_var
                    .as_deref()
                    .and_then(|needle| prefix.rfind(needle))
                    .or_else(|| prefix.rfind("let "));
                if let Some(pos) = pos_opt {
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
        }
        // 3. Missing `?` unwrap on Result mismatch (VXL-T008 / VXL-T005)
        if d.code == "VXL-T008" || d.code == "VXL-T005" {
            let mut insert_positions = Vec::new();
            if d.code == "VXL-T005"
                && d.span.end > 0
                && src.as_bytes().get(d.span.end - 1) == Some(&b';')
            {
                insert_positions.push(d.span.end - 1);
            }
            insert_positions.push(d.span.end);
            for ins in insert_positions {
                if try_speculative_patch(src, ins, ins, "?", orig_count) {
                    d.patches.push(VerifiedPatch {
                        description: "propagate Result with `?`".into(),
                        start: ins,
                        end: ins,
                        replacement: "?".into(),
                        verified_resolves_error: true,
                    });
                    break;
                }
            }
        }
        // 4. Missing effect annotation `@[eff]` (VXL-E001 / VXL-C001)
        if (d.code == "VXL-E001" || d.code == "VXL-C001") && !d.message.contains("contract (`pre`/`post`)") {
            if let Some(aidx) = d.message.find("@[") {
                let rest = &d.message[aidx + 2..];
                if let Some(bidx) = rest.find(']') {
                    let eff_name = &rest[..bidx];
                    if let Some(f) = module.functions.iter().find(|f| d.span.start >= f.span.start && d.span.end <= f.span.end) {
                        let hdr_end = find_fn_body_brace_offset(&toks, f.span).unwrap_or(f.span.start);
                        if let Some(hdr) = safe_slice(src, f.span.start, hdr_end) {
                            let candidate = if let Some(existing_at) = hdr.find("@[") {
                                if let Some(close_br) = hdr[existing_at..].find(']') {
                                    let inside = hdr[existing_at + 2..existing_at + close_br].trim();
                                    if inside.is_empty() {
                                        let pos = f.span.start + existing_at + 2;
                                        Some((pos, f.span.start + existing_at + close_br, eff_name.to_string()))
                                    } else if inside == "pure" {
                                        let ps = f.span.start + existing_at + 2;
                                        let pe = f.span.start + existing_at + close_br;
                                        Some((ps, pe, eff_name.to_string()))
                                    } else {
                                        let pos = f.span.start + existing_at + close_br;
                                        Some((pos, pos, format!(", {}", eff_name)))
                                    }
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
    }

    if res.diagnostics.is_empty() && pre_errors.is_empty() {
        desugar_impls_and_methods(&mut module);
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
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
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
        let lo = l_idx.saturating_sub(1).min(lines.len());
        let hi = (l_idx + 2).min(lines.len()).max(lo);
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

    #[test]
    fn v10_new_float_and_stderr_builtins_check_ok_and_enforce_io() {
        let ok_src = r#"
            fn demo(n: int) @[io] -> str {
                let f: float = int_to_float(n);
                let i: int = float_to_int(f + 1.5);
                let s: str = float_to_str(int_to_float(i));
                eprint(s);
                eprintln(s);
                return s;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok_src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad_src = r#"
            fn pure_err() -> void {
                eprintln("boom");
                eprint("err");
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad_src);
        assert!(pre2.is_empty());
        let io_errs = res2.diagnostics.iter().filter(|d| d.code == "VXL-E001" && d.message.contains("@[io]")).count();
        assert_eq!(io_errs, 2, "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn duplicate_fn_different_arity_emits_vxl_n005_no_panic() {
        let src = r#"
            fn foo() -> int { return 1; }
            fn foo(a: int, b: int) -> int { return a + b; }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-N005"), "diags: {:?}", res.diagnostics);
    }

    #[test]
    fn missing_return_path_emits_vxl_t021_and_exhaustive_branches_pass() {
        let bad = r#"
            fn empty() -> int {}
            fn partial(b: bool) -> int {
                if b { return 1; }
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(bad);
        assert!(pre.is_empty());
        let t021 = res.diagnostics.iter().filter(|d| d.code == "VXL-T021").count();
        assert_eq!(t021, 2, "diags: {:?}", res.diagnostics);

        let good = r#"
            enum Dir { Up, Down }
            fn complete_if(b: bool) -> int {
                if b { return 1; } else { return 2; }
            }
            fn complete_match(d: Dir) -> int {
                match d {
                    Dir::Up => { return 1; }
                    Dir::Down => { return -1; }
                }
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(good);
        assert!(pre2.is_empty());
        assert!(res2.diagnostics.is_empty(), "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn struct_init_missing_duplicate_and_polymorphic_fields() {
        let src = r#"
            type Box { item: Option[int]; tags: List[str]; }
            fn ok_box() -> Box {
                return new Box { item: None, tags: [] };
            }
            fn bad_box() -> Box {
                return new Box { item: Some(1), item: Some(2) };
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T015" && d.message.contains("duplicate field")));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T015" && d.message.contains("missing field")));
        assert_eq!(res.diagnostics.len(), 2, "diags: {:?}", res.diagnostics);
    }

    #[test]
    fn recursive_value_struct_cycle_emits_vxl_t022() {
        let src = r#"
            type A { b: B; }
            type B { a: A; }
            type Tree { children: List[Tree]; }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        let t022: Vec<&Diagnostic> = res.diagnostics.iter().filter(|d| d.code == "VXL-T022").collect();
        assert_eq!(t022.len(), 2, "expected cycle errors on A and B only, got: {:?}", res.diagnostics);
    }

    #[test]
    fn empty_list_and_polymorphic_list_unification_and_uint_literals() {
        let src = r#"
            fn demo() -> int {
                mut xs: List[str] = ["a"];
                xs = [];
                let opts: List[Option[int]] = [None, Some(1)];
                let ress: List[Result[int, str]] = [Ok(1), Err("e")];
                let nested: Option[int] = unwrap_or(Some(None), Some(7));
                let u: uint = 42;
                assert(u >= u);
                assert(len(xs) == 0);
                assert(len(opts) == 2);
                assert(len(ress) == 2);
                return unwrap_or(nested, 0);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);
    }

    #[test]
    fn float_mod_and_non_ordered_comparisons_rejected() {
        let src = r#"
            enum Color { Red, Blue }
            fn bad() -> bool {
                let m = 1.5 % 0.5;
                let a = true < false;
                let b = "a" < "b";
                let c = Color::Red < Color::Blue;
                let ok = 1.5 < 2.5;
                return ok and a and b and c and (m == 0.0);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T008"), "diags: {:?}", res.diagnostics);
        let t009 = res.diagnostics.iter().filter(|d| d.code == "VXL-T009").count();
        assert_eq!(t009, 3, "expected 3 VXL-T009 errors, got: {:?}", res.diagnostics);
    }

    #[test]
    fn match_unreachable_arm_and_duplicate_wildcard() {
        let src = r#"
            enum Color { Red, Blue }
            fn f(c: Color) -> int {
                match c {
                    _ => { return 1; }
                    Color::Red => { return 2; }
                    _ => { return 3; }
                }
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-M005"), "diags: {:?}", res.diagnostics);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-M004"), "diags: {:?}", res.diagnostics);
    }

    #[test]
    fn control_flow_ownership_and_task_join_soundness() {
        // 1. Task joined in both branches of if/else is valid
        let ok = r#"
            fn worker(x: int) -> int { return x + 1; }
            fn joined_both(b: bool, n: int) @[async] -> int {
                let t: Task[int] = spawn_task(worker, n);
                if b {
                    return join_task(t);
                } else {
                    return join_task(t) + 1;
                }
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty());
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        // 2. Inner-block unjoined task, discarded task, and move across if/while are caught
        let bad = r#"
            fn worker(x: int) -> int { return x; }
            fn consume(own x: int) -> int { return x; }
            fn leaks(b: bool, own v: int, own w: int) @[async] -> int {
                if b {
                    let inner_t: Task[int] = spawn_task(worker, 1);
                    let _u = consume(v);
                }
                spawn_task(worker, 2);
                while b {
                    let _k = consume(w);
                }
                return v;
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad);
        assert!(pre2.is_empty());
        let c002 = res2.diagnostics.iter().filter(|d| d.code == "VXL-C002").count();
        let o002 = res2.diagnostics.iter().filter(|d| d.code == "VXL-O002").count();
        assert!(c002 >= 2, "expected >=2 VXL-C002, got: {:?}", res2.diagnostics);
        assert!(o002 >= 2, "expected >=2 VXL-O002, got: {:?}", res2.diagnostics);
    }

    #[test]
    fn dedup_bindings_scoped_per_function() {
        let src = r#"
            fn a() -> int {
                let x = 1;
                x = 2;
                return x;
            }
            fn b() -> int {
                let x = 10;
                x = 20;
                return x;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        let o001 = res.diagnostics.iter().filter(|d| d.code == "VXL-O001").count();
        assert_eq!(o001, 2, "both functions must report VXL-O001: {:?}", res.diagnostics);
    }

    #[test]
    fn unknown_and_duplicate_effects_and_pure_contract_diagnostics() {
        let src = r#"
            fn typo() @[i0] -> void {}
            fn dup() @[io, io] -> void {}
            fn bad_contract() @[clock] -> int pre(now_ms() > 0) {
                return 1;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-E003" && d.message.contains("@[io]")));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-E004"));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-E001" && d.message.contains("contract (`pre`/`post`) must be pure")));
    }

    #[test]
    fn channel_void_code_spurious_generics_and_chan_new_neg_var() {
        let src = r#"
            type Pt { x: int; }
            fn bad(c: Channel[void], p: Pt[int]) @[async] -> int {
                let x = -4;
                let ch: Channel[int] = chan_new(-x);
                let _s = chan_send(ch, 1);
                return p.x;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty());
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-C002" && !d.message.contains("VXL-C002:")));
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-T001" && d.message.contains("does not accept type arguments")));
        assert!(!res.diagnostics.iter().any(|d| d.message.contains("must be > 0")), "false positive on -x: {:?}", res.diagnostics);
    }

    #[test]
    fn format_oracle_json_empty_source_and_control_chars_no_panic() {
        let res = CheckResult {
            diagnostics: vec![Diagnostic {
                id: 0,
                code: "VXL-T001".into(),
                message: "bad\x00ctrl\x1bchar".into(),
                span: Span { start: 0, end: 0, line: 99, col: 1 },
                cascades_suppressed: 0,
                patches: Vec::new(),
            }],
            total_cascades_suppressed: 0,
        };
        let json = format_oracle_json("", &res, &[]);
        assert!(json.contains("\\u0000"), "json={}", json);
        assert!(json.contains("\\u001b"), "json={}", json);
    }

    #[test]
    fn speculative_patches_utf8_safety_multi_let_and_pure_effect() {
        let src = r#"
            fn f() -> int {
                let a = 1;
                let b = "héllo 🚀";
                a = str_len(b);
                return a;
            }
            fn g() @[pure] -> void {
                println("héllo 🚀");
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        let o001 = res.diagnostics.iter().find(|d| d.code == "VXL-O001").expect("expected VXL-O001");
        assert!(!o001.patches.is_empty(), "expected verified patch for `let a`, got: {:?}", o001);
        assert!(o001.patches[0].verified_resolves_error);

        let e001 = res.diagnostics.iter().find(|d| d.code == "VXL-E001").expect("expected VXL-E001");
        assert!(!e001.patches.is_empty(), "expected verified patch replacing @[pure], got: {:?}", e001);
        assert_eq!(e001.patches[0].replacement, "io");
    }

    #[test]
    fn v10_break_continue_loop_depth_and_return_analysis() {
        let ok = r#"
            fn find_positive(xs: List[int]) -> int {
                mut found = -1;
                for x in xs {
                    if x < 0 { continue; }
                    if x > 10 {
                        found = x;
                        break;
                    }
                }
                while found < 0 {
                    break;
                }
                for i in 0..5 {
                    if i == 2 { continue; }
                    if i == 4 { break; }
                }
                return found;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad = r#"
            fn outside() -> void {
                break;
                continue;
            }
            fn break_no_return(b: bool) -> int {
                if b {
                    break;
                } else {
                    return 1;
                }
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad);
        assert!(pre2.is_empty(), "pre2: {:?}", pre2);
        let t023 = res2.diagnostics.iter().filter(|d| d.code == "VXL-T023").count();
        assert_eq!(t023, 3, "expected 3 VXL-T023 errors, got: {:?}", res2.diagnostics);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-T021"), "break must not satisfy return-path analysis: {:?}", res2.diagnostics);
    }

    #[test]
    fn v10_for_in_list_typeck_immutability_and_error() {
        let ok = r#"
            fn sum_lens(words: List[str]) -> int {
                mut total = 0;
                for w in words {
                    total = total + str_len(w);
                }
                return total;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad = r#"
            fn bad_for(n: int, xs: List[int]) -> void {
                for x in n {
                    let _y = x;
                }
                for item in xs {
                    item = 99;
                }
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad);
        assert!(pre2.is_empty(), "pre2: {:?}", pre2);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-T020"), "diags: {:?}", res2.diagnostics);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-O001"), "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn v10_if_expr_unification_polymorphic_and_errors() {
        let ok = r#"
            fn demo(b: bool, c: bool) -> Result[int, str] {
                let xs: List[int] = if b { [] } else { [1, 2, 3] };
                let ys = if b { [4] } else { [] };
                let opt = if b { None } else { Some(10) };
                let opt2: Option[str] = if b { None } else { None };
                let res = if b { Ok(len(xs) + len(ys)) } else if c { Err("mid") } else { Ok(unwrap_or(opt, 0)) };
                let _unused = unwrap_or(opt2, "x");
                return res;
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad = r#"
            fn bad(x: int) -> int {
                let a = if x { 1 } else { 2 };
                let b = if x > 0 { 1 } else { "two" };
                return a;
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad);
        assert!(pre2.is_empty(), "pre2: {:?}", pre2);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-T004"), "diags: {:?}", res2.diagnostics);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-T002"), "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn v10_match_option_result_exhaustiveness_bindings_and_return_analysis() {
        let ok = r#"
            fn unwrap_opt(o: Option[int]) -> int {
                match o {
                    Some(v) => return v * 2;
                    None => return 0;
                }
            }
            fn unwrap_res(r: Result[int, str]) -> int {
                match r {
                    Result::Ok(v) => return v;
                    Result::Err(msg) => return -str_len(msg);
                }
            }
            fn wildcard_ok(o: Option[str]) -> int {
                match o {
                    Option::Some(s) => return str_len(s);
                    _ => return 0;
                }
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad = r#"
            fn missing_none(o: Option[int]) -> int {
                match o {
                    Some(v) => return v;
                }
            }
            fn missing_err(r: Result[int, str]) -> int {
                match r {
                    Ok(v) => return v;
                }
                return 0;
            }
            fn wrong_pat(o: Option[int]) -> int {
                match o {
                    Ok(v) => return v;
                    _ => return 0;
                }
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad);
        assert!(pre2.is_empty(), "pre2: {:?}", pre2);
        let m001 = res2.diagnostics.iter().filter(|d| d.code == "VXL-M001").count();
        assert_eq!(m001, 2, "expected 2 VXL-M001 diagnostics, got: {:?}", res2.diagnostics);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-T021"), "diags: {:?}", res2.diagnostics);
        assert!(res2.diagnostics.iter().any(|d| d.code == "VXL-M003"), "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn v10_new_builtins_and_effects() {
        let ok = r#"
            fn cli_tool(path: str) @[io, fs] -> Result[int, str] {
                let argc: int = arg_count();
                let arg0: Option[str] = arg_get(0);
                let home: Option[str] = env_get("HOME");
                let line: Option[str] = read_line();
                let _a = unwrap_or(arg0, "");
                let _h = unwrap_or(home, "");
                let raw = str_trim(unwrap_or(line, " 1,2,3 "));
                let parts: List[str] = str_split(raw, ",");
                let joined: str = str_join(parts, ";");
                let replaced: str = str_replace(joined, ";", "-");
                let _sw: bool = str_starts_with(replaced, "1");
                let _ew: bool = str_ends_with(replaced, "3");
                let n: int = str_to_int("42")?;
                let f: float = str_to_float("3.14")?;
                let _fi: int = float_to_int(f);

                let xs: List[int] = [1, 2, 3];
                let popped: Option[int] = list_pop(xs);
                let m: Map[str, int] = map_new();
                map_set(m, "k", n);
                let ks: List[str] = map_keys(m);
                let removed: bool = map_remove(m, "k");
                assert(removed and len(ks) >= 0);

                let appended: int = fs_append(path, replaced)?;
                return Ok(argc + appended + unwrap_or(popped, 0));
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(ok);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);

        let bad_eff = r#"
            fn pure_bad(p: str) -> void {
                let _c = arg_count();
                let _a = arg_get(0);
                let _e = env_get("X");
                let _r = read_line();
                let _f = fs_append(p, "x");
            }
        "#;
        let (_m2, res2, pre2) = check_with_speculative_patches(bad_eff);
        assert!(pre2.is_empty(), "pre2: {:?}", pre2);
        let io_cnt = res2.diagnostics.iter().filter(|d| d.code == "VXL-E001" && d.message.contains("@[io]")).count();
        let fs_cnt = res2.diagnostics.iter().filter(|d| d.code == "VXL-E001" && d.message.contains("@[fs]")).count();
        assert_eq!(io_cnt, 4, "diags: {:?}", res2.diagnostics);
        assert_eq!(fs_cnt, 1, "diags: {:?}", res2.diagnostics);
    }

    #[test]
    fn v10_callee_typo_speculative_verified_patch() {
        let src = r#"
            fn compute_sum(a: int, b: int) -> int {
                return a + b;
            }
            fn demo(s: str) @[io] -> int {
                prntln(str_trm(s));
                return compute_sm(10, 20);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        let n002s: Vec<&Diagnostic> = res.diagnostics.iter().filter(|d| d.code == "VXL-N002").collect();
        assert_eq!(n002s.len(), 3, "expected 3 VXL-N002 diagnostics, got: {:?}", res.diagnostics);

        for (bad_name, expected_fix) in &[("prntln", "println"), ("str_trm", "str_trim"), ("compute_sm", "compute_sum")] {
            let diag = n002s.iter().find(|d| d.message.contains(bad_name)).expect("missing diag");
            assert!(!diag.patches.is_empty(), "expected verified patch for `{}`: {:?}", bad_name, diag);
            let p = &diag.patches[0];
            assert!(p.verified_resolves_error);
            assert_eq!(p.replacement, *expected_fix);
            assert_eq!(&src[p.start..p.end], *bad_name, "patch span must cover only callee identifier");
        }
    }

    #[test]
    fn v10_match_option_result_duplicate_unreachable_and_polymorphic_builtin_errors() {
        let src = r#"
            fn dup_opt(o: Option[int]) -> int {
                match o {
                    Some(x) => return x;
                    Some(y) => return y;
                    None => return 0;
                    _ => return -1;
                }
            }
            fn bad_poly(n: int, m: Map[str, int]) -> bool {
                let _a = list_pop(n);
                let _b = map_keys(n);
                return map_remove(m, 123);
            }
            fn worker(x: int) -> int { return x; }
            fn spawn_typo(n: int) @[async] -> int {
                let t: Task[int] = spawn_task(workr, n);
                return join_task(t);
            }
        "#;
        let (_m, res, pre) = check_with_speculative_patches(src);
        assert!(pre.is_empty(), "pre: {:?}", pre);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-M004"), "diags: {:?}", res.diagnostics);
        assert!(res.diagnostics.iter().any(|d| d.code == "VXL-M005"), "diags: {:?}", res.diagnostics);
        let t012 = res.diagnostics.iter().filter(|d| d.code == "VXL-T012").count();
        assert_eq!(t012, 3, "expected 3 VXL-T012 errors for bad list_pop/map_keys/map_remove, got: {:?}", res.diagnostics);
        let n002 = res.diagnostics.iter().find(|d| d.code == "VXL-N002").expect("expected VXL-N002 on workr");
        assert!(!n002.patches.is_empty(), "expected verified patch for spawn_task worker typo: {:?}", n002);
        assert_eq!(n002.patches[0].replacement, "worker");
        assert_eq!(&src[n002.patches[0].start..n002.patches[0].end], "workr");
    }

    #[test]
    fn b01_place_assign_impl_methods_and_mut_patch() {
        let ok_src = r#"
            type Vec2 { x: int; y: int; }
            impl Vec2 {
                fn dot(self, other: Vec2) -> int {
                    return self.x * other.x + self.y * other.y;
                }
            }
            fn main() -> int {
                mut v = new Vec2 { x: 2, y: 3 };
                v.x = 4;
                mut xs = [10, 20, 30];
                xs[1] = v.dot(new Vec2 { x: 1, y: 2 });
                return xs[1];
            }
        "#;
        let (m, res, pre) = check_with_speculative_patches(ok_src);
        assert!(pre.is_empty(), "pre errs: {:?}", pre);
        assert!(res.diagnostics.is_empty(), "diags: {:?}", res.diagnostics);
        assert!(m.impls.is_empty());
        assert!(m.functions.iter().any(|f| f.name == "Vec2__dot"));
    }


    #[test]
    fn v30_units_rational_exponents_and_affine_rules() {
        let src = r#"
unit N = kg * m / s^2;
unit J = N * m;
unit K_IC = Pa * m^(1/2);
unit Pa = N / m^2;

fn heat_diff(t1: degC, t2: degC) -> K {
    return t1 - t2;
}
fn trig_ok(a: rad) -> float {
    return sin(a);
}
fn trig_deg(a: deg) -> float {
    return cos(deg_to_rad(a));
}
fn main() -> int {
    let d: K = heat_diff(degC(100.0), degC(25.0));
    let _x: float = strip_unit(d) + trig_ok(rad(0.5)) + trig_deg(deg(60.0));
    return 0;
}
"#;
        let (_m, res, pre) = check_with_speculative_patches(src); assert!(pre.is_empty(), "pre errs: {:?}", pre); let diags = res.diagnostics;
        assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    }

    #[test]
    fn v30_affine_addition_and_mul_rejected() {
        let src = r#"
fn bad_add(a: degC, b: degC) -> degC {
    return a + b;
}
fn bad_mul(a: degC, b: s) -> float {
    return strip_unit(a * b);
}
"#;
        let (_m, res, pre) = check_with_speculative_patches(src); assert!(pre.is_empty(), "pre errs: {:?}", pre); let diags = res.diagnostics;
        assert!(diags.iter().any(|d| d.code == "VXL-S001"), "expected VXL-S001, got {:?}", diags);
    }

    #[test]
    fn v30_trig_with_degrees_rejected_vxl_s004() {
        let src = r#"
fn bad_trig(a: deg) -> float {
    return sin(a);
}
"#;
        let (_m, res, pre) = check_with_speculative_patches(src); assert!(pre.is_empty(), "pre errs: {:?}", pre); let diags = res.diagnostics;
        assert!(diags.iter().any(|d| d.code == "VXL-S004"), "expected VXL-S004, got {:?}", diags);
    }

    #[test]
    fn v30_dimension_mismatch_rejected() {
        let src = r#"
fn bad_dim(a: m, b: s) -> m {
    return a + b;
}
"#;
        let (_m, res, pre) = check_with_speculative_patches(src); assert!(pre.is_empty(), "pre errs: {:?}", pre); let diags = res.diagnostics;
        assert!(!diags.is_empty(), "expected dimension mismatch error");
    }

    #[test]
    fn v30_law_and_rand_assumed_effects() {
        let src = r#"
law energy_conservation(e_in: float, e_out: float) {
    e_in == e_out;
}

fn sample_u() -> float @[rand] {
    return 0.5;
}
fn empirical_fit(x: float) -> float @[assumed] {
    return x * 1.25;
}
"#;
        let (_m, res, pre) = check_with_speculative_patches(src); assert!(pre.is_empty(), "pre errs: {:?}", pre); let diags = res.diagnostics;
        assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    }
}
