//! LSP 0-based UTF-16 `Position` / `Range` <-> byte offset conversions and incremental edits.

use crate::json::JsonValue;
use vexil_lexer::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Position {
    pub fn to_json(self) -> JsonValue {
        JsonValue::object(vec![
            ("line", JsonValue::Int(self.line as i64)),
            ("character", JsonValue::Int(self.character as i64)),
        ])
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let line = v.get("line")?.as_usize()?;
        let character = v.get("character")?.as_usize()?;
        Some(Position { line, character })
    }
}

impl Range {
    pub fn to_json(self) -> JsonValue {
        JsonValue::object(vec![
            ("start", self.start.to_json()),
            ("end", self.end.to_json()),
        ])
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let start = Position::from_json(v.get("start")?)?;
        let end = Position::from_json(v.get("end")?)?;
        Some(Range { start, end })
    }

    pub fn overlaps(self, other: Range) -> bool {
        let a_before_b = (self.end.line < other.start.line)
            || (self.end.line == other.start.line && self.end.character < other.start.character);
        let b_before_a = (other.end.line < self.start.line)
            || (other.end.line == self.start.line && other.end.character < self.start.character);
        !(a_before_b || b_before_a)
    }
}

/// Converts a byte offset in `src` into a 0-based LSP UTF-16 `Position`.
pub fn offset_to_position(src: &str, offset: usize) -> Position {
    let clamped = offset.min(src.len());
    let mut line = 0usize;
    let mut utf16_col = 0usize;
    for (idx, ch) in src.char_indices() {
        if idx >= clamped {
            break;
        }
        if ch == '\n' {
            line += 1;
            utf16_col = 0;
        } else if ch == '\r' && src[idx + 1..].starts_with('\n') {
            // Do not count CR in CRLF as a separate column
        } else {
            utf16_col += ch.len_utf16();
        }
    }
    Position {
        line,
        character: utf16_col,
    }
}

/// Converts a 0-based LSP UTF-16 `Position` into a byte offset in `src`.
pub fn position_to_offset(src: &str, pos: Position) -> usize {
    let mut line = 0usize;
    let mut utf16_col = 0usize;
    for (idx, ch) in src.char_indices() {
        if line == pos.line && utf16_col >= pos.character {
            return idx;
        }
        if ch == '\n' {
            if line == pos.line {
                return idx;
            }
            line += 1;
            utf16_col = 0;
        } else if ch == '\r' && src[idx + 1..].starts_with('\n') {
            if line == pos.line && utf16_col >= pos.character {
                return idx;
            }
        } else {
            utf16_col += ch.len_utf16();
        }
    }
    src.len()
}

pub fn byte_range_to_lsp_range(src: &str, start: usize, end: usize) -> Range {
    let s = start.min(src.len());
    let e = end.max(s).min(src.len());
    Range {
        start: offset_to_position(src, s),
        end: offset_to_position(src, e),
    }
}

pub fn span_to_range(src: &str, span: Span) -> Range {
    byte_range_to_lsp_range(src, span.start, span.end)
}

/// Applies either a full-document replacement (`range == None`) or an incremental ranged edit.
pub fn apply_content_change(src: &str, range: Option<Range>, new_text: &str) -> String {
    match range {
        None => new_text.to_string(),
        Some(r) => {
            let start = position_to_offset(src, r.start);
            let end = position_to_offset(src, r.end).max(start);
            let mut out = String::with_capacity(src.len() - (end - start) + new_text.len());
            out.push_str(&src[..start]);
            out.push_str(new_text);
            out.push_str(&src[end..]);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_surrogate_and_crlf_positions() {
        let src = "let s = \"🚀\";\r\nlet y = 1;";
        let p = offset_to_position(src, src.find("let y").unwrap());
        assert_eq!(p, Position { line: 1, character: 0 });
        let off = position_to_offset(src, Position { line: 0, character: 11 });
        assert_eq!(&src[off..off + 1], "\"");
    }
}
