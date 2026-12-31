//! Deterministic, tamper-evident arXiv-ready preprint generator (`vexil preprint`).
//!
//! Zero external crates. Runs `vexil-kernel-1.2` verification BEFORE emitting any
//! preprint, splices every checked rule, bound, axiom, and SHA-256 hash mechanically
//! from the verified `KernelReport`, and seals the verified block with a SHA-256
//! integrity marker so authors can freely edit narrative prose and prove with
//! `vexil preprint --check <paper.tex|paper.md>` that no verified number was altered.

use std::fs;
use std::path::Path;
use vexil_verify::kernel::{kernel_check_witness_with_source, KernelReport};
use vexil_verify::sha256_hex;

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
}

#[derive(Debug, Clone)]
pub struct LeanAudit {
    pub filename: String,
    pub sha256: String,
    pub theorem_count: usize,
    pub sorry_count: usize,
    pub custom_axiom_count: usize,
}

pub fn audit_lean_source(filename: &str, text: &str) -> LeanAudit {
    let mut theorem_count = 0usize;
    let mut sorry_count = 0usize;
    let mut custom_axiom_count = 0usize;
    for raw in text.lines() {
        let line = raw.split("--").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("theorem ")
            || line.starts_with("lemma ")
            || line.starts_with("private theorem ")
            || line.starts_with("private lemma ")
        {
            theorem_count += 1;
        }
        if line.starts_with("axiom ") || line.contains(" axiom ") {
            custom_axiom_count += 1;
        }
        for tok in line.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if tok == "sorry" || tok == "admit" {
                sorry_count += 1;
            }
        }
    }
    LeanAudit {
        filename: filename.to_string(),
        sha256: sha256_hex(text.as_bytes()),
        theorem_count,
        sorry_count,
        custom_axiom_count,
    }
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

fn md_escape_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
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
        let fname = opts
            .lean_filename
            .clone()
            .unwrap_or_else(|| lp.file_name().and_then(|n| n.to_str()).unwrap_or("proof.lean").to_string());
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

fn render_tex(report: &KernelReport, lean: Option<&LeanAudit>, opts: &PreprintOptions) -> String {
    let title = opts
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(if report.title.trim().is_empty() {
            "Computer-Assisted Verification Preprint"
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

    let mut verified_block = String::new();
    verified_block.push_str("\\section{Verified Certificates \\& Kernel Audit}\n");
    verified_block.push_str(&format!(
        "All numerical and algebraic checks below were independently verified by \\texttt{{{}}} \
         ({} checked rules; witness SHA-256 \\texttt{{{}}}).\n\n",
        latex_escape(report.kernel_version),
        report.steps.len(),
        latex_escape(&report.witness_sha256),
    ));

    verified_block.push_str("\\begin{table}[h]\n\\centering\n\\small\n");
    verified_block.push_str("\\begin{tabular}{llp{7.8cm}}\n\\toprule\n");
    verified_block.push_str("\\textbf{Step ID} & \\textbf{Rule} & \\textbf{Verified Certificate Summary} \\\\\n\\midrule\n");
    for st in &report.steps {
        verified_block.push_str(&format!(
            "\\texttt{{{}}} & \\texttt{{{}}} & {} \\\\\n",
            latex_escape(&st.id),
            latex_escape(&st.rule),
            latex_escape(&st.summary),
        ));
    }
    verified_block.push_str("\\bottomrule\n\\end{tabular}\n");
    verified_block.push_str("\\caption{Machine-verified certificate table spliced directly from the witness by \\texttt{vexil preprint}.}\n");
    verified_block.push_str("\\end{table}\n\n");

    verified_block.push_str("\\section{Trusted Computing Base (TCB) \\& Rigor Scope}\n");
    verified_block.push_str("\\begin{itemize}\n");
    verified_block.push_str(&format!(
        "  \\item \\textbf{{Numerical / Interval Kernel}}: \\texttt{{{}}} (pure-Rust, zero external crates, outward-rounded IEEE-754 interval arithmetic without FMA). Not itself formally verified in Lean 4.\n",
        latex_escape(report.kernel_version)
    ));
    if !report.module_sha256.is_empty() {
        verified_block.push_str(&format!(
            "  \\item \\textbf{{Source Module Binding}}: AST SHA-256 \\texttt{{{}}}.\n",
            latex_escape(&report.module_sha256)
        ));
    }
    if report.axioms.is_empty() {
        verified_block.push_str("  \\item \\textbf{External / Opaque Axioms}: 0 (all steps checked natively).\n");
    } else {
        let joined = report
            .axioms
            .iter()
            .map(|a| format!("\\texttt{{{}}}", latex_escape(a)))
            .collect::<Vec<_>>()
            .join(", ");
        verified_block.push_str(&format!(
            "  \\item \\textbf{{External / Opaque Axioms ({})}}: {}.\n",
            report.axioms.len(),
            joined
        ));
    }
    if let Some(la) = lean {
        verified_block.push_str(&format!(
            "  \\item \\textbf{{Lean 4 Formal Stage}}: \\texttt{{{}}} ({} theorems/lemmas, {} \\texttt{{sorry}}/\\texttt{{admit}}, {} custom axioms; SHA-256 \\texttt{{{}}}).\n",
            latex_escape(&la.filename),
            la.theorem_count,
            la.sorry_count,
            la.custom_axiom_count,
            latex_escape(&la.sha256),
        ));
    } else {
        verified_block.push_str("  \\item \\textbf{Lean 4 Formal Stage}: None attached to this preprint invocation.\n");
    }
    verified_block.push_str("\\end{itemize}\n\n");

    let repro_cmd = match &opts.source_filename {
        Some(sf) => format!(
            "vexil kernel-check {} --source {}",
            opts.witness_filename, sf
        ),
        None => format!("vexil kernel-check {}", opts.witness_filename),
    };
    verified_block.push_str("\\section{One-Command Independent Reproduction}\n");
    verified_block.push_str("\\begin{verbatim}\n");
    verified_block.push_str(&repro_cmd);
    verified_block.push('\n');
    verified_block.push_str("vexil preprint --check paper.tex\n");
    verified_block.push_str("\\end{verbatim}\n");

    let block_hash = sha256_hex(verified_block.as_bytes());

    let mut out = String::new();
    out.push_str("% Generated by `vexil preprint` (arXiv-ready LaTeX)\n");
    out.push_str("% Edit prose freely outside the VEXIL-VERIFIED block, then run `vexil preprint --check <file>.tex`.\n");
    out.push_str("\\documentclass[11pt]{article}\n");
    out.push_str("\\usepackage[margin=1in]{geometry}\n");
    out.push_str("\\usepackage{amsmath,amssymb,booktabs,hyperref}\n\n");
    out.push_str(&format!("\\title{{{}}}\n", latex_escape(title)));
    out.push_str(&format!("\\author{{{}}}\n", author_line));
    out.push_str("\\date{\\today}\n\n");
    out.push_str("\\begin{document}\n\\maketitle\n\n");

    out.push_str("% BEGIN HUMAN-EDITABLE: Abstract & Motivation\n");
    out.push_str("\\begin{abstract}\n");
    out.push_str(&format!(
        "We present a computer-assisted verification of \\emph{{{}}}. \
         All {} certificate steps are independently checked by \\texttt{{{}}} \
         (witness SHA-256 \\texttt{{{}}}). \
         % TODO: Expand domain motivation and main theorem statement.\n",
        latex_escape(title),
        report.steps.len(),
        latex_escape(report.kernel_version),
        latex_escape(&report.witness_sha256[..16.min(report.witness_sha256.len())]),
    ));
    out.push_str("\\end{abstract}\n\n");
    out.push_str("\\section{Problem Statement \\& Mathematical Model}\n");
    out.push_str("% TODO: Describe the governing equations, parameter domain, and notation.\n\n");
    out.push_str("% END HUMAN-EDITABLE\n\n");

    out.push_str(BEGIN_TEX);
    out.push('\n');
    out.push_str(&verified_block);
    out.push_str(END_TEX);
    out.push('\n');
    out.push_str(HASH_PREFIX_TEX);
    out.push_str(&block_hash);
    out.push_str("\n\n");

    out.push_str("% BEGIN HUMAN-EDITABLE: Limitations & Discussion\n");
    out.push_str("\\section{Limitations \\& Scope}\n");
    out.push_str(
        "This preprint reports only the claims certified by the listed certificate steps and \
         attached Lean 4 theorems (if any). It has not been externally peer-reviewed; \
         independent third-party reproduction via the commands above is explicitly invited.\n\n",
    );
    out.push_str("% END HUMAN-EDITABLE\n\n");
    out.push_str("\\end{document}\n");
    out
}

fn render_md(report: &KernelReport, lean: Option<&LeanAudit>, opts: &PreprintOptions) -> String {
    let title = opts
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(if report.title.trim().is_empty() {
            "Computer-Assisted Verification Preprint"
        } else {
            &report.title
        });

    let mut verified_block = String::new();
    verified_block.push_str("## Verified Certificates & Kernel Audit\n\n");
    verified_block.push_str(&format!(
        "- **Kernel**: `{}` ({} rules checked)\n",
        report.kernel_version,
        report.steps.len()
    ));
    verified_block.push_str(&format!("- **Witness SHA-256**: `{}`\n", report.witness_sha256));
    if !report.module_sha256.is_empty() {
        verified_block.push_str(&format!("- **Source Module AST SHA-256**: `{}`\n", report.module_sha256));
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
        verified_block.push_str(&format!(
            "- **Lean 4 Formal Stage**: `{}` ({} theorems/lemmas, {} `sorry`/`admit`, {} custom axioms; SHA-256 `{}`)\n",
            la.filename, la.theorem_count, la.sorry_count, la.custom_axiom_count, la.sha256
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
    verified_block.push_str("vexil preprint --check paper.md\n```\n");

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
    out.push_str("## Abstract\n\n");
    out.push_str(&format!(
        "Computer-assisted verification of **{}** ({} rules checked by `{}`). \
         *(Edit this prose freely, then run `vexil preprint --check paper.md` to confirm all verified numbers remain intact.)*\n\n",
        title,
        report.steps.len(),
        report.kernel_version,
    ));
    out.push_str("## Problem Statement & Mathematical Model\n\n");
    out.push_str("*(TODO: Add governing equations, assumptions, and domain motivation.)*\n\n");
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

/// Verify that the VEXIL-VERIFIED block inside a `.tex` or `.md` preprint has not been tampered with.
pub fn verify_preprint_integrity(doc: &str) -> Result<String, String> {
    if let Some((block, recorded)) = extract_sealed_block(doc, BEGIN_TEX, END_TEX, HASH_PREFIX_TEX, "") {
        let actual = sha256_hex(block.as_bytes());
        if actual == recorded {
            return Ok(actual);
        }
        return Err(format!(
            "VEXIL-VERIFIED block tampered! expected SHA-256 {}, actual {}",
            recorded, actual
        ));
    }
    if let Some((block, recorded)) =
        extract_sealed_block(doc, BEGIN_MD, END_MD, HASH_PREFIX_MD, HASH_SUFFIX_MD)
    {
        let actual = sha256_hex(block.as_bytes());
        if actual == recorded {
            return Ok(actual);
        }
        return Err(format!(
            "VEXIL-VERIFIED block tampered! expected SHA-256 {}, actual {}",
            recorded, actual
        ));
    }
    Err("no VEXIL-VERIFIED block and SHA-256 integrity marker found in document".to_string())
}

fn extract_sealed_block<'a>(
    doc: &'a str,
    begin: &str,
    end: &str,
    hash_prefix: &str,
    hash_suffix: &str,
) -> Option<(&'a str, String)> {
    let b_idx = doc.find(begin)?;
    let after_begin = &doc[b_idx + begin.len()..];
    let after_begin = after_begin.strip_prefix('\n').or_else(|| after_begin.strip_prefix("\r\n"))?;
    let e_idx = after_begin.find(end)?;
    let block = &after_begin[..e_idx];
    let after_end = &after_begin[e_idx + end.len()..];
    let h_idx = after_end.find(hash_prefix)?;
    let h_rest = &after_end[h_idx + hash_prefix.len()..];
    let h_line = h_rest.lines().next()?.trim();
    let recorded = if !hash_suffix.is_empty() {
        h_line.strip_suffix(hash_suffix)?.trim()
    } else {
        h_line
    };
    if recorded.len() == 64 && recorded.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some((block, recorded.to_ascii_lowercase()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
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
                summary: "unique root in [1.4142, 1.4143] with contraction 0.01".to_string(),
                lean_conservation: None,
                lean_sylvester: None,
            }],
        }
    }

    #[test]
    fn tex_preprint_allows_prose_edits_and_catches_tamper() {
        let rep = sample_report();
        let opts = PreprintOptions {
            title: None,
            author: "Shlok Bendkule".to_string(),
            orcid: Some("0009-0004-8376-4387".to_string()),
            format: PreprintFormat::Tex,
            witness_filename: "witness.json".to_string(),
            source_filename: Some("proof.vxl".to_string()),
            lean_filename: None,
        };
        let tex = render_preprint(&rep, None, &opts);
        assert!(verify_preprint_integrity(&tex).is_ok());

        // Editing prose outside the VEXIL-VERIFIED block MUST still pass!
        let edited_prose = tex.replace(
            "% TODO: Describe the governing equations, parameter domain, and notation.",
            "We consider $f(x) = x^2 - 2$ on $[1.4142, 1.4143]$.",
        );
        assert!(verify_preprint_integrity(&edited_prose).is_ok());

        // Altering 1 digit inside the verified block MUST fail!
        let tampered = edited_prose.replace("1.4143", "1.4149");
        assert!(verify_preprint_integrity(&tampered).is_err());
    }

    #[test]
    fn md_preprint_allows_prose_edits_and_catches_tamper() {
        let rep = sample_report();
        let lean = audit_lean_source("Proof.lean", "theorem root_ok : True := by trivial\n");
        assert_eq!(lean.theorem_count, 1);
        assert_eq!(lean.sorry_count, 0);
        let opts = PreprintOptions {
            title: Some("Custom Title".to_string()),
            author: "Shlok Bendkule".to_string(),
            orcid: None,
            format: PreprintFormat::Md,
            witness_filename: "witness.json".to_string(),
            source_filename: None,
            lean_filename: Some("Proof.lean".to_string()),
        };
        let md = render_preprint(&rep, Some(&lean), &opts);
        assert!(md.contains("1 theorems/lemmas, 0 `sorry`/`admit`"));
        assert!(verify_preprint_integrity(&md).is_ok());

        let tampered = md.replace("contraction 0.01", "contraction 0.00");
        assert!(verify_preprint_integrity(&tampered).is_err());
    }
}
