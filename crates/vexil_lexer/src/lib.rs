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
        let (line, col) = if self.start <= other.start {
            (self.line, self.col)
        } else {
            (other.line, other.col)
        };
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            line,
            col,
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
    Impl,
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
    Break,
    Continue,
    Match,
    Guard,
    Return,
    Fail,
    Pre,
    Post,
    Test,
    Unit,
    Law,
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
    /// Exact magnitude `9223372036854775808` (`|i64::MIN|`), valid only when immediately negated.
    IntMinLit,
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
    DotDot,      // ..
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
    Caret,      // ^
    Shl,        // <<
    Shr,        // >>
    Tilde,      // ~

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
            while i < len {
                let ch = src[i..].chars().next().unwrap();
                if ch == '\n' {
                    break;
                }
                i += ch.len_utf8();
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
            while i < len {
                if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                let ch = src[i..].chars().next().unwrap();
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += ch.len_utf8();
            }
            if !closed {
                errors.push(LexError {
                    message: "unterminated block comment".to_string(),
                    span: Span { start, end: len, line: start_line, col: start_col },
                });
            }
            continue;
        }

        let start = i;
        let start_line = line;
        let start_col = col;

        // String literal (full UTF-8 safe decoding + strict escape validation)
        if b == b'"' {
            i += 1;
            col += 1;
            let mut out = String::new();
            let mut terminated = false;
            while i < len {
                let ch = src[i..].chars().next().unwrap();
                if ch == '"' {
                    i += 1;
                    col += 1;
                    terminated = true;
                    break;
                }
                if ch == '\\' {
                    let esc_start = i;
                    let esc_line = line;
                    let esc_col = col;
                    i += 1;
                    col += 1;
                    if i < len {
                        let esc = src[i..].chars().next().unwrap();
                        let esc_len = esc.len_utf8();
                        match esc {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'r' => out.push('\r'),
                            '"' => out.push('"'),
                            '\\' => out.push('\\'),
                            '0' => out.push('\0'),
                            '\'' => out.push('\''),
                            other => {
                                errors.push(LexError {
                                    message: format!("invalid escape sequence `\\{}`", other),
                                    span: Span {
                                        start: esc_start,
                                        end: i + esc_len,
                                        line: esc_line,
                                        col: esc_col,
                                    },
                                });
                                out.push(other);
                            }
                        }
                        i += esc_len;
                        if esc == '\n' {
                            line += 1;
                            col = 1;
                        } else {
                            col += 1;
                        }
                    } else {
                        break;
                    }
                } else {
                    if ch == '\n' {
                        line += 1;
                        col = 1;
                    } else {
                        col += 1;
                    }
                    out.push(ch);
                    i += ch.len_utf8();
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

        // Number literal (int, i64::MIN magnitude, float, scientific notation)
        if b.is_ascii_digit() {
            let mut is_float = false;
            let mut bad_exp = false;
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
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                is_float = true;
                i += 1;
                col += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                    col += 1;
                }
                let mut exp_digits = 0usize;
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    if bytes[i].is_ascii_digit() {
                        exp_digits += 1;
                    }
                    i += 1;
                    col += 1;
                }
                if exp_digits == 0 {
                    bad_exp = true;
                }
            }
            let raw: String = src[start..i].chars().filter(|&c| c != '_').collect();
            let span = Span { start, end: i, line: start_line, col: start_col };
            if is_float {
                if bad_exp {
                    errors.push(LexError {
                        message: format!("invalid float literal `{}`: missing exponent digits", raw),
                        span,
                    });
                    tokens.push(Token { kind: TokenKind::FloatLit(0.0), span });
                } else {
                    match raw.parse::<f64>() {
                        Ok(v) if v.is_finite() => {
                            tokens.push(Token { kind: TokenKind::FloatLit(v), span });
                        }
                        Ok(_) => {
                            errors.push(LexError {
                                message: format!("float literal `{}` overflows f64", raw),
                                span,
                            });
                            tokens.push(Token { kind: TokenKind::FloatLit(0.0), span });
                        }
                        Err(_) => {
                            errors.push(LexError {
                                message: format!("invalid float literal `{}`", raw),
                                span,
                            });
                            tokens.push(Token { kind: TokenKind::FloatLit(0.0), span });
                        }
                    }
                }
            } else {
                match raw.parse::<i64>() {
                    Ok(v) => tokens.push(Token { kind: TokenKind::IntLit(v), span }),
                    Err(_) => {
                        if raw == "9223372036854775808" {
                            tokens.push(Token { kind: TokenKind::IntMinLit, span });
                        } else {
                            errors.push(LexError {
                                message: format!("integer literal `{}` overflows i64", raw),
                                span,
                            });
                            tokens.push(Token { kind: TokenKind::IntLit(0), span });
                        }
                    }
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
                "impl" => TokenKind::Impl,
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
                "break" => TokenKind::Break,
                "continue" => TokenKind::Continue,
                "match" => TokenKind::Match,
                "guard" => TokenKind::Guard,
                "return" => TokenKind::Return,
                "fail" => TokenKind::Fail,
                "pre" => TokenKind::Pre,
                "post" => TokenKind::Post,
                "test" => TokenKind::Test,
                "unit" => TokenKind::Unit,
                "law" => TokenKind::Law,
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
            (b'<', Some(b'<')) => Some(TokenKind::Shl),
            (b'>', Some(b'>')) => Some(TokenKind::Shr),
            (b':', Some(b':')) => Some(TokenKind::ColonColon),
            (b'.', Some(b'.')) => Some(TokenKind::DotDot),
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
            b'^' => Some(TokenKind::Caret),
            b'~' => Some(TokenKind::Tilde),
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
            let ch = src[i..].chars().next().unwrap();
            i += ch.len_utf8();
            col += 1;
            errors.push(LexError {
                message: format!("unexpected character `{}`", ch),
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

    #[test]
    fn lex_utf8_strings_preserve_multibyte_and_emoji() {
        let src = "\"héllo 🚀 日本語\" x";
        let (toks, errs) = tokenize(src);
        assert!(errs.is_empty(), "unexpected lex errors: {:?}", errs);
        assert_eq!(toks[0].kind, TokenKind::StrLit("héllo 🚀 日本語".into()));
        assert_eq!(toks[1].kind, TokenKind::Ident("x".into()));
        // '"' + 11 unicode chars + '"' + ' ' = 14 chars -> col 15
        assert_eq!(toks[1].span.col, 15);
    }

    #[test]
    fn lex_utf8_unexpected_char_emits_single_char_boundary_error() {
        let src = "let x = 🚀;";
        let (toks, errs) = tokenize(src);
        assert_eq!(errs.len(), 1, "expected 1 error for emoji, got: {:?}", errs);
        assert!(errs[0].message.contains('🚀'));
        // Span must be valid UTF-8 char boundaries
        assert_eq!(&src[errs[0].span.start..errs[0].span.end], "🚀");
        assert!(toks.iter().any(|t| t.kind == TokenKind::Semi));
    }

    #[test]
    fn lex_unterminated_block_comment_consumes_to_eof() {
        for src in &["/* abc", "/* *", "/* \"", "/* héllo 🚀"] {
            let (toks, errs) = tokenize(src);
            assert_eq!(errs.len(), 1, "src={:?}, errs={:?}", src, errs);
            assert_eq!(errs[0].message, "unterminated block comment");
            assert_eq!(errs[0].span.end, src.len());
            assert_eq!(toks.len(), 1, "leaked tokens on {:?}: {:?}", src, toks);
            assert_eq!(toks[0].kind, TokenKind::Eof);
        }
    }

    #[test]
    fn lex_escape_sequences_valid_and_invalid() {
        let (toks, errs) = tokenize("\"a\\nb\\tc\\r\\\"\\\\\\0\\'\"");
        assert!(errs.is_empty(), "errs: {:?}", errs);
        assert_eq!(toks[0].kind, TokenKind::StrLit("a\nb\tc\r\"\\\0'".into()));

        let (toks2, errs2) = tokenize("\"bad\\qand\\é\"");
        assert_eq!(errs2.len(), 2, "errs: {:?}", errs2);
        assert!(errs2[0].message.contains("\\q"));
        assert!(errs2[1].message.contains("\\é"));
        assert!(matches!(toks2[0].kind, TokenKind::StrLit(_)));
    }

    #[test]
    fn lex_escaped_newline_updates_line_and_col() {
        let src = "\"a\\\nb\" x";
        let (toks, errs) = tokenize(src);
        assert_eq!(errs.len(), 1);
        assert_eq!(toks[1].kind, TokenKind::Ident("x".into()));
        assert_eq!(toks[1].span.line, 2);
        assert_eq!(toks[1].span.col, 4);
    }

    #[test]
    fn lex_i64_max_min_magnitude_and_overflow() {
        let (toks, errs) = tokenize("9223372036854775807 -9223372036854775808 99999999999999999999999");
        assert_eq!(errs.len(), 1, "expected 1 overflow error, got: {:?}", errs);
        assert!(errs[0].message.contains("overflows i64"));
        assert_eq!(toks[0].kind, TokenKind::IntLit(i64::MAX));
        assert_eq!(toks[1].kind, TokenKind::Minus);
        assert_eq!(toks[2].kind, TokenKind::IntMinLit);
        assert_eq!(toks[3].kind, TokenKind::IntLit(0)); // recovery token
    }

    #[test]
    fn lex_float_scientific_notation_and_overflow() {
        let (toks, errs) = tokenize("1e5 1.5e-3 2.5E+2 1e400 1e");
        assert_eq!(errs.len(), 2, "errs: {:?}", errs);
        assert!(errs[0].message.contains("overflows f64"));
        assert!(errs[1].message.contains("missing exponent digits"));
        assert_eq!(toks[0].kind, TokenKind::FloatLit(1e5));
        assert_eq!(toks[1].kind, TokenKind::FloatLit(1.5e-3));
        assert_eq!(toks[2].kind, TokenKind::FloatLit(250.0));
        assert_eq!(toks[3].kind, TokenKind::FloatLit(0.0));
        assert_eq!(toks[4].kind, TokenKind::FloatLit(0.0));
    }

    #[test]
    fn lex_empty_whitespace_and_unterminated_backslash_str() {
        let (toks, errs) = tokenize("");
        assert!(errs.is_empty());
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].kind, TokenKind::Eof);

        let (toks2, errs2) = tokenize("   \n\t// comment 🚀\n");
        assert!(errs2.is_empty());
        assert_eq!(toks2.len(), 1);
        assert_eq!(toks2[0].kind, TokenKind::Eof);

        for bad in &["\"abc\\", "\"abc\\\""] {
            let (t, e) = tokenize(bad);
            assert_eq!(e.len(), 1, "bad={:?}, e={:?}", bad, e);
            assert_eq!(e[0].message, "unterminated string literal");
            assert_eq!(t.len(), 1);
        }
    }

    #[test]
    fn lex_v10_break_continue_and_dotdot() {
        let src = "for i in 0..10 { if i == 3 { continue; } if i == 7 { break; } }";
        let (toks, errs) = tokenize(src);
        assert!(errs.is_empty(), "lex errors: {:?}", errs);
        assert!(toks.iter().any(|t| t.kind == TokenKind::DotDot));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Continue));
        assert!(toks.iter().any(|t| t.kind == TokenKind::Break));
        // Ensure float literal still lexes as FloatLit, not IntLit + Dot + IntLit
        let (ftoks, ferrs) = tokenize("1.5 0..5 a.b");
        assert!(ferrs.is_empty(), "ferrs: {:?}", ferrs);
        assert_eq!(ftoks[0].kind, TokenKind::FloatLit(1.5));
        assert_eq!(ftoks[1].kind, TokenKind::IntLit(0));
        assert_eq!(ftoks[2].kind, TokenKind::DotDot);
        assert_eq!(ftoks[3].kind, TokenKind::IntLit(5));
        assert_eq!(ftoks[4].kind, TokenKind::Ident("a".into()));
        assert_eq!(ftoks[5].kind, TokenKind::Dot);
        assert_eq!(ftoks[6].kind, TokenKind::Ident("b".into()));
    }
}
