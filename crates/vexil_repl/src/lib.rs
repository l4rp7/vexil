//! Vexil Interactive REPL & Live Self-Repair Oracle (`vexil_repl`).
//!
//! Pure-Rust, zero-external-dependency session engine compatible with `rustc 1.63.0`:
//! - Accumulates persistent `type` (struct), `enum`, and `fn` declarations across turns.
//! - Validates every addition via `vexil_typeck::check_with_speculative_patches` before
//!   committing; rolls back on error and returns both `vexil.oracle.v1` JSON and human
//!   diagnostics with `verified: true` speculative repair patches.
//! - Evaluates one-line expressions by wrapping them in a synthetic function, type-checking
//!   against the live session, and running a deterministic fuel-bounded AST interpreter.
//! - Supports REPL commands: `:check`, `:wire`, `:human`, `:hash`, `:verify`, `:reset`,
//!   `:help`, and `:quit`.

use std::collections::{BTreeMap, HashMap, HashSet};
use vexil_ast::{
    split_hash_fn, BinOp, Expr, ExprKind, MatchPattern, Module, Stmt, UnOp,
};
use vexil_lexer::TokenKind;
use vexil_typeck::{check_with_speculative_patches, format_oracle_json, CheckResult};

const SYNTH_EVAL_FN: &str = "__vexil_repl_eval__";
const DEFAULT_EVAL_FUEL: usize = 100_000;

/// Kind of result returned by [`ReplSession::eval_line`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplOutputKind {
    /// Blank or comment-only line (no-op).
    Empty,
    /// A persistent declaration (`type`, `enum`, `fn`, `mod`, `test`) was committed.
    Committed,
    /// A one-line expression was type-checked and evaluated (or confirmed type-safe).
    Value,
    /// A REPL meta-command (`:check`, `:wire`, `:human`, `:hash`, `:verify`, `:reset`, `:help`).
    Command,
    /// A syntax, type, ownership, or effect error occurred; session state was rolled back.
    Diagnostic,
    /// User requested session termination (`:quit` / `:q`).
    Quit,
}

/// Result of evaluating a single REPL line or command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplOutput {
    pub kind: ReplOutputKind,
    /// Human-readable output (or `vexil.oracle.v1` JSON for `:check`).
    pub text: String,
    /// `vexil.oracle.v1` JSON payload when available (`:check` and error diagnostics).
    pub oracle_json: Option<String>,
    /// Whether this line committed a change to persistent session state.
    pub committed: bool,
    /// Whether the interactive loop should terminate.
    pub should_quit: bool,
}

impl ReplOutput {
    fn empty() -> Self {
        ReplOutput {
            kind: ReplOutputKind::Empty,
            text: String::new(),
            oracle_json: None,
            committed: false,
            should_quit: false,
        }
    }

    fn quit() -> Self {
        ReplOutput {
            kind: ReplOutputKind::Quit,
            text: "Bye.".to_string(),
            oracle_json: None,
            committed: false,
            should_quit: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DeclKind {
    Struct,
    Enum,
    Fn,
    Mod,
    Test,
    Other,
}

#[derive(Debug, Clone)]
struct SessionDecl {
    kind: DeclKind,
    name: Option<String>,
    source: String,
}

/// Stateful Vexil Interactive REPL & Live Oracle session.
#[derive(Debug, Clone)]
pub struct ReplSession {
    decls: Vec<SessionDecl>,
    cached_module: Module,
}

impl Default for ReplSession {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplSession {
    /// Create a fresh, empty REPL session.
    pub fn new() -> Self {
        ReplSession {
            decls: Vec::new(),
            cached_module: empty_module(),
        }
    }

    /// Reset all accumulated session declarations.
    pub fn reset(&mut self) {
        self.decls.clear();
        self.cached_module = empty_module();
    }

    /// Return the combined Vexil source of all committed declarations.
    pub fn source(&self) -> String {
        join_decl_sources(&self.decls)
    }

    /// Number of committed declarations in the session.
    pub fn decl_count(&self) -> usize {
        self.decls.len()
    }

    /// Current validated AST [`Module`] for the session.
    pub fn module(&self) -> &Module {
        &self.cached_module
    }

    /// Evaluate a single REPL input line (command, declaration, or bare expression).
    pub fn eval_line(&mut self, line: &str) -> ReplOutput {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            return ReplOutput::empty();
        }

        if trimmed.starts_with(':') {
            return self.handle_command(trimmed);
        }

        if is_top_level_decl(trimmed) {
            self.eval_declaration(trimmed)
        } else {
            self.eval_expression(trimmed)
        }
    }

    fn handle_command(&mut self, cmd_line: &str) -> ReplOutput {
        let cmd = cmd_line.split_whitespace().next().unwrap_or("");
        match cmd {
            ":quit" | ":q" => ReplOutput::quit(),
            ":reset" => {
                self.reset();
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text: "Session reset.".to_string(),
                    oracle_json: None,
                    committed: true,
                    should_quit: false,
                }
            }
            ":help" | ":h" => ReplOutput {
                kind: ReplOutputKind::Command,
                text: help_text().to_string(),
                oracle_json: None,
                committed: false,
                should_quit: false,
            },
            ":check" => {
                let src = self.source();
                let (_m, res, pre_errs) = check_with_speculative_patches(&src);
                let json = format_oracle_json(&src, &res, &pre_errs);
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text: json.clone(),
                    oracle_json: Some(json),
                    committed: false,
                    should_quit: false,
                }
            }
            ":wire" => {
                let wire = vexil_parser::format_module(&self.cached_module, true);
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text: wire.trim_end().to_string(),
                    oracle_json: None,
                    committed: false,
                    should_quit: false,
                }
            }
            ":human" => {
                let md = vexil_parser::emit_human(&self.cached_module);
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text: md.trim_end().to_string(),
                    oracle_json: None,
                    committed: false,
                    should_quit: false,
                }
            }
            ":hash" => {
                let text = if self.cached_module.functions.is_empty() {
                    "(no functions in session)".to_string()
                } else {
                    let mut lines = Vec::with_capacity(self.cached_module.functions.len());
                    for f in &self.cached_module.functions {
                        let h = split_hash_fn(f);
                        lines.push(format!(
                            "{}: sig={:016x} body={:016x}",
                            f.name, h.sig_hash, h.body_hash
                        ));
                    }
                    lines.join("\n")
                };
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text,
                    oracle_json: None,
                    committed: false,
                    should_quit: false,
                }
            }
            ":verify" => {
                let reports = vexil_verify::verify_module(&self.cached_module);
                let text = if reports.is_empty() {
                    "(no verifiable pure int functions in session)".to_string()
                } else {
                    let mut lines = Vec::new();
                    for r in &reports {
                        lines.push(format!(
                            "[VERIFY] fn `{}`: tier1_div_proven={}, tier1_warnings={}, tier3_tested={}",
                            r.fn_name,
                            r.tier1_div_checks_proven,
                            r.tier1_warnings.len(),
                            r.tier3_cases_tested
                        ));
                        for w in &r.tier1_warnings {
                            lines.push(format!("  [WARN] {}", w));
                        }
                        if let Some((inputs, ret)) = &r.counterexample {
                            let kv: Vec<String> = inputs
                                .iter()
                                .map(|(k, v)| format!("\"{}\":{}", k, v))
                                .collect();
                            lines.push(format!(
                                "  [COUNTEREXAMPLE] {{\"fn\":\"{}\",\"inputs\":{{{}}},\"returned\":{}}}",
                                r.fn_name,
                                kv.join(","),
                                ret
                            ));
                        }
                    }
                    lines.join("\n")
                };
                ReplOutput {
                    kind: ReplOutputKind::Command,
                    text,
                    oracle_json: None,
                    committed: false,
                    should_quit: false,
                }
            }
            other => ReplOutput {
                kind: ReplOutputKind::Diagnostic,
                text: format!("Unknown command `{}`. Type `:help` for available commands.", other),
                oracle_json: None,
                committed: false,
                should_quit: false,
            },
        }
    }

    fn eval_declaration(&mut self, decl_src: &str) -> ReplOutput {
        let (decl_kind, decl_name) = classify_decl(decl_src);
        let mut candidate_decls = self.decls.clone();

        // Replace an existing declaration with the same (kind, name) if present,
        // enabling interactive redefinition with full rollback on error.
        let mut replaced = false;
        if let Some(ref name) = decl_name {
            for existing in &mut candidate_decls {
                if existing.kind == decl_kind && existing.name.as_deref() == Some(name.as_str()) {
                    existing.source = decl_src.to_string();
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            candidate_decls.push(SessionDecl {
                kind: decl_kind.clone(),
                name: decl_name.clone(),
                source: decl_src.to_string(),
            });
        }

        let candidate_src = join_decl_sources(&candidate_decls);
        let (module, res, pre_errs) = check_with_speculative_patches(&candidate_src);

        if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
            // Roll back: do NOT update self.decls or self.cached_module.
            let json = format_oracle_json(&candidate_src, &res, &pre_errs);
            let human = format_human_diagnostics(&res, &pre_errs);
            return ReplOutput {
                kind: ReplOutputKind::Diagnostic,
                text: human,
                oracle_json: Some(json),
                committed: false,
                should_quit: false,
            };
        }

        // Commit validated session state.
        self.decls = candidate_decls;
        self.cached_module = module;

        let mut summary = match (&decl_kind, &decl_name) {
            (DeclKind::Struct, Some(n)) => format!("defined type `{}`", n),
            (DeclKind::Enum, Some(n)) => format!("defined enum `{}`", n),
            (DeclKind::Fn, Some(n)) => {
                if let Some(f) = self.cached_module.functions.iter().find(|f| f.name == *n) {
                    let h = split_hash_fn(f);
                    format!(
                        "defined fn `{}` (sig={:016x} body={:016x})",
                        n, h.sig_hash, h.body_hash
                    )
                } else {
                    format!("defined fn `{}`", n)
                }
            }
            (DeclKind::Mod, Some(n)) => format!("set module `{}`", n),
            (DeclKind::Test, Some(n)) => format!("defined test `{}`", n),
            _ => "committed declaration".to_string(),
        };

        // Surface any Tier-1 / Tier-3 verifier warnings for newly committed pure int functions.
        if decl_kind == DeclKind::Fn {
            if let Some(ref fname) = decl_name {
                let reports = vexil_verify::verify_module(&self.cached_module);
                if let Some(rep) = reports.into_iter().find(|r| r.fn_name == *fname) {
                    if let Some((inputs, ret)) = rep.counterexample {
                        let kv: Vec<String> = inputs
                            .iter()
                            .map(|(k, v)| format!("{}={}", k, v))
                            .collect();
                        summary.push_str(&format!(
                            "\n  [verify counterexample] ({}) -> {}",
                            kv.join(", "),
                            ret
                        ));
                    } else if !rep.tier1_warnings.is_empty() {
                        for w in rep.tier1_warnings {
                            summary.push_str(&format!("\n  [verify warn] {}", w));
                        }
                    }
                }
            }
        }

        ReplOutput {
            kind: ReplOutputKind::Committed,
            text: summary,
            oracle_json: None,
            committed: true,
            should_quit: false,
        }
    }

    fn eval_expression(&self, expr_raw: &str) -> ReplOutput {
        let expr_trimmed = expr_raw.trim().trim_end_matches(';').trim();
        let effect_row = collect_session_effect_row(&self.cached_module);
        let wrapper = format!(
            "fn {}() @[{}] -> void {{ let __repl_res__ = {}; }}",
            SYNTH_EVAL_FN, effect_row, expr_trimmed
        );

        let base = self.source();
        let candidate_src = if base.is_empty() {
            wrapper
        } else {
            format!("{}\n{}", base, wrapper)
        };

        let (module, res, pre_errs) = check_with_speculative_patches(&candidate_src);
        if !pre_errs.is_empty() || !res.diagnostics.is_empty() {
            let json = format_oracle_json(&candidate_src, &res, &pre_errs);
            let human = format_human_diagnostics(&res, &pre_errs);
            return ReplOutput {
                kind: ReplOutputKind::Diagnostic,
                text: human,
                oracle_json: Some(json),
                committed: false,
                should_quit: false,
            };
        }

        // Extract the expression from the synthetic wrapper function and evaluate it.
        let expr_opt = module
            .functions
            .iter()
            .find(|f| f.name == SYNTH_EVAL_FN)
            .and_then(|f| f.body.first())
            .and_then(|st| match st {
                Stmt::Let { value, .. } => Some(value),
                _ => None,
            });

        let text = match expr_opt {
            Some(expr) => {
                let mut fuel = DEFAULT_EVAL_FUEL;
                let mut printed = Vec::new();
                let env = HashMap::new();
                match eval_expr_rt(&module, expr, &env, &mut fuel, &mut printed) {
                    Ok(val) => {
                        if printed.is_empty() {
                            val.display()
                        } else {
                            format!("{}\n{}", printed.join("\n"), val.display())
                        }
                    }
                    Err(EvalErr::Runtime(msg)) => format!("runtime error: {}", msg),
                    Err(EvalErr::Unsupported) => "(ok; type-checked)".to_string(),
                }
            }
            None => "(ok; type-checked)".to_string(),
        };

        ReplOutput {
            kind: ReplOutputKind::Value,
            text,
            oracle_json: None,
            committed: false,
            should_quit: false,
        }
    }
}

fn empty_module() -> Module {
    Module {
        name: None,
        structs: Vec::new(),
        enums: Vec::new(),
        impls: Vec::new(),
        functions: Vec::new(),
        tests: Vec::new(), units: Vec::new(), laws: Vec::new() }
}

fn join_decl_sources(decls: &[SessionDecl]) -> String {
    let mut out = String::new();
    for (idx, d) in decls.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&d.source);
    }
    out
}

fn is_top_level_decl(src: &str) -> bool {
    let (toks, _) = vexil_lexer::tokenize(src);
    match toks.first().map(|t| &t.kind) {
        Some(TokenKind::Type)
        | Some(TokenKind::Enum)
        | Some(TokenKind::Fn)
        | Some(TokenKind::Mod)
        | Some(TokenKind::Test) => true,
        _ => false,
    }
}

fn classify_decl(src: &str) -> (DeclKind, Option<String>) {
    let (toks, _) = vexil_lexer::tokenize(src);
    let kind = match toks.first().map(|t| &t.kind) {
        Some(TokenKind::Type) => DeclKind::Struct,
        Some(TokenKind::Enum) => DeclKind::Enum,
        Some(TokenKind::Fn) => DeclKind::Fn,
        Some(TokenKind::Mod) => DeclKind::Mod,
        Some(TokenKind::Test) => DeclKind::Test,
        _ => DeclKind::Other,
    };
    let name = match toks.get(1).map(|t| &t.kind) {
        Some(TokenKind::Ident(s)) => Some(s.clone()),
        Some(TokenKind::StrLit(s)) => Some(s.clone()),
        _ => None,
    };
    (kind, name)
}

fn collect_session_effect_row(m: &Module) -> String {
    let mut effects: Vec<String> = vec![
        "io".to_string(),
        "fs".to_string(),
        "net".to_string(),
        "alloc".to_string(),
        "clock".to_string(),
        "dom".to_string(),
        "ffi".to_string(),
        "async".to_string(),
    ];
    let mut seen: HashSet<String> = effects.iter().cloned().collect();
    for f in &m.functions {
        for e in &f.effects {
            if seen.insert(e.clone()) {
                effects.push(e.clone());
            }
        }
    }
    effects.join(", ")
}

fn format_human_diagnostics(res: &CheckResult, pre_errs: &[String]) -> String {
    let mut lines = Vec::new();
    for pe in pre_errs {
        lines.push(format!("[VXL-SYN] {}", pe));
    }
    for d in &res.diagnostics {
        lines.push(format!(
            "[{}] L{}:{}: {} (cascades suppressed: {})",
            d.code, d.span.line, d.span.col, d.message, d.cascades_suppressed
        ));
        for p in &d.patches {
            lines.push(format!(
                "  -> patch (verified={}): {} (replace [{}..{}] with `{}`)",
                p.verified_resolves_error, p.description, p.start, p.end, p.replacement
            ));
        }
    }
    lines.join("\n")
}

fn help_text() -> &'static str {
    "Vexil REPL Commands:
  :check   Emit vexil.oracle.v1 JSON for the current session
  :wire    Emit compact --wire representation of the session module
  :human   Emit human-readable Markdown audit view (vexil_parser::emit_human)
  :hash    Show Split-Hash (sig/body) for all session functions
  :verify  Run Tier-1/Tier-3 verifier on session functions
  :reset   Clear all accumulated session declarations
  :help    Show this help message
  :quit    Exit the REPL (alias: :q)

Input forms:
  type Point { x: int; y: int; }
  enum Color { Red, Green, Blue }
  fn add(a: int, b: int) -> int { return a + b; }
  add(20, 22)"
}

// ============================================================================
// Pure-Rust Fuel-Bounded AST Evaluator for REPL One-Line Expressions
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum ReplVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    List(Vec<ReplVal>),
    Enum(String, String, Vec<ReplVal>),
    Struct(String, BTreeMap<String, ReplVal>),
    Option(Option<Box<ReplVal>>),
    Result(Result<Box<ReplVal>, Box<ReplVal>>),
    Void,
}

impl ReplVal {
    fn display(&self) -> String {
        match self {
            ReplVal::Int(v) => v.to_string(),
            ReplVal::Float(v) => format!("{}", v),
            ReplVal::Bool(b) => b.to_string(),
            ReplVal::Str(s) => format!("\"{}\"", s),
            ReplVal::List(xs) => {
                let parts: Vec<String> = xs.iter().map(|x| x.display()).collect();
                format!("[{}]", parts.join(", "))
            }
            ReplVal::Enum(e, v, args) => {
                if args.is_empty() {
                    format!("{}::{}", e, v)
                } else {
                    let s: Vec<String> = args.iter().map(|a| a.display()).collect();
                    format!("{}::{}({})", e, v, s.join(", "))
                }
            }
            ReplVal::Struct(name, fields) => {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.display()))
                    .collect();
                format!("{} {{ {} }}", name, parts.join(", "))
            }
            ReplVal::Option(Some(v)) => format!("Some({})", v.display()),
            ReplVal::Option(None) => "None".to_string(),
            ReplVal::Result(Ok(v)) => format!("Ok({})", v.display()),
            ReplVal::Result(Err(e)) => format!("Err({})", e.display()),
            ReplVal::Void => "void".to_string(),
        }
    }
}

enum EvalErr {
    Runtime(String),
    Unsupported,
}

enum Flow {
    Continue,
    BreakLoop,
    NextIter,
    Return(ReplVal),
    Fail(ReplVal),
}

fn consume_fuel(fuel: &mut usize) -> Result<(), EvalErr> {
    if *fuel == 0 {
        return Err(EvalErr::Runtime("evaluation fuel exhausted (possible infinite loop)".into()));
    }
    *fuel -= 1;
    Ok(())
}

fn eval_expr_rt(
    m: &Module,
    e: &Expr,
    env: &HashMap<String, ReplVal>,
    fuel: &mut usize,
    printed: &mut Vec<String>,
) -> Result<ReplVal, EvalErr> {
    consume_fuel(fuel)?;
    match &e.kind {
        ExprKind::Int(v) => Ok(ReplVal::Int(*v)),
        ExprKind::Float(v) => Ok(ReplVal::Float(*v)),
        ExprKind::Bool(b) => Ok(ReplVal::Bool(*b)),
        ExprKind::Str(s) => Ok(ReplVal::Str(s.clone())),
        ExprKind::Var(n) => {
            if n == "None" {
                Ok(ReplVal::Option(None))
            } else {
                env.get(n)
                    .cloned()
                    .ok_or_else(|| EvalErr::Runtime(format!("unbound variable `{}`", n)))
            }
        }
        ExprKind::EnumVariant { enum_name, variant, args } => {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval_expr_rt(m, a, env, fuel, printed)?);
            }
            Ok(ReplVal::Enum(enum_name.clone(), variant.clone(), vals))
        }
        ExprKind::StructInit { ty_name, fields } => {
            let mut map = BTreeMap::new();
            for (fname, fexpr) in fields {
                let v = eval_expr_rt(m, fexpr, env, fuel, printed)?;
                map.insert(fname.clone(), v);
            }
            Ok(ReplVal::Struct(ty_name.clone(), map))
        }
        ExprKind::MethodCall { receiver, method, args } => {
            let rv = eval_expr_rt(m, receiver, env, fuel, printed)?;
            let ty_name = match &rv {
                ReplVal::Struct(n, _) => n.clone(),
                ReplVal::Enum(n, _, _) => n.clone(),
                _ => return Err(EvalErr::Runtime(format!("method `.{}` called on non-nominal value", method))),
            };
            let mangled = format!("{}__{}", ty_name, method);
            let mut av = Vec::with_capacity(args.len() + 1);
            av.push(rv);
            for a in args { av.push(eval_expr_rt(m, a, env, fuel, printed)?); }
            if let Some(f) = m.functions.iter().find(|f| f.name == mangled) {
                let mut fenv = HashMap::new();
                for (p, v) in f.params.iter().zip(av.into_iter()) { fenv.insert(p.name.clone(), v); }
                match eval_stmts_rt(m, &f.body, &mut fenv, fuel, printed)? {
                    Flow::Return(v) => Ok(v),
                    Flow::Fail(v) => Err(EvalErr::Runtime(format!("fail: {:?}", v))),
                    _ => Ok(ReplVal::Void),
                }
            } else {
                Err(EvalErr::Runtime(format!("unknown method `{}.{}`", ty_name, method)))
            }
        }
        ExprKind::Field { target, field } => {
            let tv = eval_expr_rt(m, target, env, fuel, printed)?;
            match tv {
                ReplVal::Struct(_, fields) => fields
                    .get(field)
                    .cloned()
                    .ok_or_else(|| EvalErr::Runtime(format!("missing field `{}`", field))),
                _ => Err(EvalErr::Unsupported),
            }
        }
        ExprKind::ListLit(elems) => {
            let mut vs = Vec::with_capacity(elems.len());
            for el in elems {
                vs.push(eval_expr_rt(m, el, env, fuel, printed)?);
            }
            Ok(ReplVal::List(vs))
        }
        ExprKind::Index { target, index } => {
            let tv = eval_expr_rt(m, target, env, fuel, printed)?;
            let iv = eval_expr_rt(m, index, env, fuel, printed)?;
            match (tv, iv) {
                (ReplVal::List(vs), ReplVal::Int(idx)) => {
                    if idx >= 0 && (idx as usize) < vs.len() {
                        Ok(vs[idx as usize].clone())
                    } else {
                        Err(EvalErr::Runtime(format!(
                            "index {} out of bounds for list of len {}",
                            idx,
                            vs.len()
                        )))
                    }
                }
                _ => Err(EvalErr::Unsupported),
            }
        }
        ExprKind::Unary { op, expr } => {
            let v = eval_expr_rt(m, expr, env, fuel, printed)?;
            match (op, v) {
                (UnOp::Neg, ReplVal::Int(x)) => Ok(ReplVal::Int(x.wrapping_neg())),
                (UnOp::Neg, ReplVal::Float(x)) => Ok(ReplVal::Float(-x)),
                (UnOp::Not, ReplVal::Bool(b)) => Ok(ReplVal::Bool(!b)),
                (UnOp::BitNot, ReplVal::Int(x)) => Ok(ReplVal::Int(!x)),
                _ => Err(EvalErr::Unsupported),
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            // Short-circuit boolean operators.
            if matches!(op, BinOp::And) {
                if let ReplVal::Bool(false) = eval_expr_rt(m, lhs, env, fuel, printed)? {
                    return Ok(ReplVal::Bool(false));
                }
                return eval_expr_rt(m, rhs, env, fuel, printed);
            }
            if matches!(op, BinOp::Or) {
                if let ReplVal::Bool(true) = eval_expr_rt(m, lhs, env, fuel, printed)? {
                    return Ok(ReplVal::Bool(true));
                }
                return eval_expr_rt(m, rhs, env, fuel, printed);
            }
            let l = eval_expr_rt(m, lhs, env, fuel, printed)?;
            let r = eval_expr_rt(m, rhs, env, fuel, printed)?;
            match (op, l, r) {
                (BinOp::Add, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a.wrapping_add(b))),
                (BinOp::Sub, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a.wrapping_sub(b))),
                (BinOp::Mul, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a.wrapping_mul(b))),
                (BinOp::Div, ReplVal::Int(a), ReplVal::Int(b)) => {
                    if b == 0 {
                        Err(EvalErr::Runtime("division by zero".into()))
                    } else {
                        Ok(ReplVal::Int(a / b))
                    }
                }
                (BinOp::BitAnd, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a & b)),
                (BinOp::BitOr, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a | b)),
                (BinOp::BitXor, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a ^ b)),
                (BinOp::Shl, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a.wrapping_shl((b as u64 & 63) as u32))),
                (BinOp::Shr, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Int(a.wrapping_shr((b as u64 & 63) as u32))),
                (BinOp::Mod, ReplVal::Int(a), ReplVal::Int(b)) => {
                    if b == 0 {
                        Err(EvalErr::Runtime("modulo by zero".into()))
                    } else {
                        Ok(ReplVal::Int(a % b))
                    }
                }
                (BinOp::Add, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Float(a + b)),
                (BinOp::Sub, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Float(a - b)),
                (BinOp::Mul, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Float(a * b)),
                (BinOp::Div, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Float(a / b)),
                (BinOp::Add, ReplVal::Str(a), ReplVal::Str(b)) => Ok(ReplVal::Str(format!("{}{}", a, b))),
                (BinOp::Eq, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a == b)),
                (BinOp::Ne, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a != b)),
                (BinOp::Lt, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a < b)),
                (BinOp::Le, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a <= b)),
                (BinOp::Gt, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a > b)),
                (BinOp::Ge, ReplVal::Int(a), ReplVal::Int(b)) => Ok(ReplVal::Bool(a >= b)),
                (BinOp::Eq, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a == b)),
                (BinOp::Ne, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a != b)),
                (BinOp::Lt, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a < b)),
                (BinOp::Le, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a <= b)),
                (BinOp::Gt, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a > b)),
                (BinOp::Ge, ReplVal::Float(a), ReplVal::Float(b)) => Ok(ReplVal::Bool(a >= b)),
                (BinOp::Eq, ReplVal::Bool(a), ReplVal::Bool(b)) => Ok(ReplVal::Bool(a == b)),
                (BinOp::Ne, ReplVal::Bool(a), ReplVal::Bool(b)) => Ok(ReplVal::Bool(a != b)),
                (BinOp::Eq, ReplVal::Str(a), ReplVal::Str(b)) => Ok(ReplVal::Bool(a == b)),
                (BinOp::Ne, ReplVal::Str(a), ReplVal::Str(b)) => Ok(ReplVal::Bool(a != b)),
                (BinOp::Eq, ReplVal::Enum(e1, v1, a1), ReplVal::Enum(e2, v2, a2)) => {
                    Ok(ReplVal::Bool(e1 == e2 && v1 == v2 && a1 == a2))
                }
                (BinOp::Ne, ReplVal::Enum(e1, v1, a1), ReplVal::Enum(e2, v2, a2)) => {
                    Ok(ReplVal::Bool(e1 != e2 || v1 != v2 || a1 != a2))
                }
                _ => Err(EvalErr::Unsupported),
            }
        }
        ExprKind::Call { callee, args } => {
            if callee == "len" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return match v {
                    ReplVal::List(xs) => Ok(ReplVal::Int(xs.len() as i64)),
                    ReplVal::Str(s) => Ok(ReplVal::Int(s.len() as i64)),
                    _ => Err(EvalErr::Unsupported),
                };
            }
            if callee == "print" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                printed.push(v.display());
                return Ok(ReplVal::Void);
            }
            if callee == "assert" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return match v {
                    ReplVal::Bool(true) => Ok(ReplVal::Void),
                    ReplVal::Bool(false) => Err(EvalErr::Runtime("assertion failed".into())),
                    _ => Err(EvalErr::Unsupported),
                };
            }
            if callee == "Some" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Option(Some(Box::new(v))));
            }
            if callee == "None" && args.is_empty() {
                return Ok(ReplVal::Option(None));
            }
            if callee == "Ok" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Result(Ok(Box::new(v))));
            }
            if callee == "Err" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Result(Err(Box::new(v))));
            }
            if callee == "is_some" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Bool(matches!(v, ReplVal::Option(Some(_)))));
            }
            if callee == "is_none" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Bool(matches!(v, ReplVal::Option(None))));
            }
            if callee == "is_ok" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Bool(matches!(v, ReplVal::Result(Ok(_)))));
            }
            if callee == "is_err" && args.len() == 1 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                return Ok(ReplVal::Bool(matches!(v, ReplVal::Result(Err(_)))));
            }
            if callee == "unwrap_or" && args.len() == 2 {
                let v = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                let def = eval_expr_rt(m, &args[1], env, fuel, printed)?;
                return match v {
                    ReplVal::Option(Some(inner)) | ReplVal::Result(Ok(inner)) => Ok(*inner),
                    ReplVal::Option(None) | ReplVal::Result(Err(_)) => Ok(def),
                    _ => Err(EvalErr::Unsupported),
                };
            }
            if callee == "str_trim" && args.len() == 1 {
                if let ReplVal::Str(s) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return Ok(ReplVal::Str(s.trim().to_string()));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_starts_with" && args.len() == 2 {
                if let (ReplVal::Str(s), ReplVal::Str(p)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                ) {
                    return Ok(ReplVal::Bool(s.starts_with(p.as_str())));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_ends_with" && args.len() == 2 {
                if let (ReplVal::Str(s), ReplVal::Str(p)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                ) {
                    return Ok(ReplVal::Bool(s.ends_with(p.as_str())));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_split" && args.len() == 2 {
                if let (ReplVal::Str(s), ReplVal::Str(d)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                ) {
                    let parts = if d.is_empty() {
                        if s.is_empty() { Vec::new() } else { vec![ReplVal::Str(s)] }
                    } else {
                        s.split(d.as_str()).map(|x| ReplVal::Str(x.to_string())).collect()
                    };
                    return Ok(ReplVal::List(parts));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_join" && args.len() == 2 {
                if let (ReplVal::List(xs), ReplVal::Str(sep)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                ) {
                    let mut out = Vec::with_capacity(xs.len());
                    for x in xs {
                        if let ReplVal::Str(s) = x { out.push(s); } else { return Err(EvalErr::Unsupported); }
                    }
                    return Ok(ReplVal::Str(out.join(&sep)));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_replace" && args.len() == 3 {
                if let (ReplVal::Str(s), ReplVal::Str(from), ReplVal::Str(to)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                    eval_expr_rt(m, &args[2], env, fuel, printed)?,
                ) {
                    let out = if from.is_empty() { s } else { s.replace(from.as_str(), to.as_str()) };
                    return Ok(ReplVal::Str(out));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_to_int" && args.len() == 1 {
                if let ReplVal::Str(s) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return match s.trim().parse::<i64>() {
                        Ok(n) => Ok(ReplVal::Result(Ok(Box::new(ReplVal::Int(n))))),
                        Err(_) => Ok(ReplVal::Result(Err(Box::new(ReplVal::Str("invalid int".into()))))),
                    };
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "str_to_float" && args.len() == 1 {
                if let ReplVal::Str(s) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return match s.trim().parse::<f64>() {
                        Ok(f) if f.is_finite() => Ok(ReplVal::Result(Ok(Box::new(ReplVal::Float(f))))),
                        _ => Ok(ReplVal::Result(Err(Box::new(ReplVal::Str("invalid float".into()))))),
                    };
                }
                return Err(EvalErr::Unsupported);
            }

            if matches!(callee.as_str(), "sin" | "cos" | "sqrt" | "floor" | "ceil" | "fabs") && args.len() == 1 {
                if let ReplVal::Float(x) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    let y = match callee.as_str() {
                        "sin" => x.sin(),
                        "cos" => x.cos(),
                        "sqrt" => x.sqrt(),
                        "floor" => x.floor(),
                        "ceil" => x.ceil(),
                        "fabs" => x.abs(),
                        _ => unreachable!(),
                    };
                    return Ok(ReplVal::Float(y));
                }
                return Err(EvalErr::Unsupported);
            }
            if matches!(callee.as_str(), "fmin" | "fmax" | "pow") && args.len() == 2 {
                if let (ReplVal::Float(a), ReplVal::Float(b)) = (
                    eval_expr_rt(m, &args[0], env, fuel, printed)?,
                    eval_expr_rt(m, &args[1], env, fuel, printed)?,
                ) {
                    let y = match callee.as_str() {
                        "fmin" => a.min(b),
                        "fmax" => a.max(b),
                        "pow" => a.powf(b),
                        _ => unreachable!(),
                    };
                    return Ok(ReplVal::Float(y));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "int_to_float" && args.len() == 1 {
                if let ReplVal::Int(n) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return Ok(ReplVal::Float(n as f64));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "float_to_int" && args.len() == 1 {
                if let ReplVal::Float(x) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return Ok(ReplVal::Int(x as i64));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "now_ms" && args.is_empty() {
                let ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                return Ok(ReplVal::Int(ms));
            }
            if callee == "env_get" && args.len() == 1 {
                if let ReplVal::Str(key) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return match std::env::var(&key) {
                        Ok(val) => Ok(ReplVal::Option(Some(Box::new(ReplVal::Str(val))))),
                        Err(_) => Ok(ReplVal::Option(None)),
                    };
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "list_push" && args.len() == 2 {
                let target = eval_expr_rt(m, &args[0], env, fuel, printed)?;
                let item = eval_expr_rt(m, &args[1], env, fuel, printed)?;
                if let ReplVal::List(mut xs) = target {
                    xs.push(item);
                    return Ok(ReplVal::List(xs));
                }
                return Err(EvalErr::Unsupported);
            }
            if callee == "list_pop" && args.len() == 1 {
                if let ReplVal::List(mut xs) = eval_expr_rt(m, &args[0], env, fuel, printed)? {
                    return Ok(ReplVal::Option(xs.pop().map(Box::new)));
                }
                return Err(EvalErr::Unsupported);
            }

            let f = match m.functions.iter().find(|x| x.name == *callee) {
                Some(f) => f,
                None => return Err(EvalErr::Unsupported),
            };
            let mut sub_env = HashMap::new();
            for (p, a) in f.params.iter().zip(args.iter()) {
                let v = eval_expr_rt(m, a, env, fuel, printed)?;
                sub_env.insert(p.name.clone(), v);
            }
            for pre in &f.pre_conds {
                if !matches!(
                    eval_expr_rt(m, pre, &sub_env, fuel, printed)?,
                    ReplVal::Bool(true)
                ) {
                    return Err(EvalErr::Runtime(format!(
                        "precondition violated in call to `{}`",
                        f.name
                    )));
                }
            }
            match eval_stmts_rt(m, &f.body, &mut sub_env, fuel, printed)? {
                Flow::Return(v) => Ok(v),
                Flow::Fail(e) => Ok(ReplVal::Result(Err(Box::new(e)))),
                Flow::Continue | Flow::BreakLoop | Flow::NextIter => Ok(ReplVal::Void),
            }
        }
        ExprKind::Try(inner) => {
            let v = eval_expr_rt(m, inner, env, fuel, printed)?;
            match v {
                ReplVal::Result(Ok(ok)) => Ok(*ok),
                ReplVal::Option(Some(ok)) => Ok(*ok),
                ReplVal::Result(Err(e)) => Err(EvalErr::Runtime(format!("unwrapped Err({})", e.display()))),
                ReplVal::Option(None) => Err(EvalErr::Runtime("unwrapped None".into())),
                other => Ok(other),
            }
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            match eval_expr_rt(m, cond, env, fuel, printed)? {
                ReplVal::Bool(true) => eval_expr_rt(m, then_expr, env, fuel, printed),
                ReplVal::Bool(false) => eval_expr_rt(m, else_expr, env, fuel, printed),
                _ => Err(EvalErr::Unsupported),
            }
        }
        ExprKind::Closure { .. } => Err(EvalErr::Unsupported),
    }
}

fn eval_stmts_rt(
    m: &Module,
    stmts: &[Stmt],
    env: &mut HashMap<String, ReplVal>,
    fuel: &mut usize,
    printed: &mut Vec<String>,
) -> Result<Flow, EvalErr> {
    for st in stmts {
        consume_fuel(fuel)?;
        match st {
            Stmt::Let { name, value, .. } => {
                let v = eval_expr_rt(m, value, env, fuel, printed)?;
                env.insert(name.clone(), v);
            }
            Stmt::FieldAssign { target, fields, value, .. } => {
                let v = eval_expr_rt(m, value, env, fuel, printed)?;
                if let Some(mut cur) = env.get_mut(target) {
                    for (i, fld) in fields.iter().enumerate() {
                        match cur {
                            ReplVal::Struct(_, ref mut flds) => {
                                if i + 1 == fields.len() { flds.insert(fld.clone(), v); break; }
                                else if let Some(next) = flds.get_mut(fld) { cur = next; }
                                else { return Err(EvalErr::Runtime(format!("unknown field `{}`", fld))); }
                            }
                            _ => return Err(EvalErr::Runtime(format!("field assignment `.{}` on non-struct", fld))),
                        }
                    }
                } else { return Err(EvalErr::Runtime(format!("unknown variable `{}`", target))); }
            }
            Stmt::IndexAssign { target, index, value, .. } => {
                let idx_v = eval_expr_rt(m, index, env, fuel, printed)?;
                let val_v = eval_expr_rt(m, value, env, fuel, printed)?;
                let idx = match idx_v { ReplVal::Int(i) => i, _ => return Err(EvalErr::Runtime("list index must be int".into())) };
                if let Some(ReplVal::List(xs)) = env.get_mut(target) {
                    if idx < 0 || (idx as usize) >= xs.len() { return Err(EvalErr::Runtime(format!("index {} out of bounds", idx))); }
                    xs[idx as usize] = val_v;
                } else { return Err(EvalErr::Runtime(format!("index assignment on non-list `{}`", target))); }
            }
            Stmt::Assign { name, value, .. } => {
                let v = eval_expr_rt(m, value, env, fuel, printed)?;
                env.insert(name.clone(), v);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                if let ReplVal::Bool(false) = eval_expr_rt(m, cond, env, fuel, printed)? {
                    return eval_stmts_rt(
                        m,
                        std::slice::from_ref(else_stmt.as_ref()),
                        env,
                        fuel,
                        printed,
                    );
                }
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                let branch = match eval_expr_rt(m, cond, env, fuel, printed)? {
                    ReplVal::Bool(true) => then_body,
                    ReplVal::Bool(false) => else_body,
                    _ => return Err(EvalErr::Unsupported),
                };
                match eval_stmts_rt(m, branch, env, fuel, printed)? {
                    Flow::Continue => {}
                    other => return Ok(other),
                }
            }
            Stmt::Break { .. } => return Ok(Flow::BreakLoop),
            Stmt::Continue { .. } => return Ok(Flow::NextIter),
            Stmt::While { cond, body, .. } => {
                while matches!(
                    eval_expr_rt(m, cond, env, fuel, printed)?,
                    ReplVal::Bool(true)
                ) {
                    match eval_stmts_rt(m, body, env, fuel, printed)? {
                        Flow::Continue | Flow::NextIter => {}
                        Flow::BreakLoop => break,
                        other => return Ok(other),
                    }
                }
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let s = match eval_expr_rt(m, start, env, fuel, printed)? {
                    ReplVal::Int(x) => x,
                    _ => return Err(EvalErr::Unsupported),
                };
                let e = match eval_expr_rt(m, end, env, fuel, printed)? {
                    ReplVal::Int(x) => x,
                    _ => return Err(EvalErr::Unsupported),
                };
                let mut cur = s;
                while cur < e {
                    consume_fuel(fuel)?;
                    env.insert(var.clone(), ReplVal::Int(cur));
                    match eval_stmts_rt(m, body, env, fuel, printed)? {
                        Flow::Continue | Flow::NextIter => {}
                        Flow::BreakLoop => break,
                        other => return Ok(other),
                    }
                    cur = cur.wrapping_add(1);
                }
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                let items = match eval_expr_rt(m, iter, env, fuel, printed)? {
                    ReplVal::List(xs) => xs,
                    _ => return Err(EvalErr::Unsupported),
                };
                for item in items {
                    consume_fuel(fuel)?;
                    env.insert(var.clone(), item);
                    match eval_stmts_rt(m, body, env, fuel, printed)? {
                        Flow::Continue | Flow::NextIter => {}
                        Flow::BreakLoop => break,
                        other => return Ok(other),
                    }
                }
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                let sv = eval_expr_rt(m, scrutinee, env, fuel, printed)?;
                for arm in arms {
                    let mut bounds: Vec<(String, ReplVal)> = Vec::new();
                    let matched = match (&sv, &arm.pattern) {
                        (_, MatchPattern::Wildcard) => true,
                        (ReplVal::Enum(se, svar, svals), MatchPattern::EnumVariant { enum_name, variant, bindings }) => {
                            if enum_name == se && variant == svar {
                                for (b, v) in bindings.iter().zip(svals.iter()) {
                                    if b != "_" { bounds.push((b.clone(), v.clone())); }
                                }
                                true
                            } else {
                                false
                            }
                        }
                        (ReplVal::Option(Some(v)), MatchPattern::OptionSome(name)) => {
                            if name != "_" { bounds.push((name.clone(), (**v).clone())); }
                            true
                        }
                        (ReplVal::Option(None), MatchPattern::OptionNone) => true,
                        (ReplVal::Result(Ok(v)), MatchPattern::ResultOk(name)) => {
                            if name != "_" { bounds.push((name.clone(), (**v).clone())); }
                            true
                        }
                        (ReplVal::Result(Err(e)), MatchPattern::ResultErr(name)) => {
                            if name != "_" { bounds.push((name.clone(), (**e).clone())); }
                            true
                        }
                        _ => false,
                    };
                    if matched {
                        for (k, v) in bounds {
                            env.insert(k, v);
                        }
                        match eval_stmts_rt(m, &arm.body, env, fuel, printed)? {
                            Flow::Continue => {}
                            other => return Ok(other),
                        }
                        break;
                    }
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                let val = eval_expr_rt(m, v, env, fuel, printed)?;
                return Ok(Flow::Return(val));
            }
            Stmt::Return { value: None, .. } => return Ok(Flow::Return(ReplVal::Void)),
            Stmt::Fail { value, .. } => {
                let val = eval_expr_rt(m, value, env, fuel, printed)?;
                return Ok(Flow::Fail(val));
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = eval_expr_rt(m, expr, env, fuel, printed)?;
            }
        }
    }
    Ok(Flow::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_turn_struct_enum_fn_and_expr_eval() {
        let mut repl = ReplSession::new();

        // 1. Define struct (`type` in Vexil syntax)
        let o1 = repl.eval_line("type Point { x: int; y: int; }");
        assert_eq!(o1.kind, ReplOutputKind::Committed);
        assert!(o1.committed);
        assert!(o1.text.contains("Point"));

        // 2. Define enum
        let o2 = repl.eval_line("enum Axis { X, Y }");
        assert_eq!(o2.kind, ReplOutputKind::Committed);
        assert!(o2.committed);

        // 3. Define function using both struct and enum
        let o3 = repl.eval_line(
            "fn coord(p: Point, a: Axis) -> int { match a { Axis::X => { return p.x; } Axis::Y => { return p.y; } } return 0; }",
        );
        assert_eq!(o3.kind, ReplOutputKind::Committed);
        assert!(o3.committed);
        assert!(o3.text.contains("sig=") && o3.text.contains("body="));
        assert_eq!(repl.decl_count(), 3);

        // 4. Evaluate one-line expressions against accumulated session
        let e1 = repl.eval_line("coord(new Point { x: 10, y: 32 }, Axis::X) + coord(new Point { x: 10, y: 32 }, Axis::Y)");
        assert_eq!(e1.kind, ReplOutputKind::Value);
        assert!(!e1.committed);
        assert_eq!(e1.text, "42");

        let e2 = repl.eval_line("new Point { x: 3, y: 4 }");
        assert_eq!(e2.kind, ReplOutputKind::Value);
        assert_eq!(e2.text, "Point { x: 3, y: 4 }");

        let e3 = repl.eval_line("Axis::Y");
        assert_eq!(e3.kind, ReplOutputKind::Value);
        assert_eq!(e3.text, "Axis::Y");
    }

    #[test]
    fn rollback_on_error_with_verified_speculative_patch() {
        let mut repl = ReplSession::new();
        let ok = repl.eval_line("fn square(x: int) -> int { return x * x; }");
        assert_eq!(ok.kind, ReplOutputKind::Committed);
        assert_eq!(repl.decl_count(), 1);

        // Introduce an immutability error (`let` mutated) — typeck emits VXL-O001 + verified:true patch
        let bad = repl.eval_line(
            "fn broken(n: int) -> int { let acc = 0; acc = acc + n; return acc; }",
        );
        assert_eq!(bad.kind, ReplOutputKind::Diagnostic);
        assert!(!bad.committed);
        assert!(bad.text.contains("VXL-O001"));
        assert!(bad.text.contains("verified=true"));
        let json = bad.oracle_json.expect("oracle JSON should be present on error");
        assert!(json.contains("\"schema\":\"vexil.oracle.v1\""));
        assert!(json.contains("\"ok\":false"));
        assert!(json.contains("\"code\":\"VXL-O001\""));
        assert!(json.contains("\"verified\":true"));

        // Session must have rolled back cleanly — still only `square`!
        assert_eq!(repl.decl_count(), 1);
        let check = repl.eval_line(":check");
        assert_eq!(check.kind, ReplOutputKind::Command);
        assert!(check.text.contains("\"schema\":\"vexil.oracle.v1\""));
        assert!(check.text.contains("\"ok\":true"));

        // `square` still evaluates cleanly after rollback
        let ev = repl.eval_line("square(9)");
        assert_eq!(ev.kind, ReplOutputKind::Value);
        assert_eq!(ev.text, "81");
    }

    #[test]
    fn typo_speculative_patch_on_variable_error() {
        let mut repl = ReplSession::new();
        repl.eval_line("fn double(x: int) -> int { return x * 2; }");

        // Typo `totl` instead of `total` triggers VXL-N001 with verified:true speculative patch
        let bad = repl.eval_line("fn bad_sum(total: int) -> int { return totl + 1; }");
        assert_eq!(bad.kind, ReplOutputKind::Diagnostic);
        assert!(!bad.committed);
        assert_eq!(repl.decl_count(), 1);
        let json = bad.oracle_json.expect("oracle JSON expected");
        assert!(json.contains("\"schema\":\"vexil.oracle.v1\""));
        assert!(json.contains("\"code\":\"VXL-N001\""));
        assert!(json.contains("\"verified\":true"));
        assert!(json.contains("\"replace\":\"total\""));
    }

    #[test]
    fn repl_commands_check_wire_human_hash_verify_reset_help_quit() {
        let mut repl = ReplSession::new();
        repl.eval_line("fn add(a: int, b: int) -> int { return a + b; }");
        assert_eq!(repl.eval_line("fn safe_div(a: int, b: int) -> int pre(b > 0) { return a / b; }").kind, ReplOutputKind::Committed);

        // :check
        let c = repl.eval_line(":check");
        assert_eq!(c.kind, ReplOutputKind::Command);
        assert!(c.text.contains("\"schema\":\"vexil.oracle.v1\""));
        assert!(c.text.contains("\"ok\":true"));

        // :wire
        let w = repl.eval_line(":wire");
        assert_eq!(w.kind, ReplOutputKind::Command);
        assert!(w.text.contains("fn add(a:int,b:int) -> int"));

        // :human
        let h = repl.eval_line(":human");
        assert_eq!(h.kind, ReplOutputKind::Command);
        assert!(h.text.contains("# Vexil Human Audit View") || h.text.contains("add"));

        // :hash
        let hs = repl.eval_line(":hash");
        assert_eq!(hs.kind, ReplOutputKind::Command);
        assert!(hs.text.contains("add: sig="));
        assert!(hs.text.contains("safe_div: sig="));
        assert!(hs.text.contains("body="));

        // :verify
        let v = repl.eval_line(":verify");
        assert_eq!(v.kind, ReplOutputKind::Command);
        assert!(v.text.contains("safe_div"));
        assert!(v.text.contains("tier1_div_proven=1"));

        // :help
        let hp = repl.eval_line(":help");
        assert_eq!(hp.kind, ReplOutputKind::Command);
        assert!(hp.text.contains(":check"));
        assert!(hp.text.contains(":quit"));

        // :reset
        let rs = repl.eval_line(":reset");
        assert_eq!(rs.kind, ReplOutputKind::Command);
        assert_eq!(repl.decl_count(), 0);
        let hs_after = repl.eval_line(":hash");
        assert!(hs_after.text.contains("no functions"));

        // :quit
        let q = repl.eval_line(":quit");
        assert_eq!(q.kind, ReplOutputKind::Quit);
        assert!(q.should_quit);
    }

    #[test]
    fn function_redefinition_replaces_and_updates_body_hash_only() {
        let mut repl = ReplSession::new();
        repl.eval_line("fn inc(x: int) -> int { return x + 1; }");
        let h1 = split_hash_fn(&repl.module().functions[0]);

        // Redefine with same signature, different body
        let r = repl.eval_line("fn inc(x: int) -> int { return x + 2; }");
        assert_eq!(r.kind, ReplOutputKind::Committed);
        assert_eq!(repl.decl_count(), 1);
        let h2 = split_hash_fn(&repl.module().functions[0]);
        assert_eq!(h1.sig_hash, h2.sig_hash);
        assert_ne!(h1.body_hash, h2.body_hash);

        let ev = repl.eval_line("inc(10)");
        assert_eq!(ev.text, "12");
    }

    #[test]
    fn list_loop_and_builtin_expression_evaluation() {
        let mut repl = ReplSession::new();
        repl.eval_line(
            "fn sum_list(xs: List[int]) -> int { mut s = 0; for i in 0..len(xs) { s = s + xs[i]; } return s; }",
        );
        let ev = repl.eval_line("sum_list([5, 10, 15, 12])");
        assert_eq!(ev.kind, ReplOutputKind::Value);
        assert_eq!(ev.text, "42");

        let ev2 = repl.eval_line("1 + 2 * 3 == 7 and not false");
        assert_eq!(ev2.kind, ReplOutputKind::Value);
        assert_eq!(ev2.text, "true");

        let ev3 = repl.eval_line("unwrap_or(Some(99), 0)");
        assert_eq!(ev3.kind, ReplOutputKind::Value);
        assert_eq!(ev3.text, "99");
    }

    #[test]
    fn blank_and_comment_lines_are_noops() {
        let mut repl = ReplSession::new();
        assert_eq!(repl.eval_line("").kind, ReplOutputKind::Empty);
        assert_eq!(repl.eval_line("   \t  ").kind, ReplOutputKind::Empty);
        assert_eq!(repl.eval_line("// comment only").kind, ReplOutputKind::Empty);
        assert_eq!(repl.decl_count(), 0);
    }
}
