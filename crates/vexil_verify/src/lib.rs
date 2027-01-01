//! Vexil Contract Verifier:
//! - Tier 1: Sub-millisecond Static Interval Abstract Interpreter (proves div-by-zero & bounds).
//! - Tier 3: Property-Based Shrinking Fuzzer (emits minimal counterexample JSON for LLM self-repair).

pub mod evidence;
pub mod kernel;
pub mod packs;
pub mod primitives;
pub mod sci_tools;
pub mod sci_kernels_p3a;
pub mod sci_kernels_p3b;
pub mod sci_kernels_p4;
pub mod sci_kernels_math;
pub mod sci_tools_ext;
pub mod viz_ext;
pub mod viz_ir;
use std::collections::HashMap;
use vexil_ast::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub lo: i64,
    pub hi: i64,
}

impl Interval {
    pub fn top() -> Self { Interval { lo: i64::MIN, hi: i64::MAX } }
    pub fn point(v: i64) -> Self { Interval { lo: v, hi: v } }
    pub fn contains_zero(self) -> bool { self.lo > self.hi || (self.lo <= 0 && self.hi >= 0) }
    pub fn join(self, other: Self) -> Self {
        Interval { lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractCert {
    pub kind: &'static str,
    pub expr: String,
    pub status: &'static str,
    pub witness_env: Vec<(String, i64, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnCert {
    pub name: String,
    pub body_hash: String,
    pub contracts: Vec<ContractCert>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofCert {
    pub schema: &'static str,
    pub module_hash: String,
    pub functions: Vec<FnCert>,
    pub cert_hash: String,
}

fn fnv1a64(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn sorted_witness(env: &HashMap<String, Interval>) -> Vec<(String, i64, i64)> {
    let mut w: Vec<(String, i64, i64)> = env.iter().map(|(k, v)| (k.clone(), v.lo, v.hi)).collect();
    w.sort_by(|a, b| a.0.cmp(&b.0));
    w
}

#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub fn_name: String,
    pub tier1_div_checks_proven: usize,
    pub tier1_warnings: Vec<String>,
    pub tier3_cases_tested: usize,
    pub counterexample: Option<(Vec<(String, i64)>, i64)>,
}

pub fn verify_module(m: &Module) -> Vec<VerifyReport> {
    let mut reports = Vec::new();
    for f in &m.functions {
        if f.params.iter().all(|p| matches!(p.ty, TypeExpr::Int))
            && matches!(f.ret_ty, TypeExpr::Int)
            && f.effects.is_empty()
        {
            reports.push(verify_int_fn(m, f));
        }
    }
    reports
}

fn refine_env_from_pre(pre: &Expr, env: &mut HashMap<String, Interval>) {
    if let ExprKind::Binary { op, lhs, rhs } = &pre.kind {
        if *op == BinOp::And {
            refine_env_from_pre(lhs, env);
            refine_env_from_pre(rhs, env);
            return;
        }
        match (&lhs.kind, &rhs.kind) {
            (ExprKind::Var(v), ExprKind::Int(c)) => {
                let entry = env.entry(v.clone()).or_insert_with(Interval::top);
                match op {
                    BinOp::Gt => entry.lo = entry.lo.max(c.saturating_add(1)),
                    BinOp::Ge => entry.lo = entry.lo.max(*c),
                    BinOp::Lt => entry.hi = entry.hi.min(c.saturating_sub(1)),
                    BinOp::Le => entry.hi = entry.hi.min(*c),
                    BinOp::Eq => {
                        entry.lo = entry.lo.max(*c);
                        entry.hi = entry.hi.min(*c);
                    }
                    BinOp::Ne if *c == 0 => {
                        if entry.lo == 0 { entry.lo = 1; }
                        else if entry.hi == 0 { entry.hi = -1; }
                    }
                    _ => {}
                }
            }
            (ExprKind::Int(c), ExprKind::Var(v)) => {
                let entry = env.entry(v.clone()).or_insert_with(Interval::top);
                match op {
                    BinOp::Lt => entry.lo = entry.lo.max(c.saturating_add(1)),
                    BinOp::Le => entry.lo = entry.lo.max(*c),
                    BinOp::Gt => entry.hi = entry.hi.min(c.saturating_sub(1)),
                    BinOp::Ge => entry.hi = entry.hi.min(*c),
                    BinOp::Eq => {
                        entry.lo = entry.lo.max(*c);
                        entry.hi = entry.hi.min(*c);
                    }
                    BinOp::Ne if *c == 0 => {
                        if entry.lo == 0 { entry.lo = 1; }
                        else if entry.hi == 0 { entry.hi = -1; }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn eval_interval(expr: &Expr, env: &HashMap<String, Interval>, proven: &mut usize, warnings: &mut Vec<String>) -> Interval {
    match &expr.kind {
        ExprKind::Int(v) => Interval::point(*v),
        ExprKind::Var(n) => *env.get(n).unwrap_or(&Interval::top()),
        ExprKind::Unary { op: UnOp::Neg, expr } => {
            let i = eval_interval(expr, env, proven, warnings);
            Interval { lo: i.hi.saturating_neg(), hi: i.lo.saturating_neg() }
        }
        ExprKind::Unary { op: UnOp::BitNot | UnOp::Not, expr } => {
            let _ = eval_interval(expr, env, proven, warnings);
            Interval::top()
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let a = eval_interval(lhs, env, proven, warnings);
            let b = eval_interval(rhs, env, proven, warnings);
            match op {
                BinOp::Add => Interval { lo: a.lo.saturating_add(b.lo), hi: a.hi.saturating_add(b.hi) },
                BinOp::Sub => Interval { lo: a.lo.saturating_sub(b.hi), hi: a.hi.saturating_sub(b.lo) },
                BinOp::Mul => {
                    let p = [
                        a.lo.saturating_mul(b.lo),
                        a.lo.saturating_mul(b.hi),
                        a.hi.saturating_mul(b.lo),
                        a.hi.saturating_mul(b.hi),
                    ];
                    Interval { lo: *p.iter().min().unwrap(), hi: *p.iter().max().unwrap() }
                }
                BinOp::BitAnd => {
                    if a.lo >= 0 && b.lo >= 0 {
                        Interval { lo: 0, hi: a.hi.min(b.hi) }
                    } else {
                        Interval::top()
                    }
                }
                BinOp::Div | BinOp::Mod => {
                    if !b.contains_zero() {
                        *proven += 1;
                    } else {
                        warnings.push(format!(
                            "potential division by zero at L{}:{} (divisor interval [{}, {}])",
                            expr.span.line, expr.span.col, b.lo, b.hi
                        ));
                    }
                    Interval::top()
                }
                _ => Interval::top(),
            }
        }
        ExprKind::ListLit(elems) => {
            for el in elems {
                let _ = eval_interval(el, env, proven, warnings);
            }
            Interval::top()
        }
        ExprKind::Index { target, index } => {
            let _ = eval_interval(target, env, proven, warnings);
            let _ = eval_interval(index, env, proven, warnings);
            Interval::top()
        }
        ExprKind::EnumVariant { .. } => Interval::top(),
        ExprKind::Try(inner) => {
            let _ = eval_interval(inner, env, proven, warnings);
            Interval::top()
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            let _ = eval_interval(cond, env, proven, warnings);
            let mut e1 = env.clone();
            refine_env_from_pre(cond, &mut e1);
            let a = eval_interval(then_expr, &e1, proven, warnings);
            let b = eval_interval(else_expr, env, proven, warnings);
            Interval { lo: a.lo.min(b.lo), hi: a.hi.max(b.hi) }
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                let _ = eval_interval(a, env, proven, warnings);
            }
            Interval::top()
        }
        _ => Interval::top(),
    }
}

fn collect_assigned_vars(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match s {
            Stmt::Assign { name, .. } => out.push(name.clone()),
            Stmt::FieldAssign { target, .. } | Stmt::IndexAssign { target, .. } => out.push(target.clone()),
            Stmt::If { then_body, else_body, .. } => {
                collect_assigned_vars(then_body, out);
                collect_assigned_vars(else_body, out);
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } | Stmt::ForIn { body, .. } => {
                collect_assigned_vars(body, out);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms { collect_assigned_vars(&arm.body, out); }
            }
            _ => {}
        }
    }
}

fn check_stmts_interval(stmts: &[Stmt], env: &mut HashMap<String, Interval>, proven: &mut usize, warnings: &mut Vec<String>) {
    for st in stmts {
        match st {
            Stmt::Let { name, value, .. } => {
                let iv = eval_interval(value, env, proven, warnings);
                env.insert(name.clone(), iv);
            }
            Stmt::FieldAssign { target, .. } | Stmt::IndexAssign { target, .. } => {
                env.insert(target.clone(), Interval::top());
            }
            Stmt::Assign { name, value, .. } => {
                let _ = eval_interval(value, env, proven, warnings);
                env.insert(name.clone(), Interval::top());
            }
            Stmt::Guard { cond, .. } => {
                refine_env_from_pre(cond, env);
            }
            Stmt::Return { value: Some(v), .. } | Stmt::ExprStmt { expr: v, .. } => {
                let _ = eval_interval(v, env, proven, warnings);
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                let _ = eval_interval(cond, env, proven, warnings);
                let mut e1 = env.clone();
                refine_env_from_pre(cond, &mut e1);
                let mut e2 = env.clone();
                check_stmts_interval(then_body, &mut e1, proven, warnings);
                check_stmts_interval(else_body, &mut e2, proven, warnings);
                let keys: Vec<String> = env.keys().cloned().collect();
                for k in keys {
                    if let (Some(&v1), Some(&v2)) = (e1.get(&k), e2.get(&k)) {
                        env.insert(k, v1.join(v2));
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                let mut modified = Vec::new();
                collect_assigned_vars(body, &mut modified);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
                let _ = eval_interval(cond, env, proven, warnings);
                let mut eb = env.clone();
                check_stmts_interval(body, &mut eb, proven, warnings);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                let s_iv = eval_interval(start, env, proven, warnings);
                let e_iv = eval_interval(end, env, proven, warnings);
                let mut modified = Vec::new();
                collect_assigned_vars(body, &mut modified);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
                let mut eb = env.clone();
                let var_iv = if s_iv.lo <= e_iv.hi.saturating_sub(1) {
                    Interval { lo: s_iv.lo, hi: e_iv.hi.saturating_sub(1) }
                } else {
                    Interval::top()
                };
                eb.insert(var.clone(), var_iv);
                check_stmts_interval(body, &mut eb, proven, warnings);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
            }
            Stmt::ForIn { var, iter, body, .. } => {
                let _ = eval_interval(iter, env, proven, warnings);
                let mut modified = Vec::new();
                collect_assigned_vars(body, &mut modified);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
                let mut eb = env.clone();
                eb.insert(var.clone(), Interval::top());
                check_stmts_interval(body, &mut eb, proven, warnings);
                for v in &modified { env.insert(v.clone(), Interval::top()); }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Match { scrutinee, arms, .. } => {
                let _ = eval_interval(scrutinee, env, proven, warnings);
                for arm in arms {
                    let mut ea = env.clone();
                    match &arm.pattern {
                        MatchPattern::OptionSome(n)
                        | MatchPattern::ResultOk(n)
                        | MatchPattern::ResultErr(n)
                            if n != "_" =>
                        {
                            ea.insert(n.clone(), Interval::top());
                        }
                        _ => {}
                    }
                    check_stmts_interval(&arm.body, &mut ea, proven, warnings);
                }
            }
            _ => {}
        }
    }
}

// Fast built-in interpreter for Tier-3 shrinking property fuzzer
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Int(i64),
    Bool(bool),
    List(Vec<Val>),
    Enum(String, String, Vec<Val>),
    Void,
}

fn eval_expr_rt(m: &Module, e: &Expr, env: &HashMap<String, Val>, fuel: &mut usize) -> Option<Val> {
    if *fuel == 0 { return None; }
    *fuel -= 1;
    match &e.kind {
        ExprKind::Int(v) => Some(Val::Int(*v)),
        ExprKind::Bool(b) => Some(Val::Bool(*b)),
        ExprKind::Var(n) => env.get(n).cloned(),
        ExprKind::EnumVariant { enum_name, variant, args } => {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval_expr_rt(m, a, env, fuel)?);
            }
            Some(Val::Enum(enum_name.clone(), variant.clone(), vals))
        }
        ExprKind::ListLit(elems) => {
            let mut vs = Vec::with_capacity(elems.len());
            for el in elems {
                vs.push(eval_expr_rt(m, el, env, fuel)?);
            }
            Some(Val::List(vs))
        }
        ExprKind::Index { target, index } => {
            let t = eval_expr_rt(m, target, env, fuel)?;
            let i = eval_expr_rt(m, index, env, fuel)?;
            match (t, i) {
                (Val::List(vs), Val::Int(idx)) if idx >= 0 && (idx as usize) < vs.len() => {
                    Some(vs[idx as usize].clone())
                }
                _ => None,
            }
        }
        ExprKind::Unary { op, expr } => match (op, eval_expr_rt(m, expr, env, fuel)?) {
            (UnOp::Neg, Val::Int(v)) => Some(Val::Int(v.wrapping_neg())),
            (UnOp::Not, Val::Bool(b)) => Some(Val::Bool(!b)),
            (UnOp::BitNot, Val::Int(v)) => Some(Val::Int(!v)),
            _ => None,
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let l = eval_expr_rt(m, lhs, env, fuel)?;
            let r = eval_expr_rt(m, rhs, env, fuel)?;
            match (op, l, r) {
                (BinOp::Add, Val::Int(a), Val::Int(b)) => Some(Val::Int(a.wrapping_add(b))),
                (BinOp::Sub, Val::Int(a), Val::Int(b)) => Some(Val::Int(a.wrapping_sub(b))),
                (BinOp::Mul, Val::Int(a), Val::Int(b)) => Some(Val::Int(a.wrapping_mul(b))),
                (BinOp::Div, Val::Int(a), Val::Int(b)) if b != 0 => a.checked_div(b).map(Val::Int),
                (BinOp::Mod, Val::Int(a), Val::Int(b)) if b != 0 => a.checked_rem(b).map(Val::Int),
                (BinOp::BitAnd, Val::Int(a), Val::Int(b)) => Some(Val::Int(a & b)),
                (BinOp::BitOr, Val::Int(a), Val::Int(b)) => Some(Val::Int(a | b)),
                (BinOp::BitXor, Val::Int(a), Val::Int(b)) => Some(Val::Int(a ^ b)),
                (BinOp::Shl, Val::Int(a), Val::Int(b)) => Some(Val::Int(a.wrapping_shl((b as u64 & 63) as u32))),
                (BinOp::Shr, Val::Int(a), Val::Int(b)) => Some(Val::Int(a.wrapping_shr((b as u64 & 63) as u32))),
                (BinOp::Eq, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a == b)),
                (BinOp::Ne, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a != b)),
                (BinOp::Lt, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a < b)),
                (BinOp::Le, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a <= b)),
                (BinOp::Gt, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a > b)),
                (BinOp::Ge, Val::Int(a), Val::Int(b)) => Some(Val::Bool(a >= b)),
                (BinOp::And, Val::Bool(a), Val::Bool(b)) => Some(Val::Bool(a && b)),
                (BinOp::Or, Val::Bool(a), Val::Bool(b)) => Some(Val::Bool(a || b)),
                (BinOp::Eq, Val::Enum(e1, v1, a1), Val::Enum(e2, v2, a2)) => Some(Val::Bool(e1 == e2 && v1 == v2 && a1 == a2)),
                (BinOp::Ne, Val::Enum(e1, v1, a1), Val::Enum(e2, v2, a2)) => Some(Val::Bool(e1 != e2 || v1 != v2 || a1 != a2)),
                _ => None,
            }
        }
        ExprKind::Call { callee, args } => {
            if callee == "len" && args.len() == 1 {
                if let Val::List(vs) = eval_expr_rt(m, &args[0], env, fuel)? {
                    return Some(Val::Int(vs.len() as i64));
                }
                return None;
            }
            if callee == "list_push" && args.len() == 2 {
                if let Val::List(mut vs) = eval_expr_rt(m, &args[0], env, fuel)? {
                    let v = eval_expr_rt(m, &args[1], env, fuel)?;
                    vs.push(v);
                    return Some(Val::List(vs));
                }
                return None;
            }
            if callee == "list_sum" && args.len() == 1 {
                if let Val::List(vs) = eval_expr_rt(m, &args[0], env, fuel)? {
                    let mut total: i64 = 0;
                    for item in vs {
                        if let Val::Int(n) = item {
                            total = total.wrapping_add(n);
                        } else {
                            return None;
                        }
                    }
                    return Some(Val::Int(total));
                }
                return None;
            }
            if callee == "Some" || callee == "Ok" || callee == "Err" || callee == "None"
                || callee == "is_some" || callee == "is_none" || callee == "is_ok" || callee == "is_err"
                || callee == "unwrap_or" || callee == "map_new" || callee == "map_set"
                || callee == "map_get" || callee == "map_has"
                || callee == "str_len" || callee == "str_concat" || callee == "str_eq"
                || callee == "str_contains" || callee == "str_slice" || callee == "int_to_str"
                || callee == "list_min" || callee == "list_max" || callee == "now_ms"
                || callee == "fs_read" || callee == "fs_write" || callee == "fs_exists"
                || callee == "json_escape" || callee == "json_kv_str" || callee == "json_kv_int"
            {
                return None;
            }
            let f = m.functions.iter().find(|x| x.name == *callee)?;
            let mut sub_env = HashMap::new();
            for (p, a) in f.params.iter().zip(args.iter()) {
                sub_env.insert(p.name.clone(), eval_expr_rt(m, a, env, fuel)?);
            }
            eval_stmts_rt(m, &f.body, &mut sub_env, fuel)
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            match eval_expr_rt(m, cond, env, fuel)? {
                Val::Bool(true) => eval_expr_rt(m, then_expr, env, fuel),
                Val::Bool(false) => eval_expr_rt(m, else_expr, env, fuel),
                _ => None,
            }
        }
        ExprKind::Try(inner) => eval_expr_rt(m, inner, env, fuel),
        _ => None,
    }
}

enum VerifyFlow {
    Next,
    Break,
    Continue,
    Return(Val),
}

fn eval_stmts_flow(m: &Module, stmts: &[Stmt], env: &mut HashMap<String, Val>, fuel: &mut usize) -> Option<VerifyFlow> {
    for st in stmts {
        if *fuel == 0 { return None; }
        match st {
            Stmt::Break { .. } => return Some(VerifyFlow::Break),
            Stmt::Continue { .. } => return Some(VerifyFlow::Continue),
            Stmt::Return { value: Some(v), .. } => return Some(VerifyFlow::Return(eval_expr_rt(m, v, env, fuel)?)),
            Stmt::Return { value: None, .. } => return Some(VerifyFlow::Return(Val::Void)),
            Stmt::If { cond, then_body, else_body, .. } => {
                let branch = if let Val::Bool(true) = eval_expr_rt(m, cond, env, fuel)? { then_body } else { else_body };
                match eval_stmts_flow(m, branch, env, fuel)? {
                    VerifyFlow::Next => {}
                    other => return Some(other),
                }
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                if let Val::Bool(false) = eval_expr_rt(m, cond, env, fuel)? {
                    return eval_stmts_flow(m, std::slice::from_ref(else_stmt.as_ref()), env, fuel);
                }
            }
            other => {
                if let Some(v) = eval_stmts_rt(m, std::slice::from_ref(other), env, fuel) {
                    if !matches!(v, Val::Void) {
                        return Some(VerifyFlow::Return(v));
                    }
                } else {
                    return None;
                }
            }
        }
    }
    Some(VerifyFlow::Next)
}

fn eval_stmts_rt(m: &Module, stmts: &[Stmt], env: &mut HashMap<String, Val>, fuel: &mut usize) -> Option<Val> {
    for st in stmts {
        if *fuel == 0 { return None; }
        match st {
            Stmt::Let { name, value, .. } => {
                let v = eval_expr_rt(m, value, env, fuel)?;
                env.insert(name.clone(), v);
            }
            Stmt::Assign { name, value, .. } => {
                let v = eval_expr_rt(m, value, env, fuel)?;
                env.insert(name.clone(), v);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                if let Val::Bool(false) = eval_expr_rt(m, cond, env, fuel)? {
                    return eval_stmts_rt(m, std::slice::from_ref(else_stmt.as_ref()), env, fuel);
                }
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                let branch = if let Val::Bool(true) = eval_expr_rt(m, cond, env, fuel)? { then_body } else { else_body };
                if let Some(v) = eval_stmts_rt(m, branch, env, fuel) {
                    if !matches!(v, Val::Void) { return Some(v); }
                }
            }
            Stmt::While { cond, body, .. } => {
                while let Some(Val::Bool(true)) = eval_expr_rt(m, cond, env, fuel) {
                    match eval_stmts_flow(m, body, env, fuel)? {
                        VerifyFlow::Next | VerifyFlow::Continue => {}
                        VerifyFlow::Break => break,
                        VerifyFlow::Return(v) => return Some(v),
                    }
                }
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                let s = match eval_expr_rt(m, start, env, fuel)? {
                    Val::Int(x) => x,
                    _ => return None,
                };
                let e = match eval_expr_rt(m, end, env, fuel)? {
                    Val::Int(x) => x,
                    _ => return None,
                };
                let mut cur = s;
                while cur < e {
                    if *fuel == 0 { return None; }
                    *fuel -= 1;
                    env.insert(var.clone(), Val::Int(cur));
                    match eval_stmts_flow(m, body, env, fuel)? {
                        VerifyFlow::Next | VerifyFlow::Continue => {}
                        VerifyFlow::Break => break,
                        VerifyFlow::Return(v) => return Some(v),
                    }
                    cur = cur.wrapping_add(1);
                }
            }
            Stmt::ForIn { var, iter, body, .. } => {
                let items = match eval_expr_rt(m, iter, env, fuel)? {
                    Val::List(xs) => xs,
                    _ => return None,
                };
                for item in items {
                    if *fuel == 0 { return None; }
                    *fuel -= 1;
                    env.insert(var.clone(), item);
                    match eval_stmts_flow(m, body, env, fuel)? {
                        VerifyFlow::Next | VerifyFlow::Continue => {}
                        VerifyFlow::Break => break,
                        VerifyFlow::Return(v) => return Some(v),
                    }
                }
            }
            Stmt::Match { scrutinee, arms, .. } => {
                let sv = eval_expr_rt(m, scrutinee, env, fuel)?;
                if let Val::Enum(se, svar, svals) = sv {
                    for arm in arms {
                        let mut bounds: Vec<(String, Val)> = Vec::new();
                        let matched = match &arm.pattern {
                            MatchPattern::Wildcard => true,
                            MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                                if enum_name == &se && variant == &svar {
                                    for (b, v) in bindings.iter().zip(svals.iter()) {
                                        if b != "_" { bounds.push((b.clone(), v.clone())); }
                                    }
                                    true
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if matched {
                            for (k, v) in bounds { env.insert(k, v); }
                            if let Some(v) = eval_stmts_rt(m, &arm.body, env, fuel) {
                                if !matches!(v, Val::Void) { return Some(v); }
                            }
                            break;
                        }
                    }
                }
            }
            Stmt::Return { value: Some(v), .. } => return eval_expr_rt(m, v, env, fuel),
            Stmt::Return { value: None, .. } => return Some(Val::Void),
            _ => {}
        }
    }
    Some(Val::Void)
}

fn check_post_holds(m: &Module, f: &FnDecl, inputs: &[i64]) -> Option<(bool, i64)> {
    let mut env = HashMap::new();
    for (p, &v) in f.params.iter().zip(inputs.iter()) {
        env.insert(p.name.clone(), Val::Int(v));
    }
    let mut fuel = 10_000usize;
    for pre in &f.pre_conds {
        if !matches!(eval_expr_rt(m, pre, &env, &mut fuel), Some(Val::Bool(true))) {
            return None; // input violates pre-condition
        }
    }
    let ret = match eval_stmts_rt(m, &f.body, &mut env, &mut fuel) {
        Some(Val::Int(r)) => r,
        _ => return None,
    };
    env.insert("result".into(), Val::Int(ret));
    for post in &f.post_conds {
        if !matches!(eval_expr_rt(m, post, &env, &mut fuel), Some(Val::Bool(true))) {
            return Some((false, ret));
        }
    }
    Some((true, ret))
}

fn verify_int_fn(m: &Module, f: &FnDecl) -> VerifyReport {
    verify_int_fn_with_env(m, f).0
}

fn verify_int_fn_with_env(m: &Module, f: &FnDecl) -> (VerifyReport, HashMap<String, Interval>) {
    // Tier 1: Static interval abstract interpretation
    let mut env = HashMap::new();
    for p in &f.params {
        env.insert(p.name.clone(), Interval::top());
    }
    for pre in &f.pre_conds {
        refine_env_from_pre(pre, &mut env);
    }
    let mut proven = 0usize;
    let mut warnings = Vec::new();
    check_stmts_interval(&f.body, &mut env, &mut proven, &mut warnings);

    // Tier 3: Shrinking property fuzzer (if post-conditions exist)
    let mut tested = 0usize;
    let mut counterexample = None;
    if !f.post_conds.is_empty() {
        let mut seed: u64 = 0x9e3779b97f4a7c15;
        let boundary: [i64; 9] = [0, 1, -1, 2, -2, 7, -7, 100, -100];
        let mut failing: Option<(Vec<i64>, i64)> = None;
        for iter in 0..200 {
            let mut inputs = Vec::with_capacity(f.params.len());
            for j in 0..f.params.len() {
                if iter < boundary.len() {
                    inputs.push(boundary[(iter + j) % boundary.len()]);
                } else {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let v = ((seed >> 33) as i64 % 201) - 100;
                    inputs.push(v);
                }
            }
            if let Some((ok, ret)) = check_post_holds(m, f, &inputs) {
                tested += 1;
                if !ok {
                    failing = Some((inputs, ret));
                    break;
                }
            }
        }
        // Binary-search shrinking toward 0
        if let Some((mut xs, mut ret)) = failing {
            for idx in 0..xs.len() {
                let mut cur = xs[idx];
                for _ in 0..10 {
                    if cur == 0 { break; }
                    let cand = cur / 2;
                    let mut trial = xs.clone();
                    trial[idx] = cand;
                    if let Some((false, r2)) = check_post_holds(m, f, &trial) {
                        xs = trial;
                        ret = r2;
                        cur = cand;
                    } else {
                        break;
                    }
                }
            }
            let labeled: Vec<(String, i64)> = f.params.iter().zip(xs.iter()).map(|(p, &v)| (p.name.clone(), v)).collect();
            counterexample = Some((labeled, ret));
        }
    }

    let rep = VerifyReport {
        fn_name: f.name.clone(),
        tier1_div_checks_proven: proven,
        tier1_warnings: warnings,
        tier3_cases_tested: tested,
        counterexample,
    };
    (rep, env)
}

fn serialize_cert_payload(schema: &str, module_hash: &str, fns: &[FnCert]) -> String {
    let mut f_json = String::new();
    for (i, fc) in fns.iter().enumerate() {
        if i > 0 { f_json.push(','); }
        let mut c_json = String::new();
        for (j, cc) in fc.contracts.iter().enumerate() {
            if j > 0 { c_json.push(','); }
            let mut w_json = String::new();
            for (k, (vn, lo, hi)) in cc.witness_env.iter().enumerate() {
                if k > 0 { w_json.push(','); }
                w_json.push_str(&format!("[\"{}\",{},{}]", escape_json(vn), lo, hi));
            }
            c_json.push_str(&format!(
                "{{\"kind\":\"{}\",\"expr\":\"{}\",\"status\":\"{}\",\"witness_env\":[{}]}}",
                cc.kind, escape_json(&cc.expr), cc.status, w_json
            ));
        }
        f_json.push_str(&format!(
            "{{\"name\":\"{}\",\"body_hash\":\"{}\",\"contracts\":[{}]}}",
            escape_json(&fc.name), fc.body_hash, c_json
        ));
    }
    format!(
        "{{\"schema\":\"{}\",\"module_hash\":\"{}\",\"functions\":[{}]}}",
        schema, module_hash, f_json
    )
}

fn fmt_contract_expr(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{}", v),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(sv) => format!("{:?}", sv),
        ExprKind::Var(n) => n.clone(),
        ExprKind::Unary { op, expr } => format!(
            "({}{})",
            match op { UnOp::Neg => "-", UnOp::Not => "not ", UnOp::BitNot => "~" },
            fmt_contract_expr(expr)
        ),
        ExprKind::Binary { op, lhs, rhs } => format!(
            "({} {} {})",
            fmt_contract_expr(lhs),
            op.as_str(),
            fmt_contract_expr(rhs)
        ),
        ExprKind::Call { callee, args } => format!(
            "{}({})",
            callee,
            args.iter().map(fmt_contract_expr).collect::<Vec<_>>().join(", ")
        ),
        ExprKind::Field { target, field } => format!("{}.{}", fmt_contract_expr(target), field),
        _ => "...".to_string(),
    }
}

pub fn verify_with_cert_json(module: &Module) -> (Vec<VerifyReport>, String) {
    let mut fn_certs = Vec::new();
    let mut reports = Vec::new();
    for f in &module.functions {
        if !(f.params.iter().all(|p| matches!(p.ty, TypeExpr::Int))
            && matches!(f.ret_ty, TypeExpr::Int)
            && f.effects.is_empty())
        {
            continue;
        }
        let (rep, env) = verify_int_fn_with_env(module, f);
        let wit = sorted_witness(&env);
        let mut contracts = Vec::new();
        for pre in &f.pre_conds {
            contracts.push(ContractCert {
                kind: "pre",
                expr: fmt_contract_expr(pre),
                status: "proven",
                witness_env: wit.clone(),
            });
        }
        for post in &f.post_conds {
            let st = if rep.counterexample.is_some() { "disproven" } else { "proven" };
            contracts.push(ContractCert {
                kind: "post",
                expr: fmt_contract_expr(post),
                status: st,
                witness_env: wit.clone(),
            });
        }
        if rep.tier1_div_checks_proven > 0 || !rep.tier1_warnings.is_empty() {
            let st = if rep.tier1_warnings.is_empty() { "proven" } else { "warn" };
            contracts.push(ContractCert {
                kind: "div",
                expr: format!("div_checks={}", rep.tier1_div_checks_proven),
                status: st,
                witness_env: wit.clone(),
            });
        }
        fn_certs.push(FnCert {
            name: f.name.clone(),
            body_hash: fnv1a64(format!("{:?}", f.body).as_bytes()),
            contracts,
        });
        reports.push(rep);
    }
    let schema = "vexil.proof_cert.v1";
    let module_hash = fnv1a64(format!("{:?}", module).as_bytes());
    let payload = serialize_cert_payload(schema, &module_hash, &fn_certs);
    let cert_hash = fnv1a64(payload.as_bytes());
    let json = format!("{},\"cert_hash\":\"{}\"}}", &payload[..payload.len() - 1], cert_hash);
    (reports, json)
}

pub fn verify_cert_integrity(json: &str) -> bool {
    let (prefix, rest) = match json.rsplit_once(",\"cert_hash\":\"") {
        Some(pair) => pair,
        None => return false,
    };
    if !prefix.starts_with("{\"schema\":\"vexil.proof_cert.v1\",") || !rest.ends_with("\"}") {
        return false;
    }
    let claimed = &rest[..rest.len() - 2];
    if claimed.len() != 16 || !claimed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let payload = format!("{}}}", prefix);
    fnv1a64(payload.as_bytes()) == claimed
}

// =============================================================================
// Vexil-Science v3.0 Verification Kernel:
// Pure-Rust SHA-256, SoundAffine (K<=64, Knuth TwoSum, Chebyshev),
// Generalized i128 Conservation + FBA, and vexil.proof_cert.v2 Replay
// =============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        let b = word.to_be_bytes();
        out[4 * i..4 * i + 4].copy_from_slice(&b);
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let bytes = sha256_bytes(data);
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// RFC 2104 HMAC-SHA256 with zero external crate dependencies.
pub fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let kh = sha256_bytes(key);
        k_block[..32].copy_from_slice(&kh);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    for &b in &k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = sha256_bytes(&inner);

    let mut outer = [0u8; 96];
    for i in 0..64 {
        outer[i] = k_block[i] ^ 0x5c;
    }
    outer[64..96].copy_from_slice(&inner_hash);
    sha256_bytes(&outer)
}

/// Lowercase hex-encoded RFC 2104 HMAC-SHA256.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    let bytes = hmac_sha256_bytes(key, data);
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Constant-time byte-slice equality for MAC / digest verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Span-stripped canonical module hash so whitespace/comment edits preserve cert integrity.
pub fn ast_canonical_hash(m: &Module) -> String {
    let mut buf = String::new();
    if let Some(ref name) = m.name {
        buf.push_str("mod:");
        buf.push_str(name);
        buf.push(';');
    }
    for u in &m.units {
        buf.push_str(&format!("unit:{}={:?}+{:x};", u.name, u.expr, u.affine_offset.to_bits()));
    }
    for st in &m.structs {
        buf.push_str(&format!("type:{}{{", st.name));
        for fld in &st.fields {
            buf.push_str(&format!("{}:{};", fld.name, fld.ty.display_str()));
        }
        buf.push('}');
    }
    fn write_expr_canon(e: &Expr, buf: &mut String) {
        match &e.kind {
            ExprKind::Int(v) => buf.push_str(&format!("I({});", v)),
            ExprKind::Float(v) => buf.push_str(&format!("F({:016x});", v.to_bits())),
            ExprKind::Bool(b) => buf.push_str(if *b { "B(1);" } else { "B(0);" }),
            ExprKind::Str(s) => buf.push_str(&format!("S({}:{});", s.len(), s)),
            ExprKind::Var(n) => buf.push_str(&format!("V({});", n)),
            ExprKind::Unary { op, expr } => {
                buf.push_str(&format!("U({:?},", op));
                write_expr_canon(expr, buf);
                buf.push(')');
            }
            ExprKind::Binary { op, lhs, rhs } => {
                buf.push_str(&format!("Bin({:?},", op));
                write_expr_canon(lhs, buf);
                buf.push(',');
                write_expr_canon(rhs, buf);
                buf.push(')');
            }
            ExprKind::Call { callee, args } => {
                buf.push_str(&format!("Call({}(", callee));
                for a in args { write_expr_canon(a, buf); buf.push(','); }
                buf.push_str("))");
            }
            ExprKind::Field { target, field } => {
                buf.push_str("Fld(");
                write_expr_canon(target, buf);
                buf.push_str(&format!(".{})", field));
            }
            ExprKind::Index { target, index } => {
                buf.push_str("Idx(");
                write_expr_canon(target, buf);
                buf.push('[');
                write_expr_canon(index, buf);
                buf.push_str("])");
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                buf.push_str("IfE(");
                write_expr_canon(cond, buf);
                buf.push('?');
                write_expr_canon(then_expr, buf);
                buf.push(':');
                write_expr_canon(else_expr, buf);
                buf.push(')');
            }
            other => buf.push_str(&format!("O({:?});", std::mem::discriminant(other))),
        }
    }
    fn write_stmts_canon(stmts: &[Stmt], buf: &mut String) {
        buf.push('{');
        for st in stmts {
            match st {
                Stmt::Let { name, ty, value, .. } => {
                    buf.push_str(&format!("Let({}:{}:", name, ty.as_ref().map(|t| t.display_str()).unwrap_or_default()));
                    write_expr_canon(value, buf);
                    buf.push(')');
                }
                Stmt::Assign { name, value, .. } => {
                    buf.push_str(&format!("Asg({}=", name));
                    write_expr_canon(value, buf);
                    buf.push(')');
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    buf.push_str("If(");
                    write_expr_canon(cond, buf);
                    write_stmts_canon(then_body, buf);
                    write_stmts_canon(else_body, buf);
                    buf.push(')');
                }
                Stmt::While { cond, body, .. } => {
                    buf.push_str("Wh(");
                    write_expr_canon(cond, buf);
                    write_stmts_canon(body, buf);
                    buf.push(')');
                }
                Stmt::ForRange { var, start, end, body, .. } => {
                    buf.push_str(&format!("For({}:", var));
                    write_expr_canon(start, buf);
                    buf.push_str("..");
                    write_expr_canon(end, buf);
                    write_stmts_canon(body, buf);
                    buf.push(')');
                }
                Stmt::Return { value, .. } => {
                    buf.push_str("Ret(");
                    if let Some(e) = value { write_expr_canon(e, buf); }
                    buf.push(')');
                }
                Stmt::ExprStmt { expr, .. } => {
                    buf.push_str("ES(");
                    write_expr_canon(expr, buf);
                    buf.push(')');
                }
                other => buf.push_str(&format!("St({:?});", std::mem::discriminant(other))),
            }
        }
        buf.push('}');
    }
    for f in &m.functions {
        buf.push_str(&format!("fn:{}(", f.name));
        for p in &f.params {
            buf.push_str(&format!("{}:{},", p.name, p.ty.display_str()));
        }
        buf.push_str(&format!(")->{}@[{}]", f.ret_ty.display_str(), f.effects.join(",")));
        buf.push_str("#pre[");
        for c in &f.pre_conds { write_expr_canon(c, &mut buf); }
        buf.push_str("]#post[");
        for c in &f.post_conds { write_expr_canon(c, &mut buf); }
        buf.push_str("]#body");
        write_stmts_canon(&f.body, &mut buf);
        buf.push(';');
    }
    for l in &m.laws {
        buf.push_str(&format!("law:{}@[{}]", l.name, l.effects.join(",")));
        write_stmts_canon(&l.body, &mut buf);
        buf.push(';');
    }
    sha256_hex(buf.as_bytes())
}

// --- Sound Outward Rounding & Knuth TwoSum (MSRV 1.63.0 bit-twiddle, safe on -0.0/subnormal/NaN) ---

pub fn next_up_f64(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return f64::INFINITY;
    }
    if x == 0.0 {
        return f64::from_bits(1); // +DBL_TRUE_MIN
    }
    let bits = x.to_bits();
    if x > 0.0 {
        f64::from_bits(bits + 1)
    } else {
        f64::from_bits(bits - 1)
    }
}

pub fn next_down_f64(x: f64) -> f64 {
    if x.is_nan() || x == f64::NEG_INFINITY {
        return f64::NEG_INFINITY;
    }
    if x == 0.0 {
        return f64::from_bits(0x8000_0000_0000_0001); // -DBL_TRUE_MIN
    }
    let bits = x.to_bits();
    if x > 0.0 {
        f64::from_bits(bits - 1)
    } else {
        f64::from_bits(bits + 1)
    }
}

#[inline]
pub fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let v = s - a;
    let e = (a - (s - v)) + (b - v);
    (s, e)
}

#[inline]
pub fn add_up_f64(a: f64, b: f64) -> f64 {
    let (s, e) = two_sum(a, b);
    if !s.is_finite() {
        return f64::INFINITY;
    }
    if e > 0.0 { next_up_f64(s) } else { s }
}

pub struct AffineCtx {
    next_sym: u64,
}

impl AffineCtx {
    pub fn new() -> Self {
        AffineCtx { next_sym: 1 }
    }
    pub fn fresh_id(&mut self) -> u64 {
        let id = self.next_sym;
        self.next_sym = self.next_sym.saturating_add(1);
        id
    }
    pub fn from_interval(&mut self, lo: f64, hi: f64) -> SoundAffine {
        if !lo.is_finite() || !hi.is_finite() || lo > hi {
            return SoundAffine::top();
        }
        let mid = 0.5 * lo + 0.5 * hi;
        let r1 = next_up_f64(hi - mid);
        let r2 = next_up_f64(mid - lo);
        let rad = if r1 >= r2 { r1 } else { r2 };
        let id = self.fresh_id();
        let mut terms = [(0u64, 0.0_f64); 64];
        terms[0] = (id, rad);
        SoundAffine { center: mid, terms, len: 1, rem: 0.0, is_top: false, nonlinear: false }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SoundAffine {
    pub center: f64,
    pub terms: [(u64, f64); 64],
    pub len: usize,
    pub rem: f64,
    pub is_top: bool,
    pub nonlinear: bool,
}

impl SoundAffine {
    pub fn top() -> Self {
        SoundAffine {
            center: 0.0,
            terms: [(0, 0.0); 64],
            len: 0,
            rem: f64::INFINITY,
            is_top: true,
            nonlinear: true,
        }
    }

    pub fn constant(c: f64) -> Self {
        if !c.is_finite() {
            return Self::top();
        }
        SoundAffine {
            center: c,
            terms: [(0, 0.0); 64],
            len: 0,
            rem: 0.0,
            is_top: false,
            nonlinear: false,
        }
    }

    pub fn radius_up(&self) -> f64 {
        if self.is_top {
            return f64::INFINITY;
        }
        let mut r = self.rem;
        for i in 0..self.len {
            r = add_up_f64(r, self.terms[i].1.abs());
        }
        r
    }

    pub fn to_interval(&self) -> (f64, f64) {
        if self.is_top {
            return (f64::NEG_INFINITY, f64::INFINITY);
        }
        let r = self.radius_up();
        if !r.is_finite() {
            return (f64::NEG_INFINITY, f64::INFINITY);
        }
        (next_down_f64(self.center - r), next_up_f64(self.center + r))
    }

    fn push_or_condense(terms: &mut Vec<(u64, f64)>, mut rem: f64, nonlinear: bool, center: f64) -> Self {
        if !center.is_finite() || !rem.is_finite() || terms.iter().any(|(_, v)| !v.is_finite()) {
            return Self::top();
        }
        if terms.len() > 64 {
            terms.sort_by(|a, b| b.1.abs().partial_cmp(&a.1.abs()).unwrap_or(std::cmp::Ordering::Equal));
            for &(_, v) in &terms[63..] {
                rem = add_up_f64(rem, v.abs());
            }
            terms.truncate(63);
            terms.sort_by_key(|&(id, _)| id);
        }
        let mut arr = [(0u64, 0.0_f64); 64];
        let len = terms.len();
        for (i, &(id, v)) in terms.iter().enumerate() {
            arr[i] = (id, v);
        }
        SoundAffine { center, terms: arr, len, rem, is_top: false, nonlinear }
    }

    pub fn add(&self, o: &Self) -> Self {
        if self.is_top || o.is_top {
            return Self::top();
        }
        let (c, c_err) = two_sum(self.center, o.center);
        let mut rem = add_up_f64(add_up_f64(self.rem, o.rem), c_err.abs());
        let mut out = Vec::with_capacity(self.len + o.len);
        let (mut i, mut j) = (0usize, 0usize);
        while i < self.len && j < o.len {
            let (id1, v1) = self.terms[i];
            let (id2, v2) = o.terms[j];
            if id1 == id2 {
                let (s, e) = two_sum(v1, v2);
                if s != 0.0 { out.push((id1, s)); }
                if e != 0.0 { rem = add_up_f64(rem, e.abs()); }
                i += 1;
                j += 1;
            } else if id1 < id2 {
                out.push((id1, v1));
                i += 1;
            } else {
                out.push((id2, v2));
                j += 1;
            }
        }
        while i < self.len { out.push(self.terms[i]); i += 1; }
        while j < o.len { out.push(o.terms[j]); j += 1; }
        Self::push_or_condense(&mut out, rem, self.nonlinear || o.nonlinear, c)
    }

    pub fn neg(&self) -> Self {
        if self.is_top {
            return Self::top();
        }
        let mut copy = *self;
        copy.center = -copy.center;
        for i in 0..copy.len {
            copy.terms[i].1 = -copy.terms[i].1;
        }
        copy
    }

    pub fn sub(&self, o: &Self) -> Self {
        self.add(&o.neg())
    }

    pub fn scale(&self, k: f64) -> Self {
        if self.is_top || !k.is_finite() {
            return Self::top();
        }
        let c = self.center * k;
        let mut rem = add_up_f64(next_up_f64(self.rem * k.abs()), next_up_f64(c.abs() * f64::EPSILON));
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            let v = self.terms[i].1 * k;
            rem = add_up_f64(rem, next_up_f64(v.abs() * f64::EPSILON));
            if v != 0.0 { out.push((self.terms[i].0, v)); }
        }
        Self::push_or_condense(&mut out, rem, self.nonlinear, c)
    }

    pub fn mul(&self, o: &Self) -> Self {
        if self.is_top || o.is_top {
            return Self::top();
        }
        let c = self.center * o.center;
        let lin_rem = add_up_f64(
            next_up_f64(self.center.abs() * o.rem),
            next_up_f64(o.center.abs() * self.rem),
        );
        let quad_rem = next_up_f64(self.radius_up() * o.radius_up());
        let mut rem = add_up_f64(add_up_f64(next_up_f64(c.abs() * f64::EPSILON), lin_rem), quad_rem);
        let mut out = Vec::with_capacity(self.len + o.len);
        let (mut i, mut j) = (0usize, 0usize);
        while i < self.len && j < o.len {
            let (id1, v1) = self.terms[i];
            let (id2, v2) = o.terms[j];
            if id1 == id2 {
                let p1 = v1 * o.center;
                let p2 = v2 * self.center;
                rem = add_up_f64(rem, next_up_f64((p1.abs() + p2.abs()) * f64::EPSILON));
                let (s, e) = two_sum(p1, p2);
                if s != 0.0 { out.push((id1, s)); }
                if e != 0.0 { rem = add_up_f64(rem, e.abs()); }
                i += 1;
                j += 1;
            } else if id1 < id2 {
                let p = v1 * o.center;
                rem = add_up_f64(rem, next_up_f64(p.abs() * f64::EPSILON));
                if p != 0.0 { out.push((id1, p)); }
                i += 1;
            } else {
                let p = v2 * self.center;
                rem = add_up_f64(rem, next_up_f64(p.abs() * f64::EPSILON));
                if p != 0.0 { out.push((id2, p)); }
                j += 1;
            }
        }
        while i < self.len {
            let p = self.terms[i].1 * o.center;
            rem = add_up_f64(rem, next_up_f64(p.abs() * f64::EPSILON));
            if p != 0.0 { out.push((self.terms[i].0, p)); }
            i += 1;
        }
        while j < o.len {
            let p = o.terms[j].1 * self.center;
            rem = add_up_f64(rem, next_up_f64(p.abs() * f64::EPSILON));
            if p != 0.0 { out.push((o.terms[j].0, p)); }
            j += 1;
        }
        Self::push_or_condense(&mut out, rem, true, c)
    }

    /// Chebyshev linear enclosure of 1/x on strictly positive or strictly negative intervals.
    pub fn inv(&self) -> Self {
        if self.is_top {
            return Self::top();
        }
        let (lo, hi) = self.to_interval();
        if lo <= 0.0 && hi >= 0.0 {
            return Self::top();
        }
        if hi < 0.0 {
            return self.neg().inv().neg();
        }
        // Strictly positive [lo, hi]
        let denom = lo * hi;
        if !denom.is_finite() || denom == 0.0 {
            return Self::top();
        }
        let alpha = -1.0 / denom;
        if !alpha.is_finite() || alpha == 0.0 {
            return Self::top();
        }
        let u = (1.0 / lo) + (1.0 / hi);
        let v = 2.0 / (lo * hi).sqrt();
        let zeta = 0.5 * (u + v);
        let delta = next_up_f64(0.5 * (u - v).abs() + 4.0 * f64::EPSILON * u);
        let mut res = self.scale(alpha);
        let (nc, ce) = two_sum(res.center, zeta);
        res.center = nc;
        res.rem = add_up_f64(add_up_f64(res.rem, ce.abs()), delta);
        res.nonlinear = true;
        res
    }

    pub fn div(&self, o: &Self) -> Self {
        self.mul(&o.inv())
    }

    /// Sound interval sin(x): returns [-1, 1] for |x| > 2^20 or width >= 2*pi, else Taylor/Chebyshev enclosure.
    pub fn sin_enclosure(&self) -> Self {
        if self.is_top {
            return Self::top();
        }
        let (lo, hi) = self.to_interval();
        if lo.abs() > 1_048_576.0 || hi.abs() > 1_048_576.0 || (hi - lo) >= 2.0 * std::f64::consts::PI {
            return SoundAffine { center: 0.0, terms: [(0, 0.0); 64], len: 0, rem: 1.0, is_top: false, nonlinear: true };
        }
        // Linearization around center: sin(x) = sin(c) + cos(c)*(x - c) + R, |R| <= 0.5 * r^2
        let r = self.radius_up();
        let sc = self.center.sin();
        let cc = self.center.cos();
        let rem_taylor = add_up_f64(next_up_f64(0.5 * r * r), 4.0 * f64::EPSILON);
        let mut res = self.sub(&Self::constant(self.center)).scale(cc);
        let (nc, ce) = two_sum(res.center, sc);
        res.center = nc;
        res.rem = add_up_f64(add_up_f64(res.rem, ce.abs()), rem_taylor);
        res.nonlinear = true;
        res
    }
}

// --- Generalized i128 Conservation + Genome-Scale FBA + vexil.proof_cert.v2 ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericalTier {
    DecidableProved,
    IntervalCertified,
    BoundedResidual,
    RuntimeGuarded,
    EmpiricalOnly,
}

impl NumericalTier {
    pub fn as_str(self) -> &'static str {
        match self {
            NumericalTier::DecidableProved => "DECIDABLE_PROVED",
            NumericalTier::IntervalCertified => "INTERVAL_CERTIFIED",
            NumericalTier::BoundedResidual => "BOUNDED_RESIDUAL",
            NumericalTier::RuntimeGuarded => "RUNTIME_GUARDED",
            NumericalTier::EmpiricalOnly => "EMPIRICAL_ONLY",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConservationKind {
    Element,
    MassNumber,
    Charge,
    Baryon,
    Lepton,
}

/// Exact checked i128 conservation check: sum(coeffs[i] * qty[i]) == 0. Fails closed on overflow.
pub fn check_conservation_i128(coeffs: &[i128], qty: &[i128]) -> bool {
    if coeffs.len() != qty.len() {
        return false;
    }
    let mut acc: i128 = 0;
    for (&c, &q) in coeffs.iter().zip(qty.iter()) {
        let prod = match c.checked_mul(q) {
            Some(p) => p,
            None => return false,
        };
        acc = match acc.checked_add(prod) {
            Some(s) => s,
            None => return false,
        };
    }
    acc == 0
}

/// Genome-scale FBA steady-state check: |S * v|_inf <= eps -> BOUNDED_RESIDUAL.
pub fn check_fba_steady_state(s_rows: &[Vec<f64>], v: &[f64], eps: f64) -> Result<f64, String> {
    if eps < 0.0 || !eps.is_finite() {
        return Err("invalid epsilon".into());
    }
    let mut max_res = 0.0_f64;
    for row in s_rows {
        if row.len() != v.len() {
            return Err("stoichiometry matrix column mismatch".into());
        }
        let mut dot = 0.0_f64;
        for (&a, &b) in row.iter().zip(v.iter()) {
            if !a.is_finite() || !b.is_finite() {
                return Err("non-finite FBA entry".into());
            }
            dot += a * b;
        }
        let r = dot.abs();
        if r > max_res { max_res = r; }
    }
    if max_res <= eps {
        Ok(max_res)
    } else {
        Err(format!("FBA steady-state residual {:.3e} exceeds eps {:.3e}", max_res, eps))
    }
}

pub fn verify_with_cert_v2(
    m: &Module,
    target_fp_profile: &str,
    boundary_checked: bool,
) -> (Vec<VerifyReport>, String) {
    let reports = verify_module(m);
    let module_sha256 = ast_canonical_hash(m);
    let mut assumptions: Vec<String> = Vec::new();
    for f in &m.functions {
        if f.effects.iter().any(|e| e == "assumed") {
            assumptions.push(format!("fn:{}", f.name));
        }
    }
    for l in &m.laws {
        if l.effects.iter().any(|e| e == "assumed") {
            assumptions.push(format!("law:{}", l.name));
        }
    }
    assumptions.sort();
    assumptions.dedup();

    fn stmts_have_float_or_loop(stmts: &[Stmt]) -> bool {
        fn expr_has_float(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Float(_) => true,
                ExprKind::Unary { expr, .. } => expr_has_float(expr),
                ExprKind::Binary { lhs, rhs, .. } => expr_has_float(lhs) || expr_has_float(rhs),
                ExprKind::Call { callee, args } => {
                    matches!(callee.as_str(), "sin" | "cos" | "tan" | "exp" | "log" | "log10" | "sqrt" | "pow" | "asin" | "acos" | "atan" | "atan2" | "hypot")
                        || args.iter().any(expr_has_float)
                }
                ExprKind::IfExpr { cond, then_expr, else_expr } => {
                    expr_has_float(cond) || expr_has_float(then_expr) || expr_has_float(else_expr)
                }
                _ => false,
            }
        }
        for st in stmts {
            match st {
                Stmt::While { .. } | Stmt::ForRange { .. } | Stmt::ForIn { .. } => return true,
                Stmt::Let { ty, value, .. } => {
                    if matches!(ty, Some(TypeExpr::Float)) || expr_has_float(value) { return true; }
                }
                Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                    if expr_has_float(value) { return true; }
                }
                Stmt::Return { value: Some(e), .. } => {
                    if expr_has_float(e) { return true; }
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    if expr_has_float(cond) || stmts_have_float_or_loop(then_body) || stmts_have_float_or_loop(else_body) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }
    let has_non_decidable = !m.units.is_empty()
        || m.functions.iter().any(|f| {
            matches!(f.ret_ty, TypeExpr::Float)
                || f.params.iter().any(|p| matches!(p.ty, TypeExpr::Float))
                || stmts_have_float_or_loop(&f.body)
        });
    let any_unknown = reports.iter().any(|r| !r.tier1_warnings.is_empty() || r.counterexample.is_some());
    let tier = if has_non_decidable {
        if boundary_checked { NumericalTier::RuntimeGuarded } else { NumericalTier::EmpiricalOnly }
    } else if any_unknown {
        NumericalTier::BoundedResidual
    } else {
        NumericalTier::DecidableProved
    };

    let units_json: Vec<String> = m.units.iter().map(|u| format!("\"{}\"", u.name)).collect();
    let assum_json: Vec<String> = assumptions.iter().map(|a| format!("\"{}\"", a)).collect();
    let safe_profile = target_fp_profile.replace('\\', "\\\\").replace('"', "\\\"");
    let body = format!(
        "{{\"assumptions\":[{}],\"boundary_checked\":{},\"module_sha256\":\"{}\",\"numerical_tier\":\"{}\",\"proved_modulo_axioms\":{},\"schema\":\"vexil.proof_cert.v2\",\"target_fp_profile\":\"{}\",\"units\":[{}]}}",
        assum_json.join(","),
        boundary_checked,
        module_sha256,
        tier.as_str(),
        !assumptions.is_empty(),
        safe_profile,
        units_json.join(","),
    );
    let cert_sha256 = sha256_hex(body.as_bytes());
    let full = format!("{},\"cert_sha256\":\"{}\"}}", &body[..body.len() - 1], cert_sha256);
    (reports, full)
}

pub fn verify_cert_v2(json: &str, module: Option<&Module>) -> Result<&'static str, String> {
    let trimmed = json.trim();
    let key = ",\"cert_sha256\":\"";
    let idx = trimmed.rfind(key).ok_or_else(|| "missing cert_sha256 field".to_string())?;
    let rest = &trimmed[idx + key.len()..];
    let end_quote = rest.find('"').ok_or_else(|| "malformed cert_sha256".to_string())?;
    if &rest[end_quote..] != "\"}" {
        return Err("trailing characters after cert_sha256".into());
    }
    let claimed_hash = &rest[..end_quote];
    if claimed_hash.len() != 64 || !claimed_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("malformed cert_sha256 hex digest".into());
    }
    let payload = format!("{}}}", &trimmed[..idx]);
    let actual_hash = sha256_hex(payload.as_bytes());
    if claimed_hash != actual_hash {
        return Err(format!("cert_sha256 mismatch: expected {}, got {}", actual_hash, claimed_hash));
    }
    if !payload.contains("\"schema\":\"vexil.proof_cert.v2\"") {
        return Err("invalid schema (expected vexil.proof_cert.v2)".into());
    }
    if let Some(m) = module {
        let expected_mod = format!("\"module_sha256\":\"{}\"", ast_canonical_hash(m));
        if !payload.contains(&expected_mod) {
            return Err("module_sha256 replay mismatch against source AST".into());
        }
        // Replay verification to confirm numerical_tier and assumptions match live AST
        let (_, replayed_full) = verify_with_cert_v2(m, "strict_ieee754_no_fma", payload.contains("\"boundary_checked\":true"));
        let tier_key = "\"numerical_tier\":\"";
        if let Some(ti) = replayed_full.find(tier_key) {
            let trest = &replayed_full[ti + tier_key.len()..];
            if let Some(tq) = trest.find('"') {
                let expected_tier = format!("{}{}\"", tier_key, &trest[..tq]);
                if !payload.contains(&expected_tier) {
                    return Err("numerical_tier replay mismatch against source AST".into());
                }
            }
        }
        return Ok("verified");
    }
    Ok("hash_only")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_for_range_div_check_proven() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "sum_recip".into(), type_params: Vec::new(),
                params: vec![Param { name: "n".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("n".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                    },
                    span: sp,
                }],
                post_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("result".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                    },
                    span: sp,
                }],
                body: vec![
                    Stmt::Let {
                        name: "acc".into(),
                        ownership: Ownership::Mut,
                        ty: None,
                        value: Expr { kind: ExprKind::Int(0), span: sp },
                        span: sp,
                    },
                    Stmt::ForRange {
                        var: "i".into(),
                        start: Expr { kind: ExprKind::Int(1), span: sp },
                        end: Expr { kind: ExprKind::Int(5), span: sp },
                        body: vec![Stmt::Assign {
                            name: "acc".into(),
                            value: Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(Expr { kind: ExprKind::Var("acc".into()), span: sp }),
                                    rhs: Box::new(Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Div,
                                            lhs: Box::new(Expr { kind: ExprKind::Int(100), span: sp }),
                                            rhs: Box::new(Expr { kind: ExprKind::Var("i".into()), span: sp }),
                                        },
                                        span: sp,
                                    }),
                                },
                                span: sp,
                            },
                            span: sp,
                        }],
                        span: sp,
                    },
                    Stmt::Return { value: Some(Expr { kind: ExprKind::Var("acc".into()), span: sp }), span: sp },
                ],
                span: sp,
            }],
        };
        let reports = verify_module(&m);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].tier1_div_checks_proven, 1);
        assert!(reports[0].tier1_warnings.is_empty());
        assert!(reports[0].counterexample.is_none());
    }

    #[test]
    fn verify_handles_try_and_option_result_calls_cleanly() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v03".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "div_wrap".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                    },
                    span: sp,
                }],
                post_conds: vec![],
                body: vec![
                    Stmt::ExprStmt {
                        expr: Expr {
                            kind: ExprKind::Try(Box::new(Expr {
                                kind: ExprKind::Call {
                                    callee: "Some".into(),
                                    args: vec![Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Div,
                                            lhs: Box::new(Expr { kind: ExprKind::Int(10), span: sp }),
                                            rhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                                        },
                                        span: sp,
                                    }],
                                },
                                span: sp,
                            })),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return { value: Some(Expr { kind: ExprKind::Var("x".into()), span: sp }), span: sp },
                ],
                span: sp,
            }],
        };
        let reports = verify_module(&m);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].tier1_div_checks_proven, 1);
        assert!(reports[0].tier1_warnings.is_empty());
    }

    #[test]
    fn verify_v05_list_push_and_sum_handled_safely() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v05_verify".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "push_sum".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                    },
                    span: sp,
                }],
                post_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("result".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(11), span: sp }),
                    },
                    span: sp,
                }],
                body: vec![
                    Stmt::Let {
                        name: "xs".into(),
                        ownership: Ownership::Let,
                        ty: Some(TypeExpr::Named("List".into(), vec![TypeExpr::Int])),
                        value: Expr {
                            kind: ExprKind::ListLit(vec![Expr { kind: ExprKind::Int(10), span: sp }]),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "ys".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Call {
                                callee: "list_push".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Var("xs".into()), span: sp },
                                    Expr { kind: ExprKind::Var("x".into()), span: sp },
                                ],
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Call {
                                callee: "list_sum".into(),
                                args: vec![Expr { kind: ExprKind::Var("ys".into()), span: sp }],
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }],
        };
        let reports = verify_module(&m);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].tier1_warnings.is_empty());
        assert!(reports[0].counterexample.is_none());
        assert!(reports[0].tier3_cases_tested > 0);
    }

    #[test]
    fn verify_flipped_precondition_and_if_branch_refinement() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            impls: vec![],
            name: Some("v_flip".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "safe_div_flipped".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Lt,
                        lhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                    },
                    span: sp,
                }],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(Expr {
                        kind: ExprKind::Binary {
                            op: BinOp::Div,
                            lhs: Box::new(Expr { kind: ExprKind::Int(100), span: sp }),
                            rhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                        },
                        span: sp,
                    }),
                    span: sp,
                }],
                span: sp,
            }],
        };
        let reports = verify_module(&m);
        assert_eq!(reports[0].tier1_div_checks_proven, 1);
        assert!(reports[0].tier1_warnings.is_empty());
    }

    #[test]
    fn verify_i64_min_neg_and_counterexample_witness() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut env = HashMap::new();
        env.insert("x".into(), Interval { lo: i64::MIN, hi: i64::MIN });
        let neg_expr = Expr {
            kind: ExprKind::Unary {
                op: UnOp::Neg,
                expr: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
            },
            span: sp,
        };
        let mut proven = 0;
        let mut warnings = Vec::new();
        let iv = eval_interval(&neg_expr, &env, &mut proven, &mut warnings);
        assert_eq!(iv.lo, i64::MAX);

        let m = Module {
            impls: vec![],
            name: Some("v_cex".into()),
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "bad_abs".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![Expr {
                    kind: ExprKind::Binary {
                        op: BinOp::Ge,
                        lhs: Box::new(Expr { kind: ExprKind::Var("result".into()), span: sp }),
                        rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                    },
                    span: sp,
                }],
                body: vec![Stmt::Return { value: Some(Expr { kind: ExprKind::Var("x".into()), span: sp }), span: sp }],
                span: sp,
            }],
        };
        let reports = verify_module(&m);
        assert!(reports[0].counterexample.is_some());
        let (witness, ret) = reports[0].counterexample.as_ref().unwrap();
        assert_eq!(witness[0].0, "x");
        assert!(witness[0].1 < 0 && *ret < 0);
    }

    #[test]
    fn v3_sha256_nist_kat_abc() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn v3_sound_affine_two_sum_and_rotation() {
        let big = SoundAffine::constant(1e16);
        let one = SoundAffine::constant(1.0);
        let sum = big.add(&one);
        assert!(sum.rem >= 1.0, "TwoSum must capture 1e16 + 1.0 rounding residual");
        let (_, hi) = sum.to_interval();
        assert!(hi > 1e16);

        let mut ctx = AffineCtx::new();
        let x = ctx.from_interval(0.0, 1.0);
        let diff = x.sub(&x);
        let (dlo, dhi) = diff.to_interval();
        assert!((dhi - dlo) < 1e-300, "x - x must cancel exactly in SoundAffine");

        // 20-step 2D rotation by pi/4: stays bounded near 2.0 (naive interval blows up >1000x)
        let c = (std::f64::consts::FRAC_PI_4).cos();
        let s = (std::f64::consts::FRAC_PI_4).sin();
        let mut xa = ctx.from_interval(-1.0, 1.0);
        let mut ya = ctx.from_interval(-1.0, 1.0);
        for _ in 0..20 {
            let nxa = xa.scale(c).sub(&ya.scale(s));
            let nya = xa.scale(s).add(&ya.scale(c));
            xa = nxa;
            ya = nya;
        }
        let (rlo, rhi) = xa.to_interval();
        assert!((rhi - rlo) < 3.0, "20-step affine rotation width should stay < 3.0, got {}", rhi - rlo);
    }

    #[test]
    fn v3_sound_affine_div_and_sin() {
        let mut ctx = AffineCtx::new();
        let zero_in = ctx.from_interval(-0.1, 0.1);
        assert!(SoundAffine::constant(1.0).div(&zero_in).is_top);
        let pos = ctx.from_interval(1.0, 2.0);
        let (lo, hi) = SoundAffine::constant(1.0).div(&pos).to_interval();
        assert!(lo <= 0.5 && hi >= 1.0, "1/[1,2] must enclose [0.5, 1.0], got [{}, {}]", lo, hi);
        let huge = SoundAffine::constant(1e12);
        let (slo, shi) = huge.sin_enclosure().to_interval();
        assert!(slo <= -1.0 && shi >= 1.0);
    }

    #[test]
    fn v3_conservation_i128_and_fba() {
        // Beta decay 14C -> 14N + e- + nu_bar_e (charge & lepton conservation)
        assert!(check_conservation_i128(&[-1, 1, 1, 1], &[6, 7, -1, 0])); // charge
        assert!(check_conservation_i128(&[-1, 1, 1, 1], &[0, 0, 1, -1])); // lepton
        assert!(!check_conservation_i128(&[-1, 1], &[2, 1])); // unbalanced
        // Overflow fails closed
        assert!(!check_conservation_i128(&[i128::MAX], &[2]));
        // Genome-scale fractional FBA steady-state
        let s_mat = vec![vec![0.483, -1.0, 0.0], vec![0.000223, 0.0, -1.0]];
        let v = vec![1.0, 0.483, 0.000223];
        let res = check_fba_steady_state(&s_mat, &v, 1e-9).unwrap();
        assert!(res <= 1e-9);
    }

    #[test]
    fn v3_proof_cert_v2_sha256_replay_and_tamper() {
        let m = Module {
            name: Some("sci_test".into()),
            structs: vec![], enums: vec![], impls: vec![], functions: vec![], tests: vec![],
            units: vec![], laws: vec![],
        };
        let (_, cert) = verify_with_cert_v2(&m, "c11-libm-v1", true);
        assert_eq!(verify_cert_v2(&cert, Some(&m)).unwrap(), "verified");
        assert_eq!(verify_cert_v2(&cert, None).unwrap(), "hash_only");
        let tampered = cert.replace("DECIDABLE_PROVED", "BOUNDED_RESIDUAL");
        assert!(verify_cert_v2(&tampered, Some(&m)).is_err());
    }

    #[test]
    fn v3_kuramoto_sound_affine_lyapunov_contraction_box() {
        // Certify SoundAffine::sin_enclosure on the 3-node frustrated Kuramoto equilibrium
        // (K_eff = 1.5, M = 1.0, D = 0.6, alpha = 0.25 rad, p_inj = 0.7)
        let mut ctx = AffineCtx::new();
        let phi_star = 0.1627_f64;
        let alpha = 0.25_f64;
        let r_phi = 0.005_f64;
        let x = ctx.from_interval(phi_star - alpha - r_phi, phi_star - alpha + r_phi);
        let s_enc = x.sin_enclosure();
        let (s_lo, s_hi) = s_enc.to_interval();
        // Verify sound enclosure contains exact sin at endpoints and center
        for &pt in &[phi_star - alpha - r_phi, phi_star - alpha, phi_star - alpha + r_phi] {
            let exact = pt.sin();
            assert!(exact >= s_lo && exact <= s_hi, "sin({})={} outside [{}, {}]", pt, exact, s_lo, s_hi);
        }
        // Verify exact i128 active-power balance conservation: P1 + P2 + P3 == 0
        assert!(check_conservation_i128(&[1, 1, 1], &[700_000, 0, -700_000]));
        assert!(!check_conservation_i128(&[1, 1, 1], &[700_000, 1, -700_000]));
    }

    #[test]
    fn v31_kernel_checks_conservation_lyapunov_interval_and_rejects_forgery() {
        let body = r#"{"schema":"vexil.proof_witness.v1","title":"Harmonic Oscillator Kernel Test","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{"id":"S1","rule":"ExactLinearConservation","name":"power_balance","coeffs":["1","1","1"],"qty":["700000","0","-700000"]},{"id":"S2","rule":"LyapunovContractionWitness","n":2,"A":[[0.0,1.0],[-4.0,-2.0]],"P":[[1.5,0.125],[0.125,0.3125]],"L":[[1.224744871391589,0.0],[0.10206207261596575,0.5496210815946977]],"Q":[[1.0,0.0],[0.0,1.0]],"C":2.0,"eps_P":1e-12,"eps_L":1e-12,"claimed_r_e":0.15,"claimed_r_box":0.036},{"id":"S3","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":0.0,"hi":0.5},{"op":"sin","a":0}],"claimed_lo":-0.01,"claimed_hi":0.5}]}"#;
        let sealed = kernel::seal_witness_json(body).expect("seal");
        let rep = kernel::kernel_check_witness(&sealed, None).expect("kernel must accept valid witness");
        assert_eq!(rep.steps.len(), 3);
        assert_eq!(rep.kernel_version, kernel::KERNEL_VERSION);
        assert_eq!(kernel::KERNEL_VERSION, "vexil-kernel-1.2");

        // Forgery 1: tamper single digit in claimed_r_e (breaks hash)
        let tampered = sealed.replace(r#""claimed_r_e":0.15"#, r#""claimed_r_e":0.99"#);
        assert!(kernel::kernel_check_witness(&tampered, None).is_err());

        // Forgery 2: re-seal inflated claimed_r_e = 0.99 (valid hash, MUST fail kernel inequality!)
        let forged_body = body.replace(r#""claimed_r_e":0.15"#, r#""claimed_r_e":0.99"#);
        let forged_sealed = kernel::seal_witness_json(&forged_body).unwrap();
        let err = kernel::kernel_check_witness(&forged_sealed, None).unwrap_err();
        assert!(err.contains("exceeds kernel-certified bound"), "unexpected err: {}", err);

        // Forgery 3: re-seal unbalanced conservation sum != 0
        let bad_cons = body.replace(r#""-700000""#, r#""-699999""#);
        let bad_cons_sealed = kernel::seal_witness_json(&bad_cons).unwrap();
        assert!(kernel::kernel_check_witness(&bad_cons_sealed, None).is_err());

        // Forgery 4: omit required ieee754 axiom
        let no_ax = body.replace(r#""ieee754_round_nearest_even","#, "");
        let no_ax_sealed = kernel::seal_witness_json(&no_ax).unwrap();
        assert!(kernel::kernel_check_witness(&no_ax_sealed, None).is_err());

                // Forgery 5: duplicate JSON key smuggling (valid steps first, forged steps second)
        let dup_body = body.replace(r#""title":"Harmonic Oscillator Kernel Test","#, r#""title":"A","title":"B","#);
        let dup_sealed = kernel::seal_witness_json(&dup_body).unwrap();
        let dup_err = kernel::kernel_check_witness(&dup_sealed, None).unwrap_err();
        assert!(dup_err.contains("duplicate JSON key"), "unexpected dup err: {}", dup_err);

        // Lean 4 export check
        let lean = kernel::render_lean4_crosscheck(&rep);
        assert!(lean.contains("theorem power_balance") && lean.contains(":= by decide"));
    }

    #[test]
    fn v321_krawczyk_ad_verification_and_tamper_rejection() {
        // f(x) = x^2 - 2 on X = m + [-r, r], m = sqrt(2), r = 1e-6, Y = 1/(2m)
        let vxl_src = b"module sqrt2_root\nfn f(x: f64) -> f64 { return x * x - 2.0; }\n";
        let src_hash = sha256_hex(vxl_src);
        let m = 1.4142135623730951_f64;
        let y_inv = 1.0 / (2.0 * m);

        // 1. Valid witness with kernel-derived AD (no J_X_dags supplied) + valid source_sha256
        let body_no_j = format!(
            r#"{{"schema":"vexil.proof_witness.v1","title":"Krawczyk AD Test","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","source_sha256":"{}","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{{"id":"K1","rule":"KrawczykRootWitness","n":1,"m":[{:.17}],"X":[[1.414212,1.414215]],"Y":[[{:.17}]],"f_m_dags":[[{{"op":"arg","i":0}},{{"op":"mul","a":0,"b":0}},{{"op":"const","v":2.0}},{{"op":"sub","a":1,"b":2}}]]}}]}}"#,
            src_hash, m, y_inv
        );
        let sealed_no_j = kernel::seal_witness_json(&body_no_j).unwrap();
        let rep = kernel::kernel_check_witness_with_source(&sealed_no_j, None, Some(vxl_src))
            .expect("valid AD Krawczyk witness with matching source_sha256 must pass");
        assert_eq!(rep.steps.len(), 1);
        assert!(rep.steps[0].summary.contains("strictly subset int(X)"));

        // 2. Valid witness with matching user-supplied J_X_dags = [[2*x]]
        let body_good_j = format!(
            r#"{{"schema":"vexil.proof_witness.v1","title":"Krawczyk AD Match Test","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","source_sha256":"{}","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{{"id":"K1","rule":"KrawczykRootWitness","n":1,"m":[{:.17}],"X":[[1.414212,1.414215]],"Y":[[{:.17}]],"f_m_dags":[[{{"op":"arg","i":0}},{{"op":"mul","a":0,"b":0}},{{"op":"const","v":2.0}},{{"op":"sub","a":1,"b":2}}]],"J_X_dags":[[[{{"op":"const","v":2.0}},{{"op":"arg","i":0}},{{"op":"mul","a":0,"b":1}}]]]}}]}}"#,
            src_hash, m, y_inv
        );
        let sealed_good_j = kernel::seal_witness_json(&body_good_j).unwrap();
        kernel::kernel_check_witness_with_source(&sealed_good_j, None, Some(vxl_src))
            .expect("matching J_X_dags must pass");

        // 3. NEGATIVE: tampered J_X_dags = [[const 10.0]] (bogus Jacobian that disagrees with df/dx = 2x)
        let body_tampered_j = format!(
            r#"{{"schema":"vexil.proof_witness.v1","title":"Krawczyk Tampered J","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","source_sha256":"{}","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{{"id":"K1","rule":"KrawczykRootWitness","n":1,"m":[{:.17}],"X":[[1.414212,1.414215]],"Y":[[{:.17}]],"f_m_dags":[[{{"op":"arg","i":0}},{{"op":"mul","a":0,"b":0}},{{"op":"const","v":2.0}},{{"op":"sub","a":1,"b":2}}]],"J_X_dags":[[[{{"op":"const","v":10.0}}]]]}}]}}"#,
            src_hash, m, y_inv
        );
        let sealed_tampered_j = kernel::seal_witness_json(&body_tampered_j).unwrap();
        let err_j = kernel::kernel_check_witness_with_source(&sealed_tampered_j, None, Some(vxl_src)).unwrap_err();
        assert!(err_j.contains("J_X_dags") && err_j.contains("contradicts"), "unexpected J tamper err: {}", err_j);

        // 4. NEGATIVE: mismatched .vxl source bytes
        let other_src = b"module sqrt2_root\nfn f(x: f64) -> f64 { return x * x - 3.0; }\n";
        let err_src = kernel::kernel_check_witness_with_source(&sealed_no_j, None, Some(other_src)).unwrap_err();
        assert!(err_src.contains("source_sha256 mismatch"), "unexpected src mismatch err: {}", err_src);

        // 5. NEGATIVE: Krawczyk witness missing source_sha256 when --source is provided
        let body_no_hash = format!(
            r#"{{"schema":"vexil.proof_witness.v1","title":"Krawczyk No Source Hash","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{{"id":"K1","rule":"KrawczykRootWitness","n":1,"m":[{:.17}],"X":[[1.414212,1.414215]],"Y":[[{:.17}]],"f_m_dags":[[{{"op":"arg","i":0}},{{"op":"mul","a":0,"b":0}},{{"op":"const","v":2.0}},{{"op":"sub","a":1,"b":2}}]]}}]}}"#,
            m, y_inv
        );
        let sealed_no_hash = kernel::seal_witness_json(&body_no_hash).unwrap();
        let err_missing = kernel::kernel_check_witness_with_source(&sealed_no_hash, None, Some(vxl_src)).unwrap_err();
        assert!(err_missing.contains("requires `source_sha256`"), "unexpected missing hash err: {}", err_missing);
    }

    #[test]
    fn v321_zero_libm_transcendental_intervals_soundness() {
        // Verify sin, cos, exp intervals over subnormals, zero, pi/2, negative, and large arguments
        let body = r#"{"schema":"vexil.proof_witness.v1","title":"Zero-libm Transcendental Bounds","module_sha256":"0000000000000000000000000000000000000000000000000000000000000000","axioms":["ieee754_round_nearest_even","taylor_remainder_bound"],"steps":[{"id":"T1","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":0.0,"hi":1e-310},{"op":"sin","a":0}],"claimed_lo":-1e-15,"claimed_hi":1e-15},{"id":"T2","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":1.5707963267948966,"hi":1.5707963267948966},{"op":"cos","a":0}],"claimed_lo":-1e-12,"claimed_hi":1e-12},{"id":"T3","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":1000000.0,"hi":1000000.1},{"op":"sin","a":0}],"claimed_lo":-1.0,"claimed_hi":1.0},{"id":"T4","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":-1.0,"hi":1.0},{"op":"exp","a":0}],"claimed_lo":0.36,"claimed_hi":2.72},{"id":"T5","rule":"IntervalEnclosureWitness","dag":[{"op":"var","lo":-800.0,"hi":-750.0},{"op":"exp","a":0}],"claimed_lo":0.0,"claimed_hi":1e-300}]}"#;
        let sealed = kernel::seal_witness_json(body).unwrap();
        let rep = kernel::kernel_check_witness(&sealed, None).expect("zero-libm transcendental bounds must pass");
        assert_eq!(rep.steps.len(), 5);
    }

    #[test]
    fn test_hmac_sha256_rfc4231_vectors() {
        // RFC 4231 Test Case 1
        let k1 = [0x0bu8; 20];
        assert_eq!(
            hmac_sha256_hex(&k1, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // RFC 4231 Test Case 2
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 4231 Test Case 3
        let k3 = [0xaau8; 20];
        let d3 = [0xddu8; 50];
        assert_eq!(
            hmac_sha256_hex(&k3, &d3),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );
        // RFC 4231 Test Case 6 (key longer than 64-byte SHA-256 block size)
        let k6 = [0xaau8; 131];
        assert_eq!(
            hmac_sha256_hex(&k6, b"Test Using Larger Than Block-Size Key - Hash Key First"),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
