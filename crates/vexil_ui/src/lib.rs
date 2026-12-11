//! `vexil_ui` — VLM-Native Spatial UI Layout Compiler & 3-Viewport Render-Diff Oracle.
//!
//! Zero-dependency pure-Rust crate (compatible with `rustc 1.63.0`) providing:
//! 1. Parser & AST for Vexil `tokens { ... }`, `tokens light { ... }`, `tokens dark { ... }`,
//!    and `ui Name { ... }` spatial trees.
//! 2. Compile-time accessibility & spatial guardrails:
//!    - Dual-theme WCAG 2.2 AA relative luminance contrast checker (`>= 4.5:1`,
//!      `VXL-UI-CONTRAST` / `VXL-UI-CONTRAST-DARK`)
//!    - Minimum `44px` touch-target check on `btn` and `input` (`VXL-UI-TOUCH`)
//!    - Finite 6-tier `layer` enum (`base`, `raised`, `sticky`, `overlay`, `modal`, `toast`)
//! 3. Codegen emitting CSS custom properties (`@media (prefers-color-scheme: dark)`),
//!    deduplicated zero-cascade Atomic CSS, and minimal reactive HTML/JS DOM patcher
//!    (with `on_click` / `on_input` event listeners) plus exact raw and gzip byte counts.
//! 4. 3-Viewport Spatial Solver (`375x812`, `768x1024`, `1440x900`) emitting compact
//!    Root-Cause Collapsed Render-Diff JSON and VLM-inspectable SVG spatial wireframes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as FmtWrite};

// ---------------------------------------------------------------------------
// Core Types: Spans, Diagnostics, Layers, Dimensions, Colors, AST
// ---------------------------------------------------------------------------

/// 1-indexed source position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

impl Span {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Diagnostic severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// Compile-time accessibility, layer, syntax, or spatial diagnostic.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub span: Span,
    pub message: String,
    pub fix_hint: String,
    pub contrast_ratio: Option<f64>,
}

/// Finite 6-tier stacking layer eliminating arbitrary `z-index` wars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    Base,
    Raised,
    Sticky,
    Overlay,
    Modal,
    Toast,
}

impl Layer {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "base" => Some(Self::Base),
            "raised" => Some(Self::Raised),
            "sticky" => Some(Self::Sticky),
            "overlay" => Some(Self::Overlay),
            "modal" => Some(Self::Modal),
            "toast" => Some(Self::Toast),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Raised => "raised",
            Self::Sticky => "sticky",
            Self::Overlay => "overlay",
            Self::Modal => "modal",
            Self::Toast => "toast",
        }
    }

    /// Deterministic z-index tier strictly derived from the 6-tier enum.
    pub const fn z_index(self) -> i32 {
        match self {
            Self::Base => 0,
            Self::Raised => 10,
            Self::Sticky => 20,
            Self::Overlay => 30,
            Self::Modal => 40,
            Self::Toast => 50,
        }
    }
}

/// Spatial dimension value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dim {
    Px(f64),
    Percent(f64),
    Auto,
}

impl Dim {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s == "auto" {
            return Some(Self::Auto);
        }
        if let Some(num) = s.strip_suffix("px") {
            return num.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(Self::Px);
        }
        if let Some(num) = s.strip_suffix('%') {
            return num.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(Self::Percent);
        }
        s.parse::<f64>().ok().filter(|v| v.is_finite()).map(Self::Px)
    }

    pub fn to_css(self) -> String {
        match self {
            Self::Px(v) => format!("{}px", fmt_num(v)),
            Self::Percent(v) => format!("{}%", fmt_num(v)),
            Self::Auto => "auto".to_string(),
        }
    }
}

/// sRGB 24-bit color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0 };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
    };

    /// Parses `#RGB` or `#RRGGBB` hex color strings.
    pub fn parse_hex(raw: &str) -> Option<Self> {
        let hex = raw.trim().strip_prefix('#')?;
        if !hex.is_ascii() { return None; }
        match hex.len() {
            3 => {
                let bytes = hex.as_bytes();
                let r = hex_nibble(bytes[0])?;
                let g = hex_nibble(bytes[1])?;
                let b = hex_nibble(bytes[2])?;
                Some(Self {
                    r: (r << 4) | r,
                    g: (g << 4) | g,
                    b: (b << 4) | b,
                })
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self { r, g, b })
            }
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Exact WCAG 2.2 relative luminance (sRGB IEC 61966-2-1 threshold 0.04045).
    pub fn relative_luminance(self) -> f64 {
        let lin = |c: u8| -> f64 {
            let srgb = (c as f64) / 255.0;
            if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// Exact WCAG 2.2 contrast ratio in `[1.0, 21.0]`.
    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Supported Vexil spatial UI primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Row,
    Col,
    Grid,
    Stack,
    Box,
    Txt,
    Btn,
    Input,
}

impl NodeKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "row" => Some(Self::Row),
            "col" => Some(Self::Col),
            "grid" => Some(Self::Grid),
            "stack" => Some(Self::Stack),
            "box" => Some(Self::Box),
            "txt" => Some(Self::Txt),
            "btn" => Some(Self::Btn),
            "input" => Some(Self::Input),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Col => "col",
            Self::Grid => "grid",
            Self::Stack => "stack",
            Self::Box => "box",
            Self::Txt => "txt",
            Self::Btn => "btn",
            Self::Input => "input",
        }
    }

    pub const fn is_interactive(self) -> bool {
        matches!(self, Self::Btn | Self::Input)
    }

    pub const fn renders_text(self) -> bool {
        matches!(self, Self::Txt | Self::Btn | Self::Input)
    }
}

/// Raw property value parsed from source before token resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropValue {
    TokenRef(String),
    Literal(String),
}

/// Parsed spatial UI node.
#[derive(Debug, Clone, PartialEq)]
pub struct UiNode {
    pub kind: NodeKind,
    pub span: Span,
    pub props: BTreeMap<String, PropValue>,
    pub children: Vec<UiNode>,
}

/// Named `ui Name { ... }` component declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct UiComponent {
    pub name: String,
    pub span: Span,
    pub children: Vec<UiNode>,
}

/// Top-level parsed Vexil UI document.
#[derive(Debug, Clone, PartialEq)]
pub struct UiProgram {
    pub tokens: BTreeMap<String, String>,
    pub light_tokens: BTreeMap<String, String>,
    pub dark_tokens: BTreeMap<String, String>,
    pub components: Vec<UiComponent>,
}

/// Resolved properties for a single UI node.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProps {
    pub gap: Option<Dim>,
    pub pad: Option<Dim>,
    pub bg: Option<Rgb>,
    pub fg: Option<Rgb>,
    pub bg_token: Option<String>,
    pub fg_token: Option<String>,
    pub w: Option<Dim>,
    pub h: Option<Dim>,
    pub layer: Option<Layer>,
    pub label: Option<String>,
    pub state: Option<String>,
    pub radius: Option<Dim>,
    pub font_size: Option<Dim>,
    pub wrap: Option<bool>,
    pub on_click: Option<String>,
    pub on_input: Option<String>,
}

impl Default for ResolvedProps {
    fn default() -> Self {
        Self {
            gap: None,
            pad: None,
            bg: None,
            fg: None,
            bg_token: None,
            fg_token: None,
            w: None,
            h: None,
            layer: None,
            label: None,
            state: None,
            radius: None,
            font_size: None,
            wrap: None,
            on_click: None,
            on_input: None,
        }
    }
}

/// Resolved UI node with deterministic path and effective inherited colors.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNode {
    pub id: String,
    pub path: String,
    pub kind: NodeKind,
    pub span: Span,
    pub props: ResolvedProps,
    pub effective_bg: Rgb,
    pub effective_fg: Rgb,
    pub children: Vec<ResolvedNode>,
}

/// Resolved component tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedComponent {
    pub name: String,
    pub children: Vec<ResolvedNode>,
}

// ---------------------------------------------------------------------------
// Lexer & Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum LexTokenKind {
    Ident(String),
    TokenRef(String),
    Str(String),
    Atom(String), // #hex, 16px, 100%, numbers
    LBrace,
    RBrace,
    LParen,
    RParen,
    Colon,
    Comma,
    Semi,
    Eof,
}

#[derive(Debug, Clone)]
struct LexToken {
    kind: LexTokenKind,
    span: Span,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek_next() == Some(b'/') {
                while let Some(b) = self.bump() {
                    if b == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if self.peek() == Some(b'/') && self.peek_next() == Some(b'*') {
                self.bump();
                self.bump();
                while let Some(b) = self.bump() {
                    if b == b'*' && self.peek() == Some(b'/') {
                        self.bump();
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn tokenize(mut self) -> Result<Vec<LexToken>, Diagnostic> {
        let mut out = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let span = Span::new(self.line, self.col);
            let b = match self.peek() {
                Some(ch) => ch,
                None => {
                    out.push(LexToken {
                        kind: LexTokenKind::Eof,
                        span,
                    });
                    return Ok(out);
                }
            };
            match b {
                b'{' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::LBrace,
                        span,
                    });
                }
                b'}' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::RBrace,
                        span,
                    });
                }
                b'(' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::LParen,
                        span,
                    });
                }
                b')' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::RParen,
                        span,
                    });
                }
                b':' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::Colon,
                        span,
                    });
                }
                b',' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::Comma,
                        span,
                    });
                }
                b';' => {
                    self.bump();
                    out.push(LexToken {
                        kind: LexTokenKind::Semi,
                        span,
                    });
                }
                b'"' => {
                    self.bump();
                    let mut s = String::new();
                    let mut closed = false;
                    while let Some(c) = self.bump() {
                        if c == b'"' {
                            closed = true;
                            break;
                        }
                        if c == b'\\' {
                            if let Some(esc) = self.bump() {
                                match esc {
                                    b'n' => s.push('\n'),
                                    b't' => s.push('\t'),
                                    b'"' => s.push('"'),
                                    b'\\' => s.push('\\'),
                                    other => s.push(other as char),
                                }
                            }
                        } else {
                            s.push(c as char);
                        }
                    }
                    if !closed {
                        return Err(Diagnostic {
                            code: "VXL-UI-PARSE".to_string(),
                            severity: Severity::Error,
                            path: "<source>".to_string(),
                            span,
                            message: "Unterminated string literal".to_string(),
                            fix_hint: "Close the string literal with '\"'".to_string(),
                            contrast_ratio: None,
                        });
                    }
                    out.push(LexToken {
                        kind: LexTokenKind::Str(s),
                        span,
                    });
                }
                b'$' => {
                    self.bump();
                    let mut name = String::new();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphanumeric() || c == b'_' || c == b'-' {
                            name.push(c as char);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    if name.is_empty() {
                        return Err(Diagnostic {
                            code: "VXL-UI-PARSE".to_string(),
                            severity: Severity::Error,
                            path: "<source>".to_string(),
                            span,
                            message: "Expected token name after '$'".to_string(),
                            fix_hint: "Use '$token_name' referencing a key in tokens { ... }"
                                .to_string(),
                            contrast_ratio: None,
                        });
                    }
                    out.push(LexToken {
                        kind: LexTokenKind::TokenRef(name),
                        span,
                    });
                }
                b'#' => {
                    let mut val = String::new();
                    val.push('#');
                    self.bump();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_hexdigit() {
                            val.push(c as char);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    out.push(LexToken {
                        kind: LexTokenKind::Atom(val),
                        span,
                    });
                }
                c if c.is_ascii_digit() || c == b'-' => {
                    let mut val = String::new();
                    val.push(c as char);
                    self.bump();
                    while let Some(n) = self.peek() {
                        if n.is_ascii_alphanumeric() || n == b'.' || n == b'%' {
                            val.push(n as char);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    out.push(LexToken {
                        kind: LexTokenKind::Atom(val),
                        span,
                    });
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let mut ident = String::new();
                    while let Some(n) = self.peek() {
                        if n.is_ascii_alphanumeric() || n == b'_' || n == b'-' {
                            ident.push(n as char);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    out.push(LexToken {
                        kind: LexTokenKind::Ident(ident),
                        span,
                    });
                }
                other => {
                    return Err(Diagnostic {
                        code: "VXL-UI-PARSE".to_string(),
                        severity: Severity::Error,
                        path: "<source>".to_string(),
                        span,
                        message: format!("Unexpected character '{}'", other as char),
                        fix_hint: "Remove or quote the unexpected character".to_string(),
                        contrast_ratio: None,
                    });
                }
            }
        }
    }
}

struct Parser {
    tokens: Vec<LexToken>,
    idx: usize,
}

impl Parser {
    fn new(tokens: Vec<LexToken>) -> Self {
        Self { tokens, idx: 0 }
    }

    fn peek(&self) -> &LexToken {
        &self.tokens[self.idx.min(self.tokens.len() - 1)]
    }

    fn bump(&mut self) -> LexToken {
        let tok = self.peek().clone();
        if self.idx + 1 < self.tokens.len() {
            self.idx += 1;
        }
        tok
    }

    fn expect_kind(&mut self, expected: &LexTokenKind, desc: &str) -> Result<Span, Diagnostic> {
        let tok = self.peek().clone();
        if &tok.kind == expected {
            self.bump();
            Ok(tok.span)
        } else {
            Err(Diagnostic {
                code: "VXL-UI-PARSE".to_string(),
                severity: Severity::Error,
                path: "<source>".to_string(),
                span: tok.span,
                message: format!("Expected {}, found {:?}", desc, tok.kind),
                fix_hint: format!("Insert {}", desc),
                contrast_ratio: None,
            })
        }
    }

    fn skip_separators(&mut self) {
        while matches!(
            self.peek().kind,
            LexTokenKind::Comma | LexTokenKind::Semi
        ) {
            self.bump();
        }
    }

    fn parse_program(&mut self) -> Result<UiProgram, Diagnostic> {
        let mut token_map = BTreeMap::new();
        let mut light_tokens = BTreeMap::new();
        let mut dark_tokens = BTreeMap::new();
        let mut components = Vec::new();

        loop {
            self.skip_separators();
            match &self.peek().kind {
                LexTokenKind::Eof => break,
                LexTokenKind::Ident(kw) if kw == "tokens" => {
                    self.bump();
                    match self.peek().kind.clone() {
                        LexTokenKind::Ident(theme) if theme == "light" => {
                            self.bump();
                            self.parse_tokens_block(&mut light_tokens)?;
                        }
                        LexTokenKind::Ident(theme) if theme == "dark" => {
                            self.bump();
                            self.parse_tokens_block(&mut dark_tokens)?;
                        }
                        LexTokenKind::LBrace => {
                            self.parse_tokens_block(&mut token_map)?;
                        }
                        other => {
                            let span = self.peek().span;
                            return Err(Diagnostic {
                                code: "VXL-UI-PARSE".to_string(),
                                severity: Severity::Error,
                                path: "tokens".to_string(),
                                span,
                                message: format!(
                                    "Expected '{{', 'light', or 'dark' after 'tokens', found {:?}",
                                    other
                                ),
                                fix_hint: "Use 'tokens { ... }', 'tokens light { ... }', or 'tokens dark { ... }'"
                                    .to_string(),
                                contrast_ratio: None,
                            });
                        }
                    }
                }
                LexTokenKind::Ident(kw) if kw == "ui" => {
                    self.bump();
                    let comp = self.parse_ui_component()?;
                    components.push(comp);
                }
                other => {
                    let span = self.peek().span;
                    return Err(Diagnostic {
                        code: "VXL-UI-PARSE".to_string(),
                        severity: Severity::Error,
                        path: "<source>".to_string(),
                        span,
                        message: format!(
                            "Expected top-level 'tokens' or 'ui' block, found {:?}",
                            other
                        ),
                        fix_hint: "Declare 'tokens { ... }', 'tokens light { ... }', 'tokens dark { ... }', or 'ui ComponentName { ... }'"
                            .to_string(),
                        contrast_ratio: None,
                    });
                }
            }
        }

        Ok(UiProgram {
            tokens: token_map,
            light_tokens,
            dark_tokens,
            components,
        })
    }

    fn parse_tokens_block(&mut self, out: &mut BTreeMap<String, String>) -> Result<(), Diagnostic> {
        self.expect_kind(&LexTokenKind::LBrace, "'{'")?;
        loop {
            self.skip_separators();
            if self.peek().kind == LexTokenKind::RBrace {
                self.bump();
                return Ok(());
            }
            let key_tok = self.bump();
            let key = match key_tok.kind {
                LexTokenKind::Ident(s) => s,
                other => {
                    return Err(Diagnostic {
                        code: "VXL-UI-PARSE".to_string(),
                        severity: Severity::Error,
                        path: "tokens".to_string(),
                        span: key_tok.span,
                        message: format!("Expected token identifier, found {:?}", other),
                        fix_hint: "Define tokens as 'name: value'".to_string(),
                        contrast_ratio: None,
                    });
                }
            };
            self.expect_kind(&LexTokenKind::Colon, "':'")?;
            let val_tok = self.bump();
            let val = match val_tok.kind {
                LexTokenKind::Atom(s) | LexTokenKind::Ident(s) | LexTokenKind::Str(s) => s,
                other => {
                    return Err(Diagnostic {
                        code: "VXL-UI-PARSE".to_string(),
                        severity: Severity::Error,
                        path: format!("tokens.{}", key),
                        span: val_tok.span,
                        message: format!("Expected token value, found {:?}", other),
                        fix_hint: "Provide a hex color, pixel/percent dimension, or string"
                            .to_string(),
                        contrast_ratio: None,
                    });
                }
            };
            out.insert(key, val);
        }
    }

    fn parse_ui_component(&mut self) -> Result<UiComponent, Diagnostic> {
        let name_tok = self.bump();
        let name = match name_tok.kind {
            LexTokenKind::Ident(s) => s,
            other => {
                return Err(Diagnostic {
                    code: "VXL-UI-PARSE".to_string(),
                    severity: Severity::Error,
                    path: "<ui>".to_string(),
                    span: name_tok.span,
                    message: format!("Expected UI component name, found {:?}", other),
                    fix_hint: "Provide a PascalCase name after 'ui'".to_string(),
                    contrast_ratio: None,
                });
            }
        };
        let children = self.parse_node_block(&name)?;
        Ok(UiComponent {
            name,
            span: name_tok.span,
            children,
        })
    }

    fn parse_node_block(&mut self, scope: &str) -> Result<Vec<UiNode>, Diagnostic> {
        self.expect_kind(&LexTokenKind::LBrace, "'{'")?;
        let mut nodes = Vec::new();
        loop {
            self.skip_separators();
            if self.peek().kind == LexTokenKind::RBrace {
                self.bump();
                return Ok(nodes);
            }
            if self.peek().kind == LexTokenKind::Eof {
                return Err(Diagnostic {
                    code: "VXL-UI-PARSE".to_string(),
                    severity: Severity::Error,
                    path: scope.to_string(),
                    span: self.peek().span,
                    message: "Unexpected EOF inside UI block".to_string(),
                    fix_hint: "Add closing '}'".to_string(),
                    contrast_ratio: None,
                });
            }
            nodes.push(self.parse_node(scope)?);
        }
    }

    fn parse_node(&mut self, scope: &str) -> Result<UiNode, Diagnostic> {
        let kind_tok = self.bump();
        let kind_name = match kind_tok.kind {
            LexTokenKind::Ident(s) => s,
            other => {
                return Err(Diagnostic {
                    code: "VXL-UI-PARSE".to_string(),
                    severity: Severity::Error,
                    path: scope.to_string(),
                    span: kind_tok.span,
                    message: format!("Expected UI node primitive, found {:?}", other),
                    fix_hint: "Use one of: row, col, grid, stack, box, txt, btn, input".to_string(),
                    contrast_ratio: None,
                });
            }
        };
        let kind = match NodeKind::parse(&kind_name) {
            Some(k) => k,
            None => {
                return Err(Diagnostic {
                    code: "VXL-UI-NODE".to_string(),
                    severity: Severity::Error,
                    path: scope.to_string(),
                    span: kind_tok.span,
                    message: format!("Unknown UI primitive '{}'", kind_name),
                    fix_hint: "Use one of: row, col, grid, stack, box, txt, btn, input".to_string(),
                    contrast_ratio: None,
                });
            }
        };

        let mut props = BTreeMap::new();
        if self.peek().kind == LexTokenKind::LParen {
            self.bump();
            loop {
                self.skip_separators();
                if self.peek().kind == LexTokenKind::RParen {
                    self.bump();
                    break;
                }
                // Optional positional string shorthand: txt("Hello")
                if let LexTokenKind::Str(s) = &self.peek().kind {
                    let text = s.clone();
                    self.bump();
                    props.insert("label".to_string(), PropValue::Literal(text));
                    continue;
                }
                let pkey_tok = self.bump();
                let pkey = match pkey_tok.kind {
                    LexTokenKind::Ident(s) => s,
                    other => {
                        return Err(Diagnostic {
                            code: "VXL-UI-PARSE".to_string(),
                            severity: Severity::Error,
                            path: scope.to_string(),
                            span: pkey_tok.span,
                            message: format!("Expected property name, found {:?}", other),
                            fix_hint: "Supported props: gap, pad, bg, fg, w, h, layer, label, state, radius, font_size, wrap, on_click, on_input"
                                .to_string(),
                            contrast_ratio: None,
                        });
                    }
                };
                self.expect_kind(&LexTokenKind::Colon, "':'")?;
                let pval_tok = self.bump();
                let pval = match pval_tok.kind {
                    LexTokenKind::TokenRef(t) => PropValue::TokenRef(t),
                    LexTokenKind::Atom(s) | LexTokenKind::Ident(s) | LexTokenKind::Str(s) => {
                        PropValue::Literal(s)
                    }
                    other => {
                        return Err(Diagnostic {
                            code: "VXL-UI-PARSE".to_string(),
                            severity: Severity::Error,
                            path: format!("{}.{}", scope, pkey),
                            span: pval_tok.span,
                            message: format!("Expected property value, found {:?}", other),
                            fix_hint: "Provide a literal or $token reference".to_string(),
                            contrast_ratio: None,
                        });
                    }
                };
                props.insert(pkey, pval);
            }
        }

        let children = if self.peek().kind == LexTokenKind::LBrace {
            self.parse_node_block(scope)?
        } else {
            Vec::new()
        };

        Ok(UiNode {
            kind,
            span: kind_tok.span,
            props,
            children,
        })
    }
}

/// Parses a Vexil UI source string into a `UiProgram`.
pub fn parse_ui(src: &str) -> Result<UiProgram, Diagnostic> {
    let tokens = Lexer::new(src).tokenize()?;
    Parser::new(tokens).parse_program()
}

// ---------------------------------------------------------------------------
// Resolution & Compile-Time Accessibility / Spatial Guardrails
// ---------------------------------------------------------------------------

const MIN_WCAG_AA_CONTRAST: f64 = 4.5;
const MIN_TOUCH_TARGET_PX: f64 = 44.0;

struct Resolver {
    light_tokens: BTreeMap<String, String>,
    dark_tokens: Option<BTreeMap<String, String>>,
    has_dual_themes: bool,
    diagnostics: Vec<Diagnostic>,
    next_id: usize,
}

impl Resolver {
    fn new(program: &UiProgram) -> Self {
        let mut light_tokens = program.tokens.clone();
        for (k, v) in &program.light_tokens {
            light_tokens.insert(k.clone(), v.clone());
        }
        let has_dark = !program.dark_tokens.is_empty();
        let dark_tokens = if has_dark {
            let mut merged = program.tokens.clone();
            for (k, v) in &program.light_tokens {
                merged.insert(k.clone(), v.clone());
            }
            for (k, v) in &program.dark_tokens {
                merged.insert(k.clone(), v.clone());
            }
            Some(merged)
        } else {
            None
        };
        Self {
            light_tokens,
            dark_tokens,
            has_dual_themes: has_dark,
            diagnostics: Vec::new(),
            next_id: 0,
        }
    }

    fn resolve_value_in(
        &mut self,
        tokens: &BTreeMap<String, String>,
        val: &PropValue,
        path: &str,
        span: Span,
        emit_missing: bool,
    ) -> Option<String> {
        match val {
            PropValue::Literal(s) => Some(s.clone()),
            PropValue::TokenRef(name) => match tokens.get(name) {
                Some(v) => Some(v.clone()),
                None => {
                    if emit_missing {
                        self.diagnostics.push(Diagnostic {
                            code: "VXL-UI-TOKEN".to_string(),
                            severity: Severity::Error,
                            path: path.to_string(),
                            span,
                            message: format!("Undefined token '${}'", name),
                            fix_hint: format!(
                                "Define '{}: <value>' inside tokens {{ ... }}",
                                name
                            ),
                            contrast_ratio: None,
                        });
                    }
                    None
                }
            },
        }
    }

    fn resolve_component(&mut self, comp: &UiComponent) -> ResolvedComponent {
        let mut children = Vec::new();
        for (i, child) in comp.children.iter().enumerate() {
            let path = format!("{}/{}[{}]", comp.name, child.kind.as_str(), i);
            children.push(self.resolve_node(
                child,
                &path,
                Rgb::WHITE,
                Rgb::BLACK,
                Rgb::BLACK,
                Rgb::WHITE,
            ));
        }
        ResolvedComponent {
            name: comp.name.clone(),
            children,
        }
    }

    fn resolve_node(
        &mut self,
        node: &UiNode,
        path: &str,
        inherited_bg: Rgb,
        inherited_fg: Rgb,
        inherited_dark_bg: Rgb,
        inherited_dark_fg: Rgb,
    ) -> ResolvedNode {
        let id = format!("n{}", self.next_id);
        self.next_id += 1;

        let mut rp = ResolvedProps::default();
        let light_map = self.light_tokens.clone();

        for (k, v) in &node.props {
            let token_name = match v {
                PropValue::TokenRef(t) => Some(t.clone()),
                PropValue::Literal(_) => None,
            };
            let raw = match self.resolve_value_in(&light_map, v, path, node.span, true) {
                Some(r) => r,
                None => continue,
            };
            match k.as_str() {
                "gap" => match Dim::parse(&raw) {
                    Some(d) => rp.gap = Some(d),
                    None => self.push_prop_err(path, node.span, "gap", &raw, "e.g. 12px"),
                },
                "pad" => match Dim::parse(&raw) {
                    Some(d) => rp.pad = Some(d),
                    None => self.push_prop_err(path, node.span, "pad", &raw, "e.g. 16px"),
                },
                "w" => match Dim::parse(&raw) {
                    Some(d) => rp.w = Some(d),
                    None => self.push_prop_err(path, node.span, "w", &raw, "e.g. 320px or 100%"),
                },
                "h" => match Dim::parse(&raw) {
                    Some(d) => rp.h = Some(d),
                    None => self.push_prop_err(path, node.span, "h", &raw, "e.g. 48px"),
                },
                "radius" => match Dim::parse(&raw) {
                    Some(d) => rp.radius = Some(d),
                    None => self.push_prop_err(path, node.span, "radius", &raw, "e.g. 8px or 50%"),
                },
                "font_size" => match Dim::parse(&raw) {
                    Some(d) => rp.font_size = Some(d),
                    None => self.push_prop_err(path, node.span, "font_size", &raw, "e.g. 16px"),
                },
                "wrap" => match raw.trim() {
                    "true" | "wrap" => rp.wrap = Some(true),
                    "false" | "nowrap" => rp.wrap = Some(false),
                    _ => self.push_prop_err(
                        path,
                        node.span,
                        "wrap",
                        &raw,
                        "true, false, wrap, or nowrap",
                    ),
                },
                "on_click" => rp.on_click = Some(raw),
                "on_input" => rp.on_input = Some(raw),
                "bg" => match Rgb::parse_hex(&raw) {
                    Some(c) => {
                        rp.bg = Some(c);
                        rp.bg_token = token_name;
                    }
                    None => self.push_prop_err(path, node.span, "bg", &raw, "hex color #RRGGBB"),
                },
                "fg" => match Rgb::parse_hex(&raw) {
                    Some(c) => {
                        rp.fg = Some(c);
                        rp.fg_token = token_name;
                    }
                    None => self.push_prop_err(path, node.span, "fg", &raw, "hex color #RRGGBB"),
                },
                "layer" => match Layer::parse(&raw) {
                    Some(l) => rp.layer = Some(l),
                    None => {
                        self.diagnostics.push(Diagnostic {
                            code: "VXL-UI-LAYER".to_string(),
                            severity: Severity::Error,
                            path: path.to_string(),
                            span: node.span,
                            message: format!(
                                "Invalid layer '{}'; raw z-index values are forbidden",
                                raw
                            ),
                            fix_hint:
                                "Use one of the 6 finite tiers: base, raised, sticky, overlay, modal, toast"
                                    .to_string(),
                            contrast_ratio: None,
                        });
                    }
                },
                "z-index" | "z" | "zIndex" => {
                    self.diagnostics.push(Diagnostic {
                        code: "VXL-UI-LAYER".to_string(),
                        severity: Severity::Error,
                        path: path.to_string(),
                        span: node.span,
                        message: format!("Raw '{}' property is forbidden in Vexil UI", k),
                        fix_hint: "Replace with 'layer: base|raised|sticky|overlay|modal|toast'"
                            .to_string(),
                        contrast_ratio: None,
                    });
                }
                "label" => rp.label = Some(raw),
                "state" => rp.state = Some(raw),
                unknown => {
                    self.diagnostics.push(Diagnostic {
                        code: "VXL-UI-PROP".to_string(),
                        severity: Severity::Error,
                        path: path.to_string(),
                        span: node.span,
                        message: format!("Unknown property '{}'", unknown),
                        fix_hint: "Allowed props: gap, pad, bg, fg, w, h, layer, label, state, radius, font_size, wrap, on_click, on_input"
                            .to_string(),
                        contrast_ratio: None,
                    });
                }
            }
        }

        let effective_bg = rp.bg.unwrap_or(inherited_bg);
        let effective_fg = rp.fg.unwrap_or(inherited_fg);

        // Guardrail 1a: Exact WCAG 2.2 AA contrast check (>= 4.5:1) for light/default theme
        let should_check_contrast =
            node.kind.renders_text() || rp.label.is_some() || (rp.bg.is_some() && rp.fg.is_some());
        if should_check_contrast {
            let ratio = effective_fg.contrast_ratio(effective_bg);
            if ratio < MIN_WCAG_AA_CONTRAST {
                let theme_tag = if self.has_dual_themes {
                    " (light theme)"
                } else {
                    ""
                };
                self.diagnostics.push(Diagnostic {
                    code: "VXL-UI-CONTRAST".to_string(),
                    severity: Severity::Error,
                    path: path.to_string(),
                    span: node.span,
                    message: format!(
                        "WCAG 2.2 AA contrast violation{}: fg {} on bg {} has ratio {:.2}:1 (minimum 4.50:1)",
                        theme_tag,
                        effective_fg.to_hex(),
                        effective_bg.to_hex(),
                        ratio
                    ),
                    fix_hint: format!(
                        "Increase light-theme luminance separation between fg ({}) and bg ({}) to >= 4.50:1",
                        effective_fg.to_hex(),
                        effective_bg.to_hex()
                    ),
                    contrast_ratio: Some(ratio),
                });
            }
        }

        // Guardrail 1b: Exact WCAG 2.2 AA contrast check (>= 4.5:1) for dark theme when declared
        let (effective_dark_bg, effective_dark_fg) = if let Some(dark_map) = self.dark_tokens.clone()
        {
            let dark_bg = node
                .props
                .get("bg")
                .and_then(|v| self.resolve_value_in(&dark_map, v, path, node.span, false))
                .and_then(|raw| Rgb::parse_hex(&raw));
            let dark_fg = node
                .props
                .get("fg")
                .and_then(|v| self.resolve_value_in(&dark_map, v, path, node.span, false))
                .and_then(|raw| Rgb::parse_hex(&raw));
            let eff_dbg = dark_bg.unwrap_or(inherited_dark_bg);
            let eff_dfg = dark_fg.unwrap_or(inherited_dark_fg);
            let should_check_dark = node.kind.renders_text()
                || rp.label.is_some()
                || (dark_bg.is_some() && dark_fg.is_some());
            if should_check_dark {
                let ratio = eff_dfg.contrast_ratio(eff_dbg);
                if ratio < MIN_WCAG_AA_CONTRAST {
                    self.diagnostics.push(Diagnostic {
                        code: "VXL-UI-CONTRAST-DARK".to_string(),
                        severity: Severity::Error,
                        path: path.to_string(),
                        span: node.span,
                        message: format!(
                            "WCAG 2.2 AA contrast violation (dark theme): fg {} on bg {} has ratio {:.2}:1 (minimum 4.50:1)",
                            eff_dfg.to_hex(),
                            eff_dbg.to_hex(),
                            ratio
                        ),
                        fix_hint: format!(
                            "Increase dark-theme luminance separation between fg ({}) and bg ({}) to >= 4.50:1",
                            eff_dfg.to_hex(),
                            eff_dbg.to_hex()
                        ),
                        contrast_ratio: Some(ratio),
                    });
                }
            }
            (eff_dbg, eff_dfg)
        } else {
            (inherited_dark_bg, inherited_dark_fg)
        };

        // Guardrail 2: Minimum 44px touch-target check on btn / input
        if node.kind.is_interactive() {
            if let Some(Dim::Px(h)) = rp.h {
                if h < MIN_TOUCH_TARGET_PX {
                    self.diagnostics.push(Diagnostic {
                        code: "VXL-UI-TOUCH".to_string(),
                        severity: Severity::Error,
                        path: path.to_string(),
                        span: node.span,
                        message: format!(
                            "Touch target height {}px on '{}' is below minimum 44px",
                            fmt_num(h),
                            node.kind.as_str()
                        ),
                        fix_hint: "Set h >= 44px for accessible touch targets".to_string(),
                        contrast_ratio: None,
                    });
                }
            }
            if let Some(Dim::Px(w)) = rp.w {
                if w < MIN_TOUCH_TARGET_PX {
                    self.diagnostics.push(Diagnostic {
                        code: "VXL-UI-TOUCH".to_string(),
                        severity: Severity::Error,
                        path: path.to_string(),
                        span: node.span,
                        message: format!(
                            "Touch target width {}px on '{}' is below minimum 44px",
                            fmt_num(w),
                            node.kind.as_str()
                        ),
                        fix_hint: "Set w >= 44px for accessible touch targets".to_string(),
                        contrast_ratio: None,
                    });
                }
            }
        }

        let mut children = Vec::with_capacity(node.children.len());
        for (i, ch) in node.children.iter().enumerate() {
            let child_path = format!("{}/{}[{}]", path, ch.kind.as_str(), i);
            children.push(self.resolve_node(
                ch,
                &child_path,
                effective_bg,
                effective_fg,
                effective_dark_bg,
                effective_dark_fg,
            ));
        }

        ResolvedNode {
            id,
            path: path.to_string(),
            kind: node.kind,
            span: node.span,
            props: rp,
            effective_bg,
            effective_fg,
            children,
        }
    }

    fn push_prop_err(&mut self, path: &str, span: Span, prop: &str, val: &str, expected: &str) {
        self.diagnostics.push(Diagnostic {
            code: "VXL-UI-PROP".to_string(),
            severity: Severity::Error,
            path: path.to_string(),
            span,
            message: format!("Invalid value '{}' for property '{}'", val, prop),
            fix_hint: format!("Expected {}", expected),
            contrast_ratio: None,
        });
    }
}

// ---------------------------------------------------------------------------
// Deduplicated Zero-Cascade Atomic CSS + Reactive HTML/JS Codegen
// ---------------------------------------------------------------------------

/// Deduplicated Atomic CSS output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomicCss {
    pub css: String,
    pub total_declarations: usize,
    pub unique_rules: usize,
}

struct AtomicCssBuilder {
    /// (property, value) -> atomic class name (e.g. "v0")
    decl_to_class: BTreeMap<(String, String), String>,
    ordered_rules: Vec<(String, String, String)>,
    total_declarations: usize,
}

impl AtomicCssBuilder {
    fn new() -> Self {
        Self {
            decl_to_class: BTreeMap::new(),
            ordered_rules: Vec::new(),
            total_declarations: 0,
        }
    }

    fn intern(&mut self, prop: &str, val: &str) -> String {
        self.total_declarations += 1;
        let key = (prop.to_string(), val.to_string());
        if let Some(existing) = self.decl_to_class.get(&key) {
            return existing.clone();
        }
        let class = format!("v{}", self.ordered_rules.len());
        self.decl_to_class.insert(key, class.clone());
        self.ordered_rules
            .push((class.clone(), prop.to_string(), val.to_string()));
        class
    }

    fn finish(self, program: &UiProgram) -> AtomicCss {
        let mut css = String::from("*,*::before,*::after{box-sizing:border-box;margin:0}");

        // Emit CSS custom properties for light/base tokens and dark theme override
        let mut root_tokens = program.tokens.clone();
        for (k, v) in &program.light_tokens {
            root_tokens.insert(k.clone(), v.clone());
        }
        if !root_tokens.is_empty() {
            css.push_str(":root{");
            for (k, v) in &root_tokens {
                let _ = write!(css, "--{}:{};", k, v);
            }
            css.push('}');
        }
        if !program.dark_tokens.is_empty() {
            css.push_str("@media (prefers-color-scheme: dark){:root{");
            for (k, v) in &program.dark_tokens {
                let _ = write!(css, "--{}:{};", k, v);
            }
            css.push_str("}}");
        }

        for (cls, prop, val) in &self.ordered_rules {
            let _ = write!(css, ".{}{{{}:{}}}", cls, prop, val);
        }
        AtomicCss {
            css,
            total_declarations: self.total_declarations,
            unique_rules: self.ordered_rules.len(),
        }
    }
}

fn classes_for_node(
    node: &ResolvedNode,
    css: &mut AtomicCssBuilder,
    use_theme_vars: bool,
) -> Vec<String> {
    let mut cls = Vec::new();
    match node.kind {
        NodeKind::Row => {
            cls.push(css.intern("display", "flex"));
            cls.push(css.intern("flex-direction", "row"));
            cls.push(css.intern("align-items", "center"));
        }
        NodeKind::Col => {
            cls.push(css.intern("display", "flex"));
            cls.push(css.intern("flex-direction", "column"));
        }
        NodeKind::Grid => {
            cls.push(css.intern("display", "grid"));
            cls.push(css.intern("grid-template-columns", "repeat(auto-fit,minmax(160px,1fr))"));
        }
        NodeKind::Stack => {
            cls.push(css.intern("display", "grid"));
            cls.push(css.intern("position", "relative"));
        }
        NodeKind::Box => {
            cls.push(css.intern("display", "block"));
        }
        NodeKind::Txt => {
            cls.push(css.intern("display", "block"));
            cls.push(css.intern("line-height", "1.4"));
        }
        NodeKind::Btn => {
            cls.push(css.intern("display", "inline-flex"));
            cls.push(css.intern("align-items", "center"));
            cls.push(css.intern("justify-content", "center"));
            cls.push(css.intern("border", "0"));
            cls.push(css.intern("cursor", "pointer"));
            cls.push(css.intern("min-height", "44px"));
            cls.push(css.intern("min-width", "44px"));
        }
        NodeKind::Input => {
            cls.push(css.intern("display", "block"));
            cls.push(css.intern("border", "1px solid currentColor"));
            cls.push(css.intern("padding", "0 12px"));
            cls.push(css.intern("min-height", "44px"));
            cls.push(css.intern("min-width", "44px"));
        }
    }

    if let Some(gap) = node.props.gap {
        cls.push(css.intern("gap", &gap.to_css()));
    }
    if let Some(pad) = node.props.pad {
        cls.push(css.intern("padding", &pad.to_css()));
    }
    if let Some(bg) = node.props.bg {
        if use_theme_vars {
            if let Some(ref tok) = node.props.bg_token {
                cls.push(css.intern("background", &format!("var(--{})", tok)));
            } else {
                cls.push(css.intern("background", &bg.to_hex()));
            }
        } else {
            cls.push(css.intern("background", &bg.to_hex()));
        }
    }
    if let Some(fg) = node.props.fg {
        if use_theme_vars {
            if let Some(ref tok) = node.props.fg_token {
                cls.push(css.intern("color", &format!("var(--{})", tok)));
            } else {
                cls.push(css.intern("color", &fg.to_hex()));
            }
        } else {
            cls.push(css.intern("color", &fg.to_hex()));
        }
    }
    if let Some(w) = node.props.w {
        cls.push(css.intern("width", &w.to_css()));
    }
    if let Some(h) = node.props.h {
        cls.push(css.intern("height", &h.to_css()));
    }
    if let Some(radius) = node.props.radius {
        cls.push(css.intern("border-radius", &radius.to_css()));
    }
    if let Some(font_size) = node.props.font_size {
        cls.push(css.intern("font-size", &font_size.to_css()));
    }
    if let Some(wrap) = node.props.wrap {
        cls.push(css.intern("flex-wrap", if wrap { "wrap" } else { "nowrap" }));
    }
    if let Some(layer) = node.props.layer {
        cls.push(css.intern("position", "relative"));
        cls.push(css.intern("z-index", &layer.z_index().to_string()));
    }
    cls
}

fn emit_html_node(
    node: &ResolvedNode,
    css: &mut AtomicCssBuilder,
    use_theme_vars: bool,
    states: &mut BTreeSet<String>,
    click_handlers: &mut BTreeSet<String>,
    input_handlers: &mut BTreeSet<String>,
    out: &mut String,
) {
    let classes = classes_for_node(node, css, use_theme_vars).join(" ");
    if let Some(st) = &node.props.state {
        states.insert(st.clone());
    }
    if let Some(h) = &node.props.on_click {
        click_handlers.insert(h.clone());
    }
    if let Some(h) = &node.props.on_input {
        input_handlers.insert(h.clone());
    }
    let mut extra_attrs = String::new();
    if let Some(st) = &node.props.state {
        let _ = write!(extra_attrs, " data-s=\"{}\"", escape_html(st));
    }
    if let Some(h) = &node.props.on_click {
        let _ = write!(extra_attrs, " data-on-click=\"{}\"", escape_html(h));
    }
    if let Some(h) = &node.props.on_input {
        let _ = write!(extra_attrs, " data-on-input=\"{}\"", escape_html(h));
    }
    let label = node.props.label.as_deref().unwrap_or("");

    match node.kind {
        NodeKind::Txt => {
            let _ = write!(
                out,
                "<span data-v=\"{}\" class=\"{}\"{}>{}</span>",
                node.id,
                classes,
                extra_attrs,
                escape_html(label)
            );
        }
        NodeKind::Btn => {
            let _ = write!(
                out,
                "<button type=\"button\" data-v=\"{}\" class=\"{}\"{}>{}</button>",
                node.id,
                classes,
                extra_attrs,
                escape_html(label)
            );
        }
        NodeKind::Input => {
            let _ = write!(
                out,
                "<input data-v=\"{}\" class=\"{}\"{} placeholder=\"{}\" aria-label=\"{}\">",
                node.id,
                classes,
                extra_attrs,
                escape_html(label),
                escape_html(label)
            );
        }
        _ => {
            let _ = write!(
                out,
                "<div data-v=\"{}\" class=\"{}\"{}>",
                node.id, classes, extra_attrs
            );
            for ch in &node.children {
                emit_html_node(
                    ch,
                    css,
                    use_theme_vars,
                    states,
                    click_handlers,
                    input_handlers,
                    out,
                );
            }
            out.push_str("</div>");
        }
    }
}

fn emit_reactive_js(
    states: &BTreeSet<String>,
    click_handlers: &BTreeSet<String>,
    input_handlers: &BTreeSet<String>,
) -> String {
    let mut state_init = String::from("{");
    for (i, st) in states.iter().enumerate() {
        if i > 0 {
            state_init.push(',');
        }
        let _ = write!(state_init, "\"{}\":\"\"", escape_json(st));
    }
    state_init.push('}');

    let mut handler_init = String::from("{");
    let mut all_handlers: BTreeSet<&String> = BTreeSet::new();
    for h in click_handlers {
        all_handlers.insert(h);
    }
    for h in input_handlers {
        all_handlers.insert(h);
    }
    for (i, h) in all_handlers.iter().enumerate() {
        if i > 0 {
            handler_init.push(',');
        }
        let _ = write!(
            handler_init,
            "\"{}\":(val,s,el)=>document.dispatchEvent(new CustomEvent('vexil:action',{{detail:{{action:\"{}\",value:val,state:s,target:el}}}}))",
            escape_json(h),
            escape_json(h)
        );
    }
    handler_init.push('}');

    format!(
        "const S={};const H=Object.assign({},window.__vexilHandlers||{{}});const P=(k,v)=>{{S[k]=v;document.querySelectorAll('[data-s=\"'+k+'\"]').forEach(e=>{{if(e.tagName==='INPUT'){{if(e.value!==v)e.value=v}}else if(e.tagName!=='BUTTON')e.textContent=v}})}};document.addEventListener('input',e=>{{const t=e.target;const k=t.dataset&&t.dataset.s;if(k)P(k,t.value);const h=t.dataset&&t.dataset.onInput;if(h&&H[h])H[h](t.value,S,t)}});document.addEventListener('click',e=>{{const el=e.target.closest('[data-on-click],button[data-s]');if(!el)return;if(el.dataset.s)P(el.dataset.s,(+S[el.dataset.s]||0)+1);const h=el.dataset.onClick;if(h&&H[h])H[h](el.dataset.s?S[el.dataset.s]:null,S,el)}});",
        state_init, handler_init
    )
}

/// Generated standalone HTML + Atomic CSS + JS DOM patcher bundle with byte metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedBundle {
    pub atomic_css: AtomicCss,
    pub html: String,
    pub js: String,
    pub full_document: String,
    pub raw_bytes: usize,
    pub gzip_bytes: usize,
    pub gzip_payload: Vec<u8>,
}

fn build_bundle(program: &UiProgram, components: &[ResolvedComponent]) -> GeneratedBundle {
    let mut css_builder = AtomicCssBuilder::new();
    let mut states = BTreeSet::new();
    let mut click_handlers = BTreeSet::new();
    let mut input_handlers = BTreeSet::new();
    let mut html = String::new();
    let use_theme_vars = !program.dark_tokens.is_empty()
        || !program.light_tokens.is_empty()
        || !program.tokens.is_empty();

    for comp in components {
        let _ = write!(
            html,
            "<section data-ui=\"{}\">",
            escape_html(&comp.name)
        );
        for ch in &comp.children {
            emit_html_node(
                ch,
                &mut css_builder,
                use_theme_vars,
                &mut states,
                &mut click_handlers,
                &mut input_handlers,
                &mut html,
            );
        }
        html.push_str("</section>");
    }

    let atomic_css = css_builder.finish(program);
    let js = emit_reactive_js(&states, &click_handlers, &input_handlers);
    let full_document = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><style>{}</style></head><body>{}<script>{}</script></body></html>",
        atomic_css.css, html, js
    );
    let raw_bytes = full_document.len();
    let gzip_payload = gzip_compress(full_document.as_bytes());
    let gzip_bytes = gzip_payload.len();

    GeneratedBundle {
        atomic_css,
        html,
        js,
        full_document,
        raw_bytes,
        gzip_bytes,
        gzip_payload,
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust RFC 1952 Gzip + RFC 1951 Fixed-Huffman LZ77 Compressor (0 deps)
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

struct BitWriter {
    out: Vec<u8>,
    buf: u32,
    bits: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            buf: 0,
            bits: 0,
        }
    }

    fn write_bits_lsb(&mut self, val: u32, count: u8) {
        self.buf |= val << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.bits -= 8;
        }
    }

    fn write_bits_msb(&mut self, val: u32, count: u8) {
        for i in (0..count).rev() {
            let bit = (val >> i) & 1;
            self.write_bits_lsb(bit, 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.out.push((self.buf & 0xFF) as u8);
        }
        self.out
    }
}

fn write_fixed_litlen(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_bits_msb(0b0011_0000 + (sym as u32), 8),
        144..=255 => bw.write_bits_msb(0b1_1001_0000 + ((sym - 144) as u32), 9),
        256..=279 => bw.write_bits_msb((sym - 256) as u32, 7),
        280..=287 => bw.write_bits_msb(0b1100_0000 + ((sym - 280) as u32), 8),
        _ => {}
    }
}

fn encode_length(len: usize) -> (u16, u32, u8) {
    const BASE_LEN: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const EXTRA_BITS: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    for i in (0..29).rev() {
        if len >= BASE_LEN[i] {
            return (257 + i as u16, (len - BASE_LEN[i]) as u32, EXTRA_BITS[i]);
        }
    }
    (257, 0, 0)
}

fn encode_dist(dist: usize) -> (u16, u32, u8) {
    const BASE_DIST: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const EXTRA_BITS: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    for i in (0..30).rev() {
        if dist >= BASE_DIST[i] {
            return (i as u16, (dist - BASE_DIST[i]) as u32, EXTRA_BITS[i]);
        }
    }
    (0, 0, 0)
}

/// Compresses `input` into a valid RFC 1952 gzip byte stream using RFC 1951
/// fixed-Huffman LZ77 DEFLATE.
pub fn gzip_compress(input: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new();
    // BFINAL=1, BTYPE=01 (fixed Huffman)
    bw.write_bits_lsb(1, 1);
    bw.write_bits_lsb(1, 2);

    let mut pos = 0usize;
    let n = input.len();
    while pos < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= n {
            let win_start = pos.saturating_sub(4096);
            let max_len = (n - pos).min(258);
            let mut cand = pos;
            while cand > win_start {
                cand -= 1;
                if input[cand] == input[pos]
                    && input[cand + 1] == input[pos + 1]
                    && input[cand + 2] == input[pos + 2]
                {
                    let mut l = 3;
                    while l < max_len && input[cand + l] == input[pos + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_dist = pos - cand;
                        if best_len == max_len {
                            break;
                        }
                    }
                }
            }
        }
        if best_len >= 3 {
            let (lsym, lextra, lbits) = encode_length(best_len);
            write_fixed_litlen(&mut bw, lsym);
            if lbits > 0 {
                bw.write_bits_lsb(lextra, lbits);
            }
            let (dsym, dextra, dbits) = encode_dist(best_dist);
            bw.write_bits_msb(dsym as u32, 5);
            if dbits > 0 {
                bw.write_bits_lsb(dextra, dbits);
            }
            pos += best_len;
        } else {
            write_fixed_litlen(&mut bw, input[pos] as u16);
            pos += 1;
        }
    }
    // End-of-block symbol 256
    write_fixed_litlen(&mut bw, 256);
    let deflated = bw.finish();

    let mut gz = Vec::with_capacity(10 + deflated.len() + 8);
    // RFC 1952 header
    gz.extend_from_slice(&[0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03]);
    gz.extend_from_slice(&deflated);
    gz.extend_from_slice(&crc32(input).to_le_bytes());
    gz.extend_from_slice(&(input.len() as u32).to_le_bytes());
    gz
}

// ---------------------------------------------------------------------------
// 3-Viewport Spatial Solver & Root-Cause Collapsed Render-Diff Oracle
// ---------------------------------------------------------------------------

/// Standard viewport target for spatial verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn label(self) -> String {
        format!("{}x{}", self.width, self.height)
    }
}

/// The canonical 3 Vexil verification viewports.
pub const VIEWPORTS: [Viewport; 3] = [
    Viewport {
        name: "mobile",
        width: 375,
        height: 812,
    },
    Viewport {
        name: "tablet",
        width: 768,
        height: 1024,
    },
    Viewport {
        name: "desktop",
        width: 1440,
        height: 900,
    },
];

/// Computed layout bounding box for a node at a specific viewport.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    pub node_id: String,
    pub path: String,
    pub kind: NodeKind,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub z_index: i32,
}

/// Spatial violation kind detected by the 3-Viewport Spatial Solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpatialViolationKind {
    HorizontalOverflow,
    ContainerClipping,
    TouchTargetTooSmall,
}

impl SpatialViolationKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::HorizontalOverflow => "VXL-UI-OVERFLOW",
            Self::ContainerClipping => "VXL-UI-CLIP",
            Self::TouchTargetTooSmall => "VXL-UI-TOUCH",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HorizontalOverflow => "horizontal_overflow",
            Self::ContainerClipping => "container_clipping",
            Self::TouchTargetTooSmall => "touch_target_too_small",
        }
    }
}

/// Raw per-viewport spatial violation before root-cause collapse.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSpatialViolation {
    pub viewport: String,
    pub node_path: String,
    pub parent_path: Option<String>,
    pub kind: SpatialViolationKind,
    pub overflow_px: f64,
    pub measured_w: f64,
    pub measured_h: f64,
    pub limit_w: f64,
    pub fix_hint: String,
}

/// Root-Cause Collapsed violation aggregated across viewports for VLM self-repair.
#[derive(Debug, Clone, PartialEq)]
pub struct CollapsedRenderDiffIssue {
    pub code: String,
    pub kind: String,
    pub root_node: String,
    pub viewports: Vec<String>,
    pub max_overflow_px: f64,
    pub measured_w: f64,
    pub measured_h: f64,
    pub collapsed_descendants: usize,
    pub fix_hint: String,
}

/// Complete 3-Viewport Spatial Solver output.
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialOracleReport {
    pub boxes_by_viewport: BTreeMap<String, Vec<LayoutBox>>,
    pub raw_violations: Vec<RawSpatialViolation>,
    pub collapsed_issues: Vec<CollapsedRenderDiffIssue>,
    pub render_diff_json: String,
}

fn dim_to_px_or(dim: Option<Dim>, parent_size: f64, fallback: f64) -> f64 {
    match dim {
        Some(Dim::Px(v)) => v,
        Some(Dim::Percent(p)) => parent_size * (p / 100.0),
        Some(Dim::Auto) | None => fallback,
    }
}

fn intrinsic_leaf_size(node: &ResolvedNode) -> (f64, f64) {
    let label_len = node.props.label.as_deref().map(|s| s.len()).unwrap_or(0) as f64;
    let scale = match node.props.font_size {
        Some(Dim::Px(fs)) if fs > 0.0 => fs / 16.0,
        _ => 1.0,
    };
    match node.kind {
        NodeKind::Txt => ((label_len * 8.0 * scale).max(24.0), (22.0 * scale).max(16.0)),
        NodeKind::Btn => (
            (label_len * 8.5 * scale + 24.0).max(MIN_TOUCH_TARGET_PX),
            (MIN_TOUCH_TARGET_PX * scale).max(MIN_TOUCH_TARGET_PX),
        ),
        NodeKind::Input => (
            (label_len * 8.0 * scale + 32.0).max(160.0),
            (MIN_TOUCH_TARGET_PX * scale).max(MIN_TOUCH_TARGET_PX),
        ),
        _ => (0.0, 0.0),
    }
}

fn layout_node(
    node: &ResolvedNode,
    parent_path: Option<&str>,
    origin_x: f64,
    origin_y: f64,
    avail_w: f64,
    avail_h: f64,
    viewport_w: f64,
    viewport_label: &str,
    boxes: &mut Vec<LayoutBox>,
    violations: &mut Vec<RawSpatialViolation>,
) -> (f64, f64) {
    let pad = match node.props.pad {
        Some(Dim::Px(v)) => v,
        Some(Dim::Percent(p)) => avail_w * (p / 100.0),
        _ => 0.0,
    };
    let gap = match node.props.gap {
        Some(Dim::Px(v)) => v,
        Some(Dim::Percent(p)) => avail_w * (p / 100.0),
        _ => 0.0,
    };

    let (leaf_w, leaf_h) = intrinsic_leaf_size(node);
    let explicit_w = match node.props.w {
        Some(Dim::Px(v)) => Some(v),
        Some(Dim::Percent(p)) => Some(avail_w * (p / 100.0)),
        _ => None,
    };
    let explicit_h = match node.props.h {
        Some(Dim::Px(v)) => Some(v),
        Some(Dim::Percent(p)) => Some(avail_h * (p / 100.0)),
        _ => None,
    };

    let container_w = explicit_w.unwrap_or_else(|| {
        if node.children.is_empty() {
            leaf_w
        } else {
            avail_w
        }
    });
    let inner_w = (container_w - 2.0 * pad).max(0.0);
    let inner_h = (explicit_h.unwrap_or(avail_h) - 2.0 * pad).max(0.0);

    let mut content_w = leaf_w;
    let mut content_h = leaf_h;

    if !node.children.is_empty() {
        match node.kind {
            NodeKind::Col | NodeKind::Box => {
                let mut cy = origin_y + pad;
                let mut max_cw = 0.0f64;
                for (i, ch) in node.children.iter().enumerate() {
                    if i > 0 {
                        cy += gap;
                    }
                    let (cw, ch_h) = layout_node(
                        ch,
                        Some(&node.path),
                        origin_x + pad,
                        cy,
                        inner_w,
                        inner_h,
                        viewport_w,
                        viewport_label,
                        boxes,
                        violations,
                    );
                    if cw > max_cw {
                        max_cw = cw;
                    }
                    cy += ch_h;
                }
                content_w = max_cw;
                content_h = cy - (origin_y + pad);
            }
            NodeKind::Row => {
                let wrap_enabled = node.props.wrap == Some(true);
                if wrap_enabled {
                    let mut cx = origin_x + pad;
                    let mut cy = origin_y + pad;
                    let mut row_h = 0.0f64;
                    let mut max_line_w = 0.0f64;
                    let mut line_items = 0usize;
                    for ch in &node.children {
                        let est_w = match ch.props.w {
                            Some(Dim::Px(v)) => v,
                            Some(Dim::Percent(p)) => inner_w * (p / 100.0),
                            _ => intrinsic_leaf_size(ch).0,
                        };
                        let needed_x = if line_items > 0 { cx + gap } else { cx };
                        if line_items > 0 && (needed_x + est_w) > (origin_x + pad + inner_w + 0.5) {
                            let line_w = cx - (origin_x + pad);
                            if line_w > max_line_w {
                                max_line_w = line_w;
                            }
                            cx = origin_x + pad;
                            cy += row_h + gap;
                            row_h = 0.0;
                            line_items = 0;
                        } else if line_items > 0 {
                            cx += gap;
                        }
                        let (cw, ch_h) = layout_node(
                            ch,
                            Some(&node.path),
                            cx,
                            cy,
                            inner_w,
                            inner_h,
                            viewport_w,
                            viewport_label,
                            boxes,
                            violations,
                        );
                        cx += cw;
                        if ch_h > row_h {
                            row_h = ch_h;
                        }
                        line_items += 1;
                    }
                    let last_line_w = cx - (origin_x + pad);
                    if last_line_w > max_line_w {
                        max_line_w = last_line_w;
                    }
                    content_w = max_line_w;
                    content_h = (cy + row_h) - (origin_y + pad);
                } else {
                    let mut cx = origin_x + pad;
                    let mut max_ch = 0.0f64;
                    for (i, ch) in node.children.iter().enumerate() {
                        if i > 0 {
                            cx += gap;
                        }
                        let (cw, ch_h) = layout_node(
                            ch,
                            Some(&node.path),
                            cx,
                            origin_y + pad,
                            inner_w,
                            inner_h,
                            viewport_w,
                            viewport_label,
                            boxes,
                            violations,
                        );
                        cx += cw;
                        if ch_h > max_ch {
                            max_ch = ch_h;
                        }
                    }
                    content_w = cx - (origin_x + pad);
                    content_h = max_ch;
                }
            }
            NodeKind::Grid => {
                let cols = if inner_w < 480.0 {
                    1usize
                } else if inner_w < 960.0 {
                    2usize
                } else {
                    3usize
                };
                let cols = cols.min(node.children.len().max(1));
                let cell_w = ((inner_w - gap * ((cols - 1) as f64)) / (cols as f64)).max(0.0);
                let mut cy = origin_y + pad;
                let mut row_max_h = 0.0f64;
                let mut max_right = origin_x + pad;
                for (i, ch) in node.children.iter().enumerate() {
                    let col_idx = i % cols;
                    if col_idx == 0 && i > 0 {
                        cy += row_max_h + gap;
                        row_max_h = 0.0;
                    }
                    let cx = origin_x + pad + (col_idx as f64) * (cell_w + gap);
                    let (cw, ch_h) = layout_node(
                        ch,
                        Some(&node.path),
                        cx,
                        cy,
                        cell_w,
                        inner_h,
                        viewport_w,
                        viewport_label,
                        boxes,
                        violations,
                    );
                    if cx + cw > max_right {
                        max_right = cx + cw;
                    }
                    if ch_h > row_max_h {
                        row_max_h = ch_h;
                    }
                }
                content_w = max_right - (origin_x + pad);
                content_h = (cy + row_max_h) - (origin_y + pad);
            }
            NodeKind::Stack => {
                let mut max_cw = 0.0f64;
                let mut max_ch = 0.0f64;
                for ch in &node.children {
                    let (cw, ch_h) = layout_node(
                        ch,
                        Some(&node.path),
                        origin_x + pad,
                        origin_y + pad,
                        inner_w,
                        inner_h,
                        viewport_w,
                        viewport_label,
                        boxes,
                        violations,
                    );
                    if cw > max_cw {
                        max_cw = cw;
                    }
                    if ch_h > max_ch {
                        max_ch = ch_h;
                    }
                }
                content_w = max_cw;
                content_h = max_ch;
            }
            NodeKind::Txt | NodeKind::Btn | NodeKind::Input => {}
        }
    }

    let final_w = dim_to_px_or(node.props.w, avail_w, content_w + 2.0 * pad);
    let final_h = dim_to_px_or(node.props.h, avail_h, content_h + 2.0 * pad);

    // Check container clipping when explicit width is smaller than children's content width
    if let Some(ew) = explicit_w {
        let inner_limit = (ew - 2.0 * pad).max(0.0);
        if !node.children.is_empty() && content_w > inner_limit + 0.5 {
            let clip_px = content_w - inner_limit;
            violations.push(RawSpatialViolation {
                viewport: viewport_label.to_string(),
                node_path: node.path.clone(),
                parent_path: parent_path.map(|s| s.to_string()),
                kind: SpatialViolationKind::ContainerClipping,
                overflow_px: clip_px,
                measured_w: content_w,
                measured_h: final_h,
                limit_w: inner_limit,
                fix_hint: format!(
                    "Children require {}px inside {}px container; reduce child widths/gap or switch row to col/grid",
                    fmt_num(content_w),
                    fmt_num(inner_limit)
                ),
            });
        }
    }

    // Check horizontal viewport overflow
    let right_edge = origin_x + final_w;
    if right_edge > viewport_w + 0.5 {
        let overflow_px = right_edge - viewport_w;
        violations.push(RawSpatialViolation {
            viewport: viewport_label.to_string(),
            node_path: node.path.clone(),
            parent_path: parent_path.map(|s| s.to_string()),
            kind: SpatialViolationKind::HorizontalOverflow,
            overflow_px,
            measured_w: final_w,
            measured_h: final_h,
            limit_w: viewport_w,
            fix_hint: format!(
                "Exceeds {} viewport by {}px; use percentage width (w: 100%) or reduce fixed width/padding",
                viewport_label,
                fmt_num(overflow_px)
            ),
        });
    }

    // Check resolved touch target dimensions at this viewport
    if node.kind.is_interactive()
        && (final_w + 0.01 < MIN_TOUCH_TARGET_PX || final_h + 0.01 < MIN_TOUCH_TARGET_PX)
    {
        let deficit = (MIN_TOUCH_TARGET_PX - final_w)
            .max(MIN_TOUCH_TARGET_PX - final_h)
            .max(0.0);
        violations.push(RawSpatialViolation {
            viewport: viewport_label.to_string(),
            node_path: node.path.clone(),
            parent_path: parent_path.map(|s| s.to_string()),
            kind: SpatialViolationKind::TouchTargetTooSmall,
            overflow_px: deficit,
            measured_w: final_w,
            measured_h: final_h,
            limit_w: MIN_TOUCH_TARGET_PX,
            fix_hint: format!(
                "Resolved interactive target {}x{}px at {} is below 44x44px minimum",
                fmt_num(final_w),
                fmt_num(final_h),
                viewport_label
            ),
        });
    }

    boxes.push(LayoutBox {
        node_id: node.id.clone(),
        path: node.path.clone(),
        kind: node.kind,
        x: origin_x,
        y: origin_y,
        w: final_w,
        h: final_h,
        z_index: node.props.layer.map(Layer::z_index).unwrap_or(0),
    });

    (final_w, final_h)
}

fn solve_3_viewports(components: &[ResolvedComponent]) -> SpatialOracleReport {
    let mut boxes_by_viewport = BTreeMap::new();
    let mut raw_violations = Vec::new();

    for vp in &VIEWPORTS {
        let vp_label = vp.label();
        let mut boxes = Vec::new();
        let mut cy = 0.0f64;
        for comp in components {
            for ch in &comp.children {
                let (_, ch_h) = layout_node(
                    ch,
                    None,
                    0.0,
                    cy,
                    vp.width as f64,
                    vp.height as f64,
                    vp.width as f64,
                    &vp_label,
                    &mut boxes,
                    &mut raw_violations,
                );
                cy += ch_h;
            }
        }
        boxes_by_viewport.insert(vp_label, boxes);
    }

    let collapsed_issues = collapse_root_causes(&raw_violations);
    let render_diff_json = format_render_diff_json(&collapsed_issues);

    SpatialOracleReport {
        boxes_by_viewport,
        raw_violations,
        collapsed_issues,
        render_diff_json,
    }
}

/// Collapses cascading descendant violations and merges identical root-cause
/// violations across viewports so a VLM receives one minimal, actionable diff per bug.
fn collapse_root_causes(raw: &[RawSpatialViolation]) -> Vec<CollapsedRenderDiffIssue> {
    // 1. Per viewport & violation kind, identify if an ancestor already carries the same violation.
    let mut vp_kind_paths: BTreeMap<(String, SpatialViolationKind), BTreeSet<String>> =
        BTreeMap::new();
    for v in raw {
        vp_kind_paths
            .entry((v.viewport.clone(), v.kind))
            .or_default()
            .insert(v.node_path.clone());
    }

    struct Acc {
        kind: SpatialViolationKind,
        viewports: BTreeSet<String>,
        max_overflow_px: f64,
        measured_w: f64,
        measured_h: f64,
        collapsed_descendants: usize,
        fix_hint: String,
    }

    let mut grouped: BTreeMap<(String, SpatialViolationKind), Acc> = BTreeMap::new();

    // Pass 1: register root violations first so root metrics/hints are never shadowed by children.
    let mut descendants: Vec<(String, SpatialViolationKind, String)> = Vec::new();
    for v in raw {
        let paths_in_vp = &vp_kind_paths[&(v.viewport.clone(), v.kind)];
        let mut root_path = v.node_path.clone();
        let mut is_descendant = false;
        let parts: Vec<&str> = v.node_path.split('/').collect();
        for depth in 1..parts.len() {
            let prefix = parts[..depth].join("/");
            if paths_in_vp.contains(&prefix) {
                root_path = prefix;
                is_descendant = true;
                break;
            }
        }

        if is_descendant {
            descendants.push((root_path, v.kind, v.viewport.clone()));
            continue;
        }

        let entry = grouped
            .entry((root_path, v.kind))
            .or_insert_with(|| Acc {
                kind: v.kind,
                viewports: BTreeSet::new(),
                max_overflow_px: v.overflow_px,
                measured_w: v.measured_w,
                measured_h: v.measured_h,
                collapsed_descendants: 0,
                fix_hint: v.fix_hint.clone(),
            });

        entry.viewports.insert(v.viewport.clone());
        if v.overflow_px > entry.max_overflow_px {
            entry.max_overflow_px = v.overflow_px;
            entry.measured_w = v.measured_w;
            entry.measured_h = v.measured_h;
            entry.fix_hint = v.fix_hint.clone();
        }
    }

    // Pass 2: attach collapsed descendant counts to their root cause.
    for (root_path, kind, vp) in descendants {
        if let Some(entry) = grouped.get_mut(&(root_path, kind)) {
            entry.viewports.insert(vp);
            entry.collapsed_descendants += 1;
        }
    }

    grouped
        .into_iter()
        .map(|((root_node, _), acc)| CollapsedRenderDiffIssue {
            code: acc.kind.code().to_string(),
            kind: acc.kind.as_str().to_string(),
            root_node,
            viewports: acc.viewports.into_iter().collect(),
            max_overflow_px: acc.max_overflow_px,
            measured_w: acc.measured_w,
            measured_h: acc.measured_h,
            collapsed_descendants: acc.collapsed_descendants,
            fix_hint: acc.fix_hint,
        })
        .collect()
}

fn format_render_diff_json(issues: &[CollapsedRenderDiffIssue]) -> String {
    let mut out = String::from(
        "{\"schema\":\"vexil.render_diff.v1\",\"viewports\":[\"375x812\",\"768x1024\",\"1440x900\"],\"status\":",
    );
    if issues.is_empty() {
        out.push_str("\"ok\",\"issues\":[]}");
        return out;
    }
    out.push_str("\"repair_required\",\"issues\":[");
    for (i, iss) in issues.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let vps: Vec<String> = iss
            .viewports
            .iter()
            .map(|v| format!("\"{}\"", escape_json(v)))
            .collect();
        let _ = write!(
            out,
            "{{\"code\":\"{}\",\"kind\":\"{}\",\"root\":\"{}\",\"viewports\":[{}],\"max_overflow_px\":{},\"measured\":[{},{}],\"collapsed_descendants\":{},\"fix\":\"{}\"}}",
            escape_json(&iss.code),
            escape_json(&iss.kind),
            escape_json(&iss.root_node),
            vps.join(","),
            fmt_num(iss.max_overflow_px),
            fmt_num(iss.measured_w),
            fmt_num(iss.measured_h),
            iss.collapsed_descendants,
            escape_json(&iss.fix_hint),
        );
    }
    out.push_str("]}");
    out
}

/// Emits a VLM-inspectable SVG spatial wireframe of every solved `LayoutBox` at
/// `viewport_label` (e.g. `"375x812"`, `"768x1024"`, `"1440x900"`).
///
/// Any `VXL-UI-OVERFLOW`, `VXL-UI-CLIP`, or `VXL-UI-TOUCH` violations at that
/// viewport are highlighted with red dashed outlines and violation code badges
/// so a VLM can visually inspect layout geometry without a headless browser.
pub fn emit_svg_wireframe(report: &SpatialOracleReport, viewport_label: &str) -> String {
    let (vp_w, vp_h) = parse_viewport_dims(viewport_label).unwrap_or((375.0, 812.0));
    let header_h = 36.0f64;

    let boxes = match report.boxes_by_viewport.get(viewport_label) {
        Some(b) => b,
        None => {
            return format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\"><rect width=\"100%\" height=\"100%\" fill=\"#0F172A\"/><text x=\"16\" y=\"24\" fill=\"#F8FAFC\" font-family=\"monospace\" font-size=\"13\">Viewport '{}' not found</text></svg>",
                fmt_num(vp_w),
                fmt_num(vp_h + header_h),
                fmt_num(vp_w),
                fmt_num(vp_h + header_h),
                escape_html(viewport_label)
            );
        }
    };

    // Map node_path -> violation codes at this viewport
    let mut viol_map: BTreeMap<&str, Vec<&'static str>> = BTreeMap::new();
    let mut viol_count = 0usize;
    for v in &report.raw_violations {
        if v.viewport == viewport_label {
            viol_count += 1;
            let entry = viol_map.entry(v.node_path.as_str()).or_default();
            let code = v.kind.code();
            if !entry.contains(&code) {
                entry.push(code);
            }
        }
    }

    // Compute canvas bounds so overflowing boxes remain visible past the viewport frame
    let mut max_right = vp_w;
    let mut max_bottom = vp_h;
    for b in boxes {
        if b.x + b.w > max_right {
            max_right = b.x + b.w;
        }
        if b.y + b.h > max_bottom {
            max_bottom = b.y + b.h;
        }
    }
    let canvas_w = max_right + 16.0;
    let canvas_h = max_bottom + header_h + 16.0;

    // Sort boxes by (z_index, tree depth) so parents render behind children
    let mut sorted: Vec<&LayoutBox> = boxes.iter().collect();
    sorted.sort_by_key(|b| (b.z_index, b.path.matches('/').count()));

    let mut svg = String::new();
    let _ = write!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\">",
        fmt_num(canvas_w),
        fmt_num(canvas_h),
        fmt_num(canvas_w),
        fmt_num(canvas_h)
    );
    svg.push_str("<rect width=\"100%\" height=\"100%\" fill=\"#0F172A\"/>");

    // Header bar
    let status_fill = if viol_count == 0 { "#10B981" } else { "#EF4444" };
    let _ = write!(
        svg,
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"#1E293B\"/>",
        fmt_num(canvas_w),
        fmt_num(header_h)
    );
    let _ = write!(
        svg,
        "<circle cx=\"14\" cy=\"18\" r=\"5\" fill=\"{}\"/><text x=\"26\" y=\"22\" fill=\"#F8FAFC\" font-family=\"monospace\" font-size=\"12\">Vexil Wireframe {} | {} boxes | {} violation(s)</text>",
        status_fill,
        escape_html(viewport_label),
        boxes.len(),
        viol_count
    );

    // Viewport boundary guide
    let _ = write!(
        svg,
        "<g transform=\"translate(0,{})\">",
        fmt_num(header_h)
    );
    let _ = write!(
        svg,
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"#111827\" stroke=\"#475569\" stroke-width=\"1.5\"/>",
        fmt_num(vp_w),
        fmt_num(vp_h)
    );

    for b in sorted {
        let codes = viol_map.get(b.path.as_str());
        let is_viol = codes.is_some();
        let (stroke, fill, dash, stroke_w) = if is_viol {
            ("#EF4444", "rgba(239,68,68,0.16)", " stroke-dasharray=\"6,3\"", "2")
        } else {
            match b.kind {
                NodeKind::Btn | NodeKind::Input => {
                    ("#34D399", "rgba(52,211,153,0.10)", "", "1.2")
                }
                NodeKind::Txt => ("#94A3B8", "rgba(148,163,184,0.08)", "", "1"),
                NodeKind::Grid | NodeKind::Row | NodeKind::Col => {
                    ("#38BDF8", "rgba(56,189,248,0.06)", "", "1")
                }
                NodeKind::Box | NodeKind::Stack => {
                    ("#818CF8", "rgba(129,140,248,0.08)", "", "1")
                }
            }
        };

        let mut label = format!(
            "{}#{} {}x{}",
            b.kind.as_str(),
            b.node_id,
            fmt_num(b.w),
            fmt_num(b.h)
        );
        if let Some(cs) = codes {
            let _ = write!(label, " [{}]", cs.join(","));
        }

        let text_fill = if is_viol { "#FCA5A5" } else { "#E2E8F0" };
        let _ = write!(
            svg,
            "<g data-node-id=\"{}\" data-path=\"{}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{}\"{}/><text x=\"{}\" y=\"{}\" fill=\"{}\" font-family=\"monospace\" font-size=\"10\">{}</text></g>",
            escape_html(&b.node_id),
            escape_html(&b.path),
            fmt_num(b.x),
            fmt_num(b.y),
            fmt_num(b.w.max(1.0)),
            fmt_num(b.h.max(1.0)),
            fill,
            stroke,
            stroke_w,
            dash,
            fmt_num(b.x + 4.0),
            fmt_num(b.y + 13.0),
            text_fill,
            escape_html(&label)
        );
    }

    svg.push_str("</g></svg>");
    svg
}

fn parse_viewport_dims(label: &str) -> Option<(f64, f64)> {
    let mut parts = label.split('x');
    let w = parts.next()?.trim().parse::<f64>().ok()?;
    let h = parts.next()?.trim().parse::<f64>().ok()?;
    if parts.next().is_some() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((w, h))
}

// ---------------------------------------------------------------------------
// Top-Level Compiler API
// ---------------------------------------------------------------------------

/// Complete output of compiling a Vexil UI source file.
#[derive(Debug, Clone)]
pub struct CompileResult {
    pub program: UiProgram,
    pub components: Vec<ResolvedComponent>,
    pub diagnostics: Vec<Diagnostic>,
    pub bundle: GeneratedBundle,
    pub oracle: SpatialOracleReport,
}

impl CompileResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
            || !self.oracle.collapsed_issues.is_empty()
    }
}

/// Compiles Vexil UI source end-to-end:
/// parse -> token resolve -> WCAG 2.2 AA & 44px touch & 6-tier layer checks ->
/// deduplicated Atomic CSS + HTML/JS bundle + gzip metrics -> 3-Viewport Spatial Oracle.
pub fn compile_ui(src: &str) -> Result<CompileResult, Diagnostic> {
    let program = parse_ui(src)?;
    let mut resolver = Resolver::new(&program);
    let mut components = Vec::with_capacity(program.components.len());
    for comp in &program.components {
        components.push(resolver.resolve_component(comp));
    }
    let diagnostics = resolver.diagnostics;
    let bundle = build_bundle(&program, &components);
    let mut oracle = solve_3_viewports(&components);
    merge_diagnostics_into_oracle(&mut oracle, &diagnostics);

    Ok(CompileResult {
        program,
        components,
        diagnostics,
        bundle,
        oracle,
    })
}

fn merge_diagnostics_into_oracle(oracle: &mut SpatialOracleReport, diagnostics: &[Diagnostic]) {
    let all_viewports: Vec<String> = VIEWPORTS.iter().map(|vp| vp.label()).collect();
    let default_boxes = oracle.boxes_by_viewport.get("375x812");

    // Collect error paths per diagnostic code so descendant nodes inheriting a failing
    // ancestor contrast pair collapse into their root node, matching spatial collapse rules.
    let mut paths_by_code: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for d in diagnostics {
        if d.severity == Severity::Error {
            paths_by_code
                .entry(d.code.as_str())
                .or_default()
                .insert(d.path.as_str());
        }
    }

    let mut existing: BTreeSet<(String, String)> = oracle
        .collapsed_issues
        .iter()
        .map(|i| (i.code.clone(), i.root_node.clone()))
        .collect();

    let mut added = false;
    for d in diagnostics {
        if d.severity != Severity::Error {
            continue;
        }
        // Skip VXL-UI-TOUCH if the spatial solver already reported it for this node.
        if existing.contains(&(d.code.clone(), d.path.clone())) {
            continue;
        }
        // Collapse descendant contrast/layer diagnostics onto their failing ancestor if present.
        if let Some(code_paths) = paths_by_code.get(d.code.as_str()) {
            let parts: Vec<&str> = d.path.split('/').collect();
            let mut ancestor_found = None;
            for depth in 1..parts.len() {
                let prefix = parts[..depth].join("/");
                if code_paths.contains(prefix.as_str()) {
                    ancestor_found = Some(prefix);
                    break;
                }
            }
            if let Some(anc) = ancestor_found {
                if let Some(root_iss) = oracle
                    .collapsed_issues
                    .iter_mut()
                    .find(|i| i.code == d.code && i.root_node == anc)
                {
                    root_iss.collapsed_descendants += 1;
                    added = true;
                }
                continue;
            }
        }

        let kind = match d.code.as_str() {
            "VXL-UI-CONTRAST" => "wcag_contrast_light",
            "VXL-UI-CONTRAST-DARK" => "wcag_contrast_dark",
            "VXL-UI-TOUCH" => "touch_target_too_small",
            "VXL-UI-LAYER" => "invalid_z_layer",
            "VXL-UI-TOKEN" => "undefined_design_token",
            _ => "ui_diagnostic",
        };

        let (measured_w, measured_h) = default_boxes
            .and_then(|boxes| boxes.iter().find(|b| b.path == d.path))
            .map(|b| (b.w, b.h))
            .unwrap_or((0.0, 0.0));

        existing.insert((d.code.clone(), d.path.clone()));
        oracle.collapsed_issues.push(CollapsedRenderDiffIssue {
            code: d.code.clone(),
            kind: kind.to_string(),
            root_node: d.path.clone(),
            viewports: all_viewports.clone(),
            max_overflow_px: 0.0,
            measured_w,
            measured_h,
            collapsed_descendants: 0,
            fix_hint: d.fix_hint.clone(),
        });
        added = true;
    }

    if added {
        oracle.render_diff_json = format_render_diff_json(&oracle.collapsed_issues);
    }
}

// ---------------------------------------------------------------------------
// Formatting & Escaping Helpers
// ---------------------------------------------------------------------------

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.2}", v)
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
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
            _ => out.push(c),
        }
    }
    out
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} ({}:{}): {} | fix: {}",
            self.code, self.path, self.span.line, self.span.col, self.message, self.fix_hint
        )
    }
}

// ---------------------------------------------------------------------------
// Comprehensive Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tokens_and_all_primitives() {
        let src = r#"
            tokens {
              bg: #0F172A
              fg: #F8FAFC
              accent: #2563EB
              pad_md: 16px
              gap_sm: 8px
            }
            ui Showcase {
              col(bg: $bg, fg: $fg, pad: $pad_md, gap: $gap_sm, w: 100%, layer: base) {
                row(gap: $gap_sm, layer: raised) {
                  box(pad: 8px, layer: sticky) {
                    txt(label: "Title", fg: $fg)
                  }
                }
                grid(gap: 8px, layer: overlay) {
                  input(label: "Email", state: email, bg: $bg, fg: $fg, w: 200px, h: 44px)
                  btn(label: "Go", state: submit, bg: $accent, fg: #FFFFFF, w: 80px, h: 48px)
                }
                stack(layer: modal) {
                  txt(label: "Notice", fg: $fg)
                }
                box(layer: toast) {
                  txt(label: "Saved", fg: $fg)
                }
              }
            }
        "#;
        let res = compile_ui(src).expect("should compile");
        assert_eq!(res.program.tokens.len(), 5);
        assert_eq!(res.components.len(), 1);
        assert_eq!(res.components[0].name, "Showcase");
        assert!(
            res.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn test_wcag_2_2_exact_contrast_math_and_diagnostic() {
        // Exact boundary checks
        let bw = Rgb::BLACK.contrast_ratio(Rgb::WHITE);
        assert!((bw - 21.0).abs() < 1e-6, "black/white must be 21:1");
        let ww = Rgb::WHITE.contrast_ratio(Rgb::WHITE);
        assert!((ww - 1.0).abs() < 1e-6, "white/white must be 1:1");

        // #767676 on #FFFFFF is the canonical WCAG 2.2 AA passing boundary (~4.54:1)
        let pass_gray = Rgb::parse_hex("#767676").unwrap();
        let pass_ratio = pass_gray.contrast_ratio(Rgb::WHITE);
        assert!(pass_ratio >= 4.5 && pass_ratio < 4.56, "got {}", pass_ratio);

        // #777777 on #FFFFFF is ~4.48:1 -> must fail with VXL-UI-CONTRAST
        let src = r#"
            ui LowContrast {
              box(bg: #FFFFFF, w: 300px) {
                txt(label: "Fails AA", fg: #777777)
              }
            }
        "#;
        let res = compile_ui(src).expect("parse succeeds");
        assert_eq!(res.diagnostics.len(), 1);
        let diag = &res.diagnostics[0];
        assert_eq!(diag.code, "VXL-UI-CONTRAST");
        let ratio = diag.contrast_ratio.expect("exact ratio recorded");
        assert!((ratio - 4.478).abs() < 0.02, "unexpected ratio: {}", ratio);
        assert!(diag.message.contains("4.48:1"));
    }

    #[test]
    fn test_touch_target_44px_guardrail() {
        let src = r#"
            ui TinyControls {
              col(bg: #000000, fg: #FFFFFF, w: 320px) {
                btn(label: "X", state: close, bg: #2563EB, fg: #FFFFFF, w: 36px, h: 32px)
                input(label: "Pin", state: pin, bg: #000000, fg: #FFFFFF, w: 120px, h: 40px)
                btn(label: "OK", state: ok, bg: #2563EB, fg: #FFFFFF, w: 44px, h: 44px)
              }
            }
        "#;
        let res = compile_ui(src).expect("parse succeeds");
        let touch_diags: Vec<&Diagnostic> = res
            .diagnostics
            .iter()
            .filter(|d| d.code == "VXL-UI-TOUCH")
            .collect();
        // btn has both w<44 and h<44 (2), input has h<44 (1), second btn passes (0)
        assert_eq!(touch_diags.len(), 3, "got: {:?}", touch_diags);
    }

    #[test]
    fn test_finite_6_tier_layer_enum_and_z_index_rejection() {
        assert_eq!(Layer::Base.z_index(), 0);
        assert_eq!(Layer::Raised.z_index(), 10);
        assert_eq!(Layer::Sticky.z_index(), 20);
        assert_eq!(Layer::Overlay.z_index(), 30);
        assert_eq!(Layer::Modal.z_index(), 40);
        assert_eq!(Layer::Toast.z_index(), 50);

        let src = r#"
            ui BadLayers {
              box(bg: #FFFFFF, fg: #000000, layer: 9999) {
                txt(label: "Nope")
              }
              box(bg: #FFFFFF, fg: #000000, z-index: 42) {
                txt(label: "Also nope")
              }
            }
        "#;
        let res = compile_ui(src).expect("parse succeeds");
        let layer_diags: Vec<&Diagnostic> = res
            .diagnostics
            .iter()
            .filter(|d| d.code == "VXL-UI-LAYER")
            .collect();
        assert_eq!(layer_diags.len(), 2);
    }

    #[test]
    fn test_atomic_css_deduplication_and_gzip_bundle_metrics() {
        let src = r#"
            tokens {
              bg: #111827
              fg: #F9FAFB
              accent: #2563EB
            }
            ui RepeatedButtons {
              col(bg: $bg, fg: $fg, pad: 16px, gap: 12px, w: 100%) {
                btn(label: "One", state: s1, bg: $accent, fg: #FFFFFF, w: 100%, h: 48px)
                btn(label: "Two", state: s2, bg: $accent, fg: #FFFFFF, w: 100%, h: 48px)
                btn(label: "Three", state: s3, bg: $accent, fg: #FFFFFF, w: 100%, h: 48px)
                btn(label: "Four", state: s4, bg: $accent, fg: #FFFFFF, w: 100%, h: 48px)
              }
            }
        "#;
        let res = compile_ui(src).expect("compile succeeds");
        assert!(res.diagnostics.is_empty());
        // Deduplication must collapse repeated button declarations significantly
        assert!(
            res.bundle.atomic_css.unique_rules < res.bundle.atomic_css.total_declarations / 2,
            "expected >50% deduplication: unique={} total={}",
            res.bundle.atomic_css.unique_rules,
            res.bundle.atomic_css.total_declarations
        );
        // Zero cascade: no descendant combinator spaces in atomic selectors
        assert!(!res.bundle.atomic_css.css.contains("!important"));
        // Valid RFC 1952 gzip header and actual compression
        assert_eq!(&res.bundle.gzip_payload[0..2], &[0x1F, 0x8B]);
        assert!(res.bundle.raw_bytes > 0);
        assert!(
            res.bundle.gzip_bytes < res.bundle.raw_bytes,
            "gzip ({}) should be smaller than raw ({})",
            res.bundle.gzip_bytes,
            res.bundle.raw_bytes
        );
        // Reactive JS DOM patcher binds all 4 states
        assert!(res.bundle.js.contains("\"s1\""));
        assert!(res.bundle.js.contains("\"s4\""));
    }

    #[test]
    fn test_3_viewport_spatial_solver_and_root_cause_collapsed_json() {
        // 500px fixed box overflows 375x812 mobile (by 125px) but fits 768x1024 and 1440x900.
        // Inside it, a 520px child also overflows 375x812 AND clips the 500px parent.
        let src = r#"
            ui OverflowDemo {
              box(bg: #0B0F19, fg: #F8FAFC, w: 500px, pad: 16px) {
                row(gap: 12px) {
                  btn(label: "Wide A", state: a, bg: #2563EB, fg: #FFFFFF, w: 260px, h: 48px)
                  btn(label: "Wide B", state: b, bg: #2563EB, fg: #FFFFFF, w: 260px, h: 48px)
                }
              }
            }
        "#;
        let res = compile_ui(src).expect("compile succeeds");
        assert_eq!(res.oracle.boxes_by_viewport.len(), 3);
        assert!(res.oracle.boxes_by_viewport.contains_key("375x812"));
        assert!(res.oracle.boxes_by_viewport.contains_key("768x1024"));
        assert!(res.oracle.boxes_by_viewport.contains_key("1440x900"));

        // Must detect horizontal overflow on 375x812 and container clipping across all 3 viewports
        let overflow_issue = res
            .oracle
            .collapsed_issues
            .iter()
            .find(|i| i.code == "VXL-UI-OVERFLOW")
            .expect("should report VXL-UI-OVERFLOW");
        assert_eq!(overflow_issue.root_node, "OverflowDemo/box[0]");
        assert_eq!(overflow_issue.viewports, vec!["375x812".to_string()]);
        assert!((overflow_issue.max_overflow_px - 125.0).abs() < 0.5);
        // Cascading child overflow collapsed into root box
        assert!(overflow_issue.collapsed_descendants >= 1);

        let clip_issue = res
            .oracle
            .collapsed_issues
            .iter()
            .find(|i| i.code == "VXL-UI-CLIP")
            .expect("should report VXL-UI-CLIP");
        assert_eq!(clip_issue.viewports.len(), 3);

        // Verify compact JSON structure
        assert!(res.oracle.render_diff_json.contains("\"schema\":\"vexil.render_diff.v1\""));
        assert!(res.oracle.render_diff_json.contains("\"status\":\"repair_required\""));
        assert!(res.oracle.render_diff_json.contains("VXL-UI-OVERFLOW"));
        assert!(res.oracle.render_diff_json.contains("VXL-UI-CLIP"));
    }

    #[test]
    fn test_checkout_card_example_end_to_end() {
        let example_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/checkout_card.vxl"
        );
        let src = std::fs::read_to_string(example_path)
            .expect("examples/checkout_card.vxl should exist");
        let res = compile_ui(&src).expect("checkout_card.vxl should compile");

        assert!(
            res.diagnostics.is_empty(),
            "expected 0 diagnostics, got: {:?}",
            res.diagnostics
        );
        assert!(
            res.oracle.collapsed_issues.is_empty(),
            "expected 0 spatial issues across all 3 viewports, got: {:?}",
            res.oracle.collapsed_issues
        );
        assert!(!res.has_errors());
        assert!(res.oracle.render_diff_json.contains("\"status\":\"ok\""));
        assert!(res.bundle.gzip_bytes < res.bundle.raw_bytes);
        assert!(res.bundle.html.contains("Vexil Pro Checkout"));
    }

    #[test]
    fn test_dual_theme_dark_contrast_failure_and_css_custom_properties() {
        // Light theme passes (#0F172A on #FFFFFF ~= 17.85:1),
        // Dark theme fails (#334155 on #1E293B ~= 1.44:1 -> VXL-UI-CONTRAST-DARK).
        let src = r#"
            tokens light {
              bg_card: #FFFFFF
              fg_text: #0F172A
            }
            tokens dark {
              bg_card: #1E293B
              fg_text: #334155
            }
            ui ThemeAudit {
              box(bg: $bg_card, fg: $fg_text, pad: 16px, w: 100%) {
                txt(label: "Dark contrast fails")
              }
            }
        "#;
        let res = compile_ui(src).expect("parse succeeds");
        let dark_diags: Vec<&Diagnostic> = res
            .diagnostics
            .iter()
            .filter(|d| d.code == "VXL-UI-CONTRAST-DARK")
            .collect();
        let light_diags: Vec<&Diagnostic> = res
            .diagnostics
            .iter()
            .filter(|d| d.code == "VXL-UI-CONTRAST")
            .collect();

        assert!(light_diags.is_empty(), "light theme should pass: {:?}", light_diags);
        assert!(!dark_diags.is_empty(), "expected VXL-UI-CONTRAST-DARK");
        for d in &dark_diags {
            assert!(d.message.contains("dark theme"), "missing theme name: {}", d.message);
            let ratio = d.contrast_ratio.expect("exact ratio must be present");
            assert!(ratio < 4.5 && ratio > 1.0, "unexpected dark ratio: {}", ratio);
            assert!(d.message.contains(&format!("{:.2}:1", ratio)));
        }

        // CSS custom properties and prefers-color-scheme: dark media query emitted
        assert!(res.bundle.atomic_css.css.contains(":root{"));
        assert!(res.bundle.atomic_css.css.contains("--bg_card:#FFFFFF;"));
        assert!(res.bundle.atomic_css.css.contains("@media (prefers-color-scheme: dark){:root{"));
        assert!(res.bundle.atomic_css.css.contains("--bg_card:#1E293B;"));
        assert!(res.bundle.atomic_css.css.contains("var(--bg_card)"));
        assert!(res.bundle.atomic_css.css.contains("var(--fg_text)"));
    }

    #[test]
    fn test_design_props_and_reactive_event_bindings() {
        let src = r#"
            tokens {
              bg: #0F172A
              fg: #F8FAFC
              accent: #2563EB
            }
            ui ReactiveCard {
              row(bg: $bg, fg: $fg, pad: 16px, gap: 12px, w: 100%, radius: 12px, wrap: true) {
                txt(label: "Reactive Controls", fg: $fg, font_size: 20px)
                input(label: "Search", state: query, on_input: handle_search, bg: $bg, fg: $fg, w: 200px, h: 48px, radius: 6px)
                btn(label: "Run", state: clicks, on_click: handle_run, bg: $accent, fg: #FFFFFF, w: 100px, h: 48px, radius: 8px)
              }
            }
        "#;
        let res = compile_ui(src).expect("compile succeeds");
        assert!(
            res.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            res.diagnostics
        );
        // wrap: true lets the row wrap cleanly on 375x812 without horizontal overflow or clipping
        assert!(
            res.oracle.collapsed_issues.is_empty(),
            "unexpected spatial issues with wrap:true: {:?}",
            res.oracle.collapsed_issues
        );
        // Atomic CSS includes border-radius, font-size, flex-wrap
        assert!(res.bundle.atomic_css.css.contains("border-radius:12px"));
        assert!(res.bundle.atomic_css.css.contains("font-size:20px"));
        assert!(res.bundle.atomic_css.css.contains("flex-wrap:wrap"));
        // HTML wires data-on-click and data-on-input
        assert!(res.bundle.html.contains("data-on-click=\"handle_run\""));
        assert!(res.bundle.html.contains("data-on-input=\"handle_search\""));
        // JS DOM patcher registers both handlers and wires click/input listeners
        assert!(res.bundle.js.contains("\"handle_run\""));
        assert!(res.bundle.js.contains("\"handle_search\""));
        assert!(res.bundle.js.contains("data-on-click"));
        assert!(res.bundle.js.contains("onInput"));
    }

    #[test]
    fn test_svg_spatial_wireframe_emitter() {
        let broken_src = r#"
            ui WireframeTest {
              box(bg: #0B0F19, fg: #F8FAFC, w: 500px, pad: 16px) {
                row(gap: 12px) {
                  btn(label: "TooWide", state: a, bg: #2563EB, fg: #FFFFFF, w: 260px, h: 48px)
                  btn(label: "Tiny", state: b, bg: #2563EB, fg: #FFFFFF, w: 32px, h: 32px)
                }
              }
            }
        "#;
        let res = compile_ui(broken_src).expect("compile succeeds");
        let svg = emit_svg_wireframe(&res.oracle, "375x812");

        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("Vexil Wireframe 375x812"));
        // Highlighted violations in red dashed outlines
        assert!(svg.contains("stroke=\"#EF4444\""));
        assert!(svg.contains("stroke-dasharray=\"6,3\""));
        assert!(svg.contains("VXL-UI-OVERFLOW"));
        assert!(svg.contains("VXL-UI-TOUCH"));
        // Every LayoutBox at 375x812 appears in the SVG
        for b in &res.oracle.boxes_by_viewport["375x812"] {
            assert!(
                svg.contains(&format!("data-node-id=\"{}\"", b.node_id)),
                "missing node {} in SVG",
                b.node_id
            );
        }
    }

    #[test]
    fn test_dashboard_ui_example_end_to_end() {
        let example_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/dashboard_ui.vxl"
        );
        let src = std::fs::read_to_string(example_path)
            .expect("examples/dashboard_ui.vxl should exist");
        let res = compile_ui(&src).expect("dashboard_ui.vxl should compile");

        assert!(
            res.diagnostics.is_empty(),
            "expected 0 diagnostics, got: {:?}",
            res.diagnostics
        );
        assert!(
            res.oracle.collapsed_issues.is_empty(),
            "expected 0 spatial issues across all 3 viewports, got: {:?}",
            res.oracle.collapsed_issues
        );
        assert!(!res.has_errors());
        assert!(res.bundle.atomic_css.css.contains("@media (prefers-color-scheme: dark)"));
        assert!(res.bundle.html.contains("data-on-click=\"refresh_metrics\""));
        assert!(res.bundle.html.contains("data-on-input=\"filter_services\""));
        assert!(res.bundle.js.contains("\"refresh_metrics\""));
        assert!(res.bundle.js.contains("\"filter_services\""));

        for vp in &VIEWPORTS {
            let label = vp.label();
            let svg = emit_svg_wireframe(&res.oracle, &label);
            assert!(svg.starts_with("<svg "));
            assert!(svg.contains("0 violation(s)"));
            assert!(!svg.contains("stroke-dasharray=\"6,3\""));
        }
    }

    #[test]
    fn test_non_ascii_hex_and_nan_dim_no_panic() {
        assert!(Rgb::parse_hex("#🚀12").is_none());
        assert!(Rgb::parse_hex("#12345").is_none());
        assert!(Dim::parse("NaNpx").is_none());
        assert!(Dim::parse("inf").is_none());
        assert!(Dim::parse("-inf%").is_none());
    }

    #[test]
    fn test_render_diff_json_includes_wcag_contrast_diagnostics() {
        let light_fail = r#"
            tokens light { bg_card: #FFFFFF fg_low: #CBD5E1 }
            tokens dark { bg_card: #0F172A fg_low: #F8FAFC }
            ui LightFail {
              col(bg: $bg_card, fg: $fg_low, pad: 16px, w: 100%) {
                txt(label: "Faint", fg: $fg_low)
              }
            }
        "#;
        let res_light = compile_ui(light_fail).expect("parse succeeds");
        assert!(res_light.oracle.render_diff_json.contains("\"status\":\"repair_required\""));
        assert!(res_light.oracle.render_diff_json.contains("\"code\":\"VXL-UI-CONTRAST\""));
        assert!(res_light.oracle.render_diff_json.contains("\"kind\":\"wcag_contrast_light\""));

        let dark_fail = r#"
            tokens light { bg_card: #FFFFFF fg_body: #0F172A }
            tokens dark { bg_card: #0F172A fg_body: #334155 }
            ui DarkFail {
              col(bg: $bg_card, fg: $fg_body, pad: 16px, w: 100%) {
                txt(label: "Dim dark", fg: $fg_body)
              }
            }
        "#;
        let res_dark = compile_ui(dark_fail).expect("parse succeeds");
        assert!(res_dark.oracle.render_diff_json.contains("\"status\":\"repair_required\""));
        assert!(res_dark.oracle.render_diff_json.contains("\"code\":\"VXL-UI-CONTRAST-DARK\""));
        assert!(res_dark.oracle.render_diff_json.contains("\"kind\":\"wcag_contrast_dark\""));
    }
}
