//! Vexil Lexer — Certified 1-token BPE lexicon with exact byte/line/column spans.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

impl Span {
    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            line: self.line.min(other.line),
            col: if self.start <= other.start { self.col } else { other.col },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords (all verified 1-token in o200k_base & cl100k_base)
    Mod,
    Use,
    Type,
    Enum,
    Fn,
    Let,
    Mut,
    Own,
    Ref,
    If,
    Else,
    While,
    For,
    In,
    Match,
    Guard,
    Return,
    Fail,
    Pre,
    Post,
    Test,
    Ui,
    Tokens,
    New,
    True,
    False,
    And,
    Or,
    Not,

    // Primitive 1-token type keywords
    TyInt,
    TyUint,
    TyFloat,
    TyBool,
    TyStr,
    TyVoid,

    // Literals & Identifiers
    Ident(String),
    IntLit(i64),
    FloatLit(f64),
    StrLit(String),

    // Punctuation & Operators
    LParen,      // (
    RParen,      // )
    LBrace,      // {
    RBrace,      // }
    LBracket,    // [
    RBracket,    // ]
    Comma,       // ,
    Colon,       // :
    ColonColon,  // ::
    Semi,        // ;
    Dot,         // .
    Arrow,       // ->
    FatArrow,    // =>
    At,          // @
    Bang,        // !
    Question,    // ?
    Eq,          // =
    EqEq,        // ==
    BangEq,      // !=
    Lt,          // <
    LtEq,        // <=
    Gt,          // >
    GtEq,        // >=
    Plus,        // +
    Minus,       // -
    Star,        // *
    Slash,       // /
    Percent,     // %
    Pipe,        // |
    Amp,         // &

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

pub fn tokenize(src: &str) -> (Vec<Token>, Vec<LexError>) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();
    let mut errors = Vec::new();

    while i < len {
        let b = bytes[i];
        // Whitespace
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            col += 1;
            continue;
        }
        if b == b'\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }
        // Line comment //
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
                col += 1;
            }
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let start_line = line;
            let start_col = col;
            i += 2;
            col += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if !closed {
                errors.push(LexError {
                    message: "unterminated block comment".to_string(),
                    span: Span { start, end: i, line: start_line, col: start_col },
                });
            }
            continue;
        }

        let start = i;
        let start_line = line;
        let start_col = col;

        // String literal
        if b == b'"' {
            i += 1;
            col += 1;
            let mut out = String::new();
            let mut terminated = false;
            while i < len {
                let c = bytes[i];
                if c == b'"' {
                    i += 1;
                    col += 1;
                    terminated = true;
                    break;
                }
                if c == b'\\' && i + 1 < len {
                    i += 1;
                    col += 1;
                    match bytes[i] {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        other => out.push(other as char),
                    }
                    i += 1;
                    col += 1;
                } else {
                    if c == b'\n' {
                        line += 1;
                        col = 1;
                    } else {
                        col += 1;
                    }
                    out.push(c as char);
                    i += 1;
                }
            }
            let span = Span { start, end: i, line: start_line, col: start_col };
            if !terminated {
                errors.push(LexError { message: "unterminated string literal".to_string(), span });
            } else {
                tokens.push(Token { kind: TokenKind::StrLit(out), span });
            }
            continue;
        }

        // Number literal
        if b.is_ascii_digit() {
            let mut is_float = false;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                col += 1;
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                    col += 1;
                }
            }
            let raw: String = src[start..i].chars().filter(|&c| c != '_').collect();
            let span = Span { start, end: i, line: start_line, col: start_col };
            if is_float {
                match raw.parse::<f64>() {
                    Ok(v) => tokens.push(Token { kind: TokenKind::FloatLit(v), span }),
                    Err(_) => errors.push(LexError { message: format!("invalid float literal `{}`", raw), span }),
                }
            } else {
                match raw.parse::<i64>() {
                    Ok(v) => tokens.push(Token { kind: TokenKind::IntLit(v), span }),
                    Err(_) => errors.push(LexError { message: format!("invalid int literal `{}`", raw), span }),
                }
            }
            continue;
        }

        // Identifier or Keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let word = &src[start..i];
            let kind = match word {
                "mod" => TokenKind::Mod,
                "use" => TokenKind::Use,
                "type" => TokenKind::Type,
                "enum" => TokenKind::Enum,
                "fn" => TokenKind::Fn,
                "let" => TokenKind::Let,
                "mut" => TokenKind::Mut,
                "own" => TokenKind::Own,
                "ref" => TokenKind::Ref,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "while" => TokenKind::While,
                "for" => TokenKind::For,
                "in" => TokenKind::In,
                "match" => TokenKind::Match,
                "guard" => TokenKind::Guard,
                "return" => TokenKind::Return,
                "fail" => TokenKind::Fail,
                "pre" => TokenKind::Pre,
                "post" => TokenKind::Post,
                "test" => TokenKind::Test,
                "ui" => TokenKind::Ui,
                "tokens" => TokenKind::Tokens,
                "new" => TokenKind::New,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                "and" => TokenKind::And,
                "or" => TokenKind::Or,
                "not" => TokenKind::Not,
                "int" => TokenKind::TyInt,
                "uint" => TokenKind::TyUint,
                "float" => TokenKind::TyFloat,
                "bool" => TokenKind::TyBool,
                "str" => TokenKind::TyStr,
                "void" => TokenKind::TyVoid,
                _ => TokenKind::Ident(word.to_string()),
            };
            tokens.push(Token {
                kind,
                span: Span { start, end: i, line: start_line, col: start_col },
            });
            continue;
        }

        // Two-char operators
        let next = if i + 1 < len { Some(bytes[i + 1]) } else { None };
        let two = match (b, next) {
            (b'-', Some(b'>')) => Some(TokenKind::Arrow),
            (b'=', Some(b'>')) => Some(TokenKind::FatArrow),
            (b'=', Some(b'=')) => Some(TokenKind::EqEq),
            (b'!', Some(b'=')) => Some(TokenKind::BangEq),
            (b'<', Some(b'=')) => Some(TokenKind::LtEq),
            (b'>', Some(b'=')) => Some(TokenKind::GtEq),
            (b':', Some(b':')) => Some(TokenKind::ColonColon),
            (b'&', Some(b'&')) => Some(TokenKind::And),
            (b'|', Some(b'|')) => Some(TokenKind::Or),
            _ => None,
        };
        if let Some(kind) = two {
            i += 2;
            col += 2;
            tokens.push(Token {
                kind,
                span: Span { start, end: i, line: start_line, col: start_col },
            });
            continue;
        }

        // Single-char operators
        let one = match b {
            b'(' => Some(TokenKind::LParen),
            b')' => Some(TokenKind::RParen),
            b'{' => Some(TokenKind::LBrace),
            b'}' => Some(TokenKind::RBrace),
            b'[' => Some(TokenKind::LBracket),
            b']' => Some(TokenKind::RBracket),
            b',' => Some(TokenKind::Comma),
            b':' => Some(TokenKind::Colon),
            b';' => Some(TokenKind::Semi),
            b'.' => Some(TokenKind::Dot),
            b'@' => Some(TokenKind::At),
            b'!' => Some(TokenKind::Bang),
            b'?' => Some(TokenKind::Question),
            b'=' => Some(TokenKind::Eq),
            b'<' => Some(TokenKind::Lt),
            b'>' => Some(TokenKind::Gt),
            b'+' => Some(TokenKind::Plus),
            b'-' => Some(TokenKind::Minus),
            b'*' => Some(TokenKind::Star),
            b'/' => Some(TokenKind::Slash),
            b'%' => Some(TokenKind::Percent),
            b'|' => Some(TokenKind::Pipe),
            b'&' => Some(TokenKind::Amp),
            _ => None,
        };
        if let Some(kind) = one {
            i += 1;
            col += 1;
            tokens.push(Token {
                kind,
                span: Span { start, end: i, line: start_line, col: start_col },
            });
        } else {
            i += 1;
            col += 1;
            errors.push(LexError {
                message: format!("unexpected character `{}`", b as char),
                span: Span { start, end: i, line: start_line, col: start_col },
            });
        }
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span { start: len, end: len, line, col },
    });
    (tokens, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lex_basic_fn() {
        let src = "fn add(a: int, b: int) @[pure] -> int { return a + b; }";
        let (toks, errs) = tokenize(src);
        assert!(errs.is_empty());
        assert_eq!(toks[0].kind, TokenKind::Fn);
        assert_eq!(toks[1].kind, TokenKind::Ident("add".into()));
        assert_eq!(toks.last().unwrap().kind, TokenKind::Eof);
    }

    #[test]
    fn lex_v03_question_option_result_map() {
        let src = "fn f(m: Map[int, int]) -> Result[Option[int], str] { let x = map_get(m, 1)?; return Ok(Some(x)); }";
        let (toks, errs) = tokenize(src);
        assert!(errs.is_empty(), "lex errors: {:?}", errs);
        assert!(toks.iter().any(|t| t.kind == TokenKind::Question));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Ident("Option".into())));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Ident("Result".into())));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Ident("Map".into())));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Ident("Some".into())));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Ident("Ok".into())));
    }
}
