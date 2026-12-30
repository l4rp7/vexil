//! Vexil AST & Split-Hash Content-Addressed AST Hashing (sig_hash + body_hash).

pub use vexil_lexer::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    Let,  // immutable borrow / value
    Mut,  // local mutable
    Own,  // affine move
    Ref,  // lexical shared reference
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Int,
    Uint,
    Float,
    Bool,
    Str,
    Void,
    Named(String, Vec<TypeExpr>),
    Result(Box<TypeExpr>, Box<TypeExpr>), // T ! E
}

impl TypeExpr {
    pub fn display_str(&self) -> String {
        match self {
            TypeExpr::Int => "int".into(),
            TypeExpr::Uint => "uint".into(),
            TypeExpr::Float => "float".into(),
            TypeExpr::Bool => "bool".into(),
            TypeExpr::Str => "str".into(),
            TypeExpr::Void => "void".into(),
            TypeExpr::Named(n, args) => {
                if args.is_empty() {
                    n.clone()
                } else {
                    let a: Vec<String> = args.iter().map(|x| x.display_str()).collect();
                    format!("{}[{}]", n, a.join(", "))
                }
            }
            TypeExpr::Result(ok, err) => format!("{} ! {}", ok.display_str(), err.display_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ownership: Ownership,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<String>,
    pub variant_payloads: Vec<Vec<TypeExpr>>,
    pub span: Span,
}

impl EnumDecl {
    pub fn has_payloads(&self) -> bool {
        self.variant_payloads.iter().any(|p| !p.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<Param>,
    pub effects: Vec<String>,
    pub ret_ty: TypeExpr,
    pub pre_conds: Vec<Expr>,
    pub post_conds: Vec<Expr>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestDecl {
    pub name: String,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImplBlock {
    pub target: String,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnitExpr {
    Base(String),
    Pow(String, i32, i32), // ident^(num/den); den=1 for integer exponents
    Scale(f64, Box<UnitExpr>),
    Mul(Box<UnitExpr>, Box<UnitExpr>),
    Div(Box<UnitExpr>, Box<UnitExpr>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnitDecl {
    pub name: String,
    pub expr: UnitExpr,
    pub affine_offset: f64, // 0.0 unless `+ k` or `- k`
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LawDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub effects: Vec<String>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub name: Option<String>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub impls: Vec<ImplBlock>,
    pub functions: Vec<FnDecl>,
    pub tests: Vec<TestDecl>,
    pub units: Vec<UnitDecl>,
    pub laws: Vec<LawDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchPattern {
    EnumVariant {
        enum_name: String,
        variant: String,
        bindings: Vec<String>,
    },
    OptionSome(String),
    OptionNone,
    ResultOk(String),
    ResultErr(String),
    Wildcard,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        ownership: Ownership,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    Assign {
        name: String,
        value: Expr,
        span: Span,
    },
    FieldAssign {
        target: String,
        fields: Vec<String>,
        value: Expr,
        span: Span,
    },
    IndexAssign {
        target: String,
        index: Expr,
        value: Expr,
        span: Span,
    },
    Guard {
        cond: Expr,
        else_stmt: Box<Stmt>,
        span: Span,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    ForRange {
        var: String,
        start: Expr,
        end: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    ForIn {
        var: String,
        iter: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Fail {
        value: Expr,
        span: Span,
    },
    ExprStmt {
        expr: Expr,
        span: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn as_str(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Var(String),
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        callee: String,
        args: Vec<Expr>,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    Field {
        target: Box<Expr>,
        field: String,
    },
    StructInit {
        ty_name: String,
        fields: Vec<(String, Expr)>,
    },
    ListLit(Vec<Expr>),
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    EnumVariant {
        enum_name: String,
        variant: String,
        args: Vec<Expr>,
    },
    Try(Box<Expr>), // expr?
    IfExpr {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Closure {
        params: Vec<String>,
        body: Box<Expr>,
    },
}

// ============================================================================
// Split-Hash Content-Addressed AST Hashing (FNV-1a 64-bit)
// Keeps KV-cache prefix stable by separating signature hash from body hash.
// ============================================================================

const MAX_HASH_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitHash {
    pub sig_hash: u64,
    pub body_hash: u64,
}

fn fnv1a_init() -> u64 {
    0xcbf29ce484222325
}

fn fnv1a_mix(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn fnv1a_mix_len_str(h: u64, s: &str) -> u64 {
    let h = fnv1a_mix(h, &(s.len() as u64).to_le_bytes());
    fnv1a_mix(h, s.as_bytes())
}

fn hash_type(mut h: u64, ty: &TypeExpr) -> u64 {
    h = fnv1a_mix_len_str(h, &ty.display_str());
    fnv1a_mix(h, b"|")
}

fn hash_expr_alpha(mut h: u64, expr: &Expr, env: &[String], depth: usize) -> u64 {
    if depth >= MAX_HASH_DEPTH {
        return fnv1a_mix(h, b"<DEPTH>");
    }
    match &expr.kind {
        ExprKind::Int(v) => fnv1a_mix(fnv1a_mix(h, b"I"), &v.to_le_bytes()),
        ExprKind::Float(v) => {
            let bits = if *v == 0.0 { 0.0_f64.to_bits() } else { v.to_bits() };
            fnv1a_mix(fnv1a_mix(h, b"F"), &bits.to_le_bytes())
        }
        ExprKind::Bool(b) => fnv1a_mix(h, if *b { b"B1" } else { b"B0" }),
        ExprKind::Str(s) => fnv1a_mix_len_str(fnv1a_mix(h, b"S"), s),
        ExprKind::Var(name) => {
            if let Some(idx) = env.iter().rposition(|n| n == name) {
                fnv1a_mix(fnv1a_mix(h, b"V#"), &(idx as u32).to_le_bytes())
            } else {
                fnv1a_mix_len_str(fnv1a_mix(h, b"G:"), name)
            }
        }
        ExprKind::Unary { op, expr } => {
            h = fnv1a_mix(h, match op { UnOp::Neg => b"U-", UnOp::Not => b"U!", UnOp::BitNot => b"U~" });
            hash_expr_alpha(h, expr, env, depth + 1)
        }
        ExprKind::Binary { op, lhs, rhs } => {
            h = fnv1a_mix(h, b"BIN:");
            h = fnv1a_mix(h, op.as_str().as_bytes());
            h = fnv1a_mix(h, b"(");
            h = hash_expr_alpha(h, lhs, env, depth + 1);
            h = fnv1a_mix(h, b",");
            h = hash_expr_alpha(h, rhs, env, depth + 1);
            fnv1a_mix(h, b")")
        }
        ExprKind::MethodCall { receiver, method, args } => {
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"MC:"), method);
            h = hash_expr_alpha(h, receiver, env, depth + 1);
            h = fnv1a_mix(h, &(args.len() as u64).to_le_bytes());
            for a in args {
                h = hash_expr_alpha(h, a, env, depth + 1);
                h = fnv1a_mix(h, b",");
            }
            h
        }
        ExprKind::Call { callee, args } => {
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"C:"), callee);
            h = fnv1a_mix(h, &(args.len() as u64).to_le_bytes());
            h = fnv1a_mix(h, b"(");
            for a in args {
                h = hash_expr_alpha(h, a, env, depth + 1);
                h = fnv1a_mix(h, b",");
            }
            fnv1a_mix(h, b")")
        }
        ExprKind::Field { target, field } => {
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"."), field);
            hash_expr_alpha(h, target, env, depth + 1)
        }
        ExprKind::StructInit { ty_name, fields } => {
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"N:"), ty_name);
            h = fnv1a_mix(h, &(fields.len() as u64).to_le_bytes());
            h = fnv1a_mix(h, b"{");
            for (k, v) in fields {
                h = fnv1a_mix_len_str(h, k);
                h = fnv1a_mix(h, b"=");
                h = hash_expr_alpha(h, v, env, depth + 1);
                h = fnv1a_mix(h, b";");
            }
            fnv1a_mix(h, b"}")
        }
        ExprKind::ListLit(elems) => {
            h = fnv1a_mix(h, b"L[");
            h = fnv1a_mix(h, &(elems.len() as u64).to_le_bytes());
            for el in elems {
                h = hash_expr_alpha(h, el, env, depth + 1);
                h = fnv1a_mix(h, b",");
            }
            fnv1a_mix(h, b"]")
        }
        ExprKind::Index { target, index } => {
            h = fnv1a_mix(h, b"IDX(");
            h = hash_expr_alpha(h, target, env, depth + 1);
            h = fnv1a_mix(h, b",");
            h = hash_expr_alpha(h, index, env, depth + 1);
            fnv1a_mix(h, b")")
        }
        ExprKind::EnumVariant { enum_name, variant, args } => {
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"EV:"), enum_name);
            h = fnv1a_mix_len_str(fnv1a_mix(h, b"::"), variant);
            h = fnv1a_mix(h, &(args.len() as u64).to_le_bytes());
            for a in args {
                h = hash_expr_alpha(h, a, env, depth + 1);
                h = fnv1a_mix(h, b",");
            }
            h
        }
        ExprKind::Try(inner) => hash_expr_alpha(fnv1a_mix(h, b"?"), inner, env, depth + 1),
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            h = fnv1a_mix(h, b"IFE(");
            h = hash_expr_alpha(h, cond, env, depth + 1);
            h = fnv1a_mix(h, b"?");
            h = hash_expr_alpha(h, then_expr, env, depth + 1);
            h = fnv1a_mix(h, b":");
            h = hash_expr_alpha(h, else_expr, env, depth + 1);
            fnv1a_mix(h, b")")
        }
        ExprKind::Closure { params, body } => {
            h = fnv1a_mix(h, b"CL(");
            h = fnv1a_mix(h, &(params.len() as u64).to_le_bytes());
            let mut inner_env = env.to_vec();
            for p in params {
                inner_env.push(p.clone());
            }
            h = hash_expr_alpha(h, body, &inner_env, depth + 1);
            fnv1a_mix(h, b")")
        }
    }
}

fn hash_stmts_alpha(mut h: u64, stmts: &[Stmt], env: &mut Vec<String>, depth: usize) -> u64 {
    if depth >= MAX_HASH_DEPTH {
        return fnv1a_mix(h, b"<DEPTH>");
    }
    h = fnv1a_mix(h, &(stmts.len() as u64).to_le_bytes());
    for st in stmts {
        match st {
            Stmt::Let { name, ownership, ty, value, .. } => {
                h = fnv1a_mix(h, b"LET");
                h = fnv1a_mix(h, &[*ownership as u8]);
                if let Some(t) = ty {
                    h = fnv1a_mix(h, b"T1");
                    h = hash_type(h, t);
                } else {
                    h = fnv1a_mix(h, b"T0");
                }
                h = hash_expr_alpha(h, value, env, depth + 1);
                env.push(name.clone());
            }
            Stmt::FieldAssign { target, fields, value, .. } => {
                h = fnv1a_mix(h, b"FSET");
                if let Some(idx) = env.iter().rposition(|n| n == target) {
                    h = fnv1a_mix(fnv1a_mix(h, b"V#"), &(idx as u32).to_le_bytes());
                } else {
                    h = fnv1a_mix_len_str(fnv1a_mix(h, b"G:"), target);
                }
                for f in fields {
                    h = fnv1a_mix_len_str(fnv1a_mix(h, b"."), f);
                }
                h = hash_expr_alpha(h, value, env, depth + 1);
            }
            Stmt::IndexAssign { target, index, value, .. } => {
                h = fnv1a_mix(h, b"ISET");
                if let Some(idx) = env.iter().rposition(|n| n == target) {
                    h = fnv1a_mix(fnv1a_mix(h, b"V#"), &(idx as u32).to_le_bytes());
                } else {
                    h = fnv1a_mix_len_str(fnv1a_mix(h, b"G:"), target);
                }
                h = hash_expr_alpha(h, index, env, depth + 1);
                h = hash_expr_alpha(h, value, env, depth + 1);
            }
            Stmt::Assign { name, value, .. } => {
                h = fnv1a_mix(h, b"SET");
                if let Some(idx) = env.iter().rposition(|n| n == name) {
                    h = fnv1a_mix(fnv1a_mix(h, b"V#"), &(idx as u32).to_le_bytes());
                } else {
                    h = fnv1a_mix_len_str(fnv1a_mix(h, b"G:"), name);
                }
                h = hash_expr_alpha(h, value, env, depth + 1);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                h = fnv1a_mix(h, b"GRD");
                h = hash_expr_alpha(h, cond, env, depth + 1);
                let mark = env.len();
                h = hash_stmts_alpha(h, std::slice::from_ref(else_stmt.as_ref()), env, depth + 1);
                env.truncate(mark);
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                h = fnv1a_mix(h, b"IF");
                h = hash_expr_alpha(h, cond, env, depth + 1);
                let mark = env.len();
                h = fnv1a_mix(h, b"THEN");
                h = hash_stmts_alpha(h, then_body, env, depth + 1);
                env.truncate(mark);
                h = fnv1a_mix(h, b"ELSE");
                h = hash_stmts_alpha(h, else_body, env, depth + 1);
                env.truncate(mark);
                h = fnv1a_mix(h, b"ENDIF");
            }
            Stmt::While { cond, body, .. } => {
                h = fnv1a_mix(h, b"WHL");
                h = hash_expr_alpha(h, cond, env, depth + 1);
                let mark = env.len();
                h = fnv1a_mix(h, b"BODY");
                h = hash_stmts_alpha(h, body, env, depth + 1);
                env.truncate(mark);
                h = fnv1a_mix(h, b"ENDWHL");
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                h = fnv1a_mix(h, b"FOR");
                h = hash_expr_alpha(h, start, env, depth + 1);
                h = fnv1a_mix(h, b"..");
                h = hash_expr_alpha(h, end, env, depth + 1);
                let mark = env.len();
                env.push(var.clone());
                h = fnv1a_mix(h, b"BODY");
                h = hash_stmts_alpha(h, body, env, depth + 1);
                env.truncate(mark);
                h = fnv1a_mix(h, b"ENDFOR");
            }
            Stmt::ForIn { var, iter, body, .. } => {
                h = fnv1a_mix(h, b"FORIN");
                h = hash_expr_alpha(h, iter, env, depth + 1);
                let mark = env.len();
                env.push(var.clone());
                h = fnv1a_mix(h, b"BODY");
                h = hash_stmts_alpha(h, body, env, depth + 1);
                env.truncate(mark);
                h = fnv1a_mix(h, b"ENDFORIN");
            }
            Stmt::Break { .. } => {
                h = fnv1a_mix(h, b"BRK");
            }
            Stmt::Continue { .. } => {
                h = fnv1a_mix(h, b"CNT");
            }
            Stmt::Match { scrutinee, arms, .. } => {
                h = fnv1a_mix(h, b"MCH");
                h = hash_expr_alpha(h, scrutinee, env, depth + 1);
                h = fnv1a_mix(h, &(arms.len() as u64).to_le_bytes());
                for arm in arms {
                    let mark = env.len();
                    match &arm.pattern {
                        MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                            h = fnv1a_mix_len_str(fnv1a_mix(h, b"ARM:"), enum_name);
                            h = fnv1a_mix_len_str(fnv1a_mix(h, b"::"), variant);
                            h = fnv1a_mix(h, &(bindings.len() as u64).to_le_bytes());
                            for b in bindings {
                                env.push(b.clone());
                            }
                        }
                        MatchPattern::OptionSome(binding) => {
                            h = fnv1a_mix(h, b"ARM:SOME");
                            env.push(binding.clone());
                        }
                        MatchPattern::OptionNone => {
                            h = fnv1a_mix(h, b"ARM:NONE");
                        }
                        MatchPattern::ResultOk(binding) => {
                            h = fnv1a_mix(h, b"ARM:OK");
                            env.push(binding.clone());
                        }
                        MatchPattern::ResultErr(binding) => {
                            h = fnv1a_mix(h, b"ARM:ERR");
                            env.push(binding.clone());
                        }
                        MatchPattern::Wildcard => {
                            h = fnv1a_mix(h, b"ARM:_");
                        }
                    }
                    h = hash_stmts_alpha(h, &arm.body, env, depth + 1);
                    env.truncate(mark);
                    h = fnv1a_mix(h, b"ENDARM");
                }
                h = fnv1a_mix(h, b"ENDMCH");
            }
            Stmt::Return { value, .. } => {
                h = fnv1a_mix(h, b"RET");
                if let Some(v) = value {
                    h = fnv1a_mix(h, b"R1");
                    h = hash_expr_alpha(h, v, env, depth + 1);
                } else {
                    h = fnv1a_mix(h, b"R0");
                }
            }
            Stmt::Fail { value, .. } => {
                h = fnv1a_mix(h, b"FAIL");
                h = hash_expr_alpha(h, value, env, depth + 1);
            }
            Stmt::ExprStmt { expr, .. } => {
                h = hash_expr_alpha(fnv1a_mix(h, b"E"), expr, env, depth + 1);
            }
        }
        h = fnv1a_mix(h, b";");
    }
    h
}

pub fn split_hash_fn(f: &FnDecl) -> SplitHash {
    let mut sh = fnv1a_init();
    sh = fnv1a_mix_len_str(sh, &f.name);
    sh = fnv1a_mix(sh, &(f.type_params.len() as u64).to_le_bytes());
    for tp in &f.type_params {
        sh = fnv1a_mix_len_str(fnv1a_mix(sh, b"TP:"), tp);
    }
    let mut env = Vec::new();
    sh = fnv1a_mix(sh, &(f.params.len() as u64).to_le_bytes());
    for p in &f.params {
        sh = fnv1a_mix(sh, &[p.ownership as u8]);
        sh = hash_type(sh, &p.ty);
        env.push(p.name.clone());
    }
    let mut effs = f.effects.clone();
    effs.sort();
    effs.dedup();
    sh = fnv1a_mix(sh, &(effs.len() as u64).to_le_bytes());
    for e in &effs {
        sh = fnv1a_mix_len_str(fnv1a_mix(sh, b"@"), e);
    }
    sh = hash_type(sh, &f.ret_ty);
    sh = fnv1a_mix(sh, &(f.pre_conds.len() as u64).to_le_bytes());
    for c in &f.pre_conds {
        sh = hash_expr_alpha(fnv1a_mix(sh, b"PRE"), c, &env, 0);
    }
    sh = fnv1a_mix(sh, &(f.post_conds.len() as u64).to_le_bytes());
    for c in &f.post_conds {
        sh = hash_expr_alpha(fnv1a_mix(sh, b"POST"), c, &env, 0);
    }

    let bh = hash_stmts_alpha(fnv1a_init(), &f.body, &mut env, 0);
    SplitHash { sig_hash: sh, body_hash: bh }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_span() -> Span {
        Span { start: 0, end: 0, line: 1, col: 1 }
    }

    #[test]
    fn split_hash_alpha_invariant_for_range_and_list() {
        let sp = dummy_span();
        let make_fn = |var_name: &str| FnDecl {
            name: "sum".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "xs".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Named("List".into(), vec![TypeExpr::Int]),
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::ForRange {
                var: var_name.into(),
                start: Expr { kind: ExprKind::Int(0), span: sp },
                end: Expr {
                    kind: ExprKind::Call {
                        callee: "len".into(),
                        args: vec![Expr { kind: ExprKind::Var("xs".into()), span: sp }],
                    },
                    span: sp,
                },
                body: vec![Stmt::ExprStmt {
                    expr: Expr {
                        kind: ExprKind::Index {
                            target: Box::new(Expr { kind: ExprKind::Var("xs".into()), span: sp }),
                            index: Box::new(Expr { kind: ExprKind::Var(var_name.into()), span: sp }),
                        },
                        span: sp,
                    },
                    span: sp,
                }],
                span: sp,
            }],
            span: sp,
        };
        let h1 = split_hash_fn(&make_fn("i"));
        let h2 = split_hash_fn(&make_fn("idx"));
        assert_eq!(h1.sig_hash, h2.sig_hash);
        assert_eq!(h1.body_hash, h2.body_hash);
    }

    #[test]
    fn split_hash_v03_option_result_map_and_try() {
        let sp = dummy_span();
        let opt_ty = TypeExpr::Named("Option".into(), vec![TypeExpr::Int]);
        let res_ty = TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]);
        let map_ty = TypeExpr::Named("Map".into(), vec![TypeExpr::Str, TypeExpr::Int]);
        assert_eq!(opt_ty.display_str(), "Option[int]");
        assert_eq!(res_ty.display_str(), "Result[int, str]");
        assert_eq!(map_ty.display_str(), "Map[str, int]");

        let make_fn = |var_name: &str| FnDecl {
            name: "lookup".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "m".into(),
                ownership: Ownership::Let,
                ty: map_ty.clone(),
                span: sp,
            }],
            effects: vec![],
            ret_ty: opt_ty.clone(),
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::Let {
                    name: var_name.into(),
                    ownership: Ownership::Let,
                    ty: None,
                    value: Expr {
                        kind: ExprKind::Try(Box::new(Expr {
                            kind: ExprKind::Call {
                                callee: "map_get".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Var("m".into()), span: sp },
                                    Expr { kind: ExprKind::Str("k".into()), span: sp },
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
                            args: vec![Expr { kind: ExprKind::Var(var_name.into()), span: sp }],
                        },
                        span: sp,
                    }),
                    span: sp,
                },
            ],
            span: sp,
        };
        let h1 = split_hash_fn(&make_fn("v"));
        let h2 = split_hash_fn(&make_fn("found"));
        assert_eq!(h1.sig_hash, h2.sig_hash);
        assert_eq!(h1.body_hash, h2.body_hash);
    }

    #[test]
    fn split_hash_distinguishes_call_grouping() {
        let sp = dummy_span();
        // f(g(1), 2) vs f(g(1, 2))
        let f1 = FnDecl {
            name: "t".into(), type_params: Vec::new(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(Expr {
                    kind: ExprKind::Call {
                        callee: "f".into(),
                        args: vec![
                            Expr {
                                kind: ExprKind::Call {
                                    callee: "g".into(),
                                    args: vec![Expr { kind: ExprKind::Int(1), span: sp }],
                                },
                                span: sp,
                            },
                            Expr { kind: ExprKind::Int(2), span: sp },
                        ],
                    },
                    span: sp,
                }),
                span: sp,
            }],
            span: sp,
        };
        let f2 = FnDecl {
            name: "t".into(), type_params: Vec::new(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(Expr {
                    kind: ExprKind::Call {
                        callee: "f".into(),
                        args: vec![Expr {
                            kind: ExprKind::Call {
                                callee: "g".into(),
                                args: vec![
                                    Expr { kind: ExprKind::Int(1), span: sp },
                                    Expr { kind: ExprKind::Int(2), span: sp },
                                ],
                            },
                            span: sp,
                        }],
                    },
                    span: sp,
                }),
                span: sp,
            }],
            span: sp,
        };
        assert_ne!(split_hash_fn(&f1).body_hash, split_hash_fn(&f2).body_hash);
    }

    #[test]
    fn split_hash_distinguishes_if_then_vs_else() {
        let sp = dummy_span();
        let a = Stmt::ExprStmt { expr: Expr { kind: ExprKind::Int(1), span: sp }, span: sp };
        let b = Stmt::ExprStmt { expr: Expr { kind: ExprKind::Int(2), span: sp }, span: sp };
        let make = |then_body: Vec<Stmt>, else_body: Vec<Stmt>| FnDecl {
            name: "t".into(), type_params: Vec::new(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Void,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::If {
                cond: Expr { kind: ExprKind::Bool(true), span: sp },
                then_body,
                else_body,
                span: sp,
            }],
            span: sp,
        };
        let h_split = split_hash_fn(&make(vec![a.clone()], vec![b.clone()])).body_hash;
        let h_then = split_hash_fn(&make(vec![a.clone(), b.clone()], vec![])).body_hash;
        let h_else = split_hash_fn(&make(vec![], vec![a, b])).body_hash;
        assert_ne!(h_split, h_then);
        assert_ne!(h_split, h_else);
        assert_ne!(h_then, h_else);
    }

    #[test]
    fn split_hash_normalizes_duplicate_effects_and_neg_zero() {
        let sp = dummy_span();
        let make = |effects: Vec<String>, val: f64| FnDecl {
            name: "f".into(), type_params: Vec::new(),
            params: vec![],
            effects,
            ret_ty: TypeExpr::Float,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return {
                value: Some(Expr { kind: ExprKind::Float(val), span: sp }),
                span: sp,
            }],
            span: sp,
        };
        let h1 = split_hash_fn(&make(vec!["io".into()], 0.0));
        let h2 = split_hash_fn(&make(vec!["io".into(), "io".into()], -0.0));
        assert_eq!(h1.sig_hash, h2.sig_hash);
        assert_eq!(h1.body_hash, h2.body_hash);
    }

    #[test]
    fn split_hash_deeply_nested_ast_no_stack_overflow() {
        let sp = dummy_span();
        let mut expr = Expr { kind: ExprKind::Int(1), span: sp };
        for _ in 0..400 {
            expr = Expr {
                kind: ExprKind::Unary { op: UnOp::Neg, expr: Box::new(expr) },
                span: sp,
            };
        }
        let f = FnDecl {
            name: "deep".into(), type_params: Vec::new(),
            params: vec![],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Return { value: Some(expr), span: sp }],
            span: sp,
        };
        let _h = split_hash_fn(&f);
    }

    #[test]
    fn split_hash_v10_for_in_break_continue_if_expr_and_option_result_match() {
        let sp = dummy_span();
        // 1. Alpha-invariance for ForIn + Break vs Continue distinction
        let make_for_in = |var_name: &str, use_break: bool| FnDecl {
            name: "scan".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "xs".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Named("List".into(), vec![TypeExpr::Int]),
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![
                Stmt::ForIn {
                    var: var_name.into(),
                    iter: Expr { kind: ExprKind::Var("xs".into()), span: sp },
                    body: vec![Stmt::If {
                        cond: Expr {
                            kind: ExprKind::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(Expr { kind: ExprKind::Var(var_name.into()), span: sp }),
                                rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                            },
                            span: sp,
                        },
                        then_body: vec![if use_break {
                            Stmt::Break { span: sp }
                        } else {
                            Stmt::Continue { span: sp }
                        }],
                        else_body: vec![],
                        span: sp,
                    }],
                    span: sp,
                },
                Stmt::Return {
                    value: Some(Expr {
                        kind: ExprKind::IfExpr {
                            cond: Box::new(Expr { kind: ExprKind::Bool(true), span: sp }),
                            then_expr: Box::new(Expr { kind: ExprKind::Int(1), span: sp }),
                            else_expr: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                        },
                        span: sp,
                    }),
                    span: sp,
                },
            ],
            span: sp,
        };
        let h_a = split_hash_fn(&make_for_in("item", true));
        let h_b = split_hash_fn(&make_for_in("elem", true));
        let h_c = split_hash_fn(&make_for_in("item", false));
        assert_eq!(h_a.sig_hash, h_b.sig_hash);
        assert_eq!(h_a.body_hash, h_b.body_hash);
        assert_ne!(h_a.body_hash, h_c.body_hash);

        // 2. Alpha-invariance for Option/Result match patterns
        let make_match = |ok_var: &str, err_var: &str| FnDecl {
            name: "unwrap_res".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "r".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Named("Result".into(), vec![TypeExpr::Int, TypeExpr::Str]),
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Match {
                scrutinee: Expr { kind: ExprKind::Var("r".into()), span: sp },
                arms: vec![
                    MatchArm {
                        pattern: MatchPattern::ResultOk(ok_var.into()),
                        body: vec![Stmt::Return {
                            value: Some(Expr { kind: ExprKind::Var(ok_var.into()), span: sp }),
                            span: sp,
                        }],
                        span: sp,
                    },
                    MatchArm {
                        pattern: MatchPattern::ResultErr(err_var.into()),
                        body: vec![Stmt::Return {
                            value: Some(Expr {
                                kind: ExprKind::Call {
                                    callee: "str_len".into(),
                                    args: vec![Expr { kind: ExprKind::Var(err_var.into()), span: sp }],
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
            span: sp,
        };
        let hm1 = split_hash_fn(&make_match("v", "e"));
        let hm2 = split_hash_fn(&make_match("val", "msg"));
        assert_eq!(hm1.sig_hash, hm2.sig_hash);
        assert_eq!(hm1.body_hash, hm2.body_hash);

        // 3. OptionSome vs OptionNone distinct hashes
        let make_opt_match = |some_var: &str| FnDecl {
            name: "opt_val".into(), type_params: Vec::new(),
            params: vec![Param {
                name: "o".into(),
                ownership: Ownership::Let,
                ty: TypeExpr::Named("Option".into(), vec![TypeExpr::Int]),
                span: sp,
            }],
            effects: vec![],
            ret_ty: TypeExpr::Int,
            pre_conds: vec![],
            post_conds: vec![],
            body: vec![Stmt::Match {
                scrutinee: Expr { kind: ExprKind::Var("o".into()), span: sp },
                arms: vec![
                    MatchArm {
                        pattern: MatchPattern::OptionSome(some_var.into()),
                        body: vec![Stmt::Return {
                            value: Some(Expr { kind: ExprKind::Var(some_var.into()), span: sp }),
                            span: sp,
                        }],
                        span: sp,
                    },
                    MatchArm {
                        pattern: MatchPattern::OptionNone,
                        body: vec![Stmt::Return {
                            value: Some(Expr { kind: ExprKind::Int(0), span: sp }),
                            span: sp,
                        }],
                        span: sp,
                    },
                ],
                span: sp,
            }],
            span: sp,
        };
        let ho1 = split_hash_fn(&make_opt_match("x"));
        let ho2 = split_hash_fn(&make_opt_match("y"));
        assert_eq!(ho1.body_hash, ho2.body_hash);
    }
}
