//! Vexil Optimization IR & Compiler-Embedded Decision Model (`--opt-policy=deterministic|learned`).
//!
//! Implements a bit-exact, zero-float pure-Rust 1.58-bit ternary ({-1, 0, +1}) Graph-JEPA
//! latent cost predictor + fixed-point `i32` Q10 GBDT pass selector (`weights_v03`).
//! Strictly semantics-preserving: it ONLY chooses discrete optimization flags (inline, unroll,
//! algebraic folding, DCE).

pub mod weights_v03;

use vexil_ast::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptPolicyMode {
    Deterministic,
    Learned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptDecision {
    pub fn_name: String,
    pub policy_used: &'static str,
    pub latent_hash: u64,
    pub ood_fallback: bool,
    pub inline_hint: bool,
    pub unroll_hint: bool,
    pub const_folds: usize,
    pub algebraic_rewrites: usize,
    pub predicted_cycle_gain_pct: i32,
}

#[derive(Debug, Clone, Default)]
struct FnFeatures {
    stmt_count: i32,
    loop_count: i32,
    branch_count: i32,
    call_count: i32,
    arith_count: i32,
    param_count: i32,
    effect_count: i32,
    is_recursive: i32,
}

fn extract_features(f: &FnDecl) -> FnFeatures {
    let mut feat = FnFeatures {
        param_count: f.params.len() as i32,
        effect_count: f.effects.len() as i32,
        ..Default::default()
    };
    fn walk_expr(e: &Expr, fname: &str, feat: &mut FnFeatures) {
        match &e.kind {
            ExprKind::Binary { lhs, rhs, .. } => {
                feat.arith_count = feat.arith_count.saturating_add(1);
                walk_expr(lhs, fname, feat);
                walk_expr(rhs, fname, feat);
            }
            ExprKind::Unary { expr, .. } | ExprKind::Field { target: expr, .. } => {
                walk_expr(expr, fname, feat);
            }
            ExprKind::Try(expr) => {
                feat.branch_count = feat.branch_count.saturating_add(1);
                walk_expr(expr, fname, feat);
            }
            ExprKind::Call { callee, args } => {
                feat.call_count = feat.call_count.saturating_add(1);
                if callee == fname { feat.is_recursive = 1; }
                for a in args { walk_expr(a, fname, feat); }
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, v) in fields { walk_expr(v, fname, feat); }
            }
            ExprKind::ListLit(elems) => {
                for el in elems { walk_expr(el, fname, feat); }
            }
            ExprKind::Index { target, index } => {
                walk_expr(target, fname, feat);
                walk_expr(index, fname, feat);
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                feat.branch_count = feat.branch_count.saturating_add(1);
                walk_expr(cond, fname, feat);
                walk_expr(then_expr, fname, feat);
                walk_expr(else_expr, fname, feat);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                feat.call_count = feat.call_count.saturating_add(1);
                walk_expr(receiver, fname, feat);
                for a in args { walk_expr(a, fname, feat); }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args { walk_expr(a, fname, feat); }
            }
            ExprKind::Closure { body, .. } => walk_expr(body, fname, feat),
            _ => {}
        }
    }
    fn walk_stmts(stmts: &[Stmt], fname: &str, feat: &mut FnFeatures) {
        for s in stmts {
            feat.stmt_count = feat.stmt_count.saturating_add(1);
            match s {
                Stmt::Let { value, .. } | Stmt::Assign { value, .. } | Stmt::FieldAssign { value, .. } | Stmt::Fail { value, .. } => {
                    walk_expr(value, fname, feat);
                }
                Stmt::IndexAssign { index, value, .. } => {
                    walk_expr(index, fname, feat);
                    walk_expr(value, fname, feat);
                }
                Stmt::Guard { cond, else_stmt, .. } => {
                    feat.branch_count = feat.branch_count.saturating_add(1);
                    walk_expr(cond, fname, feat);
                    walk_stmts(std::slice::from_ref(else_stmt.as_ref()), fname, feat);
                }
                Stmt::If { cond, then_body, else_body, .. } => {
                    feat.branch_count = feat.branch_count.saturating_add(1);
                    walk_expr(cond, fname, feat);
                    walk_stmts(then_body, fname, feat);
                    walk_stmts(else_body, fname, feat);
                }
                Stmt::While { cond, body, .. } => {
                    feat.loop_count = feat.loop_count.saturating_add(1);
                    walk_expr(cond, fname, feat);
                    walk_stmts(body, fname, feat);
                }
                Stmt::ForRange { start, end, body, .. } => {
                    feat.loop_count = feat.loop_count.saturating_add(1);
                    walk_expr(start, fname, feat);
                    walk_expr(end, fname, feat);
                    walk_stmts(body, fname, feat);
                }
                Stmt::ForIn { iter, body, .. } => {
                    feat.loop_count = feat.loop_count.saturating_add(1);
                    walk_expr(iter, fname, feat);
                    walk_stmts(body, fname, feat);
                }
                Stmt::Break { .. } | Stmt::Continue { .. } => {
                    feat.branch_count = feat.branch_count.saturating_add(1);
                }
                Stmt::Match { scrutinee, arms, .. } => {
                    feat.branch_count = feat.branch_count.saturating_add(arms.len() as i32);
                    walk_expr(scrutinee, fname, feat);
                    for arm in arms {
                        walk_stmts(&arm.body, fname, feat);
                    }
                }
                Stmt::Return { value: Some(v), .. } | Stmt::ExprStmt { expr: v, .. } => {
                    walk_expr(v, fname, feat);
                }
                Stmt::Return { value: None, .. } => {}
            }
        }
    }
    walk_stmts(&f.body, &f.name, &mut feat);
    feat
}

/// Pure-integer OOD gate + trained 1.58-bit ternary JEPA-IR & Q10 GBDT pass selector.
fn decide_passes(f: &FnDecl, mode: OptPolicyMode) -> OptDecision {
    let feat = extract_features(f);
    let raw_features: [i32; weights_v03::FEATURE_DIM] = [
        feat.stmt_count,
        feat.loop_count,
        feat.branch_count,
        feat.call_count,
        feat.arith_count,
        feat.param_count,
        feat.effect_count,
        feat.is_recursive,
    ];

    if mode == OptPolicyMode::Deterministic {
        let z = weights_v03::ternary_jepa_encode_v03(&raw_features);
        let lhash = weights_v03::latent_hash_v03(&z);
        return OptDecision {
            fn_name: f.name.clone(),
            policy_used: "deterministic",
            latent_hash: lhash,
            ood_fallback: false,
            inline_hint: feat.stmt_count <= 8 && feat.loop_count == 0 && feat.is_recursive == 0,
            unroll_hint: feat.loop_count > 0 && feat.arith_count <= 12,
            const_folds: 0,
            algebraic_rewrites: 0,
            predicted_cycle_gain_pct: 0,
        };
    }

    // Learned 4.76 KB trained 1.58-bit ternary JEPA-IR encoder + 16-tree Q10 GBDT policy
    let pred = weights_v03::predict_policy_v03(&raw_features);
    let raw_l1: i32 = raw_features
        .iter()
        .map(|&v| v.saturating_abs())
        .fold(0i32, |acc, v| acc.saturating_add(v));
    let ood = pred.ood_fallback || raw_l1 > weights_v03::OOD_L1_THRESHOLD;

    if ood {
        return OptDecision {
            fn_name: f.name.clone(),
            policy_used: "deterministic-ood-fallback",
            latent_hash: pred.latent_hash,
            ood_fallback: true,
            inline_hint: feat.stmt_count <= 8 && feat.loop_count == 0 && feat.is_recursive == 0,
            unroll_hint: feat.loop_count > 0 && feat.arith_count <= 12,
            const_folds: 0,
            algebraic_rewrites: 0,
            predicted_cycle_gain_pct: 0,
        };
    }

    let gain = (if pred.inline_hint { 8 } else { 0 })
        + (if pred.unroll_hint { 14 } else { 0 })
        + (feat.arith_count.min(10));

    OptDecision {
        fn_name: f.name.clone(),
        policy_used: "learned-ternary-jepa-v03",
        latent_hash: pred.latent_hash,
        ood_fallback: false,
        inline_hint: pred.inline_hint,
        unroll_hint: pred.unroll_hint,
        const_folds: 0,
        algebraic_rewrites: 0,
        predicted_cycle_gain_pct: gain,
    }
}

/// Returns true only when `e` is guaranteed side-effect-free, non-trapping, and
/// does not perform early-return (`?`), calls, division/modulo, or bounds-checked indexing.
fn is_pure_expr(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Var(_) => true,
        ExprKind::EnumVariant { args, .. } => args.iter().all(is_pure_expr),
        ExprKind::Unary { expr, .. } | ExprKind::Field { target: expr, .. } => is_pure_expr(expr),
        ExprKind::Binary { op, lhs, rhs } => {
            !matches!(op, BinOp::Div | BinOp::Mod) && is_pure_expr(lhs) && is_pure_expr(rhs)
        }
        ExprKind::StructInit { fields, .. } => fields.iter().all(|(_, v)| is_pure_expr(v)),
        ExprKind::ListLit(elems) => elems.iter().all(is_pure_expr),
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            is_pure_expr(cond) && is_pure_expr(then_expr) && is_pure_expr(else_expr)
        }
        ExprKind::Call { .. } | ExprKind::MethodCall { .. } | ExprKind::Index { .. } | ExprKind::Try(_) | ExprKind::Closure { .. } => false,
    }
}

/// Semantics-preserving constant folding + e-graph-style algebraic peephole simplification.
fn opt_expr(e: &mut Expr, folds: &mut usize, rewrites: &mut usize) {
    match &mut e.kind {
        ExprKind::Unary { op, expr } => {
            opt_expr(expr, folds, rewrites);
            match (*op, &expr.kind) {
                (UnOp::Neg, ExprKind::Int(v)) => {
                    e.kind = ExprKind::Int(v.wrapping_neg());
                    *folds += 1;
                }
                (UnOp::Not, ExprKind::Bool(b)) => {
                    e.kind = ExprKind::Bool(!*b);
                    *folds += 1;
                }
                (UnOp::BitNot, ExprKind::Int(v)) => {
                    e.kind = ExprKind::Int(!*v);
                    *folds += 1;
                }
                _ => {}
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            opt_expr(lhs, folds, rewrites);
            opt_expr(rhs, folds, rewrites);
            // Constant folding (guard i64::MIN / -1 and i64::MIN % -1 to prevent Rust panic)
            if let (ExprKind::Int(a), ExprKind::Int(b)) = (&lhs.kind, &rhs.kind) {
                let folded = match op {
                    BinOp::Add => Some(ExprKind::Int(a.wrapping_add(*b))),
                    BinOp::Sub => Some(ExprKind::Int(a.wrapping_sub(*b))),
                    BinOp::Mul => Some(ExprKind::Int(a.wrapping_mul(*b))),
                    BinOp::Div if *b != 0 && !(*a == i64::MIN && *b == -1) => Some(ExprKind::Int(a / b)),
                    BinOp::Mod if *b != 0 && !(*a == i64::MIN && *b == -1) => Some(ExprKind::Int(a % b)),
                    BinOp::Eq => Some(ExprKind::Bool(a == b)),
                    BinOp::Ne => Some(ExprKind::Bool(a != b)),
                    BinOp::Lt => Some(ExprKind::Bool(a < b)),
                    BinOp::Le => Some(ExprKind::Bool(a <= b)),
                    BinOp::Gt => Some(ExprKind::Bool(a > b)),
                    BinOp::Ge => Some(ExprKind::Bool(a >= b)),
                    BinOp::BitAnd => Some(ExprKind::Int(a & b)),
                    BinOp::BitOr => Some(ExprKind::Int(a | b)),
                    BinOp::BitXor => Some(ExprKind::Int(a ^ b)),
                    BinOp::Shl => Some(ExprKind::Int(a.wrapping_shl((*b as u64 & 63) as u32))),
                    BinOp::Shr => Some(ExprKind::Int(a.wrapping_shr((*b as u64 & 63) as u32))),
                    _ => None,
                };
                if let Some(k) = folded {
                    e.kind = k;
                    *folds += 1;
                    return;
                }
            }
            // Algebraic identity rewrites (strictly semantics-preserving: never drop impure operands)
            let replacement = match (*op, &lhs.kind, &rhs.kind) {
                (BinOp::Add, _, ExprKind::Int(0)) => Some(lhs.kind.clone()),
                (BinOp::Add, ExprKind::Int(0), _) => Some(rhs.kind.clone()),
                (BinOp::Sub, _, ExprKind::Int(0)) => Some(lhs.kind.clone()),
                (BinOp::Mul, _, ExprKind::Int(1)) => Some(lhs.kind.clone()),
                (BinOp::Mul, ExprKind::Int(1), _) => Some(rhs.kind.clone()),
                (BinOp::Mul, _, ExprKind::Int(0)) if is_pure_expr(lhs) => Some(ExprKind::Int(0)),
                (BinOp::Mul, ExprKind::Int(0), _) if is_pure_expr(rhs) => Some(ExprKind::Int(0)),
                _ => None,
            };
            if let Some(k) = replacement {
                e.kind = k;
                *rewrites += 1;
            }
        }
        ExprKind::Call { args, .. } => {
            for a in args { opt_expr(a, folds, rewrites); }
        }
        ExprKind::Field { target, .. } | ExprKind::Try(target) => {
            opt_expr(target, folds, rewrites);
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields { opt_expr(v, folds, rewrites); }
        }
        ExprKind::ListLit(elems) => {
            for el in elems { opt_expr(el, folds, rewrites); }
        }
        ExprKind::Index { target, index } => {
            opt_expr(target, folds, rewrites);
            opt_expr(index, folds, rewrites);
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            opt_expr(cond, folds, rewrites);
            opt_expr(then_expr, folds, rewrites);
            opt_expr(else_expr, folds, rewrites);
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            opt_expr(receiver, folds, rewrites);
            for a in args { opt_expr(a, folds, rewrites); }
        }
        ExprKind::EnumVariant { args, .. } => {
            for a in args { opt_expr(a, folds, rewrites); }
        }
        ExprKind::Closure { body, .. } => opt_expr(body, folds, rewrites),
        _ => {}
    }
}

fn opt_stmt(s: &mut Stmt, folds: &mut usize, rewrites: &mut usize) {
    match s {
        Stmt::Let { value, .. } | Stmt::Assign { value, .. } | Stmt::FieldAssign { value, .. } | Stmt::Fail { value, .. } => {
            opt_expr(value, folds, rewrites);
        }
        Stmt::IndexAssign { index, value, .. } => {
            opt_expr(index, folds, rewrites);
            opt_expr(value, folds, rewrites);
        }
        Stmt::Guard { cond, else_stmt, .. } => {
            opt_expr(cond, folds, rewrites);
            opt_stmt(else_stmt, folds, rewrites);
        }
        Stmt::If { cond, then_body, else_body, .. } => {
            opt_expr(cond, folds, rewrites);
            opt_stmts(then_body, folds, rewrites);
            opt_stmts(else_body, folds, rewrites);
        }
        Stmt::While { cond, body, .. } => {
            opt_expr(cond, folds, rewrites);
            opt_stmts(body, folds, rewrites);
        }
        Stmt::ForRange { start, end, body, .. } => {
            opt_expr(start, folds, rewrites);
            opt_expr(end, folds, rewrites);
            opt_stmts(body, folds, rewrites);
        }
        Stmt::ForIn { iter, body, .. } => {
            opt_expr(iter, folds, rewrites);
            opt_stmts(body, folds, rewrites);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Match { scrutinee, arms, .. } => {
            opt_expr(scrutinee, folds, rewrites);
            for arm in arms.iter_mut() {
                opt_stmts(&mut arm.body, folds, rewrites);
            }
        }
        Stmt::Return { value: Some(v), .. } | Stmt::ExprStmt { expr: v, .. } => {
            opt_expr(v, folds, rewrites);
        }
        Stmt::Return { value: None, .. } => {}
    }
}

fn opt_stmts(stmts: &mut [Stmt], folds: &mut usize, rewrites: &mut usize) {
    for s in stmts.iter_mut() {
        opt_stmt(s, folds, rewrites);
    }
}

pub fn optimize_module(m: &mut Module, mode: OptPolicyMode) -> Vec<OptDecision> {
    let mut decisions = Vec::new();
    for f in &mut m.functions {
        let mut dec = decide_passes(f, mode);
        let mut folds = 0usize;
        let mut rewrites = 0usize;
        opt_stmts(&mut f.body, &mut folds, &mut rewrites);
        dec.const_folds = folds;
        dec.algebraic_rewrites = rewrites;
        decisions.push(dec);
    }
    for imp in &mut m.impls {
        for f in &mut imp.methods {
            let mut dec = decide_passes(f, mode);
            let mut folds = 0usize;
            let mut rewrites = 0usize;
            opt_stmts(&mut f.body, &mut folds, &mut rewrites);
            dec.const_folds = folds;
            dec.algebraic_rewrites = rewrites;
            decisions.push(dec);
        }
    }
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trained_ternary_weights_valid_and_under_46kb() {
        for row in weights_v03::TERNARY_ENCODER_W.iter() {
            for &w in row.iter() {
                assert!(w == -1 || w == 0 || w == 1, "non-ternary weight: {}", w);
            }
        }
        let encoder_bytes = core::mem::size_of_val(&weights_v03::TERNARY_ENCODER_W);
        let inline_node_count: usize = weights_v03::INLINE_TREES.iter().map(|t| t.len()).sum();
        let unroll_node_count: usize = weights_v03::UNROLL_TREES.iter().map(|t| t.len()).sum();
        let total_bytes = encoder_bytes
            + (inline_node_count + unroll_node_count) * core::mem::size_of::<weights_v03::GbdtNode>()
            + core::mem::size_of_val(&weights_v03::INLINE_BASE_Q10)
            + core::mem::size_of_val(&weights_v03::UNROLL_BASE_Q10);
        assert_eq!(total_bytes, weights_v03::STATIC_WEIGHT_BYTES);
        assert!(total_bytes < 46 * 1024, "weight footprint {} >= 46 KB", total_bytes);
    }

    #[test]
    fn learned_mode_uses_v03_weights_and_ood_fallback() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };

        // Normal small function -> uses trained learned-ternary-jepa-v03 policy
        let mut normal_mod = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "small_add".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(Expr {
                        kind: ExprKind::Binary {
                            op: BinOp::Add,
                            lhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                            rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                        },
                        span: sp,
                    }),
                    span: sp,
                }],
                span: sp,
            }],
        };
        let decs = optimize_module(&mut normal_mod, OptPolicyMode::Learned);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].policy_used, "learned-ternary-jepa-v03");
        assert!(!decs[0].ood_fallback);
        assert!(decs[0].inline_hint);
        assert!(!decs[0].unroll_hint);
        assert_eq!(decs[0].algebraic_rewrites, 1);

        // Extreme synthetic function with raw feature L1 > 6000 -> OOD fallback
        let mut huge_body = Vec::with_capacity(6005);
        for _ in 0..6005 {
            huge_body.push(Stmt::ExprStmt {
                expr: Expr { kind: ExprKind::Int(1), span: sp },
                span: sp,
            });
        }
        let mut ood_mod = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "huge_ood_fn".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: huge_body,
                span: sp,
            }],
        };
        let ood_decs = optimize_module(&mut ood_mod, OptPolicyMode::Learned);
        assert_eq!(ood_decs.len(), 1);
        assert_eq!(ood_decs[0].policy_used, "deterministic-ood-fallback");
        assert!(ood_decs[0].ood_fallback);
        assert!(!ood_decs[0].inline_hint);
        assert!(!ood_decs[0].unroll_hint);
        assert_eq!(ood_decs[0].predicted_cycle_gain_pct, 0);
    }

    #[test]
    fn optimize_folds_constants_inside_list_and_for_range() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "f".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "xs".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::ListLit(vec![Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                                    rhs: Box::new(Expr { kind: ExprKind::Int(3), span: sp }),
                                },
                                span: sp,
                            }]),
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ForRange {
                        var: "i".into(),
                        start: Expr { kind: ExprKind::Int(0), span: sp },
                        end: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mul,
                                lhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                            },
                            span: sp,
                        },
                        body: vec![Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Index {
                                    target: Box::new(Expr { kind: ExprKind::Var("xs".into()), span: sp }),
                                    index: Box::new(Expr { kind: ExprKind::Var("i".into()), span: sp }),
                                },
                                span: sp,
                            }),
                            span: sp,
                        }],
                        span: sp,
                    },
                ],
                span: sp,
            }],
        };
        let decs = optimize_module(&mut m, OptPolicyMode::Learned);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].policy_used, "learned-ternary-jepa-v03");
        assert_eq!(decs[0].const_folds, 2);
    }

    #[test]
    fn optimize_folds_constants_inside_try_and_map_calls() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "f".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec![],
                ret_ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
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
                                    callee: "Some".into(),
                                    args: vec![Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Add,
                                            lhs: Box::new(Expr { kind: ExprKind::Int(10), span: sp }),
                                            rhs: Box::new(Expr { kind: ExprKind::Int(32), span: sp }),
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
            }],
        };
        let decs = optimize_module(&mut m, OptPolicyMode::Deterministic);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].policy_used, "deterministic");
        assert_eq!(decs[0].const_folds, 1);
    }

    #[test]
    fn optimize_algebraic_rewrites_preserve_semantics() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "alg".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "a".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Add,
                                lhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Let {
                        name: "b".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mul,
                                lhs: Box::new(Expr { kind: ExprKind::Var("a".into()), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mul,
                                lhs: Box::new(Expr { kind: ExprKind::Var("b".into()), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }],
        };
        let decs = optimize_module(&mut m, OptPolicyMode::Learned);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].algebraic_rewrites, 3);
        assert_eq!(decs[0].const_folds, 0);
    }

    #[test]
    fn const_fold_does_not_panic_on_i64_min_div_and_mod_neg_one() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "edge_div_mod".into(), type_params: Vec::new(),
                params: vec![],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "d".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Div,
                                lhs: Box::new(Expr { kind: ExprKind::Int(i64::MIN), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(-1), span: sp }),
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mod,
                                lhs: Box::new(Expr { kind: ExprKind::Int(i64::MIN), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(-1), span: sp }),
                            },
                            span: sp,
                        }),
                        span: sp,
                    },
                ],
                span: sp,
            }],
        };
        let decs = optimize_module(&mut m, OptPolicyMode::Deterministic);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].const_folds, 0);
    }

    #[test]
    fn mul_zero_preserves_impure_call_and_trapping_div() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "impure_mul0".into(), type_params: Vec::new(),
                params: vec![Param { name: "x".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec!["io".into()],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "a".into(),
                        ownership: Ownership::Let,
                        ty: None,
                        value: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mul,
                                lhs: Box::new(Expr {
                                    kind: ExprKind::Call {
                                        callee: "noisy".into(),
                                        args: vec![Expr { kind: ExprKind::Var("x".into()), span: sp }],
                                    },
                                    span: sp,
                                }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::Return {
                        value: Some(Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Mul,
                                lhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                rhs: Box::new(Expr {
                                    kind: ExprKind::Binary {
                                        op: BinOp::Div,
                                        lhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                                        rhs: Box::new(Expr { kind: ExprKind::Var("x".into()), span: sp }),
                                    },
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
        let decs = optimize_module(&mut m, OptPolicyMode::Deterministic);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].algebraic_rewrites, 0);
        // Verify neither statement was folded to Int(0)
        if let Stmt::Let { value, .. } = &m.functions[0].body[0] {
            assert!(matches!(value.kind, ExprKind::Binary { op: BinOp::Mul, .. }));
        } else {
            panic!("expected Let");
        }
        if let Stmt::Return { value: Some(v), .. } = &m.functions[0].body[1] {
            assert!(matches!(v.kind, ExprKind::Binary { op: BinOp::Mul, .. }));
        } else {
            panic!("expected Return");
        }
    }

    #[test]
    fn optimize_v1_for_in_break_continue_if_expr_and_option_result_match() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let opt_int = TypeExpr::Named("Option".into(), vec![TypeExpr::Int]);
        let res_int = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let mut m = Module {
            impls: vec![],
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            units: Vec::new(),
            laws: Vec::new(),
            functions: vec![FnDecl {
                name: "v1_ir_features".into(), type_params: Vec::new(),
                params: vec![
                    Param {
                        name: "xs".into(),
                        ownership: Ownership::Let,
                        ty: TypeExpr::Named("List".into(), vec![TypeExpr::Int]),
                        span: sp,
                    },
                    Param {
                        name: "opt".into(),
                        ownership: Ownership::Let,
                        ty: opt_int,
                        span: sp,
                    },
                    Param {
                        name: "res".into(),
                        ownership: Ownership::Let,
                        ty: res_int,
                        span: sp,
                    },
                ],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "acc".into(),
                        ownership: Ownership::Mut,
                        ty: Some(TypeExpr::Int),
                        value: Expr {
                            kind: ExprKind::IfExpr {
                                cond: Box::new(Expr {
                                    kind: ExprKind::Unary {
                                        op: UnOp::Not,
                                        expr: Box::new(Expr { kind: ExprKind::Bool(false), span: sp }),
                                    },
                                    span: sp,
                                }),
                                then_expr: Box::new(Expr {
                                    kind: ExprKind::Binary {
                                        op: BinOp::Add,
                                        lhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                                        rhs: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                                    },
                                    span: sp,
                                }),
                                else_expr: Box::new(Expr {
                                    kind: ExprKind::Binary {
                                        op: BinOp::Mul,
                                        lhs: Box::new(Expr { kind: ExprKind::Var("acc".into()), span: sp }),
                                        rhs: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                                    },
                                    span: sp,
                                }),
                            },
                            span: sp,
                        },
                        span: sp,
                    },
                    Stmt::ForIn {
                        var: "item".into(),
                        iter: Expr {
                            kind: ExprKind::ListLit(vec![Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(Expr { kind: ExprKind::Int(10), span: sp }),
                                    rhs: Box::new(Expr { kind: ExprKind::Int(5), span: sp }),
                                },
                                span: sp,
                            }]),
                            span: sp,
                        },
                        body: vec![
                            Stmt::If {
                                cond: Expr {
                                    kind: ExprKind::Binary {
                                        op: BinOp::Lt,
                                        lhs: Box::new(Expr { kind: ExprKind::Var("item".into()), span: sp }),
                                        rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                    },
                                    span: sp,
                                },
                                then_body: vec![Stmt::Continue { span: sp }],
                                else_body: vec![Stmt::Break { span: sp }],
                                span: sp,
                            },
                        ],
                        span: sp,
                    },
                    Stmt::Match {
                        scrutinee: Expr { kind: ExprKind::Var("opt".into()), span: sp },
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::OptionSome("v".into()),
                                body: vec![Stmt::Assign {
                                    name: "acc".into(),
                                    value: Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Add,
                                            lhs: Box::new(Expr { kind: ExprKind::Var("v".into()), span: sp }),
                                            rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                                        },
                                        span: sp,
                                    },
                                    span: sp,
                                }],
                                span: sp,
                            },
                            MatchArm {
                                pattern: MatchPattern::OptionNone,
                                body: vec![],
                                span: sp,
                            },
                        ],
                        span: sp,
                    },
                    Stmt::Match {
                        scrutinee: Expr { kind: ExprKind::Var("res".into()), span: sp },
                        arms: vec![
                            MatchArm {
                                pattern: MatchPattern::ResultOk("okv".into()),
                                body: vec![Stmt::Return {
                                    value: Some(Expr {
                                        kind: ExprKind::Binary {
                                            op: BinOp::Add,
                                            lhs: Box::new(Expr { kind: ExprKind::Var("okv".into()), span: sp }),
                                            rhs: Box::new(Expr {
                                                kind: ExprKind::Binary {
                                                    op: BinOp::Mul,
                                                    lhs: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                                                    rhs: Box::new(Expr { kind: ExprKind::Int(3), span: sp }),
                                                },
                                                span: sp,
                                            }),
                                        },
                                        span: sp,
                                    }),
                                    span: sp,
                                }],
                                span: sp,
                            },
                            MatchArm {
                                pattern: MatchPattern::ResultErr("_".into()),
                                body: vec![Stmt::Return {
                                    value: Some(Expr { kind: ExprKind::Var("acc".into()), span: sp }),
                                    span: sp,
                                }],
                                span: sp,
                            },
                        ],
                        span: sp,
                    },
                ],
                span: sp,
            }],
        };

        let feat = extract_features(&m.functions[0]);
        assert_eq!(feat.loop_count, 1);
        assert!(feat.branch_count >= 6);

        let decs = optimize_module(&mut m, OptPolicyMode::Deterministic);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].const_folds, 4); // !false, 1+2, 10+5, 2*3
        assert_eq!(decs[0].algebraic_rewrites, 2); // acc*1, v+0
        assert!(!decs[0].inline_hint); // has ForIn loop

        // Verify pure vs impure IfExpr with mul-by-zero
        let pure_ife = Expr {
            kind: ExprKind::IfExpr {
                cond: Box::new(Expr { kind: ExprKind::Bool(true), span: sp }),
                then_expr: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                else_expr: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
            },
            span: sp,
        };
        assert!(is_pure_expr(&pure_ife));
        let impure_ife = Expr {
            kind: ExprKind::IfExpr {
                cond: Box::new(Expr { kind: ExprKind::Bool(true), span: sp }),
                then_expr: Box::new(Expr {
                    kind: ExprKind::Call { callee: "side_fx".into(), args: vec![] },
                    span: sp,
                }),
                else_expr: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
            },
            span: sp,
        };
        assert!(!is_pure_expr(&impure_ife));
    }
}
