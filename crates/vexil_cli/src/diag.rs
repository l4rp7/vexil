//! Human-readable ANSI diagnostics with source line snippets and carets (`rustc 1.63.0`).

use vexil_typeck::Diagnostic;

pub fn should_use_color(no_color_flag: bool) -> bool {
    if no_color_flag || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::env::var("TERM").map(|t| t != "dumb").unwrap_or(false)
}

pub fn format_human_diagnostics(
    file_label: &str,
    src: &str,
    diags: &[Diagnostic],
    cascades_suppressed: usize,
    use_color: bool,
) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = src.lines().collect();
    let (red, bold, cyan, dim, reset) = if use_color {
        ("\x1b[31;1m", "\x1b[1m", "\x1b[36m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "", "", "")
    };

    for d in diags {
        let line_no = d.span.line.max(1);
        let col_no = d.span.col.max(1);
        out.push_str(&format!(
            "{}error[{}]{}: {}{}{}\n",
            red, d.code, reset, bold, d.message, reset
        ));
        out.push_str(&format!(
            "  {}-->{} {}:{}:{}\n",
            cyan, reset, file_label, line_no, col_no
        ));
        if let Some(src_line) = lines.get(line_no - 1) {
            let gutter = format!("{}", line_no);
            let pad = " ".repeat(gutter.len());
            out.push_str(&format!("   {} {}|{}\n", pad, dim, reset));
            out.push_str(&format!("   {} {}|{} {}\n", gutter, dim, reset, src_line));
            let caret_offset = col_no.saturating_sub(1).min(src_line.chars().count());
            let span_chars = if d.span.end > d.span.start {
                d.span.end.saturating_sub(d.span.start).clamp(1, 24)
            } else {
                1
            };
            let spaces = " ".repeat(caret_offset);
            let carets = "^".repeat(span_chars);
            out.push_str(&format!(
                "   {} {}|{} {}{}{}{}\n",
                pad, dim, reset, spaces, red, carets, reset
            ));
        }
        if let Some(patch) = d.patches.first() {
            out.push_str(&format!(
                "   {}= help:{} {} (`{}`)\n",
                cyan, reset, patch.description, patch.replacement
            ));
        }
    }
    if cascades_suppressed > 0 {
        out.push_str(&format!(
            "{}note:{} {} cascading error(s) suppressed by CEG\n",
            cyan, reset, cascades_suppressed
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vexil_lexer::Span;

    #[test]
    fn renders_caret_snippet_without_color() {
        let d = Diagnostic {
            id: 0,
            code: "VXL-T001".to_string(),
            message: "type mismatch".to_string(),
            span: Span { start: 18, end: 23, line: 2, col: 13 },
            cascades_suppressed: 0,
            patches: vec![],
        };
        let src = "fn main() {\n    let x = \"bad\";\n}";
        let rendered = format_human_diagnostics("src/main.vxl", src, &[d], 1, false);
        assert!(rendered.contains("error[VXL-T001]: type mismatch"));
        assert!(rendered.contains("--> src/main.vxl:2:13"));
        assert!(rendered.contains("^^^^^"));
        assert!(rendered.contains("1 cascading error(s) suppressed"));
    }
}
