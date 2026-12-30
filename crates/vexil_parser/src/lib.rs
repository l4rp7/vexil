//! Strict LL(1) + Pratt parser for Vexil (.vxl), plus GBNF/Lark grammar export,
//! canonical / --wire formatter, and deterministic human audit decompiler.

use vexil_ast::*;
use vexil_lexer::{Span, Token, TokenKind};

const MAX_PARSE_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

pub fn parse(tokens: &[Token]) -> (Module, Vec<ParseError>) {
    let (m, _imports, errors) = parse_with_imports(tokens);
    (m, errors)
}

pub fn parse_with_imports(tokens: &[Token]) -> (Module, Vec<String>, Vec<ParseError>) {
    let eof_span = tokens
        .last()
        .map(|t| Span {
            start: t.span.end,
            end: t.span.end,
            line: t.span.line,
            col: t.span.col,
        })
        .unwrap_or(Span { start: 0, end: 0, line: 1, col: 1 });
    let mut p = Parser {
        tokens,
        pos: 0,
        eof: Token { kind: TokenKind::Eof, span: eof_span },
        errors: Vec::new(),
        imports: Vec::new(),
        depth: 0,
        depth_error_emitted: false,
    };
    let m = p.parse_module();
    (m, p.imports, p.errors)
}

fn is_expr_delimiter(k: &TokenKind) -> bool {
    matches!(
        k,
        TokenKind::Eof
            | TokenKind::Semi
            | TokenKind::RBrace
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::Comma
    )
}

fn is_type_delimiter(k: &TokenKind) -> bool {
    is_expr_delimiter(k)
        || matches!(k, TokenKind::LBrace | TokenKind::Eq | TokenKind::Arrow)
}

fn stmt_span(st: &Stmt) -> Span {
    match st {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. } | Stmt::FieldAssign { span, .. } | Stmt::IndexAssign { span, .. }
        | Stmt::Guard { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForRange { span, .. }
        | Stmt::ForIn { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Match { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Fail { span, .. }
        | Stmt::ExprStmt { span, .. } => *span,
    }
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    eof: Token,
    errors: Vec<ParseError>,
    imports: Vec<String>,
    depth: usize,
    depth_error_emitted: bool,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&self.eof)
    }

    fn peek_next(&self) -> &Token {
        self.tokens.get(self.pos + 1).unwrap_or(&self.eof)
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.tokens.len() {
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

    fn enter_depth(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            if !self.depth_error_emitted {
                self.depth_error_emitted = true;
                let sp = self.peek().span;
                self.errors.push(ParseError {
                    message: format!("maximum nesting depth ({}) exceeded", MAX_PARSE_DEPTH),
                    span: sp,
                });
            }
            self.depth -= 1;
            false
        } else {
            true
        }
    }

    fn exit_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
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
            TokenKind::Fn | TokenKind::Type | TokenKind::Enum | TokenKind::Impl | TokenKind::Test | TokenKind::Unit | TokenKind::Law | TokenKind::Mod | TokenKind::Eof
        ) {
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "import")
                && matches!(self.peek_next().kind, TokenKind::StrLit(_))
            {
                break;
            }
            self.bump();
        }
    }

    fn sync_stmt(&mut self) {
        while !matches!(self.peek().kind, TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof) {
            self.bump();
        }
        self.eat(&TokenKind::Semi);
    }

    fn sync_struct_field(&mut self) {
        while !matches!(self.peek().kind, TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof) {
            self.bump();
        }
        self.eat(&TokenKind::Semi);
    }

    fn sync_effect_row(&mut self) {
        while !matches!(
            self.peek().kind,
            TokenKind::RBracket | TokenKind::Arrow | TokenKind::LBrace | TokenKind::Eof
        ) {
            self.bump();
        }
    }

    fn skip_balanced_parens(&mut self) {
        if !self.eat(&TokenKind::LParen) {
            return;
        }
        let mut nest = 1usize;
        while nest > 0 && !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            match self.peek().kind {
                TokenKind::LParen => {
                    nest += 1;
                    self.bump();
                }
                TokenKind::RParen => {
                    nest -= 1;
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn skip_balanced_braces(&mut self) {
        if !self.eat(&TokenKind::LBrace) {
            return;
        }
        let mut nest = 1usize;
        while nest > 0 && self.peek().kind != TokenKind::Eof {
            match self.peek().kind {
                TokenKind::LBrace => {
                    nest += 1;
                    self.bump();
                }
                TokenKind::RBrace => {
                    nest -= 1;
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn parse_module(&mut self) -> Module {
        let mut module_name = None;
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut impls = Vec::new();
        let mut functions = Vec::new();
        let mut tests = Vec::new();
        let mut units = Vec::new();
        let mut laws = Vec::new();

        while self.peek().kind != TokenKind::Eof {
            let before = self.pos;
            match &self.peek().kind {
                TokenKind::Mod => {
                    self.bump();
                    let (name, _) = self.expect_ident("module name");
                    self.expect(&TokenKind::Semi, "expected `;` after module declaration");
                    module_name = Some(name);
                }
                TokenKind::Ident(s) if s == "import" && matches!(self.peek_next().kind, TokenKind::StrLit(_)) => {
                    self.bump(); // `import`
                    if let TokenKind::StrLit(path) = self.bump().kind {
                        self.imports.push(path);
                    }
                    self.expect(&TokenKind::Semi, "expected `;` after import path");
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
                TokenKind::Impl => {
                    if let Some(im) = self.parse_impl() {
                        impls.push(im);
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
                TokenKind::Unit => {
                    if let Some(u) = self.parse_unit_decl() {
                        units.push(u);
                    }
                }
                TokenKind::Law => {
                    if let Some(l) = self.parse_law_decl() {
                        laws.push(l);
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
            if self.pos == before {
                self.bump();
            }
        }

        Module { name: module_name, structs, enums, impls, functions, tests, units, laws }
    }

    fn parse_unit_decl(&mut self) -> Option<UnitDecl> {
        let start = self.bump().span; // `unit`
        let (name, _) = self.expect_ident("unit name");
        self.expect(&TokenKind::Eq, "expected `=` after unit name");
        let expr = self.parse_unit_expr()?;
        let mut affine_offset = 0.0_f64;
        if matches!(self.peek().kind, TokenKind::Plus | TokenKind::Minus) {
            let sign = if matches!(self.bump().kind, TokenKind::Minus) { -1.0 } else { 1.0 };
            let val = match self.peek().kind {
                TokenKind::FloatLit(f) => { self.bump(); f }
                TokenKind::IntLit(i) => { self.bump(); i as f64 }
                _ => {
                    let sp = self.peek().span;
                    self.errors.push(ParseError {
                        message: "expected numeric affine offset after `+`/`-` in unit declaration".into(),
                        span: sp,
                    });
                    0.0
                }
            };
            affine_offset = sign * val;
        }
        let end = self.expect(&TokenKind::Semi, "expected `;` after unit declaration");
        Some(UnitDecl {
            name,
            expr,
            affine_offset,
            span: Span::merge(start, end),
        })
    }

    fn parse_unit_expr(&mut self) -> Option<UnitExpr> {
        let mut scale_opt = None;
        let mut inv_first = false;
        match self.peek().kind {
            TokenKind::FloatLit(f) => {
                self.bump();
                if matches!(self.peek().kind, TokenKind::Slash) {
                    self.bump();
                    inv_first = true;
                    if (f - 1.0).abs() > 0.0 { scale_opt = Some(f); }
                } else {
                    self.expect(&TokenKind::Star, "expected `*` or `/` after scale factor in unit expression");
                    scale_opt = Some(f);
                }
            }
            TokenKind::IntLit(i) => {
                self.bump();
                if matches!(self.peek().kind, TokenKind::Slash) {
                    self.bump();
                    inv_first = true;
                    if i != 1 { scale_opt = Some(i as f64); }
                } else {
                    self.expect(&TokenKind::Star, "expected `*` or `/` after scale factor in unit expression");
                    scale_opt = Some(i as f64);
                }
            }
            _ => {}
        }
        let mut lhs = self.parse_unit_term()?;
        if inv_first {
            lhs = match lhs { UnitExpr::Pow(n, num, den) => UnitExpr::Pow(n, -num, den), other => other };
        }
        while matches!(self.peek().kind, TokenKind::Star | TokenKind::Slash) {
            let is_mul = matches!(self.bump().kind, TokenKind::Star);
            let rhs = self.parse_unit_term()?;
            lhs = if is_mul {
                UnitExpr::Mul(Box::new(lhs), Box::new(rhs))
            } else {
                UnitExpr::Div(Box::new(lhs), Box::new(rhs))
            };
        }
        if let Some(scale) = scale_opt {
            Some(UnitExpr::Scale(scale, Box::new(lhs)))
        } else {
            Some(lhs)
        }
    }

    fn parse_unit_term(&mut self) -> Option<UnitExpr> {
        if matches!(self.peek().kind, TokenKind::LParen) {
            self.bump();
            let inner = self.parse_unit_expr()?;
            self.expect(&TokenKind::RParen, "expected `)` in unit expression");
            return Some(inner);
        }
        let (ident, _) = self.expect_ident("unit identifier");
        if matches!(self.peek().kind, TokenKind::Caret) {
            self.bump();
            if matches!(self.peek().kind, TokenKind::LParen) {
                self.bump();
                let neg = if matches!(self.peek().kind, TokenKind::Minus) { self.bump(); true } else { false };
                let num = match self.peek().kind {
                    TokenKind::IntLit(v) => { self.bump(); if neg { -(v as i32) } else { v as i32 } }
                    _ => {
                        let sp = self.peek().span;
                        self.errors.push(ParseError { message: "expected integer numerator in rational unit exponent".into(), span: sp });
                        1
                    }
                };
                self.expect(&TokenKind::Slash, "expected `/` in rational unit exponent");
                let den = match self.peek().kind {
                    TokenKind::IntLit(v) if v > 0 => { self.bump(); v as i32 }
                    _ => {
                        let sp = self.peek().span;
                        self.errors.push(ParseError { message: "expected positive integer denominator in rational unit exponent".into(), span: sp });
                        1
                    }
                };
                self.expect(&TokenKind::RParen, "expected `)` after rational unit exponent");
                return Some(UnitExpr::Pow(ident, num, den));
            } else {
                let neg = if matches!(self.peek().kind, TokenKind::Minus) { self.bump(); true } else { false };
                let num = match self.peek().kind {
                    TokenKind::IntLit(v) => { self.bump(); if neg { -(v as i32) } else { v as i32 } }
                    _ => {
                        let sp = self.peek().span;
                        self.errors.push(ParseError { message: "expected integer exponent after `^`".into(), span: sp });
                        1
                    }
                };
                return Some(UnitExpr::Pow(ident, num, 1));
            }
        }
        Some(UnitExpr::Base(ident))
    }

    fn parse_law_decl(&mut self) -> Option<LawDecl> {
        let start = self.bump().span; // `law`
        let (name, _) = self.expect_ident("law name");
        self.expect(&TokenKind::LParen, "expected `(` after law name");
        let mut params = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
            let pstart = self.peek().span;
            let (pname, _) = self.expect_ident("parameter name");
            self.expect(&TokenKind::Colon, "expected `:` in law parameter");
            let ty = self.parse_type();
            let pend = self.peek().span;
            params.push(Param { name: pname, ownership: Ownership::Let, ty, span: Span::merge(pstart, pend) });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "expected `)` after law parameters");
        let mut effects = Vec::new();
        let mut _saw_pure = false;
        if matches!(self.peek().kind, TokenKind::At) {
            self.parse_effect_row(&mut effects, &mut _saw_pure);
        }
        let (body, end) = self.parse_block();
        Some(LawDecl {
            name,
            params,
            effects,
            body,
            span: Span::merge(start, end),
        })
    }

    fn parse_struct(&mut self) -> Option<StructDecl> {
        let start = self.bump().span; // `type`
        let (name, _) = self.expect_ident("struct name");
        self.expect(&TokenKind::LBrace, "expected `{` after struct name");
        let mut fields = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            let (fname, fsp) = self.expect_ident("field name");
            if fname == "<error>" {
                if self.pos == before {
                    self.bump();
                }
                self.sync_struct_field();
                continue;
            }
            self.expect(&TokenKind::Colon, "expected `:` after field name");
            let ty = self.parse_type();
            let end = self.expect(&TokenKind::Semi, "expected `;` after field declaration");
            fields.push(FieldDecl { name: fname, ty, span: fsp.merge(end) });
            if self.pos == before {
                self.bump();
            }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}` to close struct");
        Some(StructDecl { name, fields, span: start.merge(end) })
    }

    fn parse_enum(&mut self) -> Option<EnumDecl> {
        let start = self.bump().span; // `enum`
        let (name, _) = self.expect_ident("enum name");
        self.expect(&TokenKind::LBrace, "expected `{` after enum name");
        let mut variants = Vec::new();
        let mut variant_payloads = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            match &self.peek().kind {
                TokenKind::Ident(s) => {
                    let v = s.clone();
                    self.bump();
                    variants.push(v);
                    let mut payloads = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                            let b = self.pos;
                            payloads.push(self.parse_type());
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                            if self.pos == b {
                                self.bump();
                            }
                        }
                        self.expect(&TokenKind::RParen, "expected `)` after enum variant payload types");
                    }
                    variant_payloads.push(payloads);
                    if !self.eat(&TokenKind::Comma) {
                        self.eat(&TokenKind::Semi);
                    }
                }
                _ => {
                    let sp = self.peek().span;
                    self.errors.push(ParseError {
                        message: format!("expected identifier for enum variant, found `{:?}`", self.peek().kind),
                        span: sp,
                    });
                    if self.peek().kind == TokenKind::LParen {
                        self.skip_balanced_parens();
                    } else {
                        self.bump();
                    }
                    while !matches!(
                        self.peek().kind,
                        TokenKind::Comma | TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof
                    ) {
                        self.bump();
                    }
                    if !self.eat(&TokenKind::Comma) {
                        self.eat(&TokenKind::Semi);
                    }
                }
            }
            if self.pos == before {
                self.bump();
            }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}` to close enum");
        Some(EnumDecl { name, variants, variant_payloads, span: start.merge(end) })
    }

    fn parse_effect_row(&mut self, effects: &mut Vec<String>, saw_pure: &mut bool) {
        self.expect(&TokenKind::LBracket, "expected `[` after `@` for effect row");
        while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
            let before = self.pos;
            match &self.peek().kind {
                TokenKind::Ident(s) => {
                    let eff = s.clone();
                    let sp = self.bump().span;
                    if eff == "pure" {
                        if !effects.is_empty() {
                            self.errors.push(ParseError {
                                message: "contradictory effect row: `@[pure]` cannot be combined with other effects".into(),
                                span: sp,
                            });
                        }
                        *saw_pure = true;
                    } else {
                        if *saw_pure {
                            self.errors.push(ParseError {
                                message: format!("contradictory effect row: cannot combine `pure` with `{}`", eff),
                                span: sp,
                            });
                        }
                        effects.push(eff);
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                _ => {
                    let sp = self.peek().span;
                    self.errors.push(ParseError {
                        message: format!("expected identifier for effect name, found `{:?}`", self.peek().kind),
                        span: sp,
                    });
                    self.sync_effect_row();
                    break;
                }
            }
            if self.pos == before {
                self.bump();
            }
        }
        self.expect(&TokenKind::RBracket, "expected `]` to close effect row");
    }

    fn parse_impl(&mut self) -> Option<ImplBlock> {
        let start = self.bump().span;
        let (target, _) = self.expect_ident("impl target type");
        self.expect(&TokenKind::LBrace, "expected `{` after impl target");
        let mut methods = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            if self.peek().kind == TokenKind::Fn {
                if let Some(m) = self.parse_fn_in_impl(Some(&target)) {
                    methods.push(m);
                }
            } else {
                let sp = self.peek().span;
                self.errors.push(ParseError { message: "expected `fn` in `impl` block".into(), span: sp });
                self.bump();
            }
            if self.pos == before { self.bump(); }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}` to close impl block");
        Some(ImplBlock { target, methods, span: start.merge(end) })
    }

    fn parse_fn(&mut self) -> Option<FnDecl> {
        self.parse_fn_in_impl(None)
    }

    fn parse_fn_in_impl(&mut self, impl_target: Option<&str>) -> Option<FnDecl> {
        let start = self.bump().span; // `fn`
        let (name, _) = self.expect_ident("function name");
        let mut type_params = Vec::new();
        if self.eat(&TokenKind::LBracket) {
            while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                let b = self.pos;
                let (tp, _) = self.expect_ident("type parameter");
                type_params.push(tp);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
                if self.pos == b {
                    self.bump();
                }
            }
            self.expect(&TokenKind::RBracket, "expected `]` after generic type parameters");
        }
        self.expect(&TokenKind::LParen, "expected `(` after function name");
        let mut params = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
            let before = self.pos;
            let ownership = match self.peek().kind {
                TokenKind::Own => { self.bump(); Ownership::Own }
                TokenKind::Ref => { self.bump(); Ownership::Ref }
                TokenKind::Mut => { self.bump(); Ownership::Mut }
                _ => Ownership::Let,
            };
            let (pname, psp) = self.expect_ident("parameter name");
            if let (Some(target), true, "self") = (impl_target, params.is_empty(), pname.as_str()) {
                params.push(Param {
                    name: "self".into(),
                    ownership,
                    ty: TypeExpr::Named(target.into(), Vec::new()),
                    span: psp,
                });
                if !self.eat(&TokenKind::Comma) { break; }
                if self.pos == before { self.bump(); }
                continue;
            }
            self.expect(&TokenKind::Colon, "expected `:` after parameter name");
            let ty = self.parse_type();
            params.push(Param { name: pname, ownership, ty, span: psp });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
            if self.pos == before {
                self.bump();
            }
        }
        self.expect(&TokenKind::RParen, "expected `)` after parameters");

        // Optional effect row BEFORE `->` (LL(1) zero-ambiguity invariant): `@[io, alloc]`
        let mut effects = Vec::new();
        let mut saw_effect_row = false;
        let mut saw_pure = false;
        if self.eat(&TokenKind::At) {
            saw_effect_row = true;
            self.parse_effect_row(&mut effects, &mut saw_pure);
        }

        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()
        } else {
            TypeExpr::Void
        };

        // v0.7: also accept trailing effect row after `-> ret_ty`: `fn foo(x: int) -> int @[async]`
        if self.peek().kind == TokenKind::At {
            let at_sp = self.bump().span;
            if saw_effect_row {
                self.errors.push(ParseError {
                    message: "duplicate effect row: effects may be declared before or after `->`, not both".into(),
                    span: at_sp,
                });
                let mut discard = Vec::new();
                let mut discard_pure = false;
                self.parse_effect_row(&mut discard, &mut discard_pure);
            } else {
                self.parse_effect_row(&mut effects, &mut saw_pure);
            }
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
            type_params,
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
        if !self.enter_depth() {
            return TypeExpr::Void;
        }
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
                        let before = self.pos;
                        args.push(self.parse_type());
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.pos == before {
                            self.bump();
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
                if !is_type_delimiter(&self.peek().kind) {
                    self.bump();
                }
                TypeExpr::Void
            }
        };
        // Result type: `T ! E`
        let ty = if self.eat(&TokenKind::Bang) {
            let err_ty = self.parse_type();
            TypeExpr::Result(Box::new(base), Box::new(err_ty))
        } else {
            base
        };
        self.exit_depth();
        ty
    }

    fn parse_block(&mut self) -> (Vec<Stmt>, Span) {
        if !self.enter_depth() {
            let sp = self.peek().span;
            if self.peek().kind == TokenKind::LBrace {
                self.skip_balanced_braces();
            }
            return (Vec::new(), sp);
        }
        self.expect(&TokenKind::LBrace, "expected `{`");
        let mut stmts = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            if let Some(st) = self.parse_stmt() {
                stmts.push(st);
            }
            if self.pos == before {
                self.bump();
            }
        }
        let end = self.expect(&TokenKind::RBrace, "expected `}`");
        self.exit_depth();
        (stmts, end)
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        if !self.enter_depth() {
            self.sync_stmt();
            return None;
        }
        let res = match self.peek().kind {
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
                    if self.peek().kind == TokenKind::If {
                        if let Some(nested) = self.parse_stmt() {
                            if let Stmt::If { span, .. } = &nested {
                                end = *span;
                            }
                            vec![nested]
                        } else {
                            Vec::new()
                        }
                    } else {
                        let (eb, eend) = self.parse_block();
                        end = eend;
                        eb
                    }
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
                let first_expr = self.parse_expr(0);
                if self.eat(&TokenKind::DotDot) {
                    let range_end = self.parse_expr(0);
                    let (body, end_sp) = self.parse_block();
                    Some(Stmt::ForRange {
                        var,
                        start: first_expr,
                        end: range_end,
                        body,
                        span: start_sp.merge(end_sp),
                    })
                } else if self.peek().kind == TokenKind::LBrace {
                    let (body, end_sp) = self.parse_block();
                    Some(Stmt::ForIn {
                        var,
                        iter: first_expr,
                        body,
                        span: start_sp.merge(end_sp),
                    })
                } else {
                    let sp = self.peek().span;
                    self.errors.push(ParseError {
                        message: format!(
                            "expected `..` or `{{` in `for` loop, found `{:?}`",
                            self.peek().kind
                        ),
                        span: sp,
                    });
                    self.sync_stmt();
                    None
                }
            }
            TokenKind::Break => {
                let start = self.bump().span;
                let end = self.expect(&TokenKind::Semi, "expected `;` after `break`");
                Some(Stmt::Break { span: start.merge(end) })
            }
            TokenKind::Continue => {
                let start = self.bump().span;
                let end = self.expect(&TokenKind::Semi, "expected `;` after `continue`");
                Some(Stmt::Continue { span: start.merge(end) })
            }
            TokenKind::Match => {
                let start_sp = self.bump().span;
                let scrutinee = self.parse_expr(0);
                self.expect(&TokenKind::LBrace, "expected `{` after `match` scrutinee");
                let mut arms = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                    let before = self.pos;
                    let pat_opt = match &self.peek().kind {
                        TokenKind::Ident(s) if s == "_" && self.peek_next().kind != TokenKind::ColonColon => {
                            let sp = self.bump().span;
                            Some((MatchPattern::Wildcard, sp))
                        }
                        TokenKind::Ident(s) if s == "None" && self.peek_next().kind != TokenKind::ColonColon => {
                            let sp = self.bump().span;
                            Some((MatchPattern::OptionNone, sp))
                        }
                        TokenKind::Ident(s)
                            if matches!(s.as_str(), "Some" | "Ok" | "Err")
                                && self.peek_next().kind == TokenKind::LParen =>
                        {
                            let kw = s.clone();
                            let ksp = self.bump().span;
                            self.bump(); // `(`
                            let (binding, _) = self.expect_ident("match pattern binding");
                            let rp_sp = self.expect(&TokenKind::RParen, "expected `)` after match pattern binding");
                            let pat = match kw.as_str() {
                                "Some" => MatchPattern::OptionSome(binding),
                                "Ok" => MatchPattern::ResultOk(binding),
                                _ => MatchPattern::ResultErr(binding),
                            };
                            Some((pat, ksp.merge(rp_sp)))
                        }
                        TokenKind::Ident(_) if self.peek_next().kind == TokenKind::ColonColon => {
                            let (enum_name, esp) = self.expect_ident("enum name in match arm");
                            self.bump(); // `::`
                            let (variant, vsp) = self.expect_ident("variant name in match arm");
                            match (enum_name.as_str(), variant.as_str()) {
                                ("Option", "None") => Some((MatchPattern::OptionNone, esp.merge(vsp))),
                                ("Option", "Some") => {
                                    self.expect(&TokenKind::LParen, "expected `(` after `Option::Some`");
                                    let (binding, _) = self.expect_ident("match pattern binding");
                                    let rp_sp = self.expect(&TokenKind::RParen, "expected `)` after match pattern binding");
                                    Some((MatchPattern::OptionSome(binding), esp.merge(rp_sp)))
                                }
                                ("Result", "Ok") => {
                                    self.expect(&TokenKind::LParen, "expected `(` after `Result::Ok`");
                                    let (binding, _) = self.expect_ident("match pattern binding");
                                    let rp_sp = self.expect(&TokenKind::RParen, "expected `)` after match pattern binding");
                                    Some((MatchPattern::ResultOk(binding), esp.merge(rp_sp)))
                                }
                                ("Result", "Err") => {
                                    self.expect(&TokenKind::LParen, "expected `(` after `Result::Err`");
                                    let (binding, _) = self.expect_ident("match pattern binding");
                                    let rp_sp = self.expect(&TokenKind::RParen, "expected `)` after match pattern binding");
                                    Some((MatchPattern::ResultErr(binding), esp.merge(rp_sp)))
                                }
                                _ => {
                                    let mut bindings = Vec::new();
                                    let mut pat_end = vsp;
                                    if self.eat(&TokenKind::LParen) {
                                        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                                            let b = self.pos;
                                            let (bind, _) = self.expect_ident("enum pattern binding");
                                            bindings.push(bind);
                                            if !self.eat(&TokenKind::Comma) {
                                                break;
                                            }
                                            if self.pos == b {
                                                self.bump();
                                            }
                                        }
                                        pat_end = self.expect(&TokenKind::RParen, "expected `)` after enum pattern bindings");
                                    }
                                    Some((
                                        MatchPattern::EnumVariant { enum_name, variant, bindings },
                                        esp.merge(pat_end),
                                    ))
                                }
                            }
                        }
                        _ => {
                            let sp = self.peek().span;
                            self.errors.push(ParseError {
                                message: format!(
                                    "expected match pattern (`Enum::Variant`, `Some(x)`, `None`, `Ok(x)`, `Err(x)`, or `_`), found `{:?}`",
                                    self.peek().kind
                                ),
                                span: sp,
                            });
                            // Recover cleanly to the end of this malformed arm without eating match's `}`
                            while !matches!(
                                self.peek().kind,
                                TokenKind::FatArrow | TokenKind::RBrace | TokenKind::Eof
                            ) {
                                self.bump();
                            }
                            if self.eat(&TokenKind::FatArrow) {
                                if self.peek().kind == TokenKind::LBrace {
                                    self.skip_balanced_braces();
                                } else {
                                    while !matches!(
                                        self.peek().kind,
                                        TokenKind::Semi | TokenKind::Comma | TokenKind::RBrace | TokenKind::Eof
                                    ) {
                                        self.bump();
                                    }
                                    self.eat(&TokenKind::Semi);
                                }
                                self.eat(&TokenKind::Comma);
                            }
                            None
                        }
                    };
                    if let Some((pattern, pat_sp)) = pat_opt {
                        self.expect(&TokenKind::FatArrow, "expected `=>` after match pattern");
                        let (body, arm_end) = if self.peek().kind == TokenKind::LBrace {
                            self.parse_block()
                        } else {
                            let st_start = self.peek().span;
                            if let Some(st) = self.parse_stmt() {
                                let end = stmt_span(&st);
                                (vec![st], end)
                            } else {
                                (Vec::new(), st_start)
                            }
                        };
                        self.eat(&TokenKind::Comma);
                        arms.push(MatchArm { pattern, body, span: pat_sp.merge(arm_end) });
                    }
                    if self.pos == before {
                        self.bump();
                    }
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
                let before = self.pos;
                let err_before = self.errors.len();
                let start = self.peek().span;
                let expr = self.parse_expr(0);
                if self.eat(&TokenKind::Eq) {
                    let value = self.parse_expr(0);
                    let end = self.expect(&TokenKind::Semi, "expected `;` after assignment");
                    let full_span = start.merge(end);
                    match expr.kind {
                        ExprKind::Index { target, index } => {
                            if let ExprKind::Var(name) = target.kind {
                                Some(Stmt::IndexAssign { target: name, index: *index, value, span: full_span })
                            } else {
                                self.errors.push(ParseError { message: "index assignment target must be a variable".into(), span: target.span });
                                None
                            }
                        }
                        ExprKind::Field { .. } => {
                            let mut rev_fields = Vec::new();
                            let mut cur = expr;
                            while let ExprKind::Field { target, field } = cur.kind {
                                rev_fields.push(field);
                                cur = *target;
                            }
                            if let ExprKind::Var(name) = cur.kind {
                                rev_fields.reverse();
                                Some(Stmt::FieldAssign { target: name, fields: rev_fields, value, span: full_span })
                            } else {
                                self.errors.push(ParseError { message: "field assignment target must be a variable".into(), span: cur.span });
                                None
                            }
                        }
                        _ => {
                            self.errors.push(ParseError { message: "invalid assignment target".into(), span: expr.span });
                            None
                        }
                    }
                } else if self.errors.len() > err_before && self.peek().kind != TokenKind::Semi {
                    if self.pos == before && !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                        self.bump();
                    }
                    if !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                        self.sync_stmt();
                    }
                    None
                } else {
                    let end = self.expect(&TokenKind::Semi, "expected `;` after expression statement");
                    Some(Stmt::ExprStmt { expr, span: start.merge(end) })
                }
            }
        };
        self.exit_depth();
        res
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
        if !self.enter_depth() {
            return Expr { kind: ExprKind::Int(0), span: self.peek().span };
        }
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
                if self.eat(&TokenKind::LParen) {
                    let mut args = Vec::new();
                    while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                        let before = self.pos;
                        args.push(self.parse_expr(0));
                        if !self.eat(&TokenKind::Comma) { break; }
                        if self.pos == before { self.bump(); }
                    }
                    let end = self.expect(&TokenKind::RParen, "expected `)` after method arguments");
                    let span = lhs.span.merge(end);
                    lhs = Expr { kind: ExprKind::MethodCall { receiver: Box::new(lhs), method: field, args }, span };
                } else {
                    let span = lhs.span.merge(fsp);
                    lhs = Expr { kind: ExprKind::Field { target: Box::new(lhs), field }, span };
                }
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
                TokenKind::Pipe => (BinOp::BitOr, 5, 6),
                TokenKind::Caret => (BinOp::BitXor, 7, 8),
                TokenKind::Amp => (BinOp::BitAnd, 9, 10),
                TokenKind::EqEq => (BinOp::Eq, 11, 12),
                TokenKind::BangEq => (BinOp::Ne, 11, 12),
                TokenKind::Lt => (BinOp::Lt, 13, 14),
                TokenKind::LtEq => (BinOp::Le, 13, 14),
                TokenKind::Gt => (BinOp::Gt, 13, 14),
                TokenKind::GtEq => (BinOp::Ge, 13, 14),
                TokenKind::Shl => (BinOp::Shl, 15, 16),
                TokenKind::Shr => (BinOp::Shr, 15, 16),
                TokenKind::Plus => (BinOp::Add, 17, 18),
                TokenKind::Minus => (BinOp::Sub, 17, 18),
                TokenKind::Star => (BinOp::Mul, 19, 20),
                TokenKind::Slash => (BinOp::Div, 19, 20),
                TokenKind::Percent => (BinOp::Mod, 19, 20),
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
        self.exit_depth();
        lhs
    }

    fn parse_prefix(&mut self) -> Expr {
        if !self.enter_depth() {
            return Expr { kind: ExprKind::Int(0), span: self.peek().span };
        }
        if is_expr_delimiter(&self.peek().kind) {
            let sp = self.peek().span;
            self.errors.push(ParseError {
                message: format!("expected expression, found `{:?}`", self.peek().kind),
                span: sp,
            });
            self.exit_depth();
            return Expr { kind: ExprKind::Int(0), span: sp };
        }
        let tok = self.bump();
        let res = match tok.kind {
            TokenKind::IntLit(v) => Expr { kind: ExprKind::Int(v), span: tok.span },
            TokenKind::IntMinLit => {
                self.errors.push(ParseError {
                    message: "integer literal `9223372036854775808` overflows `i64` (only valid when negated as `-9223372036854775808`)".into(),
                    span: tok.span,
                });
                Expr { kind: ExprKind::Int(0), span: tok.span }
            }
            TokenKind::FloatLit(v) => Expr { kind: ExprKind::Float(v), span: tok.span },
            TokenKind::True => Expr { kind: ExprKind::Bool(true), span: tok.span },
            TokenKind::False => Expr { kind: ExprKind::Bool(false), span: tok.span },
            TokenKind::StrLit(s) => Expr { kind: ExprKind::Str(s), span: tok.span },
            TokenKind::Minus => {
                if self.peek().kind == TokenKind::IntMinLit {
                    let min_tok = self.bump();
                    Expr { kind: ExprKind::Int(i64::MIN), span: tok.span.merge(min_tok.span) }
                } else {
                    let inner = self.parse_expr(21);
                    let sp = tok.span.merge(inner.span);
                    Expr { kind: ExprKind::Unary { op: UnOp::Neg, expr: Box::new(inner) }, span: sp }
                }
            }
            TokenKind::Not | TokenKind::Bang => {
                let inner = self.parse_expr(21);
                let sp = tok.span.merge(inner.span);
                Expr { kind: ExprKind::Unary { op: UnOp::Not, expr: Box::new(inner) }, span: sp }
            }
            TokenKind::Tilde => {
                let inner = self.parse_expr(21);
                let sp = tok.span.merge(inner.span);
                Expr { kind: ExprKind::Unary { op: UnOp::BitNot, expr: Box::new(inner) }, span: sp }
            }
            TokenKind::LParen => {
                let inner = self.parse_expr(0);
                self.expect(&TokenKind::RParen, "expected `)`");
                inner
            }
            TokenKind::LBracket => {
                let mut elems = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                    let before = self.pos;
                    elems.push(self.parse_expr(0));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                    if self.pos == before {
                        self.bump();
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "expected `]` to close list literal");
                Expr { kind: ExprKind::ListLit(elems), span: tok.span.merge(end) }
            }
            TokenKind::If => self.parse_if_expr(tok.span),
            TokenKind::Pipe => {
                let mut params = Vec::new();
                if !self.eat(&TokenKind::Pipe) {
                    while !matches!(self.peek().kind, TokenKind::Pipe | TokenKind::Eof) {
                        let before = self.pos;
                        let (p, _) = self.expect_ident("closure parameter");
                        params.push(p);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.pos == before {
                            self.bump();
                        }
                    }
                    self.expect(&TokenKind::Pipe, "expected `|` after closure parameters");
                }
                let body = self.parse_expr(0);
                let sp = tok.span.merge(body.span);
                Expr { kind: ExprKind::Closure { params, body: Box::new(body) }, span: sp }
            }
            TokenKind::Or if tok.span.end.saturating_sub(tok.span.start) == 2 => {
                let body = self.parse_expr(0);
                let sp = tok.span.merge(body.span);
                Expr { kind: ExprKind::Closure { params: Vec::new(), body: Box::new(body) }, span: sp }
            }
            TokenKind::New => {
                // `new StructName { field: expr, ... }` — strictly LL(1), zero `if x { ... }` ambiguity!
                let (ty_name, _) = self.expect_ident("struct type name after `new`");
                self.expect(&TokenKind::LBrace, "expected `{` in struct literal");
                let mut fields = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                    let before = self.pos;
                    let (fname, _) = self.expect_ident("field name");
                    self.expect(&TokenKind::Colon, "expected `:` in struct literal");
                    let val = self.parse_expr(0);
                    fields.push((fname, val));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                    if self.pos == before {
                        self.bump();
                    }
                }
                let end = self.expect(&TokenKind::RBrace, "expected `}` to close struct literal");
                Expr { kind: ExprKind::StructInit { ty_name, fields }, span: tok.span.merge(end) }
            }
            TokenKind::Ident(name) => {
                if self.eat(&TokenKind::ColonColon) {
                    let (variant, mut end) = self.expect_ident("enum variant name");
                    let mut args = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                            let b = self.pos;
                            args.push(self.parse_expr(0));
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                            if self.pos == b {
                                self.bump();
                            }
                        }
                        end = self.expect(&TokenKind::RParen, "expected `)` after enum variant arguments");
                    }
                    Expr {
                        kind: ExprKind::EnumVariant { enum_name: name, variant, args },
                        span: tok.span.merge(end),
                    }
                } else if self.eat(&TokenKind::LParen) {
                    let mut args = Vec::new();
                    while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                        let before = self.pos;
                        args.push(self.parse_expr(0));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.pos == before {
                            self.bump();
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
        };
        self.exit_depth();
        res
    }

    fn parse_if_expr(&mut self, start: Span) -> Expr {
        if !self.enter_depth() {
            return Expr { kind: ExprKind::Int(0), span: start };
        }
        let cond = self.parse_expr(0);
        self.expect(&TokenKind::LBrace, "expected `{` after `if` expression condition");
        let then_expr = self.parse_expr(0);
        self.expect(&TokenKind::RBrace, "expected `}` after `if` expression `then` branch");
        self.expect(&TokenKind::Else, "expected `else` in `if` expression");
        let (else_expr, end) = if self.peek().kind == TokenKind::If {
            let if_sp = self.bump().span;
            let nested = self.parse_if_expr(if_sp);
            let nsp = nested.span;
            (nested, nsp)
        } else {
            self.expect(&TokenKind::LBrace, "expected `{` or `if` after `else` in `if` expression");
            let e = self.parse_expr(0);
            let end_sp = self.expect(&TokenKind::RBrace, "expected `}` after `else` expression branch");
            (e, end_sp)
        };
        self.exit_depth();
        Expr {
            kind: ExprKind::IfExpr {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
            span: start.merge(end),
        }
    }
}

// ============================================================================
// GBNF & Lark Constrained-Decoding Grammar Exporters (0.00% LL(1) Ambiguity)
// ============================================================================

pub fn export_gbnf() -> &'static str {
r#"root        ::= ws (mod-decl ws)? (import-decl ws)* (top-item ws)*
mod-decl    ::= "mod" ws ident ";"
import-decl ::= "import" ws str-lit ";"
top-item    ::= struct-decl | enum-decl | fn-decl | test-decl
struct-decl ::= "type" ws ident ws "{" ws (field-decl ws)* "}"
field-decl  ::= ident ws ":" ws type-expr ";"
enum-decl   ::= "enum" ws ident ws "{" ws (variant-def (ws "," ws variant-def)* (ws ",")?)? ws "}"
variant-def ::= ident ("(" ws type-expr (ws "," ws type-expr)* ws ")")?
fn-decl     ::= "fn" ws ident ("[" ws ident (ws "," ws ident)* ws "]")? "(" ws param-list? ws ")" (ws "@[" ws eff-list? ws "]")? (ws "->" ws type-expr)? (ws "@[" ws eff-list? ws "]")? (ws contract)* ws block
param-list  ::= param (ws "," ws param)*
param       ::= (("own" | "ref" | "mut") ws)? ident ws ":" ws type-expr
eff-list    ::= ident (ws "," ws ident)* (ws ",")?
contract    ::= ("pre" | "post") "(" ws expr ws ")"
test-decl   ::= "test" ws (str-lit | ident) ws block
type-expr   ::= base-type (ws "!" ws base-type)?
base-type   ::= "int" | "uint" | "float" | "bool" | "str" | "void" | ident ("[" ws type-expr (ws "," ws type-expr)* ws "]")?
block       ::= "{" ws (stmt ws)* "}"
stmt        ::= let-stmt | assign-stmt | guard-stmt | if-stmt | while-stmt | for-stmt | break-stmt | continue-stmt | match-stmt | ret-stmt | fail-stmt | expr ";"
let-stmt    ::= ("let" | "mut" | "own") ws ("mut" ws)? ident (ws ":" ws type-expr)? ws "=" ws expr ";"
assign-stmt ::= ident ws "=" ws expr ";"
guard-stmt  ::= "guard" ws expr ws "else" ws (ret-stmt | fail-stmt)
if-stmt     ::= "if" ws expr ws block (ws "else" ws (if-stmt | block))?
while-stmt  ::= "while" ws expr ws block
for-stmt    ::= "for" ws ident ws "in" ws expr (ws ".." ws expr)? ws block
break-stmt  ::= "break" ";"
continue-stmt ::= "continue" ";"
match-stmt  ::= "match" ws expr ws "{" ws (match-arm ws)* "}"
match-arm   ::= match-pat ws "=>" ws (block | stmt) (ws ",")?
match-pat   ::= ("Option::")? "Some" "(" ws ident ws ")" | ("Option::")? "None" | ("Result::")? "Ok" "(" ws ident ws ")" | ("Result::")? "Err" "(" ws ident ws ")" | ident "::" ident ("(" ws ident (ws "," ws ident)* ws ")")? | "_"
ret-stmt    ::= "return" (ws expr)? ";"
fail-stmt   ::= "fail" ws expr ";"
expr        ::= or-expr
or-expr     ::= and-expr (ws ("or" | "||") ws and-expr)*
and-expr    ::= bitor-expr (ws ("and" | "&&") ws bitor-expr)*
bitor-expr  ::= bitxor-expr (ws "|" ws bitxor-expr)*
bitxor-expr ::= bitand-expr (ws "^" ws bitand-expr)*
bitand-expr ::= eq-expr (ws "&" ws eq-expr)*
eq-expr     ::= cmp-expr (ws ("==" | "!=") ws cmp-expr)*
cmp-expr    ::= shift-expr (ws ("<=" | ">=" | "<" | ">") ws shift-expr)*
shift-expr  ::= add-expr (ws ("<<" | ">>") ws add-expr)*
add-expr    ::= mul-expr (ws ("+" | "-") ws mul-expr)*
mul-expr    ::= unary (ws ("*" | "/" | "%") ws unary)*
unary       ::= ("-" | "not" | "!" | "~") ws unary | postfix
postfix     ::= primary ("?" | "." ident ("(" ws (expr (ws "," ws expr)*)? ws ")")? | "[" ws expr ws "]")*
primary     ::= float-lit | int-lit | str-lit | "true" | "false" | "(" ws expr ws ")" | closure-expr | if-expr | list-lit | struct-init | ident ("::" ident ("(" ws (expr (ws "," ws expr)*)? ws ")")? | "(" ws (expr (ws "," ws expr)*)? ws ")")?
closure-expr ::= ("||" | "|" ws (ident (ws "," ws ident)*)? ws "|") ws expr
if-expr     ::= "if" ws expr ws "{" ws expr ws "}" ws "else" ws ("{" ws expr ws "}" | if-expr)
list-lit    ::= "[" ws (expr (ws "," ws expr)*)? ws "]"
struct-init ::= "new" ws ident ws "{" ws (ident ws ":" ws expr (ws "," ws ident ws ":" ws expr)*)? ws "}"
ident       ::= [a-zA-Z_][a-zA-Z0-9_]*
int-lit     ::= [0-9][0-9_]*
float-lit   ::= [0-9][0-9_]* ("." [0-9][0-9_]* ([eE] [+-]? [0-9][0-9_]*)? | [eE] [+-]? [0-9][0-9_]*)
str-lit     ::= "\"" ([^"\\] | "\\" [ntr"\\0'])* "\""
ws          ::= [ \t\r\n]*
"#
}

pub fn export_lark() -> &'static str {
r#"start: mod_decl? import_decl* top_item*
mod_decl: "mod" IDENT ";"
import_decl: "import" STRING ";"
top_item: struct_decl | enum_decl | fn_decl | test_decl
struct_decl: "type" IDENT "{" field_decl* "}"
field_decl: IDENT ":" type_expr ";"
enum_decl: "enum" IDENT "{" [variant_def ("," variant_def)* ","?] "}"
variant_def: IDENT ("(" type_expr ("," type_expr)* ")")?
fn_decl: "fn" IDENT ("[" IDENT ("," IDENT)* "]")? "(" [param ("," param)*] ")" ("@[" [IDENT ("," IDENT)* ","?] "]")? ("->" type_expr)? ("@[" [IDENT ("," IDENT)* ","?] "]")? contract* block
param: ("own" | "ref" | "mut")? IDENT ":" type_expr
contract: ("pre" | "post") "(" expr ")"
test_decl: "test" (STRING | IDENT) block
type_expr: base_type ("!" base_type)?
base_type: "int" | "uint" | "float" | "bool" | "str" | "void" | IDENT ("[" type_expr ("," type_expr)* "]")?
block: "{" stmt* "}"
stmt: let_stmt | assign_stmt | guard_stmt | if_stmt | while_stmt | for_stmt | break_stmt | continue_stmt | match_stmt | ret_stmt | fail_stmt | expr ";"
let_stmt: ("let" | "mut" | "own") "mut"? IDENT (":" type_expr)? "=" expr ";"
assign_stmt: IDENT ("." IDENT | "[" expr "]")* "=" expr ";"
guard_stmt: "guard" expr "else" (ret_stmt | fail_stmt)
if_stmt: "if" expr block ("else" (if_stmt | block))?
while_stmt: "while" expr block
for_stmt: "for" IDENT "in" expr (".." expr)? block
break_stmt: "break" ";"
continue_stmt: "continue" ";"
match_stmt: "match" expr "{" match_arm* "}"
match_arm: match_pat "=>" (block | stmt) ","?
match_pat: "Option::"? "Some" "(" IDENT ")" | "Option::"? "None" | "Result::"? "Ok" "(" IDENT ")" | "Result::"? "Err" "(" IDENT ")" | IDENT "::" IDENT ("(" IDENT ("," IDENT)* ")")? | "_"
ret_stmt: "return" expr? ";"
fail_stmt: "fail" expr ";"
expr: or_expr
or_expr: and_expr (("or" | "||") and_expr)*
and_expr: bitor_expr (("and" | "&&") bitor_expr)*
bitor_expr: bitxor_expr ("|" bitxor_expr)*
bitxor_expr: bitand_expr ("^" bitand_expr)*
bitand_expr: eq_expr ("&" eq_expr)*
eq_expr: cmp_expr (("==" | "!=") cmp_expr)*
cmp_expr: shift_expr (("<=" | ">=" | "<" | ">") shift_expr)*
shift_expr: add_expr (("<<" | ">>") add_expr)*
add_expr: mul_expr (("+" | "-") mul_expr)*
mul_expr: unary (("*" | "/" | "%") unary)*
unary: ("-" | "not" | "!" | "~") unary | postfix
postfix: primary ("?" | "." IDENT ("(" [expr ("," expr)*] ")")? | "[" expr "]")*
primary: FLOAT | INT | STRING | "true" | "false" | "(" expr ")" | closure_expr | if_expr | list_lit | struct_init | IDENT ("::" IDENT ("(" [expr ("," expr)*] ")")? | "(" [expr ("," expr)*] ")")?
closure_expr: ("||" | "|" [IDENT ("," IDENT)*] "|") expr
if_expr: "if" expr "{" expr "}" "else" ("{" expr "}" | if_expr)
list_lit: "[" [expr ("," expr)*] "]"
struct_init: "new" IDENT "{" [IDENT ":" expr ("," IDENT ":" expr)*] "}"
IDENT: /[a-zA-Z_][a-zA-Z0-9_]*/
FLOAT: /[0-9][0-9_]*(\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?|[eE][+-]?[0-9][0-9_]*)/
INT: /[0-9][0-9_]*/
STRING: /"([^"\\]|\\[ntr"\\0'])*"/
%ignore /[ \t\r\n]+/
"#
}

// ============================================================================
// Canonical Formatter, Lossless --wire Context Form, and Human Audit Decompiler
// ============================================================================

fn escape_vxl_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            other => out.push(other),
        }
    }
    out
}

pub fn format_module(m: &Module, wire: bool) -> String {
    format_module_with_imports(m, &[], wire)
}

pub fn format_module_with_imports(m: &Module, imports: &[String], wire: bool) -> String {
    let mut out = String::new();
    let nl = if wire { "" } else { "\n" };
    let ind = if wire { "" } else { "\t" };

    if let Some(name) = &m.name {
        out.push_str(&format!("mod {};{}", name, nl));
    }
    for imp in imports {
        out.push_str(&format!("import \"{}\";{}", escape_vxl_string(imp), nl));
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
        let rendered: Vec<String> = e.variants.iter().enumerate().map(|(i, v)| {
            match e.variant_payloads.get(i) {
                Some(ts) if !ts.is_empty() => {
                    let ts_s: Vec<String> = ts.iter().map(|t| t.display_str()).collect();
                    format!("{}({})", v, ts_s.join(sep))
                }
                _ => v.clone(),
            }
        }).collect();
        out.push_str(&format!("enum {}{{{}}}{}", e.name, rendered.join(sep), nl));
    }
    for imp in &m.impls {
        out.push_str(&format!("impl {}{{{}", imp.target, if wire { "" } else { "\n" }));
        for f in &imp.methods {
            let params: Vec<String> = f.params.iter().map(|p| {
                let own = match p.ownership {
                    Ownership::Let => "",
                    Ownership::Mut => "mut ",
                    Ownership::Own => "own ",
                    Ownership::Ref => "ref ",
                };
                if p.name == "self" {
                    format!("{}self", own)
                } else if wire {
                    format!("{}{}:{}", own, p.name, p.ty.display_str())
                } else {
                    format!("{}{}: {}", own, p.name, p.ty.display_str())
                }
            }).collect();
            let eff = if f.effects.is_empty() { String::new() } else { format!(" @[{}]", f.effects.join(",")) };
            let sep = if wire { "," } else { ", " };
            let tp = if f.type_params.is_empty() {
                String::new()
            } else {
                format!("[{}]", f.type_params.join(sep))
            };
            if wire {
                out.push_str(&format!("fn {}{}({}){}->{}", f.name, tp, params.join(sep), eff, f.ret_ty.display_str()));
                for c in &f.pre_conds { out.push_str(&format!(" pre({})", fmt_expr(c, true))); }
                for c in &f.post_conds { out.push_str(&format!(" post({})", fmt_expr(c, true))); }
                out.push('{');
                for st in &f.body { fmt_stmt(st, 0, true, &mut out); }
                out.push('}');
            } else {
                out.push_str(&format!("\tfn {}{}({}){} -> {}", f.name, tp, params.join(sep), eff, f.ret_ty.display_str()));
                for c in &f.pre_conds { out.push_str(&format!(" pre({})", fmt_expr(c, false))); }
                for c in &f.post_conds { out.push_str(&format!(" post({})", fmt_expr(c, false))); }
                out.push_str(" {\n");
                for st in &f.body { fmt_stmt(st, 2, false, &mut out); }
                out.push_str("\t}\n");
            }
        }
        out.push_str(if wire { "}" } else { "}\n\n" });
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
        let tp = if f.type_params.is_empty() {
            String::new()
        } else {
            format!("[{}]", f.type_params.join(sep))
        };
        out.push_str(&format!("fn {}{}({}){} -> {}", f.name, tp, params.join(sep), eff, f.ret_ty.display_str()));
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
    for t in &m.tests {
        out.push_str(&format!("test \"{}\" {{{}", escape_vxl_string(&t.name), nl));
        for st in &t.body {
            fmt_stmt(st, 1, wire, &mut out);
        }
        out.push_str(&format!("}}{}", nl));
    }
    out
}

pub fn format_source(src: &str, wire: bool) -> Result<String, Vec<ParseError>> {
    let (toks, lerrs) = vexil_lexer::tokenize(src);
    if !lerrs.is_empty() {
        return Err(lerrs
            .into_iter()
            .map(|e| ParseError { message: e.message, span: e.span })
            .collect());
    }
    let (m, imports, perrs) = parse_with_imports(&toks);
    if !perrs.is_empty() {
        return Err(perrs);
    }
    Ok(format_module_with_imports(&m, &imports, wire))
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
        Stmt::FieldAssign { target, fields, value, .. } => {
            let mut place = target.clone();
            for f in fields { place.push('.'); place.push_str(f); }
            if wire {
                out.push_str(&format!("{}={};", place, fmt_expr(value, true)));
            } else {
                out.push_str(&format!("{}{} = {};\n", ind, place, fmt_expr(value, false)));
            }
        }
        Stmt::IndexAssign { target, index, value, .. } => {
            if wire {
                out.push_str(&format!("{}[{}]={};", target, fmt_expr(index, true), fmt_expr(value, true)));
            } else {
                out.push_str(&format!("{}{}[{}] = {};\n", ind, target, fmt_expr(index, false), fmt_expr(value, false)));
            }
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
        Stmt::ForIn { var, iter, body, .. } => {
            out.push_str(&format!(
                "{}for {} in {} {{{}",
                ind,
                var,
                fmt_expr(iter, wire),
                nl
            ));
            for s in body { fmt_stmt(s, depth + 1, wire, out); }
            out.push_str(&format!("{}}}{}", ind, nl));
        }
        Stmt::Break { .. } => {
            out.push_str(&format!("{}break;{}", ind, nl));
        }
        Stmt::Continue { .. } => {
            out.push_str(&format!("{}continue;{}", ind, nl));
        }
        Stmt::Match { scrutinee, arms, .. } => {
            out.push_str(&format!("{}match {} {{{}", ind, fmt_expr(scrutinee, wire), nl));
            let arm_ind = if wire { String::new() } else { "\t".repeat(depth + 1) };
            for arm in arms {
                let pat = match &arm.pattern {
                    MatchPattern::EnumVariant { enum_name, variant, bindings } => {
                        if bindings.is_empty() {
                            format!("{}::{}", enum_name, variant)
                        } else {
                            let sep = if wire { "," } else { ", " };
                            format!("{}::{}({})", enum_name, variant, bindings.join(sep))
                        }
                    }
                    MatchPattern::OptionSome(v) => format!("Some({})", v),
                    MatchPattern::OptionNone => "None".into(),
                    MatchPattern::ResultOk(v) => format!("Ok({})", v),
                    MatchPattern::ResultErr(v) => format!("Err({})", v),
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

pub fn fmt_postfix_target(e: &Expr, wire: bool) -> String {
    match &e.kind {
        ExprKind::Unary { .. }
        | ExprKind::Binary { .. }
        | ExprKind::IfExpr { .. }
        | ExprKind::Closure { .. } => {
            format!("({})", fmt_expr(e, wire))
        }
        _ => fmt_expr(e, wire),
    }
}

pub fn fmt_expr(e: &Expr, wire: bool) -> String {
    let sp = if wire { "" } else { " " };
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => {
            let mut s = format!("{}", v);
            if v.is_finite() && !s.contains('.') && !s.contains('e') && !s.contains('E') {
                s.push_str(".0");
            }
            s
        }
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => format!("\"{}\"", escape_vxl_string(s)),
        ExprKind::Var(n) => n.clone(),
        ExprKind::Unary { op, expr } => match op {
            UnOp::Neg => format!("-{}", fmt_postfix_target(expr, wire)),
            UnOp::Not => format!("not {}", fmt_postfix_target(expr, wire)),
            UnOp::BitNot => format!("~{}", fmt_postfix_target(expr, wire)),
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
        ExprKind::Field { target, field } => format!("{}.{}", fmt_postfix_target(target, wire), field),
        ExprKind::MethodCall { receiver, method, args } => {
            let sep = if wire { "," } else { ", " };
            let rendered: Vec<String> = args.iter().map(|a| fmt_expr(a, wire)).collect();
            format!("{}.{}({})", fmt_postfix_target(receiver, wire), method, rendered.join(sep))
        }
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
        ExprKind::EnumVariant { enum_name, variant, args } => {
            if args.is_empty() {
                format!("{}::{}", enum_name, variant)
            } else {
                let sep = if wire { "," } else { ", " };
                let a: Vec<String> = args.iter().map(|x| fmt_expr(x, wire)).collect();
                format!("{}::{}({})", enum_name, variant, a.join(sep))
            }
        }
        ExprKind::Try(inner) => format!("{}?", fmt_postfix_target(inner, wire)),
        ExprKind::Closure { params, body } => {
            let sep = if wire { "," } else { ", " };
            format!("|{}| {}", params.join(sep), fmt_expr(body, wire))
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            let else_str = match &else_expr.kind {
                ExprKind::IfExpr { .. } => fmt_expr(else_expr, wire),
                _ => {
                    if wire {
                        format!("{{{}}}", fmt_expr(else_expr, wire))
                    } else {
                        format!("{{ {} }}", fmt_expr(else_expr, wire))
                    }
                }
            };
            if wire {
                format!("if {}{{{}}}else {}", fmt_expr(cond, wire), fmt_expr(then_expr, wire), else_str)
            } else {
                format!("if {} {{ {} }} else {}", fmt_expr(cond, wire), fmt_expr(then_expr, wire), else_str)
            }
        }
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
    if !m.tests.is_empty() {
        out.push_str("\n## Tests\n");
        for t in &m.tests {
            out.push_str(&format!("- **test \"{}\"** ({} statements)\n", t.name, t.body.len()));
        }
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

    #[test]
    fn parse_empty_and_missing_eof_token_slices_no_panic() {
        let (m0, e0) = parse(&[]);
        assert!(e0.is_empty());
        assert!(m0.functions.is_empty());

        let sp = Span { start: 0, end: 2, line: 1, col: 1 };
        let no_eof = vec![Token { kind: TokenKind::Fn, span: sp }];
        let (_m1, e1) = parse(&no_eof);
        assert!(!e1.is_empty());
    }

    #[test]
    fn parse_enum_tuple_variants_and_malformed_tokens_terminate() {
        let src = "enum Shape { Circle(int), Rect(int, int), Point } enum Bad { 123, +, Good }";
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty());
        let (m, perrs) = parse(&toks);
        assert!(!perrs.is_empty(), "expected parse errors for bad tokens");
        assert_eq!(m.enums.len(), 2);
        assert_eq!(m.enums[0].variants, vec!["Circle", "Rect", "Point"]);
        assert_eq!(m.enums[0].variant_payloads[0], vec![TypeExpr::Int]);
        assert_eq!(m.enums[0].variant_payloads[1], vec![TypeExpr::Int, TypeExpr::Int]);
        assert!(m.enums[0].variant_payloads[2].is_empty());
        assert!(m.enums[0].has_payloads());
        assert_eq!(m.enums[1].variants, vec!["Good"]);
    }

    #[test]
    fn parse_deep_nesting_hits_depth_limit_without_stack_overflow() {
        let parens = format!("fn f() -> int {{ return {}1{}; }}", "(".repeat(300), ")".repeat(300));
        let (t1, _) = vexil_lexer::tokenize(&parens);
        let (_m1, e1) = parse(&t1);
        assert!(e1.iter().any(|e| e.message.contains("maximum nesting depth")), "e1={:?}", e1);

        let unary = format!("fn f() -> int {{ return {}1; }}", "-".repeat(300));
        let (t2, _) = vexil_lexer::tokenize(&unary);
        let (_m2, e2) = parse(&t2);
        assert!(e2.iter().any(|e| e.message.contains("maximum nesting depth")), "e2={:?}", e2);

        let types = format!("fn f(x: {}int{}) -> void {{}}", "List[".repeat(300), "]".repeat(300));
        let (t3, _) = vexil_lexer::tokenize(&types);
        let (_m3, e3) = parse(&t3);
        assert!(e3.iter().any(|e| e.message.contains("maximum nesting depth")), "e3={:?}", e3);

        let ifs = format!("fn f() -> void {{ {}{} }}", "if true { ".repeat(300), "}".repeat(300));
        let (t4, _) = vexil_lexer::tokenize(&ifs);
        let (_m4, e4) = parse(&t4);
        assert!(e4.iter().any(|e| e.message.contains("maximum nesting depth")), "e4={:?}", e4);
    }

    #[test]
    fn parse_i64_min_negated_and_unnegated() {
        let src = "fn lo() -> int { return -9223372036854775808; }";
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lerrs={:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "perrs={:?}", perrs);
        match &m.functions[0].body[0] {
            Stmt::Return { value: Some(e), .. } => assert_eq!(e.kind, ExprKind::Int(i64::MIN)),
            other => panic!("expected Int(i64::MIN), got {:?}", other),
        }

        let bad = "fn hi() -> int { return 9223372036854775808; }";
        let (t2, l2) = vexil_lexer::tokenize(bad);
        assert!(l2.is_empty());
        let (_m2, p2) = parse(&t2);
        assert_eq!(p2.len(), 1);
        assert!(p2[0].message.contains("overflows `i64`"));
    }

    #[test]
    fn parse_if_else_if_else_chain() {
        let src = r#"
            fn sign(x: int) -> int {
                if x < 0 {
                    return -1;
                } else if x == 0 {
                    return 0;
                } else {
                    return 1;
                }
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty());
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "perrs={:?}", perrs);
        match &m.functions[0].body[0] {
            Stmt::If { else_body, .. } => {
                assert_eq!(else_body.len(), 1);
                assert!(matches!(else_body[0], Stmt::If { .. }));
            }
            other => panic!("expected Stmt::If, got {:?}", other),
        }
    }

    #[test]
    fn parse_multi_error_recovery_preserves_delimiters_and_siblings() {
        let src = "fn a() -> void { let x = ; } fn b() -> int { let y = 1; return y; }";
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty());
        let (m, perrs) = parse(&toks);
        assert_eq!(perrs.len(), 1, "expected single error without cascade, got: {:?}", perrs);
        assert_eq!(m.functions.len(), 2);
        assert_eq!(m.functions[1].name, "b");
        assert_eq!(m.functions[1].body.len(), 2);
    }

    #[test]
    fn parse_effect_row_rejects_contradictory_pure_and_dual_rows() {
        let src1 = "fn a() @[pure, io] -> void {}";
        let (t1, _) = vexil_lexer::tokenize(src1);
        let (_m1, p1) = parse(&t1);
        assert!(p1.iter().any(|e| e.message.contains("contradictory effect row")));

        let src2 = "fn b() @[pure] -> void @[io] {}";
        let (t2, _) = vexil_lexer::tokenize(src2);
        let (_m2, p2) = parse(&t2);
        assert!(p2.iter().any(|e| e.message.contains("duplicate effect row")));

        // Trailing comma tolerance preserved for LSP completion
        let src3 = "fn eff_test() @[io, ] -> void {}";
        let (t3, _) = vexil_lexer::tokenize(src3);
        let (m3, p3) = parse(&t3);
        assert!(p3.is_empty(), "p3={:?}", p3);
        assert_eq!(m3.functions[0].effects, vec!["io"]);
    }

    #[test]
    fn format_module_preserves_tests_imports_escapes_and_whole_floats() {
        let src = r#"
            mod demo;
            import "./math.vxl";
            fn f() -> float {
                let s = "hi\n\"there\"\\ok";
                let x: float = 1.0;
                return x;
            }
            test "basic check" {
                let n = -9223372036854775808;
                assert(n < 0);
            }
        "#;
        let formatted = format_source(src, false).expect("format_source failed");
        assert!(formatted.contains("import \"./math.vxl\";"), "formatted:\n{}", formatted);
        assert!(formatted.contains("test \"basic check\""), "formatted:\n{}", formatted);
        assert!(formatted.contains("1.0"), "formatted:\n{}", formatted);
        assert!(formatted.contains("\"hi\\n\\\"there\\\"\\\\ok\""), "formatted:\n{}", formatted);
        // Must be strictly idempotent on round-trip
        let formatted2 = format_source(&formatted, false).expect("round-trip failed");
        assert_eq!(formatted, formatted2);
    }

    #[test]
    fn gbnf_and_lark_include_float_imports_and_escapes() {
        let g = export_gbnf();
        assert!(g.contains("float-lit"));
        assert!(g.contains("import-decl"));
        assert!(g.contains("\\\\"));
        let l = export_lark();
        assert!(l.contains("FLOAT"));
        assert!(l.contains("import_decl"));
    }

    #[test]
    fn parse_v10_break_continue_and_for_in_vs_for_range() {
        let src = r#"
            fn process(xs: List[int]) -> int {
                mut sum = 0;
                for item in xs {
                    if item < 0 { continue; }
                    if item == 99 { break; }
                    sum = sum + item;
                }
                for i in 0..len(xs) {
                    sum = sum + i;
                }
                return sum;
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lerrs: {:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "perrs: {:?}", perrs);
        assert!(matches!(m.functions[0].body[1], Stmt::ForIn { .. }));
        assert!(matches!(m.functions[0].body[2], Stmt::ForRange { .. }));
        if let Stmt::ForIn { body, .. } = &m.functions[0].body[1] {
            if let Stmt::If { then_body, .. } = &body[0] {
                assert!(matches!(then_body[0], Stmt::Continue { .. }));
            } else {
                panic!("expected Stmt::If");
            }
            if let Stmt::If { then_body, .. } = &body[1] {
                assert!(matches!(then_body[0], Stmt::Break { .. }));
            } else {
                panic!("expected Stmt::If");
            }
        }
    }

    #[test]
    fn parse_v10_if_expr_and_else_if_chains() {
        let src = r#"
            fn classify(x: int) -> str {
                let s = if x < 0 { "neg" } else if x == 0 { "zero" } else { "pos" };
                if x == 42 {
                    return "answer";
                }
                return s;
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lerrs: {:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "perrs: {:?}", perrs);
        match &m.functions[0].body[0] {
            Stmt::Let { value, .. } => match &value.kind {
                ExprKind::IfExpr { else_expr, .. } => {
                    assert!(matches!(else_expr.kind, ExprKind::IfExpr { .. }));
                }
                other => panic!("expected IfExpr, got {:?}", other),
            },
            other => panic!("expected Let, got {:?}", other),
        }
        assert!(matches!(m.functions[0].body[1], Stmt::If { .. }));
    }

    #[test]
    fn parse_v10_match_option_result_and_single_stmt_arms() {
        let src = r#"
            enum Priority { Low, High }
            fn handle(p: Priority, o: Option[int], r: Result[int, str]) @[io] -> int {
                match p {
                    Priority::Low => println("low");
                    Priority::High => { println("high"); }
                }
                match o {
                    Option::Some(v) => return v;
                    Option::None => println("none");
                }
                match o {
                    Some(_) => println("any");
                    None => println("empty");
                }
                match r {
                    Result::Ok(x) => return x;
                    Result::Err(e) => { println(e); return -1; }
                }
                match r {
                    Ok(v) => return v;
                    Err(_) => return 0;
                }
            }
        "#;
        let (toks, lerrs) = vexil_lexer::tokenize(src);
        assert!(lerrs.is_empty(), "lerrs: {:?}", lerrs);
        let (m, perrs) = parse(&toks);
        assert!(perrs.is_empty(), "perrs: {:?}", perrs);
        assert_eq!(m.functions[0].body.len(), 5);
        if let Stmt::Match { arms, .. } = &m.functions[0].body[2] {
            assert_eq!(arms[0].pattern, MatchPattern::OptionSome("_".into()));
            assert_eq!(arms[0].body.len(), 1);
            assert_eq!(arms[1].pattern, MatchPattern::OptionNone);
        } else {
            panic!("expected Match");
        }
        if let Stmt::Match { arms, .. } = &m.functions[0].body[4] {
            assert_eq!(arms[0].pattern, MatchPattern::ResultOk("v".into()));
            assert_eq!(arms[1].pattern, MatchPattern::ResultErr("_".into()));
        } else {
            panic!("expected Match");
        }
    }

    #[test]
    fn format_human_gbnf_lark_v10_roundtrip() {
        let src = r#"
            mod v10_demo;
            fn run(xs: List[int], o: Option[int], r: Result[int, str]) -> int {
                mut acc = if len(xs) == 0 { 0 } else if len(xs) == 1 { xs[0] } else { 10 };
                for x in xs {
                    if x == 0 { continue; }
                    if x < 0 { break; }
                    acc = acc + x;
                }
                match o {
                    Some(v) => acc = acc + v;
                    None => acc = acc;
                }
                match r {
                    Ok(v) => return acc + v;
                    Err(_) => return acc;
                }
            }
        "#;
        let canonical = format_source(src, false).expect("canonical format failed");
        let canonical2 = format_source(&canonical, false).expect("canonical roundtrip failed");
        assert_eq!(canonical, canonical2);

        let wire = format_source(src, true).expect("wire format failed");
        let (wtoks, wlerrs) = vexil_lexer::tokenize(&wire);
        assert!(wlerrs.is_empty(), "wire lex errs: {:?}", wlerrs);
        let (wm, wperrs) = parse(&wtoks);
        assert!(wperrs.is_empty(), "wire parse errs: {:?}", wperrs);
        let human = emit_human(&wm);
        assert!(human.contains("v10_demo"));
        assert!(human.contains("run("));

        let g = export_gbnf();
        assert!(g.contains("break-stmt"));
        assert!(g.contains("continue-stmt"));
        assert!(g.contains("if-expr"));
        assert!(g.contains("match-pat"));
        let l = export_lark();
        assert!(l.contains("break_stmt"));
        assert!(l.contains("continue_stmt"));
        assert!(l.contains("if_expr"));
        assert!(l.contains("match_pat"));
    }

    #[test]
    fn parse_v10_deep_if_expr_chain_and_field_range_bounds() {
        let chain = format!(
            "fn f() -> int {{ return {}1{} else {{ 0 }}; }}",
            "if true { ".repeat(200),
            " } else { 0 }".repeat(199)
        );
        let (t1, _) = vexil_lexer::tokenize(&chain);
        let (_m1, e1) = parse(&t1);
        assert!(e1.iter().any(|e| e.message.contains("maximum nesting depth")), "e1={:?}", e1);

        let src = r#"
            type Bounds { lo: int; hi: int; items: List[int]; }
            fn walk(b: Bounds) -> int {
                mut s = 0;
                for i in b.lo..b.hi { s = s + i; }
                for x in b.items { s = s + x; }
                return s;
            }
        "#;
        let (t2, l2) = vexil_lexer::tokenize(src);
        assert!(l2.is_empty(), "l2={:?}", l2);
        let (m2, p2) = parse(&t2);
        assert!(p2.is_empty(), "p2={:?}", p2);
        assert!(matches!(m2.functions[0].body[1], Stmt::ForRange { .. }));
        assert!(matches!(m2.functions[0].body[2], Stmt::ForIn { .. }));
    }
}
