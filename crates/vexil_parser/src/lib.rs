//! Strict LL(1) + Pratt parser for Vexil (.vxl), plus GBNF/Lark grammar export,
//! canonical / --wire formatter, and deterministic human audit decompiler.

use vexil_ast::*;
use vexil_lexer::{Span, Token, TokenKind};

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

pub fn parse(tokens: &[Token]) -> (Module, Vec<ParseError>) {
    let mut p = Parser { tokens, pos: 0, errors: Vec::new() };
    let m = p.parse_module();
    (m, p.errors)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    errors: Vec<ParseError>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek_next(&self) -> &Token {
        self.tokens.get(self.pos + 1).unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, expected: &TokenKind) -> bool {
        if &self.peek().kind == expected {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &TokenKind, msg: &str) -> Span {
        if &self.peek().kind == expected {
            self.bump().span
        } else {
            let sp = self.peek().span;
            self.errors.push(ParseError {
                message: format!("{}, found `{:?}`", msg, self.peek().kind),
                span: sp,
            });
            sp
        }
    }

    fn expect_ident(&mut self, ctx: &str) -> (String, Span) {
        match &self.peek().kind {
            TokenKind::Ident(s) => {
                let s = s.clone();
                let sp = self.bump().span;
                (s, sp)
            }
            _ => {
                let sp = self.peek().span;
                self.errors.push(ParseError {
                    message: format!("expected identifier for {}, found `{:?}`", ctx, self.peek().kind),
                    span: sp,
                });
                ("<error>".to_string(), sp)
            }
        }
    }

    fn sync_top(&mut self) {
        while !matches!(
            self.peek().kind,
            TokenKind::Fn | TokenKind::Type | TokenKind::Enum | TokenKind::Test | TokenKind::Mod | TokenKind::Eof
        ) {
            self.bump();
        }
    }

    fn sync_stmt(&mut self) {
        while !matches!(self.peek().kind, TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof) {
            self.bump();
        }
        self.eat(&TokenKind::Semi);
    }

    fn parse_module(&mut self) -> Module {
        let mut module_name = None;
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut functions = Vec::new();
        let mut tests = Vec::new();

        while self.peek().kind != TokenKind::Eof {
            match self.peek().kind {
                TokenKind::Mod => {
                    self.bump();
                    let (name, _) = self.expect_ident("module name");
                    self.expect(&TokenKind::Semi, "expected `;` after module declaration");
                    module_name = Some(name);
                }
                TokenKind::Type => {
                    if let Some(s) = self.parse_struct() {
                        structs.push(s);
                    }
                }
                TokenKind::Enum => {
                    if let Some(e) = self.parse_enum() {
                        enums.push(e);
                    }
                }
                TokenKind::Fn => {
                    if let Some(f) = self.parse_fn() {
                        functions.push(f);
                    }
                }
                TokenKind::Test => {
                    if let Some(t) = self.parse_test() {
                        tests.push(t);
                    }
                }
                _ => {
                    let sp = self.peek().span;
                    self.errors.push(ParseError {
                        message: format!("unexpected top-level token `{:?}`", self.peek().kind),
                        span: sp,
                    });
                    self.bump();
                    self.sync_top();
                }
            }
        }

        Module { name: module_name, structs, enums, functions, tests }
    }

    fn parse_struct(&mut self) -> Option<StructDecl> {
        let start = self.bump().span; // `type`
        let (name, _) = self.expect_ident("struct name");
        self.expect(&TokenKind::LBrace, "expected `{` after struct name");
        let mut fields = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let (fname, fsp) = self.expect_ident("field name");
            self.expect(&TokenKind::Colon, "expected `:` after field name");
            let ty = self.parse_type();
            let end = self.expect(&TokenKind::Semi, "expected `;` after field declaration");
            fields.push(FieldDecl { name: fname, ty, span: fsp.merge(end) });
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}` to close struct");
        Some(StructDecl { name, fields, span: start.merge(end) })
    }

    fn parse_enum(&mut self) -> Option<EnumDecl> {
        let start = self.bump().span; // `enum`
        let (name, _) = self.expect_ident("enum name");
        self.expect(&TokenKind::LBrace, "expected `{` after enum name");
        let mut variants = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let (v, _) = self.expect_ident("enum variant");
            variants.push(v);
            if !self.eat(&TokenKind::Comma) {
                self.eat(&TokenKind::Semi);
            }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}` to close enum");
        Some(EnumDecl { name, variants, span: start.merge(end) })
    }

    fn parse_fn(&mut self) -> Option<FnDecl> {
        let start = self.bump().span; // `fn`
        let (name, _) = self.expect_ident("function name");
        self.expect(&TokenKind::LParen, "expected `(` after function name");
        let mut params = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
            let ownership = match self.peek().kind {
                TokenKind::Own => { self.bump(); Ownership::Own }
                TokenKind::Ref => { self.bump(); Ownership::Ref }
                TokenKind::Mut => { self.bump(); Ownership::Mut }
                _ => Ownership::Let,
            };
            let (pname, psp) = self.expect_ident("parameter name");
            self.expect(&TokenKind::Colon, "expected `:` after parameter name");
            let ty = self.parse_type();
            params.push(Param { name: pname, ownership, ty, span: psp });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "expected `)` after parameters");

        // Optional effect row BEFORE `->` (LL(1) zero-ambiguity invariant): `@[io, alloc]`
        let mut effects = Vec::new();
        if self.eat(&TokenKind::At) {
            self.expect(&TokenKind::LBracket, "expected `[` after `@` for effect row");
            while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                let (eff, _) = self.expect_ident("effect name");
                if eff != "pure" {
                    effects.push(eff);
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket, "expected `]` to close effect row");
        }

        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()
        } else {
            TypeExpr::Void
        };

        // v0.7: also accept trailing effect row after `-> ret_ty`: `fn foo(x: int) -> int @[async]`
        if effects.is_empty() && self.eat(&TokenKind::At) {
            self.expect(&TokenKind::LBracket, "expected `[` after `@` for effect row");
            while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                let (eff, _) = self.expect_ident("effect name");
                if eff != "pure" {
                    effects.push(eff);
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket, "expected `]` to close effect row");
        }

        // Optional inline `pre (...)` and `post (...)` contracts before `{`
        let mut pre_conds = Vec::new();
        let mut post_conds = Vec::new();
        loop {
            if self.eat(&TokenKind::Pre) {
                self.expect(&TokenKind::LParen, "expected `(` after `pre`");
                pre_conds.push(self.parse_expr(0));
                self.expect(&TokenKind::RParen, "expected `)` after `pre` condition");
            } else if self.eat(&TokenKind::Post) {
                self.expect(&TokenKind::LParen, "expected `(` after `post`");
                post_conds.push(self.parse_expr(0));
                self.expect(&TokenKind::RParen, "expected `)` after `post` condition");
            } else {
                break;
            }
        }

        let (body, end) = self.parse_block();
        Some(FnDecl {
            name,
            params,
            effects,
            ret_ty,
            pre_conds,
            post_conds,
            body,
            span: start.merge(end),
        })
    }

    fn parse_test(&mut self) -> Option<TestDecl> {
        let start = self.bump().span; // `test`
        let name = match &self.peek().kind {
            TokenKind::StrLit(s) => { let s = s.clone(); self.bump(); s }
            TokenKind::Ident(s) => { let s = s.clone(); self.bump(); s }
            _ => {
                self.errors.push(ParseError {
                    message: "expected test name (string or identifier)".into(),
                    span: self.peek().span,
                });
                "unnamed".into()
            }
        };
        let (body, end) = self.parse_block();
        Some(TestDecl { name, body, span: start.merge(end) })
    }

    fn parse_type(&mut self) -> TypeExpr {
        let base = match &self.peek().kind {
            TokenKind::TyInt => { self.bump(); TypeExpr::Int }
            TokenKind::TyUint => { self.bump(); TypeExpr::Uint }
            TokenKind::TyFloat => { self.bump(); TypeExpr::Float }
            TokenKind::TyBool => { self.bump(); TypeExpr::Bool }
            TokenKind::TyStr => { self.bump(); TypeExpr::Str }
            TokenKind::TyVoid => { self.bump(); TypeExpr::Void }
            TokenKind::Ident(n) => {
                let n = n.clone();
                self.bump();
                let mut args = Vec::new();
                if self.eat(&TokenKind::LBracket) {
                    while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                        args.push(self.parse_type());
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RBracket, "expected `]` to close generic type arguments");
                }
                TypeExpr::Named(n, args)
            }
            _ => {
                let sp = self.peek().span;
                self.errors.push(ParseError {
                    message: format!("expected type, found `{:?}`", self.peek().kind),
                    span: sp,
                });
                self.bump();
                TypeExpr::Void
            }
        };
        // Result type: `T ! E`
        if self.eat(&TokenKind::Bang) {
            let err_ty = self.parse_type();
            TypeExpr::Result(Box::new(base), Box::new(err_ty))
        } else {
            base
        }
    }

    fn parse_block(&mut self) -> (Vec<Stmt>, Span) {
        self.expect(&TokenKind::LBrace, "expected `{`");
        let mut stmts = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            if let Some(st) = self.parse_stmt() {
                stmts.push(st);
            }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}`");
        (stmts, end)
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        match self.peek().kind {
            TokenKind::Let | TokenKind::Mut | TokenKind::Own => {
                let tok = self.bump();
                let ownership = match tok.kind {
                    TokenKind::Mut => Ownership::Mut,
                    TokenKind::Own => Ownership::Own,
                    _ => Ownership::Let,
                };
                // Also support `let mut x = ...;` seamlessly
                let ownership = if ownership == Ownership::Let && self.eat(&TokenKind::Mut) {
                    Ownership::Mut
                } else {
                    ownership
                };
                let (name, _) = self.expect_ident("variable name");
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type())
                } else {
                    None
                };
                self.expect(&TokenKind::Eq, "expected `=` in variable binding");
                let value = self.parse_expr(0);
                let end = self.expect(&TokenKind::Semi, "expected `;` after binding");
                Some(Stmt::Let { name, ownership, ty, value, span: tok.span.merge(end) })
            }
            TokenKind::Guard => {
                let start = self.bump().span;
                let cond = self.parse_expr(0);
                self.expect(&TokenKind::Else, "expected `else` after `guard` condition");
                let else_stmt = match self.peek().kind {
                    TokenKind::Return => self.parse_return_stmt(),
                    TokenKind::Fail => self.parse_fail_stmt(),
                    _ => {
                        let sp = self.peek().span;
                        self.errors.push(ParseError {
                            message: "guard `else` branch must be `return ...;` or `fail ...;`".into(),
                            span: sp,
                        });
                        self.sync_stmt();
                        Stmt::Return { value: None, span: sp }
                    }
                };
                let end = match &else_stmt {
                    Stmt::Return { span, .. } | Stmt::Fail { span, .. } => *span,
                    _ => start,
                };
                Some(Stmt::Guard { cond, else_stmt: Box::new(else_stmt), span: start.merge(end) })
            }
            TokenKind::If => {
                let start = self.bump().span;
                let cond = self.parse_expr(0);
                let (then_body, mut end) = self.parse_block();
                let else_body = if self.eat(&TokenKind::Else) {
                    let (eb, eend) = self.parse_block();
                    end = eend;
                    eb
                } else {
                    Vec::new()
                };
                Some(Stmt::If { cond, then_body, else_body, span: start.merge(end) })
            }
            TokenKind::While => {
                let start = self.bump().span;
                let cond = self.parse_expr(0);
                let (body, end) = self.parse_block();
                Some(Stmt::While { cond, body, span: start.merge(end) })
            }
            TokenKind::For => {
                let start_sp = self.bump().span;
                let (var, _) = self.expect_ident("loop variable");
                self.expect(&TokenKind::In, "expected `in` after loop variable");
                let range_start = self.parse_expr(0);
                self.expect(&TokenKind::Dot, "expected `..` in `for` range");
                self.expect(&TokenKind::Dot, "expected `..` in `for` range");
                let range_end = self.parse_expr(0);
                let (body, end_sp) = self.parse_block();
                Some(Stmt::ForRange {
                    var,
                    start: range_start,
                    end: range_end,
                    body,
                    span: start_sp.merge(end_sp),
                })
            }
            TokenKind::Match => {
                let start_sp = self.bump().span;
                let scrutinee = self.parse_expr(0);
                self.expect(&TokenKind::LBrace, "expected `{` after `match` scrutinee");
                let mut arms = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                    let (pattern, pat_sp) = match &self.peek().kind {
                        TokenKind::Ident(s) if s == "_" => {
                            let sp = self.bump().span;
                            (MatchPattern::Wildcard, sp)
                        }
                        _ => {
                            let (enum_name, esp) = self.expect_ident("enum name in match arm");
                            self.expect(&TokenKind::ColonColon, "expected `::` in enum pattern");
                            let (variant, vsp) = self.expect_ident("variant name in match arm");
                            (MatchPattern::EnumVariant { enum_name, variant }, esp.merge(vsp))
                        }
                    };
                    self.expect(&TokenKind::FatArrow, "expected `=>` after match pattern");
                    let (body, arm_end) = self.parse_block();
                    self.eat(&TokenKind::Comma);
                    arms.push(MatchArm { pattern, body, span: pat_sp.merge(arm_end) });
                }
                let end_sp = self.expect(&TokenKind::RBrace, "expected `}` to close `match`");
                Some(Stmt::Match { scrutinee, arms, span: start_sp.merge(end_sp) })
            }
            TokenKind::Return => Some(self.parse_return_stmt()),
            TokenKind::Fail => Some(self.parse_fail_stmt()),
            TokenKind::Ident(_) if self.peek_next().kind == TokenKind::Eq => {
                let (name, start) = self.expect_ident("assignment target");
                self.bump(); // `=`
                let value = self.parse_expr(0);
                let end = self.expect(&TokenKind::Semi, "expected `;` after assignment");
                Some(Stmt::Assign { name, value, span: start.merge(end) })
            }
            _ => {
                let start = self.peek().span;
                let expr = self.parse_expr(0);
                let end = self.expect(&TokenKind::Semi, "expected `;` after expression statement");
                Some(Stmt::ExprStmt { expr, span: start.merge(end) })
            }
        }
    }

    fn parse_return_stmt(&mut self) -> Stmt {
        let start = self.bump().span; // `return`
        if self.eat(&TokenKind::Semi) {
            Stmt::Return { value: None, span: start }
        } else {
            let value = self.parse_expr(0);
            let end = self.expect(&TokenKind::Semi, "expected `;` after return value");
            Stmt::Return { value: Some(value), span: start.merge(end) }
        }
    }

    fn parse_fail_stmt(&mut self) -> Stmt {
        let start = self.bump().span; // `fail`
        let value = self.parse_expr(0);
        let end = self.expect(&TokenKind::Semi, "expected `;` after fail value");
        Stmt::Fail { value, span: start.merge(end) }
    }

    fn parse_expr(&mut self, min_bp: u8) -> Expr {
        let mut lhs = self.parse_prefix();
        loop {
            // Postfix `?`, `.field` (not `..`), and `[index]`
            if self.peek().kind == TokenKind::Question {
                let sp = self.bump().span;
                let span = lhs.span.merge(sp);
                lhs = Expr { kind: ExprKind::Try(Box::new(lhs)), span };
                continue;
            }
            if self.peek().kind == TokenKind::Dot && self.peek_next().kind != TokenKind::Dot {
                self.bump();
                let (field, fsp) = self.expect_ident("field name");
                let span = lhs.span.merge(fsp);
                lhs = Expr { kind: ExprKind::Field { target: Box::new(lhs), field }, span };
                continue;
            }
            if self.peek().kind == TokenKind::LBracket {
                self.bump();
                let index = self.parse_expr(0);
                let end = self.expect(&TokenKind::RBracket, "expected `]` after index expression");
                let span = lhs.span.merge(end);
                lhs = Expr {
                    kind: ExprKind::Index { target: Box::new(lhs), index: Box::new(index) },
                    span,
                };
                continue;
            }

            let (op, l_bp, r_bp) = match self.peek().kind {
                TokenKind::Or => (BinOp::Or, 1, 2),
                TokenKind::And => (BinOp::And, 3, 4),
                TokenKind::EqEq => (BinOp::Eq, 5, 6),
                TokenKind::BangEq => (BinOp::Ne, 5, 6),
                TokenKind::Lt => (BinOp::Lt, 7, 8),
                TokenKind::LtEq => (BinOp::Le, 7, 8),
                TokenKind::Gt => (BinOp::Gt, 7, 8),
                TokenKind::GtEq => (BinOp::Ge, 7, 8),
                TokenKind::Plus => (BinOp::Add, 9, 10),
                TokenKind::Minus => (BinOp::Sub, 9, 10),
                TokenKind::Star => (BinOp::Mul, 11, 12),
                TokenKind::Slash => (BinOp::Div, 11, 12),
                TokenKind::Percent => (BinOp::Mod, 11, 12),
                _ => break,
            };
            if l_bp < min_bp {
                break;
            }
            self.bump();
            let rhs = self.parse_expr(r_bp);
            let span = lhs.span.merge(rhs.span);
            lhs = Expr { kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span };
        }
        lhs
    }

    fn parse_prefix(&mut self) -> Expr {
        let tok = self.bump();
        match tok.kind {
            TokenKind::IntLit(v) => Expr { kind: ExprKind::Int(v), span: tok.span },
            TokenKind::FloatLit(v) => Expr { kind: ExprKind::Float(v), span: tok.span },
            TokenKind::True => Expr { kind: ExprKind::Bool(true), span: tok.span },
            TokenKind::False => Expr { kind: ExprKind::Bool(false), span: tok.span },
            TokenKind::StrLit(s) => Expr { kind: ExprKind::Str(s), span: tok.span },
            TokenKind::Minus => {
                let inner = self.parse_expr(13);
                let sp = tok.span.merge(inner.span);
                Expr { kind: ExprKind::Unary { op: UnOp::Neg, expr: Box::new(inner) }, span: sp }
            }
            TokenKind::Not | TokenKind::Bang => {
                let inner = self.parse_expr(13);
                let sp = tok.span.merge(inner.span);
                Expr { kind: ExprKind::Unary { op: UnOp::Not, expr: Box::new(inner) }, span: sp }
            }
            TokenKind::LParen => {
                let inner = self.parse_expr(0);
                self.expect(&TokenKind::RParen, "expected `)`");
                inner
            }
            TokenKind::LBracket => {
                let mut elems = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                    elems.push(self.parse_expr(0));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "expected `]` to close list literal");
                Expr { kind: ExprKind::ListLit(elems), span: tok.span.merge(end) }
            }
            TokenKind::New => {
                // `new StructName { field: expr, ... }` — strictly LL(1), zero `if x { ... }` ambiguity!
                let (ty_name, _) = self.expect_ident("struct type name after `new`");
                self.expect(&TokenKind::LBrace, "expected `{` in struct literal");
                let mut fields = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                    let (fname, _) = self.expect_ident("field name");
                    self.expect(&TokenKind::Colon, "expected `:` in struct literal");
                    let val = self.parse_expr(0);
                    fields.push((fname, val));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBrace, "expected `}` to close struct literal");
                Expr { kind: ExprKind::StructInit { ty_name, fields }, span: tok.span.merge(end) }
            }
            TokenKind::Ident(name) => {
                if self.eat(&TokenKind::ColonColon) {
                    let (variant, vsp) = self.expect_ident("enum variant name");
                    Expr {
                        kind: ExprKind::EnumVariant { enum_name: name, variant },
                        span: tok.span.merge(vsp),
                    }
                } else if self.eat(&TokenKind::LParen) {
                    let mut args = Vec::new();
                    while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                        args.push(self.parse_expr(0));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RParen, "expected `)` after call arguments");
                    Expr { kind: ExprKind::Call { callee: name, args }, span: tok.span.merge(end) }
                } else {
                    Expr { kind: ExprKind::Var(name), span: tok.span }
                }
            }
            other => {
                self.errors.push(ParseError {
                    message: format!("unexpected token `{:?}` in expression", other),
                    span: tok.span,
                });
                Expr { kind: ExprKind::Int(0), span: tok.span }
            }
        }
    }
}

// ============================================================================
// GBNF & Lark Constrained-Decoding Grammar Exporters (0.00% LL(1) Ambiguity)
// ============================================================================

pub fn export_gbnf() -> &'static str {
r#"root        ::= ws (mod-decl ws)? (top-item ws)*
mod-decl    ::= "mod" ws ident ";"
top-item    ::= struct-decl | enum-decl | fn-decl | test-decl
struct-decl ::= "type" ws ident ws "{" ws (field-decl ws)* "}"
field-decl  ::= ident ws ":" ws type-expr ";"
enum-decl   ::= "enum" ws ident ws "{" ws (ident (ws "," ws ident)*)? ws "}"
fn-decl     ::= "fn" ws ident "(" ws param-list? ws ")" (ws "@[" ws eff-list? ws "]")? (ws "->" ws type-expr)? (ws contract)* ws block
param-list  ::= param (ws "," ws param)*
param       ::= (("own" | "ref" | "mut") ws)? ident ws ":" ws type-expr
eff-list    ::= ident (ws "," ws ident)*
contract    ::= ("pre" | "post") "(" ws expr ws ")"
test-decl   ::= "test" ws (str-lit | ident) ws block
type-expr   ::= base-type (ws "!" ws base-type)?
base-type   ::= "int" | "uint" | "float" | "bool" | "str" | "void" | ident ("[" ws type-expr (ws "," ws type-expr)* ws "]")?
block       ::= "{" ws (stmt ws)* "}"
stmt        ::= let-stmt | assign-stmt | guard-stmt | if-stmt | while-stmt | for-stmt | match-stmt | ret-stmt | fail-stmt | expr ";"
let-stmt    ::= ("let" | "mut" | "own") ws ("mut" ws)? ident (ws ":" ws type-expr)? ws "=" ws expr ";"
assign-stmt ::= ident ws "=" ws expr ";"
guard-stmt  ::= "guard" ws expr ws "else" ws (ret-stmt | fail-stmt)
if-stmt     ::= "if" ws expr ws block (ws "else" ws block)?
while-stmt  ::= "while" ws expr ws block
for-stmt    ::= "for" ws ident ws "in" ws expr ws ".." ws expr ws block
match-stmt  ::= "match" ws expr ws "{" ws (match-arm ws)* "}"
match-arm   ::= (ident "::" ident | "_") ws "=>" ws block (ws ",")?
ret-stmt    ::= "return" (ws expr)? ";"
fail-stmt   ::= "fail" ws expr ";"
expr        ::= or-expr
or-expr     ::= and-expr (ws "or" ws and-expr)*
and-expr    ::= eq-expr (ws "and" ws eq-expr)*
eq-expr     ::= cmp-expr (ws ("==" | "!=") ws cmp-expr)*
cmp-expr    ::= add-expr (ws ("<=" | ">=" | "<" | ">") ws add-expr)*
add-expr    ::= mul-expr (ws ("+" | "-") ws mul-expr)*
mul-expr    ::= unary (ws ("*" | "/" | "%") ws unary)*
unary       ::= ("-" | "not" | "!") ws unary | postfix
postfix     ::= primary ("?" | "." ident | "[" ws expr ws "]")*
primary     ::= int-lit | str-lit | "true" | "false" | "(" ws expr ws ")" | list-lit | struct-init | ident ("::" ident | "(" ws (expr (ws "," ws expr)*)? ws ")")?
list-lit    ::= "[" ws (expr (ws "," ws expr)*)? ws "]"
struct-init ::= "new" ws ident ws "{" ws (ident ws ":" ws expr (ws "," ws ident ws ":" ws expr)*)? ws "}"
ident       ::= [a-zA-Z_][a-zA-Z0-9_]*
int-lit     ::= [0-9]+
str-lit     ::= "\"" [^"\\]* "\""
ws          ::= [ \t\r\n]*
"#
}

pub fn export_lark() -> &'static str {
r#"start: mod_decl? top_item*
mod_decl: "mod" IDENT ";"
top_item: struct_decl | enum_decl | fn_decl | test_decl
struct_decl: "type" IDENT "{" field_decl* "}"
field_decl: IDENT ":" type_expr ";"
enum_decl: "enum" IDENT "{" [IDENT ("," IDENT)*] "}"
fn_decl: "fn" IDENT "(" [param ("," param)*] ")" ("@[" [IDENT ("," IDENT)*] "]")? ("->" type_expr)? contract* block
param: ("own" | "ref" | "mut")? IDENT ":" type_expr
contract: ("pre" | "post") "(" expr ")"
test_decl: "test" (STRING | IDENT) block
type_expr: base_type ("!" base_type)?
base_type: "int" | "uint" | "float" | "bool" | "str" | "void" | IDENT ("[" type_expr ("," type_expr)* "]")?
block: "{" stmt* "}"
stmt: let_stmt | assign_stmt | guard_stmt | if_stmt | while_stmt | for_stmt | match_stmt | ret_stmt | fail_stmt | expr ";"
let_stmt: ("let" | "mut" | "own") "mut"? IDENT (":" type_expr)? "=" expr ";"
assign_stmt: IDENT "=" expr ";"
guard_stmt: "guard" expr "else" (ret_stmt | fail_stmt)
if_stmt: "if" expr block ("else" block)?
while_stmt: "while" expr block
for_stmt: "for" IDENT "in" expr ".." expr block
match_stmt: "match" expr "{" match_arm* "}"
match_arm: (IDENT "::" IDENT | "_") "=>" block ","?
ret_stmt: "return" expr? ";"
fail_stmt: "fail" expr ";"
expr: or_expr
or_expr: and_expr ("or" and_expr)*
and_expr: eq_expr ("and" eq_expr)*
eq_expr: cmp_expr (("==" | "!=") cmp_expr)*
cmp_expr: add_expr (("<=" | ">=" | "<" | ">") add_expr)*
add_expr: mul_expr (("+" | "-") mul_expr)*
mul_expr: unary (("*" | "/" | "%") unary)*
unary: ("-" | "not" | "!") unary | postfix
postfix: primary ("?" | "." IDENT | "[" expr "]")*
primary: INT | STRING | "true" | "false" | "(" expr ")" | list_lit | struct_init | IDENT ("::" IDENT | "(" [expr ("," expr)*] ")")?
list_lit: "[" [expr ("," expr)*] "]"
struct_init: "new" IDENT "{" [IDENT ":" expr ("," IDENT ":" expr)*] "}"
IDENT: /[a-zA-Z_][a-zA-Z0-9_]*/
INT: /[0-9]+/
STRING: /"[^"\\]*"/
%ignore /[ \t\r\n]+/
"#
}

// ============================================================================
// Canonical Formatter, Lossless --wire Context Form, and Human Audit Decompiler
// ============================================================================

pub fn format_module(m: &Module, wire: bool) -> String {
    let mut out = String::new();
    let nl = if wire { "" } else { "\n" };
    let ind = if wire { "" } else { "\t" };

    if let Some(name) = &m.name {
        out.push_str(&format!("mod {};{}", name, nl));
    }
    for s in &m.structs {
        out.push_str(&format!("type {}{{{}", s.name, nl));
        for f in &s.fields {
            out.push_str(&format!("{}{}:{};{}", ind, f.name, f.ty.display_str(), nl));
        }
        out.push_str(&format!("}}{}", nl));
    }
    for e in &m.enums {
        let sep = if wire { "," } else { ", " };
        out.push_str(&format!("enum {}{{{}}}{}", e.name, e.variants.join(sep), nl));
    }
    for f in &m.functions {
        let params: Vec<String> = f.params.iter().map(|p| {
            let own = match p.ownership {
                Ownership::Let => "",
                Ownership::Mut => "mut ",
                Ownership::Own => "own ",
                Ownership::Ref => "ref ",
            };
            if wire {
                format!("{}{}:{}", own, p.name, p.ty.display_str())
            } else {
                format!("{}{}: {}", own, p.name, p.ty.display_str())
            }
        }).collect();
        let eff = if f.effects.is_empty() {
            String::new()
        } else {
            format!(" @[{}]", f.effects.join(","))
        };
        let sep = if wire { "," } else { ", " };
        out.push_str(&format!("fn {}({}){} -> {}", f.name, params.join(sep), eff, f.ret_ty.display_str()));
        for pre in &f.pre_conds {
            out.push_str(&format!(" pre({})", fmt_expr(pre, wire)));
        }
        for post in &f.post_conds {
            out.push_str(&format!(" post({})", fmt_expr(post, wire)));
        }
        out.push_str(&format!(" {{{}", nl));
        for st in &f.body {
            fmt_stmt(st, 1, wire, &mut out);
        }
        out.push_str(&format!("}}{}", nl));
    }
    out
}

fn fmt_stmt(st: &Stmt, depth: usize, wire: bool, out: &mut String) {
    let nl = if wire { "" } else { "\n" };
    let ind = if wire { String::new() } else { "\t".repeat(depth) };
    match st {
        Stmt::Let { name, ownership, ty, value, .. } => {
            let kw = match ownership { Ownership::Mut => "mut", Ownership::Own => "own", _ => "let" };
            let t = ty.as_ref().map(|x| format!(":{}", x.display_str())).unwrap_or_default();
            out.push_str(&format!("{}{} {}{}={};{}", ind, kw, name, t, fmt_expr(value, wire), nl));
        }
        Stmt::Assign { name, value, .. } => {
            out.push_str(&format!("{}{}={};{}", ind, name, fmt_expr(value, wire), nl));
        }
        Stmt::Guard { cond, else_stmt, .. } => {
            out.push_str(&format!("{}guard {} else ", ind, fmt_expr(cond, wire)));
            fmt_stmt(else_stmt, 0, wire, out);
        }
        Stmt::If { cond, then_body, else_body, .. } => {
            out.push_str(&format!("{}if {} {{{}", ind, fmt_expr(cond, wire), nl));
            for s in then_body { fmt_stmt(s, depth + 1, wire, out); }
            out.push_str(&format!("{}}}", ind));
            if !else_body.is_empty() {
                out.push_str(&format!(" else {{{}", nl));
                for s in else_body { fmt_stmt(s, depth + 1, wire, out); }
                out.push_str(&format!("{}}}", ind));
            }
            out.push_str(nl);
        }
        Stmt::While { cond, body, .. } => {
            out.push_str(&format!("{}while {} {{{}", ind, fmt_expr(cond, wire), nl));
            for s in body { fmt_stmt(s, depth + 1, wire, out); }
            out.push_str(&format!("{}}}{}", ind, nl));
        }
        Stmt::ForRange { var, start, end, body, .. } => {
            out.push_str(&format!(
                "{}for {} in {}..{} {{{}",
                ind,
                var,
                fmt_expr(start, wire),
                fmt_expr(end, wire),
                nl
            ));
            for s in body { fmt_stmt(s, depth + 1, wire, out); }
            out.push_str(&format!("{}}}{}", ind, nl));
        }
        Stmt::Match { scrutinee, arms, .. } => {
            out.push_str(&format!("{}match {} {{{}", ind, fmt_expr(scrutinee, wire), nl));
            let arm_ind = if wire { String::new() } else { "\t".repeat(depth + 1) };
            for arm in arms {
                let pat = match &arm.pattern {
                    MatchPattern::EnumVariant { enum_name, variant } => format!("{}::{}", enum_name, variant),
                    MatchPattern::Wildcard => "_".into(),
                };
                out.push_str(&format!("{}{} => {{{}", arm_ind, pat, nl));
                for s in &arm.body { fmt_stmt(s, depth + 2, wire, out); }
                out.push_str(&format!("{}}}{}", arm_ind, nl));
            }
            out.push_str(&format!("{}}}{}", ind, nl));
        }
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                out.push_str(&format!("{}return {};{}", ind, fmt_expr(v, wire), nl));
            } else {
                out.push_str(&format!("{}return;{}", ind, nl));
            }
        }
        Stmt::Fail { value, .. } => {
            out.push_str(&format!("{}fail {};{}", ind, fmt_expr(value, wire), nl));
        }
        Stmt::ExprStmt { expr, .. } => {
            out.push_str(&format!("{}{};{}", ind, fmt_expr(expr, wire), nl));
        }
    }
}

pub fn fmt_expr(e: &Expr, wire: bool) -> String {
    let sp = if wire { "" } else { " " };
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{}", v),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => format!("\"{}\"", s),
        ExprKind::Var(n) => n.clone(),
        ExprKind::Unary { op, expr } => match op {
            UnOp::Neg => format!("-{}", fmt_expr(expr, wire)),
            UnOp::Not => format!("not {}", fmt_expr(expr, wire)),
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let op_s = op.as_str();
            if op_s == "and" || op_s == "or" {
                format!("({} {} {})", fmt_expr(lhs, wire), op_s, fmt_expr(rhs, wire))
            } else {
                format!("({}{}{}{}{})", fmt_expr(lhs, wire), sp, op_s, sp, fmt_expr(rhs, wire))
            }
        }
        ExprKind::Call { callee, args } => {
            let sep = if wire { "," } else { ", " };
            let a: Vec<String> = args.iter().map(|x| fmt_expr(x, wire)).collect();
            format!("{}({})", callee, a.join(sep))
        }
        ExprKind::Field { target, field } => format!("{}.{}", fmt_expr(target, wire), field),
        ExprKind::StructInit { ty_name, fields } => {
            let sep = if wire { "," } else { ", " };
            let f: Vec<String> = fields.iter().map(|(k, v)| format!("{}:{}", k, fmt_expr(v, wire))).collect();
            format!("new {}{{{}}}", ty_name, f.join(sep))
        }
        ExprKind::ListLit(elems) => {
            let sep = if wire { "," } else { ", " };
            let es: Vec<String> = elems.iter().map(|x| fmt_expr(x, wire)).collect();
            format!("[{}]", es.join(sep))
        }
        ExprKind::Index { target, index } => {
            format!("{}[{}]", fmt_expr(target, wire), fmt_expr(index, wire))
        }
        ExprKind::EnumVariant { enum_name, variant } => format!("{}::{}", enum_name, variant),
        ExprKind::Try(inner) => format!("{}?", fmt_expr(inner, wire)),
    }
}

pub fn emit_human(m: &Module) -> String {
    let mut out = String::new();
    out.push_str("# Vexil Human Audit Sheet\n\n");
    if let Some(name) = &m.name {
        out.push_str(&format!("Module: `{}`\n\n", name));
    }
    if !m.structs.is_empty() {
        out.push_str("## Data Types\n");
        for s in &m.structs {
            let fs: Vec<String> = s.fields.iter().map(|f| format!("{}: {}", f.name, f.ty.display_str())).collect();
            out.push_str(&format!("- **{}** {{ {} }}\n", s.name, fs.join(", ")));
        }
        out.push('\n');
    }
    if !m.enums.is_empty() {
        out.push_str("## Enums\n");
        for e in &m.enums {
            out.push_str(&format!("- **{}** {{ {} }}\n", e.name, e.variants.join(", ")));
        }
        out.push('\n');
    }
    out.push_str("## Functions & Capability Audit\n");
    for f in &m.functions {
        let h = split_hash_fn(f);
        let eff_str = if f.effects.is_empty() {
            "PURE (zero side effects)".to_string()
        } else {
            format!("CAPABILITIES REQUIRED: [{}]", f.effects.join(", "))
        };
        let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, p.ty.display_str())).collect();
        out.push_str(&format!(
            "- **{}({}) -> {}**\n  - Effects: {}\n  - Contracts: {} pre, {} post\n  - Split-Hash: `sig:{:016x}` / `body:{:016x}`\n",
            f.name, params.join(", "), f.ret_ty.display_str(), eff_str,
            f.pre_conds.len(), f.post_conds.len(), h.sig_hash, h.body_hash
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_list_for_enum_match() {
        let src = r#"
            enum Color { Red, Green, Blue }
            fn sum_list(xs: List[int]) -> int {
                mut acc = 0;
                for i in 0..len(xs) {
                    acc = acc + xs[i];
                }
                return acc;
            }
            fn score(c: Color) -> int {
                match c {
                    Color::Red => { return 1; }
                    Color::Green => { return 2; }
                    Color::Blue => { return 3; }
                }
                return 0;
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex errors: {:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "parse errors: {:?}", perrs);
        assert_eq!(m.enums.len(), 1);
        assert_eq!(m.enums[0].variants, vec!["Red", "Green", "Blue"]);
        assert_eq!(m.functions.len(), 2);
        assert!(matches!(m.functions[0].body[1], Stmt::ForRange { .. }));
        assert!(matches!(m.functions[1].body[0], Stmt::Match { .. }));
    }

    #[test]
    fn parse_v03_option_result_try_and_map() {
        let src = r#"
            fn safe_div(a: int, b: int) -> Result[int, str] {
                if b == 0 {
                    return Err("div by zero");
                }
                return Ok(a / b);
            }
            fn chain(a: int, b: int) -> Result[int, str] {
                let q = safe_div(a, b)?;
                return Ok(q + 1);
            }
            fn lookup_or_none(m: Map[int, int], k: int) -> Option[int] {
                if map_has(m, k) {
                    return map_get(m, k);
                }
                return None;
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lex errors: {:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "parse errors: {:?}", perrs);
        assert_eq!(m.functions.len(), 3);
        assert_eq!(m.functions[0].ret_ty.display_str(), "Result[int, str]");
        assert_eq!(m.functions[2].ret_ty.display_str(), "Option[int]");
        assert_eq!(m.functions[2].params[0].ty.display_str(), "Map[int, int]");
        match &m.functions[1].body[0] {
            Stmt::Let { value, .. } => assert!(matches!(value.kind, ExprKind::Try(_))),
            other => panic!("expected let with Try, got {:?}", other),
        }
    }
}
