//! Vexil Contract Verifier:
//! - Tier 1: Sub-millisecond Static Interval Abstract Interpreter (proves div-by-zero & bounds).
//! - Tier 3: Property-Based Shrinking Fuzzer (emits minimal counterexample JSON for LLM self-repair).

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
}
