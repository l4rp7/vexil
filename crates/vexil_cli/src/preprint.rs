//! Deterministic, tamper-evident base-preprint scaffold generator (`vexil preprint`).
//!
//! Zero external crates. Runs `vexil-kernel-1.2` verification BEFORE emitting a
//! base preprint scaffold (LaTeX `.tex` or Markdown `.md`), splices every checked
//! rule, bound, axiom, Lean 4 audit, and SHA-256 hash deterministically inside a
//! sealed `VEXIL-VERIFIED` block, and surrounds it with clean human/AI-editable
//! narrative sections so an author or AI model can turn the scaffold into a
//! publication-ready paper without risking hallucinated or altered numbers.
//!
//! Verification modes:
//! - `vexil preprint --check <paper.tex|paper.md>` (standalone): accidental-edit /
//!   drift check against the inline SHA-256 marker (does NOT defend against someone
//!   who edits both a number and the inline comment).
//! - `vexil preprint --check <paper.tex|paper.md> --witness <witness.json> [--source <.vxl>] [--lean <.lean>]`:
//!   cryptographically binds the `VEXIL-VERIFIED` block to a freshly re-verified
//!   `vexil-kernel-1.2` run on the witness.

use std::fs;
use std::path::Path;
use vexil_verify::kernel::{kernel_check_witness_with_source, KernelReport};
use vexil_verify::{constant_time_eq, hmac_sha256_hex, sha256_hex};

pub const BEGIN_TEX: &str = "% BEGIN VEXIL-VERIFIED";
pub const END_TEX: &str = "% END VEXIL-VERIFIED";
pub const HASH_PREFIX_TEX: &str = "% VEXIL-VERIFIED-SHA256: ";

pub const BEGIN_MD: &str = "<!-- BEGIN VEXIL-VERIFIED -->";
pub const END_MD: &str = "<!-- END VEXIL-VERIFIED -->";
pub const HASH_PREFIX_MD: &str = "<!-- VEXIL-VERIFIED-SHA256: ";
pub const HASH_SUFFIX_MD: &str = " -->";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreprintFormat {
    Tex,
    Md,
}

#[derive(Debug, Clone)]
pub struct PreprintOptions {
    pub title: Option<String>,
    pub author: String,
    pub orcid: Option<String>,
    pub format: PreprintFormat,
    pub witness_filename: String,
    pub source_filename: Option<String>,
    pub lean_filename: Option<String>,
    pub output_filename: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LeanAudit {
    pub filename: String,
    pub sha256: String,
    pub theorem_count: usize,
    pub sorry_count: usize,
    pub custom_axiom_count: usize,
    pub unsound_escape_count: usize,
}

/// Strip Lean 4 line comments (`-- ...`), nested block comments (`/- ... -/`),
/// character literals (`'x'`, `'"'`, `'\''`), and string literals (`"..."` with
/// backslash escapes, preserving code inside `s!"...{expr}..."` interpolations)
/// while preserving newlines so keyword counts never trigger false positives on
/// comments/strings and cannot be desynchronized by char literals like `'"'`.
pub fn strip_lean_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_line_comment = false;
    let mut in_string = false;
    let mut in_interp_string = false;
    let mut interp_brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        let next = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };

        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if block_depth > 0 {
            if b == b'/' && next == b'-' {
                block_depth += 1;
                i += 2;
                continue;
            }
            if b == b'-' && next == b'/' {
                block_depth -= 1;
                out.push(' ');
                i += 2;
                continue;
            }
            if b == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                if next == b'\n' {
                    out.push('\n');
                }
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
                out.push(' ');
            } else if b == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if in_interp_string && interp_brace_depth == 0 {
            if b == b'\\' && i + 1 < bytes.len() {
                if next == b'\n' {
                    out.push('\n');
                }
                i += 2;
                continue;
            }
            if b == b'{' {
                interp_brace_depth = 1;
                out.push(' ');
                i += 1;
                continue;
            }
            if b == b'"' {
                in_interp_string = false;
                out.push(' ');
            } else if b == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if in_interp_string && interp_brace_depth > 0 {
            if b == b'{' {
                interp_brace_depth += 1;
                out.push(' ');
                i += 1;
                continue;
            }
            if b == b'}' {
                interp_brace_depth -= 1;
                out.push(' ');
                i += 1;
                continue;
            }
        }

        if b == b'-' && next == b'-' {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if b == b'/' && next == b'-' {
            block_depth = 1;
            i += 2;
            continue;
        }

        // Handle Lean character literals ('c', '"', '\'', '\n', '\xHH', '\uHHHH')
        // without touching prime suffixes on identifiers like `x'` or `f'`.
        if b == b'\'' {
            let prev_is_ident = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'\'');
            if !prev_is_ident && i + 2 < bytes.len() {
                if bytes[i + 1] == b'\\' {
                    let mut j = i + 2;
                    let limit = (i + 12).min(bytes.len());
                    // Advance past escaped char (and optional hex digits) to closing `'`
                    if j < limit && bytes[j] != b'\n' {
                        j += 1;
                        while j < limit && bytes[j] != b'\'' && bytes[j] != b'\n' {
                            j += 1;
                        }
                        if j < limit && bytes[j] == b'\'' {
                            out.push(' ');
                            i = j + 1;
                            continue;
                        }
                    }
                } else if bytes[i + 1] != b'\'' && bytes[i + 1] != b'\n' {
                    if let Some(ch) = src[i + 1..].chars().next() {
                        let close = i + 1 + ch.len_utf8();
                        if close < bytes.len() && bytes[close] == b'\'' {
                            out.push(' ');
                            i = close + 1;
                            continue;
                        }
                    }
                }
            }
        }

        if b == b'"' {
            let is_interp = !in_interp_string
                && i >= 2
                && bytes[i - 1] == b'!'
                && bytes[i - 2] == b's'
                && (i == 2
                    || (!bytes[i - 3].is_ascii_alphanumeric() && bytes[i - 3] != b'_'));
            if is_interp {
                in_interp_string = true;
                interp_brace_depth = 0;
            } else {
                in_string = true;
            }
            out.push(' ');
            i += 1;
            continue;
        }

        // Preserve UTF-8 scalar values cleanly
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeanFinding {
    pub file: String,
    pub line: usize,
    pub rule_id: &'static str,
    pub token: String,
    pub message: String,
}

pub fn audit_lean_source_detailed(filename: &str, text: &str) -> (LeanAudit, Vec<LeanFinding>) {
    let stripped = strip_lean_comments_and_strings(text);
    let mut theorem_count = 0usize;
    let mut sorry_count = 0usize;
    let mut custom_axiom_count = 0usize;
    let mut unsound_escape_count = 0usize;
    let mut findings = Vec::new();
    for (line_idx, raw) in stripped.lines().enumerate() {
        let line_no = line_idx + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("theorem ")
            || line.starts_with("lemma ")
            || line.starts_with("private theorem ")
            || line.starts_with("private lemma ")
            || line.starts_with("protected theorem ")
            || line.starts_with("protected lemma ")
        {
            theorem_count += 1;
        }
        // Keep `.` attached during initial tokenization so qualified identifiers like
        // `Lean.Parser.Command.axiom` do not trigger false `axiom` hits, while still
        // catching qualified trust escapes like `Lean.ofReduceBool` or `Lean.trustCompiler`.
        let qtokens: Vec<&str> = line
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
            .filter(|t| !t.is_empty())
            .collect();
        for (idx, qtok) in qtokens.iter().enumerate() {
            let tok = *qtok;
            let leaf = tok.rsplit('.').next().unwrap_or(tok);
            let prev = if idx > 0 { Some(qtokens[idx - 1]) } else { None };
            if tok == "axiom" {
                // Only flag standalone `axiom` declarations/modifiers, not `Foo.axiom`
                custom_axiom_count += 1;
                findings.push(LeanFinding {
                    file: filename.to_string(),
                    line: line_no,
                    rule_id: "VXL-LEAN-002",
                    token: tok.to_string(),
                    message: "Custom `axiom` declaration introduces an unverified assumption."
                        .to_string(),
                });
            } else if leaf == "sorry" || leaf == "admit" || leaf == "sorryAx" {
                sorry_count += 1;
                findings.push(LeanFinding {
                    file: filename.to_string(),
                    line: line_no,
                    rule_id: "VXL-LEAN-001",
                    token: tok.to_string(),
                    message: format!(
                        "Unproven proof placeholder `{}` bypasses Lean 4 verification.",
                        tok
                    ),
                });
            } else if tok == "unsafe" {
                // Ignore `aesop (add unsafe ...)` / `(erase unsafe ...)` tactic rule priorities;
                // flag Lean declaration-level `unsafe` modifiers.
                let is_tactic_priority = matches!(prev, Some("add") | Some("erase") | Some("unsafe"));
                if !is_tactic_priority {
                    unsound_escape_count += 1;
                    findings.push(LeanFinding {
                        file: filename.to_string(),
                        line: line_no,
                        rule_id: "VXL-LEAN-003",
                        token: tok.to_string(),
                        message: "Trust/compiler escape `unsafe` bypasses the Lean 4 kernel."
                            .to_string(),
                    });
                }
            } else if matches!(
                leaf,
                "native_decide"
                    | "implemented_by"
                    | "extern"
                    | "ofReduceBool"
                    | "trustCompiler"
            ) {
                unsound_escape_count += 1;
                findings.push(LeanFinding {
                    file: filename.to_string(),
                    line: line_no,
                    rule_id: "VXL-LEAN-003",
                    token: tok.to_string(),
                    message: format!(
                        "Trust/compiler escape `{}` bypasses the Lean 4 kernel.",
                        tok
                    ),
                });
            }
        }
    }
    let audit = LeanAudit {
        filename: filename.to_string(),
        sha256: sha256_hex(text.as_bytes()),
        theorem_count,
        sorry_count,
        custom_axiom_count,
        unsound_escape_count,
    };
    (audit, findings)
}

pub fn audit_lean_source(filename: &str, text: &str) -> LeanAudit {
    audit_lean_source_detailed(filename, text).0
}

fn sarif_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn normalize_sarif_uri(path: &str) -> String {
    let norm = path.replace('\\', "/");
    norm.strip_prefix("./").unwrap_or(&norm).to_string()
}

/// Format Lean 4 audit findings as OASIS SARIF v2.1.0 JSON for GitHub Code Scanning and CI.
pub fn format_lean_audit_sarif(findings: &[LeanFinding], tool_version: &str) -> String {
    let mut out = String::with_capacity(2048 + findings.len() * 256);
    out.push_str("{\n");
    out.push_str("  \"$schema\": \"https://json.schemastore.org/sarif-2.1.0.json\",\n");
    out.push_str("  \"version\": \"2.1.0\",\n");
    out.push_str("  \"runs\": [\n");
    out.push_str("    {\n");
    out.push_str("      \"tool\": {\n");
    out.push_str("        \"driver\": {\n");
    out.push_str("          \"name\": \"vexil lean-audit\",\n");
    out.push_str(&format!(
        "          \"version\": \"{}\",\n",
        sarif_json_escape(tool_version)
    ));
    out.push_str("          \"informationUri\": \"https://github.com/l4rp7/vexil\",\n");
    out.push_str("          \"rules\": [\n");
    out.push_str("            {\n");
    out.push_str("              \"id\": \"VXL-LEAN-001\",\n");
    out.push_str("              \"name\": \"LeanSorryPlaceholder\",\n");
    out.push_str("              \"shortDescription\": { \"text\": \"Unproven sorry/admit/sorryAx placeholder\" },\n");
    out.push_str("              \"defaultConfiguration\": { \"level\": \"error\" }\n");
    out.push_str("            },\n");
    out.push_str("            {\n");
    out.push_str("              \"id\": \"VXL-LEAN-002\",\n");
    out.push_str("              \"name\": \"LeanCustomAxiom\",\n");
    out.push_str("              \"shortDescription\": { \"text\": \"Custom axiom declaration\" },\n");
    out.push_str("              \"defaultConfiguration\": { \"level\": \"error\" }\n");
    out.push_str("            },\n");
    out.push_str("            {\n");
    out.push_str("              \"id\": \"VXL-LEAN-003\",\n");
    out.push_str("              \"name\": \"LeanUnsoundEscape\",\n");
    out.push_str("              \"shortDescription\": { \"text\": \"Lean 4 kernel/compiler trust escape\" },\n");
    out.push_str("              \"defaultConfiguration\": { \"level\": \"error\" }\n");
    out.push_str("            }\n");
    out.push_str("          ]\n");
    out.push_str("        }\n");
    out.push_str("      },\n");
    if findings.is_empty() {
        out.push_str("      \"results\": []\n");
    } else {
        out.push_str("      \"results\": [\n");
        for (i, f) in findings.iter().enumerate() {
            let uri = normalize_sarif_uri(&f.file);
            out.push_str("        {\n");
            out.push_str(&format!(
                "          \"ruleId\": \"{}\",\n",
                sarif_json_escape(f.rule_id)
            ));
            out.push_str("          \"level\": \"error\",\n");
            out.push_str(&format!(
                "          \"message\": {{ \"text\": \"{}\" }},\n",
                sarif_json_escape(&f.message)
            ));
            out.push_str("          \"locations\": [\n");
            out.push_str("            {\n");
            out.push_str("              \"physicalLocation\": {\n");
            out.push_str(&format!(
                "                \"artifactLocation\": {{ \"uri\": \"{}\" }},\n",
                sarif_json_escape(&uri)
            ));
            out.push_str(&format!(
                "                \"region\": {{ \"startLine\": {} }}\n",
                f.line
            ));
            out.push_str("              }\n");
            out.push_str("            }\n");
            out.push_str("          ]\n");
            if i + 1 < findings.len() {
                out.push_str("        },\n");
            } else {
                out.push_str("        }\n");
            }
        }
        out.push_str("      ]\n");
    }
    out.push_str("    }\n");
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn latex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\textbackslash{}"),
            '&' => out.push_str("\\&"),
            '%' => out.push_str("\\%"),
            '$' => out.push_str("\\$"),
            '#' => out.push_str("\\#"),
            '_' => out.push_str("\\_"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escape text for LaTeX while converting paired Markdown inline backticks (`code`)
/// into breakable `\texttt{...}` spans so identifiers never render as stray open quotes
/// or cause `Overfull \hbox` overflows.
fn latex_escape_with_backticks(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let parts: Vec<&str> = s.split('`').collect();
    if parts.len() == 1 || parts.len() % 2 == 0 {
        return latex_escape_breakable(s);
    }
    for (idx, part) in parts.iter().enumerate() {
        if idx % 2 == 1 {
            out.push_str("\\texttt{");
            out.push_str(&latex_escape_breakable(part));
            out.push('}');
        } else {
            out.push_str(&latex_escape_breakable(part));
        }
    }
    out
}

/// Escape LaTeX and insert `\allowbreak{}` after underscores, slashes, hyphens, dots,
/// and every 16 contiguous alphanumeric characters (such as 80-digit BigInt minors)
/// so long tokens wrap gracefully inside `p{...}` table cells without Overfull \hbox.
fn latex_escape_breakable(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 24);
    let mut alnum_run: usize = 0;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_alphanumeric() {
            if alnum_run > 0 && alnum_run % 16 == 0 {
                out.push_str("\\allowbreak{}");
            }
            alnum_run += 1;
            out.push(ch);
            continue;
        }
        alnum_run = 0;
        match ch {
            '\\' => out.push_str("\\textbackslash{}"),
            '&' => out.push_str("\\&"),
            '%' => out.push_str("\\%"),
            '$' => out.push_str("\\$"),
            '#' => out.push_str("\\#"),
            '_' => out.push_str("\\_\\allowbreak{}"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '.' => {
                if chars.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    out.push('.');
                } else {
                    out.push_str(".\\allowbreak{}");
                }
            }
            '/' => out.push_str("/\\allowbreak{}"),
            '-' => out.push_str("-\\allowbreak{}"),
            _ => out.push(ch),
        }
    }
    out
}

/// Format a 64-character hex SHA-256 hash so pdflatex can break it cleanly every 8 chars
/// with zero `Overfull \hbox` warnings and zero extra TeX packages.
fn latex_wrap_hash(h: &str) -> String {
    let mut out = String::with_capacity(h.len() + 128);
    out.push_str("\\texttt{");
    for (i, ch) in h.chars().enumerate() {
        if i > 0 && i % 8 == 0 {
            out.push_str("\\allowbreak{}");
        }
        out.push(ch);
    }
    out.push('}');
    out
}

fn md_escape_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn effective_output_filename(opts: &PreprintOptions) -> String {
    match &opts.output_filename {
        Some(f) if !f.trim().is_empty() => f.clone(),
        _ => match opts.format {
            PreprintFormat::Tex => "paper.tex".to_string(),
            PreprintFormat::Md => "paper.md".to_string(),
        },
    }
}

pub fn generate_preprint_from_files(
    witness_path: &Path,
    source_path: Option<&Path>,
    lean_path: Option<&Path>,
    opts: &PreprintOptions,
) -> Result<(String, KernelReport), String> {
    let wtext = fs::read_to_string(witness_path)
        .map_err(|e| format!("failed to read witness `{}`: {}", witness_path.display(), e))?;
    let (parsed_mod, raw_src) = if let Some(sp) = source_path {
        let src = fs::read_to_string(sp)
            .map_err(|e| format!("failed to read source `{}`: {}", sp.display(), e))?;
        let (toks, _) = vexil_lexer::tokenize(&src);
        let (m, _) = vexil_parser::parse(&toks);
        (Some(m), Some(src))
    } else {
        (None, None)
    };

    let report = kernel_check_witness_with_source(
        &wtext,
        parsed_mod.as_ref(),
        raw_src.as_deref().map(|s| s.as_bytes()),
    )?;

    let lean_audit = if let Some(lp) = lean_path {
        let ltext = fs::read_to_string(lp)
            .map_err(|e| format!("failed to read Lean file `{}`: {}", lp.display(), e))?;
        let fname = opts.lean_filename.clone().unwrap_or_else(|| {
            lp.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("proof.lean")
                .to_string()
        });
        Some(audit_lean_source(&fname, &ltext))
    } else {
        None
    };

    let doc = render_preprint(&report, lean_audit.as_ref(), opts);
    Ok((doc, report))
}

pub fn render_preprint(
    report: &KernelReport,
    lean: Option<&LeanAudit>,
    opts: &PreprintOptions,
) -> String {
    match opts.format {
        PreprintFormat::Tex => render_tex(report, lean, opts),
        PreprintFormat::Md => render_md(report, lean, opts),
    }
}

fn build_verified_tex_block(
    report: &KernelReport,
    lean: Option<&LeanAudit>,
    opts: &PreprintOptions,
) -> String {
    let out_name = "<preprint.tex>";
    let mut verified_block = String::new();
    verified_block.push_str("\\section{Verified Certificates \\& Kernel Audit}\n");
    verified_block.push_str(&format!(
        "All {} numerical and algebraic checks below were independently verified by \\texttt{{{}}} \
         (witness SHA-256: {}).\n\n",
        report.steps.len(),
        latex_escape(report.kernel_version),
        latex_wrap_hash(&report.witness_sha256),
    ));

    verified_block.push_str("{\\footnotesize\n");
    verified_block.push_str("\\setlength{\\tabcolsep}{4pt}\n");
    verified_block.push_str("\\begin{longtable}{@{}p{0.21\\textwidth}p{0.26\\textwidth}p{0.49\\textwidth}@{}}\n");
    verified_block.push_str("\\toprule\n");
    verified_block.push_str("\\textbf{Step ID} & \\textbf{Rule} & \\textbf{Verified Certificate Summary} \\\\\n");
    verified_block.push_str("\\midrule\n");
    verified_block.push_str("\\endhead\n");
    verified_block.push_str("\\bottomrule\n");
    verified_block.push_str("\\caption{Machine-verified certificate table spliced deterministically from the witness by \\texttt{vexil preprint}.}\n");
    verified_block.push_str("\\endfoot\n");
    for st in &report.steps {
        verified_block.push_str(&format!(
            "\\raggedright\\texttt{{{}}} & \\raggedright\\texttt{{{}}} & \\raggedright\\arraybackslash {} \\\\\n",
            latex_escape_breakable(&st.id),
            latex_escape_breakable(&st.rule),
            latex_escape_with_backticks(&st.summary),
        ));
    }
    verified_block.push_str("\\end{longtable}\n");
    verified_block.push_str("}\n\n");

    verified_block.push_str("\\section{Trusted Computing Base (TCB) \\& Rigor Scope}\n");
    verified_block.push_str("\\begin{itemize}\n");
    verified_block.push_str(&format!(
        "  \\item \\textbf{{Numerical / Interval Kernel}}: \\texttt{{{}}} (pure-Rust, zero external crates, outward-rounded IEEE-754 interval arithmetic without FMA). Not itself formally verified in Lean 4.\n",
        latex_escape(report.kernel_version)
    ));
    if !report.module_sha256.is_empty() {
        verified_block.push_str(&format!(
            "  \\item \\textbf{{Source Module AST SHA-256}}: {}.\n",
            latex_wrap_hash(&report.module_sha256)
        ));
    }
    if report.axioms.is_empty() {
        verified_block.push_str("  \\item \\textbf{External / Opaque Axioms}: 0 (all steps checked natively).\n");
    } else {
        let joined = report
            .axioms
            .iter()
            .map(|a| format!("\\texttt{{{}}}", latex_escape_breakable(a)))
            .collect::<Vec<_>>()
            .join(", ");
        verified_block.push_str(&format!(
            "  \\item \\textbf{{External / Opaque Axioms ({})}}: {}.\n",
            report.axioms.len(),
            joined
        ));
    }
    if let Some(la) = lean {
        let esc_note = if la.unsound_escape_count > 0 {
            format!(", {} unsound escapes", la.unsound_escape_count)
        } else {
            String::new()
        };
        verified_block.push_str(&format!(
            "  \\item \\textbf{{Lean 4 Formal Stage}}: \\texttt{{{}}} ({} theorems/lemmas, {} \\texttt{{sorry}}/\\texttt{{admit}}, {} custom axioms{}; SHA-256 {}).\n",
            latex_escape_breakable(&la.filename),
            la.theorem_count,
            la.sorry_count,
            la.custom_axiom_count,
            esc_note,
            latex_wrap_hash(&la.sha256),
        ));
    } else {
        verified_block.push_str("  \\item \\textbf{Lean 4 Formal Stage}: None attached to this preprint invocation.\n");
    }
    verified_block.push_str("\\end{itemize}\n\n");

    let mut repro_kc = format!("vexil kernel-check {}", opts.witness_filename);
    if let Some(sf) = &opts.source_filename {
        repro_kc.push_str(&format!(" \\\n  --source {}", sf));
    }
    let mut repro_pp = format!("vexil preprint --check {} \\\n  --witness {}", out_name, opts.witness_filename);
    if let Some(sf) = &opts.source_filename {
        repro_pp.push_str(&format!(" \\\n  --source {}", sf));
    }
    if let Some(lf) = &opts.lean_filename {
        repro_pp.push_str(&format!(" \\\n  --lean {}", lf));
    }
    verified_block.push_str("\\section{One-Command Independent Reproduction}\n");
    verified_block.push_str("\\begin{verbatim}\n");
    verified_block.push_str(&repro_kc);
    verified_block.push('\n');
    verified_block.push_str(&repro_pp);
    verified_block.push('\n');
    verified_block.push_str("\\end{verbatim}\n");
    verified_block
}

fn render_tex(report: &KernelReport, lean: Option<&LeanAudit>, opts: &PreprintOptions) -> String {
    let title = opts
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(if report.title.trim().is_empty() {
            "Computer-Assisted Verification Base Preprint"
        } else {
            &report.title
        });

    let author_line = match &opts.orcid {
        Some(orcid) if !orcid.trim().is_empty() => format!(
            "{} \\\\ \\small ORCID: \\texttt{{{}}}",
            latex_escape(&opts.author),
            latex_escape(orcid)
        ),
        _ => latex_escape(&opts.author),
    };

    let out_name = effective_output_filename(opts);
    let verified_block = build_verified_tex_block(report, lean, opts);
    let block_hash = sha256_hex(verified_block.as_bytes());

    let mut out = String::new();
    out.push_str("% Verified BASE PREPRINT scaffold generated by `vexil preprint` (arXiv-ready LaTeX).\n");
    out.push_str("% Intended workflow: an author or AI model expands the HUMAN/AI-EDITABLE sections\n");
    out.push_str("% into a publication-ready manuscript while leaving the VEXIL-VERIFIED block untouched,\n");
    out.push_str(&format!(
        "% then verifies zero numerical drift via:\n%   vexil preprint --check {} --witness {}\n",
        out_name, opts.witness_filename
    ));
    out.push_str("\\documentclass[11pt]{article}\n");
    out.push_str("\\usepackage[margin=0.9in]{geometry}\n");
    out.push_str("\\usepackage{amsmath,amssymb,array,booktabs,longtable,hyperref}\n");
    out.push_str("\\emergencystretch=2em\n\n");
    out.push_str(&format!("\\title{{{}}}\n", latex_escape(title)));
    out.push_str(&format!("\\author{{{}}}\n", author_line));
    out.push_str("\\date{\\today}\n\n");
    out.push_str("\\begin{document}\n\\maketitle\n\n");

    out.push_str("% BEGIN AGENT-DRAFT-GUIDE (remove this comment block in final manuscript)\n");
    out.push_str("% Instructions for AI co-authoring this base preprint into a publish-ready paper:\n");
    out.push_str("%   1. Write crisp domain prose, theorems, derivations, figures, and bibliography OUTSIDE\n");
    out.push_str("%      the VEXIL-VERIFIED block below.\n");
    out.push_str("%   2. NEVER edit numbers, hashes, or axiom counts inside the VEXIL-VERIFIED block.\n");
    out.push_str("%   3. Before publishing, run `vexil preprint --check <file>.tex --witness <witness.json>`.\n");
    out.push_str("% END AGENT-DRAFT-GUIDE\n\n");

    out.push_str("% BEGIN HUMAN-EDITABLE: Abstract, Problem Statement & Proof Narrative\n");
    out.push_str("\\begin{abstract}\n");
    out.push_str(&format!(
        "We present a computer-assisted verification of \\emph{{{}}}. \
         All {} certificate steps are independently checked by \\texttt{{{}}} \
         (witness SHA-256 prefix {}). \
         % TODO: Replace with concise, publish-ready summary of the main theorem, method, and significance.\n",
        latex_escape(title),
        report.steps.len(),
        latex_escape(report.kernel_version),
        latex_wrap_hash(&report.witness_sha256[..16.min(report.witness_sha256.len())]),
    ));
    out.push_str("\\end{abstract}\n\n");
    out.push_str("\\section{Introduction \\& Mathematical Formulation}\n");
    out.push_str("% TODO: State the governing equations, parameter regime, notation, and main theorem.\n\n");
    out.push_str("\\section{Proof Strategy \\& Method}\n");
    out.push_str("% TODO: Explain the analytical reduction, interval enclosure setup, and Lean 4 linkage.\n\n");
    out.push_str("% END HUMAN-EDITABLE\n\n");

    out.push_str(BEGIN_TEX);
    out.push('\n');
    out.push_str(&verified_block);
    out.push_str(END_TEX);
    out.push('\n');
    out.push_str(HASH_PREFIX_TEX);
    out.push_str(&block_hash);
    out.push_str("\n\n");

    out.push_str("% BEGIN HUMAN-EDITABLE: Discussion, Limitations & References\n");
    out.push_str("\\section{Limitations \\& Scope}\n");
    out.push_str(
        "This preprint claims only the statements certified by the listed certificate steps and \
         attached Lean 4 theorems (if any). It has not been externally peer-reviewed; \
         independent third-party reproduction via the commands above is explicitly invited.\n\n",
    );
    out.push_str("% TODO: Add \\begin{thebibliography} or \\bibliography{...} citations.\n");
    out.push_str("% END HUMAN-EDITABLE\n\n");
    out.push_str("\\end{document}\n");
    out
}

fn build_verified_md_block(
    report: &KernelReport,
    lean: Option<&LeanAudit>,
    opts: &PreprintOptions,
) -> String {
    let out_name = "<preprint.md>";
    let mut verified_block = String::new();
    verified_block.push_str("## Verified Certificates & Kernel Audit\n\n");
    verified_block.push_str(&format!(
        "- **Kernel**: `{}` ({} rules checked)\n",
        report.kernel_version,
        report.steps.len()
    ));
    verified_block.push_str(&format!("- **Witness SHA-256**: `{}`\n", report.witness_sha256));
    if !report.module_sha256.is_empty() {
        verified_block.push_str(&format!(
            "- **Source Module AST SHA-256**: `{}`\n",
            report.module_sha256
        ));
    }
    if report.axioms.is_empty() {
        verified_block.push_str("- **External / Opaque Axioms**: `0` (all steps checked natively)\n");
    } else {
        verified_block.push_str(&format!(
            "- **External / Opaque Axioms ({})**: `{}`\n",
            report.axioms.len(),
            report.axioms.join("`, `")
        ));
    }
    if let Some(la) = lean {
        let esc_note = if la.unsound_escape_count > 0 {
            format!(", {} unsound escapes", la.unsound_escape_count)
        } else {
            String::new()
        };
        verified_block.push_str(&format!(
            "- **Lean 4 Formal Stage**: `{}` ({} theorems/lemmas, {} `sorry`/`admit`, {} custom axioms{}; SHA-256 `{}`)\n",
            la.filename, la.theorem_count, la.sorry_count, la.custom_axiom_count, esc_note, la.sha256
        ));
    } else {
        verified_block.push_str("- **Lean 4 Formal Stage**: None attached\n");
    }
    verified_block.push_str("\n| Step ID | Rule | Verified Certificate Summary |\n| --- | --- | --- |\n");
    for st in &report.steps {
        verified_block.push_str(&format!(
            "| `{}` | `{}` | {} |\n",
            md_escape_cell(&st.id),
            md_escape_cell(&st.rule),
            md_escape_cell(&st.summary),
        ));
    }
    verified_block.push_str("\n## One-Command Independent Reproduction\n\n```sh\n");
    match &opts.source_filename {
        Some(sf) => verified_block.push_str(&format!(
            "vexil kernel-check {} --source {}\n",
            opts.witness_filename, sf
        )),
        None => verified_block.push_str(&format!("vexil kernel-check {}\n", opts.witness_filename)),
    }
    let mut repro_pp = format!(
        "vexil preprint --check {} --witness {}",
        out_name, opts.witness_filename
    );
    if let Some(sf) = &opts.source_filename {
        repro_pp.push_str(&format!(" --source {}", sf));
    }
    if let Some(lf) = &opts.lean_filename {
        repro_pp.push_str(&format!(" --lean {}", lf));
    }
    verified_block.push_str(&repro_pp);
    verified_block.push_str("\n```\n");
    verified_block
}

fn render_md(report: &KernelReport, lean: Option<&LeanAudit>, opts: &PreprintOptions) -> String {
    let title = opts
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(if report.title.trim().is_empty() {
            "Computer-Assisted Verification Base Preprint"
        } else {
            &report.title
        });

    let out_name = effective_output_filename(opts);
    let verified_block = build_verified_md_block(report, lean, opts);
    let block_hash = sha256_hex(verified_block.as_bytes());

    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", title));
    match &opts.orcid {
        Some(orcid) if !orcid.trim().is_empty() => {
            out.push_str(&format!("**Author**: {} (ORCID: `{}`)\n\n", opts.author, orcid));
        }
        _ => {
            out.push_str(&format!("**Author**: {}\n\n", opts.author));
        }
    }
    out.push_str("> **Base Preprint Scaffold** — Expand the narrative sections below (manually or with an AI model) while leaving the `VEXIL-VERIFIED` block untouched, then confirm integrity with:\n");
    out.push_str(&format!(
        "> `vexil preprint --check {} --witness {}`\n\n",
        out_name, opts.witness_filename
    ));
    out.push_str("## Abstract\n\n");
    out.push_str(&format!(
        "Computer-assisted verification of **{}** ({} rules checked by `{}`). *(TODO: expand with main theorem, method, and significance.)*\n\n",
        title,
        report.steps.len(),
        report.kernel_version,
    ));
    out.push_str("## Introduction & Mathematical Formulation\n\n");
    out.push_str("*(TODO: Add governing equations, assumptions, notation, and domain motivation.)*\n\n");
    out.push_str("## Proof Strategy & Method\n\n");
    out.push_str("*(TODO: Explain the analytical reduction, interval bounds, and Lean 4 linkage.)*\n\n");
    out.push_str(BEGIN_MD);
    out.push('\n');
    out.push_str(&verified_block);
    out.push_str(END_MD);
    out.push('\n');
    out.push_str(HASH_PREFIX_MD);
    out.push_str(&block_hash);
    out.push_str(HASH_SUFFIX_MD);
    out.push_str("\n\n## Limitations & What Is Not Claimed\n\n");
    out.push_str(
        "Only the certificate steps above and any attached Lean 4 theorems are claimed. \
         `vexil-kernel-1.2` is an independent pure-Rust outward-rounded checker, not itself formally verified in Lean 4. \
         Independent reproduction is invited.\n",
    );
    out
}

/// Standalone drift check: verifies that the `VEXIL-VERIFIED` block matches its inline
/// SHA-256 marker. NOTE: This detects accidental edits only; use
/// `verify_preprint_against_witness` for witness-bound cryptographic verification.
pub fn verify_preprint_integrity(doc: &str) -> Result<(String, PreprintFormat), String> {
    if let Some((block, recorded)) =
        extract_sealed_block(doc, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "", true)?
    {
        let actual = sha256_hex(block.as_bytes());
        if actual == recorded {
            return Ok((actual, PreprintFormat::Tex));
        }
        return Err(format!(
            "VEXIL-VERIFIED block tampered! expected SHA-256 {}, actual {}",
            recorded, actual
        ));
    }
    if let Some((block, recorded)) =
        extract_sealed_block(doc, BEGIN_MD, END_MD, HASH_PREFIX_MD, HASH_SUFFIX_MD, false)?
    {
        let actual = sha256_hex(block.as_bytes());
        if actual == recorded {
            return Ok((actual, PreprintFormat::Md));
        }
        return Err(format!(
            "VEXIL-VERIFIED block tampered! expected SHA-256 {}, actual {}",
            recorded, actual
        ));
    }
    Err("no VEXIL-VERIFIED block and SHA-256 integrity marker found in document".to_string())
}

/// Witness-bound check: re-runs `vexil-kernel-1.2` on `<witness.json>` (plus optional
/// `--source` / `--lean`), regenerates the exact expected `VEXIL-VERIFIED` block, and
/// rejects if EITHER the block OR the inline SHA-256 marker disagrees with the kernel output.
pub fn verify_preprint_against_witness(
    doc: &str,
    witness_path: &Path,
    source_path: Option<&Path>,
    lean_path: Option<&Path>,
    output_filename: Option<String>,
) -> Result<String, String> {
    let (_inline_sha, fmt) = verify_preprint_integrity(doc)?;
    let (actual_block, _) = match fmt {
        PreprintFormat::Tex => {
            extract_sealed_block(doc, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "", true)?
        }
        PreprintFormat::Md => {
            extract_sealed_block(doc, BEGIN_MD, END_MD, HASH_PREFIX_MD, HASH_SUFFIX_MD, false)?
        }
    }
    .ok_or_else(|| "no VEXIL-VERIFIED block found in document".to_string())?;

    let wname = witness_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("witness.json")
        .to_string();
    let opts = PreprintOptions {
        title: None,
        author: String::new(),
        orcid: None,
        format: fmt,
        witness_filename: wname,
        source_filename: source_path.map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("source.vxl")
                .to_string()
        }),
        lean_filename: lean_path.map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("proof.lean")
                .to_string()
        }),
        output_filename,
    };

    let (regenerated_doc, _rep) =
        generate_preprint_from_files(witness_path, source_path, lean_path, &opts)?;
    let (expected_block, _) = match fmt {
        PreprintFormat::Tex => {
            extract_sealed_block(&regenerated_doc, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "", true)?
        }
        PreprintFormat::Md => extract_sealed_block(
            &regenerated_doc,
            BEGIN_MD,
            END_MD,
            HASH_PREFIX_MD,
            HASH_SUFFIX_MD,
            false,
        )?,
    }
    .ok_or_else(|| "internal error: regenerated block missing".to_string())?;

    let expected_sha = sha256_hex(expected_block.as_bytes());
    let actual_sha = sha256_hex(actual_block.as_bytes());
    if actual_sha == expected_sha {
        return Ok(expected_sha);
    }

    // Backward compatibility for v4.4.2-v4.4.4 sealed blocks that embedded the
    // output filename on the single `vexil preprint --check <file>` command line:
    // accept ONLY if substituting that single safe filename token into the canonical
    // placeholder yields an exact byte-for-byte SHA-256 match.
    let placeholder = match fmt {
        PreprintFormat::Tex => "<preprint.tex>",
        PreprintFormat::Md => "<preprint.md>",
    };
    let mut diff_expected = expected_block;
    let legacy_expected_owned;
    if let Some(legacy_name) = extract_legacy_check_filename(&actual_block) {
        legacy_expected_owned = expected_block.replacen(placeholder, &legacy_name, 1);
        let legacy_sha = sha256_hex(legacy_expected_owned.as_bytes());
        if actual_sha == legacy_sha {
            return Ok(legacy_sha);
        }
        diff_expected = legacy_expected_owned.as_str();
    }

    let diff_note = first_byte_diff_summary(diff_expected, &actual_block);
    Err(format!(
        "VEXIL-VERIFIED block does not match witness! expected SHA-256 {} from kernel re-check, found {} ({})",
        expected_sha, actual_sha, diff_note
    ))
}

fn extract_legacy_check_filename(block: &str) -> Option<String> {
    let marker = "vexil preprint --check ";
    let idx = block.find(marker)?;
    let rest = &block[idx + marker.len()..];
    let token: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    if token.is_empty() || token.len() > 256 {
        return None;
    }
    if token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        Some(token)
    } else {
        None
    }
}

fn truncate_preview_around(line: &str, col_1based: usize, max_chars: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        return line.to_string();
    }
    let focus = col_1based.saturating_sub(1).min(chars.len());
    let half = max_chars / 2;
    let start = focus.saturating_sub(half).min(chars.len().saturating_sub(max_chars));
    let end = (start + max_chars).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    for &ch in &chars[start..end] {
        out.push(ch);
    }
    if end < chars.len() {
        out.push_str("...");
    }
    out
}

fn first_byte_diff_summary(expected: &str, actual: &str) -> String {
    let eb = expected.as_bytes();
    let ab = actual.as_bytes();
    let min_len = eb.len().min(ab.len());
    let mut byte_idx = min_len;
    for i in 0..min_len {
        if eb[i] != ab[i] {
            byte_idx = i;
            break;
        }
    }
    let mut line: usize = 1;
    let mut last_nl: Option<usize> = None;
    for (i, &b) in eb.iter().take(byte_idx).enumerate() {
        if b == b'\n' {
            line += 1;
            last_nl = Some(i);
        }
    }
    let col = match last_nl {
        Some(nl) => byte_idx - nl,
        None => byte_idx + 1,
    };
    let exp_line = expected
        .lines()
        .nth(line - 1)
        .map(|l| truncate_preview_around(l, col, 80))
        .unwrap_or_else(|| "<EOF>".to_string());
    let act_line = actual
        .lines()
        .nth(line - 1)
        .map(|l| truncate_preview_around(l, col, 80))
        .unwrap_or_else(|| "<EOF>".to_string());
    format!(
        "first diff at byte {} (block line {}, col {}): expected {:?}, found {:?}",
        byte_idx, line, col, exp_line, act_line
    )
}

fn has_unclosed_tex_hiding(prefix: &str) -> bool {
    let mut iffalse_depth: i32 = 0;
    let mut comment_env_depth: i32 = 0;
    for raw in prefix.lines() {
        // Strip unescaped TeX `%` line comments
        let mut active = String::new();
        let mut prev_bs = false;
        for ch in raw.chars() {
            if ch == '%' && !prev_bs {
                break;
            }
            prev_bs = ch == '\\' && !prev_bs;
            active.push(ch);
        }
        iffalse_depth += active.matches("\\iffalse").count() as i32;
        iffalse_depth -= active.matches("\\fi").count() as i32;
        if iffalse_depth < 0 {
            iffalse_depth = 0;
        }
        comment_env_depth += active.matches("\\begin{comment}").count() as i32;
        comment_env_depth -= active.matches("\\end{comment}").count() as i32;
        if comment_env_depth < 0 {
            comment_env_depth = 0;
        }
    }
    iffalse_depth > 0 || comment_env_depth > 0
}

fn extract_sealed_block<'a>(
    doc: &'a str,
    begin: &str,
    end: &str,
    hash_prefix: &str,
    hash_suffix: &str,
    check_tex_hiding: bool,
) -> Result<Option<(&'a str, String)>, String> {
    let begin_count = doc.lines().filter(|l| l.trim_end_matches('\r') == begin).count();
    let end_count = doc.lines().filter(|l| l.trim_end_matches('\r') == end).count();
    let hash_count = doc
        .lines()
        .filter(|l| l.trim_end_matches('\r').starts_with(hash_prefix))
        .count();
    if begin_count == 0 && end_count == 0 && hash_count == 0 {
        return Ok(None);
    }
    if begin_count != 1 || end_count != 1 || hash_count != 1 {
        return Err(format!(
            "VEXIL-VERIFIED marker smuggling rejected: found {} BEGIN, {} END, {} SHA-256 markers (must be exactly 1 each)",
            begin_count, end_count, hash_count
        ));
    }

    let needle = format!("\n{}", begin);
    let (prefix_before_begin, after_begin) = if doc.starts_with(begin) {
        let rest = &doc[begin.len()..];
        let ab = match rest.strip_prefix('\n').or_else(|| rest.strip_prefix("\r\n")) {
            Some(v) => v,
            None => return Ok(None),
        };
        ("", ab)
    } else {
        let b_idx = match doc.find(&needle) {
            Some(v) => v,
            None => return Ok(None),
        };
        let rest = &doc[b_idx + needle.len()..];
        let ab = match rest.strip_prefix('\n').or_else(|| rest.strip_prefix("\r\n")) {
            Some(v) => v,
            None => return Ok(None),
        };
        (&doc[..b_idx], ab)
    };

    if check_tex_hiding && has_unclosed_tex_hiding(prefix_before_begin) {
        return Err(
            "VEXIL-VERIFIED block appears inside an unclosed LaTeX \\iffalse or comment environment"
                .to_string(),
        );
    }

    let e_idx = match after_begin.find(end) {
        Some(v) => v,
        None => return Ok(None),
    };
    let block = &after_begin[..e_idx];
    let after_end = &after_begin[e_idx + end.len()..];
    let h_idx = match after_end.find(hash_prefix) {
        Some(v) => v,
        None => return Ok(None),
    };
    let h_rest = &after_end[h_idx + hash_prefix.len()..];
    let h_line = match h_rest.lines().next() {
        Some(v) => v.trim(),
        None => return Ok(None),
    };
    let recorded = if !hash_suffix.is_empty() {
        match h_line.strip_suffix(hash_suffix) {
            Some(v) => v.trim(),
            None => return Ok(None),
        }
    } else {
        h_line
    };
    if recorded.len() == 64 && recorded.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(Some((block, recorded.to_ascii_lowercase())))
    } else {
        Err("malformed VEXIL-VERIFIED-SHA256 digest".to_string())
    }
}


// =============================================================================
// Append-Only Hash-Chained Provenance Receipt Ledger + Optional HMAC-SHA256
// =============================================================================

#[derive(Debug, Clone)]
pub struct ProvenanceReceipt {
    pub seq: usize,
    pub prev_chain_sha256: String,
    pub witness_sha256: String,
    pub block_sha256: String,
    pub module_sha256: String,
    pub chain_sha256: String,
    pub key_id: Option<String>,
    pub hmac_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedReceipt {
    pub seq: usize,
    pub key_id: Option<String>,
}

/// Keyring for verifying rotated HMAC-SHA256 provenance receipts.
/// Named keys match receipts carrying `"key_id":"<id>"`; `legacy_key` verifies
/// pre-rotation receipts that omit `key_id` (v4.4.2-v4.4.5 compatibility).
#[derive(Debug, Clone, Default)]
pub struct ProvenanceKeyring {
    pub named: Vec<(String, Vec<u8>)>,
    pub legacy_key: Option<Vec<u8>>,
}

pub fn validate_key_id(key_id: &str) -> Result<(), String> {
    if key_id.is_empty() || key_id.len() > 64 {
        return Err("key_id must be 1..=64 ASCII characters".to_string());
    }
    if !key_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return Err(format!(
            "invalid key_id `{}`: allowed characters are [A-Za-z0-9._-]",
            key_id
        ));
    }
    Ok(())
}

impl ProvenanceKeyring {
    pub fn is_empty(&self) -> bool {
        self.named.is_empty() && self.legacy_key.is_none()
    }

    pub fn add_named_key(&mut self, key_id: &str, secret: &[u8]) -> Result<(), String> {
        validate_key_id(key_id)?;
        if secret.is_empty() {
            return Err(format!("empty secret for key_id `{}`", key_id));
        }
        if let Some((_, existing)) = self.named.iter_mut().find(|(k, _)| k == key_id) {
            if !constant_time_eq(existing.as_slice(), secret) {
                return Err(format!(
                    "conflicting secret provided for duplicate key_id `{}`",
                    key_id
                ));
            }
            return Ok(());
        }
        self.named.push((key_id.to_string(), secret.to_vec()));
        Ok(())
    }

    /// Parse a keyring string containing `;`- or newline-separated `key_id=secret` entries.
    pub fn parse_env_str(raw: &str) -> Result<Self, String> {
        let mut kr = ProvenanceKeyring::default();
        for segment in raw.split(|c| c == '\n' || c == ';') {
            let trimmed = segment.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (kid, secret) = trimmed.split_once('=').ok_or_else(|| {
                "invalid keyring entry: expected `key_id=secret` separated by `;` or newlines"
                    .to_string()
            })?;
            let kid = kid.trim();
            validate_key_id(kid)?;
            if secret.is_empty() {
                return Err(format!("empty secret for key_id `{}` in keyring", kid));
            }
            if kr.named.iter().any(|(k, _)| k == kid) {
                return Err(format!("duplicate key_id `{}` in keyring", kid));
            }
            kr.named.push((kid.to_string(), secret.as_bytes().to_vec()));
        }
        if kr.named.is_empty() {
            return Err("keyring contains no `key_id=secret` entries".to_string());
        }
        Ok(kr)
    }

    fn lookup(&self, key_id: Option<&str>, seq: usize) -> Result<&[u8], String> {
        match key_id {
            Some(kid) => self
                .named
                .iter()
                .find(|(k, _)| k == kid)
                .map(|(_, v)| v.as_slice())
                .ok_or_else(|| {
                    format!(
                        "receipt log seq {} signed with unknown key_id `{}` (not present in verification keyring)",
                        seq, kid
                    )
                }),
            None => self.legacy_key.as_deref().ok_or_else(|| {
                format!(
                    "receipt log seq {} has no `key_id` (legacy format) and no unnamed legacy key was provided via --sign-key-env",
                    seq
                )
            }),
        }
    }
}

fn json_extract_str_field(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\":\"", key);
    let idx = line.find(&needle)?;
    let rest = &line[idx + needle.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn json_extract_usize_field(line: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{}\":", key);
    let idx = line.find(&needle)?;
    let rest = line[idx + needle.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

fn compute_chain_sha256(
    seq: usize,
    prev_chain_sha256: &str,
    witness_sha256: &str,
    block_sha256: &str,
    module_sha256: &str,
) -> String {
    let payload = format!(
        "{}|{}|{}|{}|{}",
        seq, prev_chain_sha256, witness_sha256, block_sha256, module_sha256
    );
    sha256_hex(payload.as_bytes())
}

fn compute_receipt_hmac(key: &[u8], chain_sha256: &str, key_id: Option<&str>) -> String {
    match key_id {
        Some(kid) => {
            let msg = format!("{}|{}", kid, chain_sha256);
            hmac_sha256_hex(key, msg.as_bytes())
        }
        None => hmac_sha256_hex(key, chain_sha256.as_bytes()),
    }
}

fn parse_and_verify_ledger(
    log_path: &Path,
    keyring: Option<&ProvenanceKeyring>,
) -> Result<Vec<ProvenanceReceipt>, String> {
    if !log_path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(log_path)
        .map_err(|e| format!("failed to read receipt log `{}`: {}", log_path.display(), e))?;
    let mut entries = Vec::new();
    let mut expected_prev = "0".repeat(64);
    let enforce_hmac = keyring.map(|kr| !kr.is_empty()).unwrap_or(false);

    for (idx, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let expected_seq = entries.len() + 1;
        let seq = json_extract_usize_field(line, "seq")
            .ok_or_else(|| format!("receipt log line {} missing valid `seq`", idx + 1))?;
        if seq != expected_seq {
            return Err(format!(
                "receipt log chain broken at line {}: expected seq {}, found {}",
                idx + 1,
                expected_seq,
                seq
            ));
        }
        let prev = json_extract_str_field(line, "prev_chain_sha256")
            .ok_or_else(|| format!("receipt log line {} missing `prev_chain_sha256`", idx + 1))?;
        if prev != expected_prev {
            return Err(format!(
                "receipt log chain broken at seq {}: expected prev_chain_sha256 {}, found {}",
                seq, expected_prev, prev
            ));
        }
        let witness_sha256 = json_extract_str_field(line, "witness_sha256")
            .ok_or_else(|| format!("receipt log line {} missing `witness_sha256`", idx + 1))?;
        let block_sha256 = json_extract_str_field(line, "block_sha256")
            .ok_or_else(|| format!("receipt log line {} missing `block_sha256`", idx + 1))?;
        let module_sha256 = json_extract_str_field(line, "module_sha256").unwrap_or_default();
        let chain_sha256 = json_extract_str_field(line, "chain_sha256")
            .ok_or_else(|| format!("receipt log line {} missing `chain_sha256`", idx + 1))?;
        let recomputed =
            compute_chain_sha256(seq, &prev, &witness_sha256, &block_sha256, &module_sha256);
        if !constant_time_eq(chain_sha256.as_bytes(), recomputed.as_bytes()) {
            return Err(format!(
                "receipt log tampered at seq {}: chain_sha256 mismatch",
                seq
            ));
        }
        let key_id = json_extract_str_field(line, "key_id");
        if let Some(ref kid) = key_id {
            validate_key_id(kid).map_err(|e| format!("receipt log seq {}: {}", seq, e))?;
        }
        let hmac_sha256 = json_extract_str_field(line, "hmac_sha256");
        if key_id.is_some() && hmac_sha256.is_none() {
            return Err(format!(
                "receipt log seq {} declares `key_id` without `hmac_sha256`",
                seq
            ));
        }
        if enforce_hmac {
            let kr = keyring.unwrap();
            let sig = hmac_sha256.as_deref().ok_or_else(|| {
                format!(
                    "receipt log seq {} is unsigned (missing `hmac_sha256`, required by verification key/keyring)",
                    seq
                )
            })?;
            let key = kr.lookup(key_id.as_deref(), seq)?;
            let expected_sig = compute_receipt_hmac(key, &chain_sha256, key_id.as_deref());
            if !constant_time_eq(sig.as_bytes(), expected_sig.as_bytes()) {
                return Err(match key_id.as_deref() {
                    Some(kid) => format!(
                        "receipt log seq {} failed HMAC-SHA256 signature verification (key_id `{}`)",
                        seq, kid
                    ),
                    None => format!(
                        "receipt log seq {} failed HMAC-SHA256 signature verification",
                        seq
                    ),
                });
            }
        }
        expected_prev = chain_sha256.clone();
        entries.push(ProvenanceReceipt {
            seq,
            prev_chain_sha256: prev,
            witness_sha256,
            block_sha256,
            module_sha256,
            chain_sha256,
            key_id,
            hmac_sha256,
        });
    }
    Ok(entries)
}

/// Append a hash-chained provenance receipt (with optional HMAC-SHA256 signature
/// and explicit `key_id` for rotated keyrings) to an external JSONL ledger,
/// verifying any existing chain before appending.
pub fn append_provenance_receipt_with_key_id(
    log_path: &Path,
    witness_sha256: &str,
    block_sha256: &str,
    module_sha256: &str,
    sign_key: Option<&[u8]>,
    key_id: Option<&str>,
    verify_keyring: Option<&ProvenanceKeyring>,
) -> Result<ProvenanceReceipt, String> {
    use std::io::Write;
    if let Some(kid) = key_id {
        validate_key_id(kid)?;
        if sign_key.is_none() {
            return Err("--key-id requires --sign-key-env".to_string());
        }
    }
    let effective_keyring: Option<ProvenanceKeyring> = match (verify_keyring, sign_key) {
        (Some(kr), Some(k)) => {
            let mut merged = kr.clone();
            match key_id {
                Some(kid) => merged.add_named_key(kid, k)?,
                None => {
                    if merged.legacy_key.is_none() {
                        merged.legacy_key = Some(k.to_vec());
                    }
                }
            }
            Some(merged)
        }
        (Some(kr), None) => Some(kr.clone()),
        (None, Some(k)) => {
            let mut kr = ProvenanceKeyring::default();
            match key_id {
                Some(kid) => kr.add_named_key(kid, k)?,
                None => kr.legacy_key = Some(k.to_vec()),
            }
            Some(kr)
        }
        (None, None) => None,
    };

    let existing = parse_and_verify_ledger(log_path, effective_keyring.as_ref())?;
    let seq = existing.len() + 1;
    let prev_chain_sha256 = existing
        .last()
        .map(|e| e.chain_sha256.clone())
        .unwrap_or_else(|| "0".repeat(64));
    let chain_sha256 = compute_chain_sha256(
        seq,
        &prev_chain_sha256,
        witness_sha256,
        block_sha256,
        module_sha256,
    );
    let hmac_sha256 = sign_key.map(|k| compute_receipt_hmac(k, &chain_sha256, key_id));

    let line = match (&hmac_sha256, key_id) {
        (Some(sig), Some(kid)) => format!(
            "{{\"schema\":\"vexil.provenance_receipt.v1\",\"seq\":{},\"prev_chain_sha256\":\"{}\",\"witness_sha256\":\"{}\",\"block_sha256\":\"{}\",\"module_sha256\":\"{}\",\"chain_sha256\":\"{}\",\"key_id\":\"{}\",\"hmac_sha256\":\"{}\"}}\n",
            seq, prev_chain_sha256, witness_sha256, block_sha256, module_sha256, chain_sha256, kid, sig
        ),
        (Some(sig), None) => format!(
            "{{\"schema\":\"vexil.provenance_receipt.v1\",\"seq\":{},\"prev_chain_sha256\":\"{}\",\"witness_sha256\":\"{}\",\"block_sha256\":\"{}\",\"module_sha256\":\"{}\",\"chain_sha256\":\"{}\",\"hmac_sha256\":\"{}\"}}\n",
            seq, prev_chain_sha256, witness_sha256, block_sha256, module_sha256, chain_sha256, sig
        ),
        (None, _) => format!(
            "{{\"schema\":\"vexil.provenance_receipt.v1\",\"seq\":{},\"prev_chain_sha256\":\"{}\",\"witness_sha256\":\"{}\",\"block_sha256\":\"{}\",\"module_sha256\":\"{}\",\"chain_sha256\":\"{}\"}}\n",
            seq, prev_chain_sha256, witness_sha256, block_sha256, module_sha256, chain_sha256
        ),
    };

    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create parent directory for receipt log `{}`: {}",
                    log_path.display(),
                    e
                )
            })?;
        }
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("failed to open receipt log `{}`: {}", log_path.display(), e))?;
    f.write_all(line.as_bytes())
        .map_err(|e| format!("failed to append receipt log `{}`: {}", log_path.display(), e))?;

    Ok(ProvenanceReceipt {
        seq,
        prev_chain_sha256,
        witness_sha256: witness_sha256.to_string(),
        block_sha256: block_sha256.to_string(),
        module_sha256: module_sha256.to_string(),
        chain_sha256,
        key_id: key_id.map(|s| s.to_string()),
        hmac_sha256,
    })
}

/// Append a hash-chained provenance receipt (with optional HMAC-SHA256 signature)
/// to an external JSONL ledger, verifying any existing chain before appending.
#[allow(dead_code)]
pub fn append_provenance_receipt(
    log_path: &Path,
    witness_sha256: &str,
    block_sha256: &str,
    module_sha256: &str,
    sign_key: Option<&[u8]>,
) -> Result<ProvenanceReceipt, String> {
    append_provenance_receipt_with_key_id(
        log_path,
        witness_sha256,
        block_sha256,
        module_sha256,
        sign_key,
        None,
        None,
    )
}

/// Verify the entire append-only provenance ledger (hash chain + optional rotated HMAC-SHA256 keyring)
/// and confirm a matching `(witness_sha256, block_sha256)` entry exists.
pub fn verify_provenance_receipt_with_keyring(
    log_path: &Path,
    witness_sha256: &str,
    block_sha256: &str,
    keyring: Option<&ProvenanceKeyring>,
) -> Result<VerifiedReceipt, String> {
    if !log_path.exists() {
        return Err(format!(
            "provenance receipt log `{}` does not exist",
            log_path.display()
        ));
    }
    let entries = parse_and_verify_ledger(log_path, keyring)?;
    for e in entries.iter().rev() {
        if constant_time_eq(e.witness_sha256.as_bytes(), witness_sha256.as_bytes())
            && constant_time_eq(e.block_sha256.as_bytes(), block_sha256.as_bytes())
        {
            return Ok(VerifiedReceipt {
                seq: e.seq,
                key_id: e.key_id.clone(),
            });
        }
    }
    Err(format!(
        "no verified provenance receipt in `{}` matches witness_sha256={} and block_sha256={}",
        log_path.display(),
        witness_sha256,
        block_sha256
    ))
}

/// Verify the entire append-only provenance ledger (hash chain + optional HMAC-SHA256)
/// and confirm a matching `(witness_sha256, block_sha256)` entry exists.
#[allow(dead_code)]
pub fn verify_provenance_receipt(
    log_path: &Path,
    witness_sha256: &str,
    block_sha256: &str,
    sign_key: Option<&[u8]>,
) -> Result<usize, String> {
    let kr = sign_key.map(|k| ProvenanceKeyring {
        named: Vec::new(),
        legacy_key: Some(k.to_vec()),
    });
    verify_provenance_receipt_with_keyring(log_path, witness_sha256, block_sha256, kr.as_ref())
        .map(|v| v.seq)
}

#[cfg(test)]
mod tests {
    #[test]
    fn lean_audit_ignores_aesop_unsafe_and_qualified_axiom_names() {
        let src = r#"
/-! The axiom checks live here; no sorry allowed. -/
theorem pfr_example : True := by
  aesop (add unsafe Set.sub_mem_sub, simp not_or)
def check (kind : Name) : Bool := kind == ``Lean.Parser.Command.axiom
"#;
        let a = audit_lean_source("RealWorld.lean", src);
        assert_eq!(a.sorry_count, 0);
        assert_eq!(a.custom_axiom_count, 0);
        assert_eq!(a.unsound_escape_count, 0);
    }

    use super::*;
    use vexil_verify::kernel::{CheckedStep, KERNEL_VERSION};

    fn sample_report() -> KernelReport {
        KernelReport {
            kernel_version: KERNEL_VERSION,
            witness_sha256: "a".repeat(64),
            module_sha256: "b".repeat(64),
            title: "Sample Krawczyk Root Enclosure".to_string(),
            axioms: vec![],
            steps: vec![CheckedStep {
                id: "s1".to_string(),
                rule: "krawczyk_1d".to_string(),
                summary: "unique root in [1.4142, 1.4143] with `sirs_pos_a`".to_string(),
                lean_conservation: None,
                lean_sylvester: None,
            }],
        }
    }

    #[test]
    fn lean_audit_ignores_comments_nested_blocks_and_strings() {
        let lean_src = r#"/-
  Zero sorry, zero admit, zero axiom.
  /- nested block comment mentioning sorry and admit -/
-/
-- Another comment: sorry
theorem ok_thm : True := by
  let _msg := "no sorry here either"
  trivial
"#;
        let a = audit_lean_source("Test.lean", lean_src);
        assert_eq!(a.theorem_count, 1);
        assert_eq!(a.sorry_count, 0);
        assert_eq!(a.custom_axiom_count, 0);

        let bad_lean = "theorem bad : True := by sorry\n";
        assert_eq!(audit_lean_source("Bad.lean", bad_lean).sorry_count, 1);
    }

    #[test]
    fn tex_preprint_uses_longtable_backticks_and_custom_filename() {
        let rep = sample_report();
        let opts = PreprintOptions {
            title: None,
            author: "Shlok Bendkule".to_string(),
            orcid: Some("0009-0004-8376-4387".to_string()),
            format: PreprintFormat::Tex,
            witness_filename: "witness.json".to_string(),
            source_filename: Some("proof.vxl".to_string()),
            lean_filename: None,
            output_filename: Some("my_custom.tex".to_string()),
        };
        let tex = render_preprint(&rep, None, &opts);
        assert!(tex.contains("\\begin{longtable}"));
        assert!(tex.contains("\\texttt{sirs\\_\\allowbreak{}pos\\_\\allowbreak{}a}"));
        let b = tex.find("\n% BEGIN VEXIL-VERIFIED\n").unwrap(); let e = tex[b..].find("\n% END VEXIL-VERIFIED\n").unwrap() + b; let vb = &tex[b..e]; assert!(!vb.contains('`'));
        assert!(tex.contains("vexil preprint --check my_custom.tex --witness witness.json"));
        assert!(verify_preprint_integrity(&tex).is_ok());

        let edited = tex.replace(
            "% TODO: State the governing equations, parameter regime, and notation.",
            "We study $f(x) = x^2 - 2$.",
        );
        assert!(verify_preprint_integrity(&edited).is_ok());
        assert!(verify_preprint_integrity(&edited.replace("1.4143", "1.4149")).is_err());
    }

    #[test]
    fn md_preprint_allows_prose_edits_and_catches_tamper() {
        let rep = sample_report();
        let lean = audit_lean_source("Proof.lean", "theorem root_ok : True := by trivial\n");
        let opts = PreprintOptions {
            title: Some("Custom Title".to_string()),
            author: "Shlok Bendkule".to_string(),
            orcid: None,
            format: PreprintFormat::Md,
            witness_filename: "witness.json".to_string(),
            source_filename: None,
            lean_filename: Some("Proof.lean".to_string()),
            output_filename: Some("draft.md".to_string()),
        };
        let md = render_preprint(&rep, Some(&lean), &opts);
        assert!(md.contains("1 theorems/lemmas, 0 `sorry`/`admit`"));
        assert!(md.contains("vexil preprint --check draft.md --witness witness.json"));
        assert!(verify_preprint_integrity(&md).is_ok());
        assert!(verify_preprint_integrity(&md.replace("1.4143", "1.4149")).is_err());
    }

    #[test]
    fn test_redteam_lean_char_literal_desync_and_interp_caught() {
        // Char literal '"' must NOT open string mode and hide subsequent `sorry`
        let sneak_char = r#"
def quote_char : Char := '"'
theorem forged : False := by sorry
def quote_close : Char := '"'
"#;
        let a = audit_lean_source("SneakChar.lean", sneak_char);
        assert_eq!(a.sorry_count, 1, "char literal '\"' hid sorry!");

        // Interpolated string s!"{...}" must NOT hide `sorry`
        let sneak_interp = r#"
def sneaky : String := s!"value = {(by sorry : Nat)}"
"#;
        let a2 = audit_lean_source("SneakInterp.lean", sneak_interp);
        assert_eq!(a2.sorry_count, 1, "interpolated string hid sorry!");

        // Prime identifiers like x' and f' must NOT trigger false positives
        let clean_primes = r#"
theorem prime_ok (x' y' : Nat) : x' + y' = x' + y' := rfl
#print axioms prime_ok
"#;
        let a3 = audit_lean_source("CleanPrimes.lean", clean_primes);
        assert_eq!(a3.theorem_count, 1);
        assert_eq!(a3.sorry_count, 0);
        assert_eq!(a3.custom_axiom_count, 0);
        assert_eq!(a3.unsound_escape_count, 0);
    }

    #[test]
    fn test_redteam_lean_private_axiom_and_unsound_escapes_caught() {
        let evil = r#"
private axiom cheat1 : False
protected axiom cheat2 : False
@[inline] axiom cheat3 : False
theorem t1 : False := sorryAx False false
theorem t2 : 1 = 1 := by native_decide
unsafe def bad_u : Nat := 0
@[implemented_by bad_u] def bad_impl : Nat := 1
"#;
        let a = audit_lean_source("Evil.lean", evil);
        assert_eq!(a.custom_axiom_count, 3, "missed private/protected/attr axiom");
        assert_eq!(a.sorry_count, 1, "missed sorryAx");
        assert!(a.unsound_escape_count >= 3, "missed native_decide/unsafe/implemented_by: {}", a.unsound_escape_count);
    }

    #[test]
    fn test_redteam_duplicate_sealed_block_and_iffalse_rejected() {
        let rep = sample_report();
        let opts = PreprintOptions {
            title: None,
            author: "Shlok Bendkule".to_string(),
            orcid: None,
            format: PreprintFormat::Tex,
            witness_filename: "witness.json".to_string(),
            source_filename: None,
            lean_filename: None,
            output_filename: Some("paper.tex".to_string()),
        };
        let tex = render_preprint(&rep, None, &opts);
        assert!(verify_preprint_integrity(&tex).is_ok());

        // Attack 1: append a second forged VEXIL-VERIFIED block
        let smuggled = format!(
            "{}\n% BEGIN VEXIL-VERIFIED\nFake claim: P = NP\n% END VEXIL-VERIFIED\n",
            tex
        );
        let err = verify_preprint_integrity(&smuggled).unwrap_err();
        assert!(err.contains("marker smuggling rejected"), "err={}", err);

        // Attack 2: hide the real VEXIL-VERIFIED block inside LaTeX \iffalse ... \fi
        let hidden = tex.replace(
            "% BEGIN VEXIL-VERIFIED",
            "\\iffalse\n% BEGIN VEXIL-VERIFIED",
        );
        let err2 = verify_preprint_integrity(&hidden).unwrap_err();
        assert!(err2.contains("\\iffalse"), "err2={}", err2);
    }

    #[test]
    fn test_provenance_receipt_chain_and_hmac_signing() {
        let dir = std::env::temp_dir().join(format!(
            "vexil_prov_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("provenance.jsonl");
        let key = b"ci-signing-key-outside-agent-scope";

        let w1 = "1".repeat(64);
        let b1 = "2".repeat(64);
        let m1 = "3".repeat(64);
        let r1 = append_provenance_receipt(&log, &w1, &b1, &m1, Some(key)).unwrap();
        assert_eq!(r1.seq, 1);
        assert_eq!(r1.prev_chain_sha256, "0".repeat(64));
        assert!(r1.hmac_sha256.is_some());

        let w2 = "4".repeat(64);
        let b2 = "5".repeat(64);
        let r2 = append_provenance_receipt(&log, &w2, &b2, "", Some(key)).unwrap();
        assert_eq!(r2.seq, 2);
        assert_eq!(r2.prev_chain_sha256, r1.chain_sha256);

        // Both entries verify with the real key
        assert_eq!(verify_provenance_receipt(&log, &w1, &b1, Some(key)).unwrap(), 1);
        assert_eq!(verify_provenance_receipt(&log, &w2, &b2, Some(key)).unwrap(), 2);

        // Wrong signing key must fail
        let err_key = verify_provenance_receipt(&log, &w2, &b2, Some(b"wrong-key")).unwrap_err();
        assert!(err_key.contains("HMAC-SHA256"), "err_key={}", err_key);

        // Agent re-hashing a different witness/block without ledger entry must fail
        let err_miss = verify_provenance_receipt(&log, &"9".repeat(64), &b2, Some(key)).unwrap_err();
        assert!(err_miss.contains("no verified provenance receipt"), "err_miss={}", err_miss);

        // Tampering with historical line 1 must break chain verification for seq 2
        let raw = fs::read_to_string(&log).unwrap();
        let tampered = raw.replacen(&w1, &"f".repeat(64), 1);
        fs::write(&log, tampered).unwrap();
        let err_tamper = verify_provenance_receipt(&log, &w2, &b2, Some(key)).unwrap_err();
        assert!(err_tamper.contains("tampered"), "err_tamper={}", err_tamper);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_byte_diff_reports_exact_line_col_and_byte() {
        let expected = "rule_1: 12345\nbound: 0.9912\nstatus: OK\n";
        let actual = "rule_1: 12345\nbound: 0.9913\nstatus: OK\n";
        let msg = first_byte_diff_summary(expected, actual);
        assert!(msg.contains("byte 26"), "msg={}", msg);
        assert!(msg.contains("block line 2, col 13"), "msg={}", msg);
        assert!(msg.contains("bound: 0.9912"), "msg={}", msg);
        assert!(msg.contains("bound: 0.9913"), "msg={}", msg);

        let truncated = "rule_1: 12345\n";
        let msg_eof = first_byte_diff_summary(expected, truncated);
        assert!(msg_eof.contains("byte 14"), "msg_eof={}", msg_eof);
        assert!(msg_eof.contains("block line 2, col 1"), "msg_eof={}", msg_eof);
        assert!(msg_eof.contains("<EOF>"), "msg_eof={}", msg_eof);
    }

    #[test]
    fn preprint_rename_and_copy_remain_witness_verified() {
        let dir = std::env::temp_dir().join(format!("vexil_q024_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let witness_path = dir.join("sample.witness.v1.json");
        let unsealed = r#"{"schema":"vexil.proof_witness.v1","module_sha256":"","title":"Q024 Rename Test","axioms":[],"steps":[{"id":"lin_1","rule":"ExactLinearConservation","name":"bal_1","coeffs":["1","-1"],"qty":["3","3"]}]}"#;
        let witness_json = vexil_verify::kernel::seal_witness_json(unsealed).unwrap();
        fs::write(&witness_path, witness_json).unwrap();

        for (fmt, orig_name, copy_name, placeholder) in [
            (PreprintFormat::Md, "gen_paper.md", "renamed_copy.md", "<preprint.md>"),
            (PreprintFormat::Tex, "gen_paper.tex", "renamed_copy.tex", "<preprint.tex>"),
        ] {
            let opts = PreprintOptions {
                title: Some("Q024 Rename Test".to_string()),
                author: "Shlok Bendkule".to_string(),
                orcid: Some("0009-0004-8376-4387".to_string()),
                format: fmt,
                witness_filename: "sample.witness.v1.json".to_string(),
                source_filename: None,
                lean_filename: None,
                output_filename: Some(orig_name.to_string()),
            };
            let (doc, _rep) = generate_preprint_from_files(&witness_path, None, None, &opts).unwrap();
            assert!(doc.contains(placeholder), "verified block should use canonical placeholder");

            // Verify against the renamed filename
            let sha = verify_preprint_against_witness(
                &doc,
                &witness_path,
                None,
                None,
                Some(copy_name.to_string()),
            )
            .expect("renamed preprint must still verify against witness");
            assert_eq!(sha.len(), 64);

            // Simulate a legacy v4.4.2-v4.4.4 block that embedded orig_name inside VEXIL-VERIFIED
            let legacy_doc_body = doc.replacen(placeholder, orig_name, 1);
            let (legacy_block, _) = match fmt {
                PreprintFormat::Tex => extract_sealed_block(&legacy_doc_body, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "", true).unwrap().unwrap(),
                PreprintFormat::Md => extract_sealed_block(&legacy_doc_body, BEGIN_MD, END_MD, HASH_PREFIX_MD, HASH_SUFFIX_MD, false).unwrap().unwrap(),
            };
            let legacy_sha = sha256_hex(legacy_block.as_bytes());
            let old_hash_line = match fmt {
                PreprintFormat::Tex => format!("{}{}", HASH_PREFIX_TEX, sha),
                PreprintFormat::Md => format!("{}{}{}", HASH_PREFIX_MD, sha, HASH_SUFFIX_MD),
            };
            let new_hash_line = match fmt {
                PreprintFormat::Tex => format!("{}{}", HASH_PREFIX_TEX, legacy_sha),
                PreprintFormat::Md => format!("{}{}{}", HASH_PREFIX_MD, legacy_sha, HASH_SUFFIX_MD),
            };
            let legacy_doc = legacy_doc_body.replace(&old_hash_line, &new_hash_line);
            assert!(
                verify_preprint_against_witness(&legacy_doc, &witness_path, None, None, Some(copy_name.to_string())).is_ok(),
                "legacy v4.4.2-v4.4.4 block must remain backward-compatible even after rename"
            );

            // Tampering any numerical/rule content in the renamed doc must still fail
            let tampered = doc.replace("(2 terms)", "(9 terms)");
            assert_ne!(tampered, doc);
            assert!(verify_preprint_against_witness(&tampered, &witness_path, None, None, Some(copy_name.to_string())).is_err());

            // Tampering a legacy v4.4.2-v4.4.4 block (even after re-hashing inline marker) must point at the tampered content, not the placeholder
            let tampered_legacy_body = legacy_doc.replace("(2 terms)", "(9 terms)");
            let (tampered_legacy_block, _) = match fmt {
                PreprintFormat::Tex => extract_sealed_block(&tampered_legacy_body, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "", true).unwrap().unwrap(),
                PreprintFormat::Md => extract_sealed_block(&tampered_legacy_body, BEGIN_MD, END_MD, HASH_PREFIX_MD, HASH_SUFFIX_MD, false).unwrap().unwrap(),
            };
            let tampered_legacy_sha = sha256_hex(tampered_legacy_block.as_bytes());
            let tampered_hash_line = match fmt {
                PreprintFormat::Tex => format!("{}{}", HASH_PREFIX_TEX, tampered_legacy_sha),
                PreprintFormat::Md => format!("{}{}{}", HASH_PREFIX_MD, tampered_legacy_sha, HASH_SUFFIX_MD),
            };
            let tampered_legacy = tampered_legacy_body.replace(&new_hash_line, &tampered_hash_line);
            let err_legacy = verify_preprint_against_witness(&tampered_legacy, &witness_path, None, None, Some(copy_name.to_string())).unwrap_err();
            assert!(err_legacy.contains("(9 terms)"), "err_legacy={}", err_legacy);
            assert!(!err_legacy.contains(placeholder), "err_legacy should diff against legacy expected: {}", err_legacy);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_provenance_key_id_rotation_and_keyring_verification() {
        let dir = std::env::temp_dir().join(format!("vexil_kid_rot_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("rotated.jsonl");

        let w1 = "a".repeat(64);
        let b1 = "b".repeat(64);
        let m1 = "c".repeat(64);
        let w2 = "d".repeat(64);
        let b2 = "e".repeat(64);
        let w3 = "1".repeat(64);
        let b3 = "2".repeat(64);

        let k_legacy = b"legacy-v445-secret";
        let k1 = b"ci-signing-key-2026-q4";
        let k2 = b"ci-signing-key-2027-q1";

        // Seq 1: legacy v4.4.2-v4.4.5 receipt without key_id
        let r1 = append_provenance_receipt(&log, &w1, &b1, &m1, Some(k_legacy)).unwrap();
        assert_eq!(r1.seq, 1);
        assert_eq!(r1.key_id, None);

        // Build keyring containing legacy + k1 to rotate cleanly on seq 2
        let mut kr1 = ProvenanceKeyring::parse_env_str("ci-2026-q4=ci-signing-key-2026-q4").unwrap();
        kr1.legacy_key = Some(k_legacy.to_vec());
        let r2 = append_provenance_receipt_with_key_id(
            &log,
            &w2,
            &b2,
            "",
            Some(k1),
            Some("ci-2026-q4"),
            Some(&kr1),
        )
        .unwrap();
        assert_eq!(r2.seq, 2);
        assert_eq!(r2.key_id.as_deref(), Some("ci-2026-q4"));

        // Rotate again to k2 for seq 3 using keyring with both old and new keys
        let mut kr2 = ProvenanceKeyring::parse_env_str(
            "ci-2026-q4=ci-signing-key-2026-q4;ci-2027-q1=ci-signing-key-2027-q1",
        )
        .unwrap();
        kr2.legacy_key = Some(k_legacy.to_vec());
        let r3 = append_provenance_receipt_with_key_id(
            &log,
            &w3,
            &b3,
            "",
            Some(k2),
            Some("ci-2027-q1"),
            Some(&kr2),
        )
        .unwrap();
        assert_eq!(r3.seq, 3);
        assert_eq!(r3.key_id.as_deref(), Some("ci-2027-q1"));

        // Verify all 3 historical entries with the rotated keyring
        let v1 = verify_provenance_receipt_with_keyring(&log, &w1, &b1, Some(&kr2)).unwrap();
        assert_eq!(v1, VerifiedReceipt { seq: 1, key_id: None });
        let v2 = verify_provenance_receipt_with_keyring(&log, &w2, &b2, Some(&kr2)).unwrap();
        assert_eq!(
            v2,
            VerifiedReceipt {
                seq: 2,
                key_id: Some("ci-2026-q4".to_string())
            }
        );
        let v3 = verify_provenance_receipt_with_keyring(&log, &w3, &b3, Some(&kr2)).unwrap();
        assert_eq!(
            v3,
            VerifiedReceipt {
                seq: 3,
                key_id: Some("ci-2027-q1".to_string())
            }
        );

        // Missing old key in keyring must fail chain verification
        let mut kr_missing_old =
            ProvenanceKeyring::parse_env_str("ci-2027-q1=ci-signing-key-2027-q1").unwrap();
        kr_missing_old.legacy_key = Some(k_legacy.to_vec());
        let err_unknown =
            verify_provenance_receipt_with_keyring(&log, &w3, &b3, Some(&kr_missing_old))
                .unwrap_err();
        assert!(err_unknown.contains("unknown key_id `ci-2026-q4`"), "err={}", err_unknown);

        // Wrong secret for k2 must fail HMAC verification with key_id in message
        let mut kr_bad_k2 = ProvenanceKeyring::parse_env_str(
            "ci-2026-q4=ci-signing-key-2026-q4;ci-2027-q1=wrong-secret",
        )
        .unwrap();
        kr_bad_k2.legacy_key = Some(k_legacy.to_vec());
        let err_bad =
            verify_provenance_receipt_with_keyring(&log, &w3, &b3, Some(&kr_bad_k2)).unwrap_err();
        assert!(err_bad.contains("ci-2027-q1"), "err={}", err_bad);

        // Tampering key_id in ledger JSONL (swapping ci-2027-q1 -> ci-2026-q4) must fail HMAC
        let raw = fs::read_to_string(&log).unwrap();
        let swapped = raw.replace("\"key_id\":\"ci-2027-q1\"", "\"key_id\":\"ci-2026-q4\"");
        fs::write(&log, swapped).unwrap();
        let err_swap =
            verify_provenance_receipt_with_keyring(&log, &w3, &b3, Some(&kr2)).unwrap_err();
        assert!(err_swap.contains("HMAC-SHA256"), "err={}", err_swap);

        // Invalid key_id characters must be rejected
        assert!(validate_key_id("bad key!").is_err());
        assert!(validate_key_id("a|b").is_err());
        assert!(validate_key_id("").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_lean_audit_detailed_line_numbers_and_sarif() {
        let src = "/- multi-line comment\nsorry\n-/\n\naxiom magic : False\ntheorem t1 : True := by\n  sorry\ntheorem t2 : True := by\n  native_decide\n";
        let (audit, findings) = audit_lean_source_detailed("./proofs/Demo.lean", src);
        assert_eq!(audit.custom_axiom_count, 1);
        assert_eq!(audit.sorry_count, 1);
        assert_eq!(audit.unsound_escape_count, 1);
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].rule_id, "VXL-LEAN-002");
        assert_eq!(findings[0].line, 5);
        assert_eq!(findings[1].rule_id, "VXL-LEAN-001");
        assert_eq!(findings[1].line, 7);
        assert_eq!(findings[2].rule_id, "VXL-LEAN-003");
        assert_eq!(findings[2].line, 9);

        let sarif = format_lean_audit_sarif(&findings, "4.4.5");
        assert!(sarif.contains("\"version\": \"2.1.0\""));
        assert!(sarif.contains("\"uri\": \"proofs/Demo.lean\""));
        assert!(sarif.contains("\"startLine\": 5"));
        assert!(sarif.contains("\"startLine\": 7"));
        assert!(sarif.contains("\"startLine\": 9"));
        assert!(sarif.contains("\"ruleId\": \"VXL-LEAN-001\""));
        assert!(sarif.contains("\"ruleId\": \"VXL-LEAN-002\""));
        assert!(sarif.contains("\"ruleId\": \"VXL-LEAN-003\""));

        let empty_sarif = format_lean_audit_sarif(&[], "4.4.5");
        assert!(empty_sarif.contains("\"results\": []"));
    }
}
