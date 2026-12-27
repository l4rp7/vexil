//! Document analysis, Causal Error Graph diagnostics, Verified Speculative Patches,
//! Split-Hash hover & symbol graph, Oracle JSON, Human Audit emission,
//! context-aware completions, document symbols, and canonical formatting.

use std::collections::BTreeSet;
use vexil_ast::{split_hash_fn, Expr, ExprKind, FnDecl, Module, Ownership, Stmt};
use vexil_lexer::{LexError, Span, Token, TokenKind};
use vexil_parser::ParseError;
use vexil_typeck::{CheckResult, Diagnostic};

use crate::json::{parse_json, JsonValue};
use crate::position::{
    byte_range_to_lsp_range, offset_to_position, position_to_offset, span_to_range, Position, Range,
};

// LSP 3.17 CompletionItemKind constants
const COMPLETION_KIND_FUNCTION: i64 = 3;
const COMPLETION_KIND_CONSTRUCTOR: i64 = 4;
const COMPLETION_KIND_ENUM: i64 = 13;
const COMPLETION_KIND_KEYWORD: i64 = 14;
const COMPLETION_KIND_ENUM_MEMBER: i64 = 20;
const COMPLETION_KIND_STRUCT: i64 = 22;

// LSP 3.17 SymbolKind constants
const SYMBOL_KIND_FIELD: i64 = 8;
const SYMBOL_KIND_ENUM: i64 = 10;
const SYMBOL_KIND_FUNCTION: i64 = 12;
const SYMBOL_KIND_ENUM_MEMBER: i64 = 22;
const SYMBOL_KIND_STRUCT: i64 = 23;

const VEXIL_KEYWORDS: &[(&str, &str)] = &[
    ("mod", "keyword: module declaration"),
    ("use", "keyword: import declaration"),
    ("type", "keyword: struct type declaration"),
    ("enum", "keyword: enum declaration"),
    ("fn", "keyword: function declaration"),
    ("let", "keyword: immutable binding"),
    ("mut", "keyword: mutable binding"),
    ("own", "keyword: affine owned binding"),
    ("ref", "keyword: shared lexical reference"),
    ("if", "keyword: conditional branch"),
    ("else", "keyword: alternate branch"),
    ("while", "keyword: conditional loop"),
    ("for", "keyword: range or collection loop"),
    ("in", "keyword: loop iterator"),
    ("break", "keyword: exit innermost loop"),
    ("continue", "keyword: advance to next loop iteration"),
    ("match", "keyword: exhaustive pattern match"),
    ("guard", "keyword: early-exit precondition guard"),
    ("return", "keyword: return from function"),
    ("fail", "keyword: return error result"),
    ("pre", "keyword: function precondition contract"),
    ("post", "keyword: function postcondition contract"),
    ("test", "keyword: inline test block"),
    ("ui", "keyword: UI component declaration"),
    ("tokens", "keyword: design tokens block"),
    ("new", "keyword: struct constructor"),
    ("true", "keyword: boolean literal true"),
    ("false", "keyword: boolean literal false"),
    ("and", "keyword: logical conjunction"),
    ("or", "keyword: logical disjunction"),
    ("not", "keyword: logical negation"),
    ("int", "primitive type: 64-bit signed integer"),
    ("uint", "primitive type: 64-bit unsigned integer"),
    ("float", "primitive type: 64-bit floating point"),
    ("bool", "primitive type: boolean"),
    ("str", "primitive type: UTF-8 string"),
    ("void", "primitive type: unit / void"),
];

const VEXIL_BUILTINS: &[(&str, i64, &str)] = &[
    ("Some", COMPLETION_KIND_CONSTRUCTOR, "Some(value: T) -> Option[T]"),
    ("None", COMPLETION_KIND_CONSTRUCTOR, "None() -> Option[T]"),
    ("Ok", COMPLETION_KIND_CONSTRUCTOR, "Ok(value: T) -> Result[T, E]"),
    ("Err", COMPLETION_KIND_CONSTRUCTOR, "Err(error: E) -> Result[T, E]"),
    ("is_some", COMPLETION_KIND_FUNCTION, "fn is_some(opt: Option[T]) @[pure] -> bool"),
    ("is_none", COMPLETION_KIND_FUNCTION, "fn is_none(opt: Option[T]) @[pure] -> bool"),
    ("unwrap_or", COMPLETION_KIND_FUNCTION, "fn unwrap_or(opt: Option[T], default: T) @[pure] -> T"),
    ("is_ok", COMPLETION_KIND_FUNCTION, "fn is_ok(res: Result[T, E]) @[pure] -> bool"),
    ("is_err", COMPLETION_KIND_FUNCTION, "fn is_err(res: Result[T, E]) @[pure] -> bool"),
    ("map_new", COMPLETION_KIND_FUNCTION, "fn map_new() @[pure] -> Map[K, V]"),
    ("map_set", COMPLETION_KIND_FUNCTION, "fn map_set(m: Map[K, V], key: K, val: V) @[pure] -> void"),
    ("map_get", COMPLETION_KIND_FUNCTION, "fn map_get(m: Map[K, V], key: K) @[pure] -> Option[V]"),
    ("map_has", COMPLETION_KIND_FUNCTION, "fn map_has(m: Map[K, V], key: K) @[pure] -> bool"),
    ("map_keys", COMPLETION_KIND_FUNCTION, "fn map_keys(m: Map[K, V]) @[pure] -> List[K]"),
    ("map_remove", COMPLETION_KIND_FUNCTION, "fn map_remove(m: Map[K, V], key: K) @[pure] -> bool"),
    ("len", COMPLETION_KIND_FUNCTION, "fn len(xs: List[T] | Map[K, V] | str) @[pure] -> int"),
    ("list_push", COMPLETION_KIND_FUNCTION, "fn list_push(xs: List[T], val: T) @[pure] -> List[T]"),
    ("list_pop", COMPLETION_KIND_FUNCTION, "fn list_pop(xs: List[T]) @[pure] -> Option[T]"),
    ("list_sum", COMPLETION_KIND_FUNCTION, "fn list_sum(xs: List[int] | List[float]) @[pure] -> int | float"),
    ("list_min", COMPLETION_KIND_FUNCTION, "fn list_min(xs: List[int] | List[float]) @[pure] -> Option[int | float]"),
    ("list_max", COMPLETION_KIND_FUNCTION, "fn list_max(xs: List[int] | List[float]) @[pure] -> Option[int | float]"),
    ("str_split", COMPLETION_KIND_FUNCTION, "fn str_split(s: str, delim: str) @[pure] -> List[str]"),
    ("str_join", COMPLETION_KIND_FUNCTION, "fn str_join(parts: List[str], sep: str) @[pure] -> str"),
    ("str_replace", COMPLETION_KIND_FUNCTION, "fn str_replace(s: str, from: str, to: str) @[pure] -> str"),
    ("str_trim", COMPLETION_KIND_FUNCTION, "fn str_trim(s: str) @[pure] -> str"),
    ("str_starts_with", COMPLETION_KIND_FUNCTION, "fn str_starts_with(s: str, prefix: str) @[pure] -> bool"),
    ("str_ends_with", COMPLETION_KIND_FUNCTION, "fn str_ends_with(s: str, suffix: str) @[pure] -> bool"),
    ("str_to_int", COMPLETION_KIND_FUNCTION, "fn str_to_int(s: str) @[pure] -> Result[int, str]"),
    ("str_to_float", COMPLETION_KIND_FUNCTION, "fn str_to_float(s: str) @[pure] -> Result[float, str]"),
    ("arg_count", COMPLETION_KIND_FUNCTION, "fn arg_count() @[io] -> int"),
    ("arg_get", COMPLETION_KIND_FUNCTION, "fn arg_get(idx: int) @[io] -> Option[str]"),
    ("env_get", COMPLETION_KIND_FUNCTION, "fn env_get(key: str) @[io] -> Option[str]"),
    ("read_line", COMPLETION_KIND_FUNCTION, "fn read_line() @[io] -> Option[str]"),
    ("fs_append", COMPLETION_KIND_FUNCTION, "fn fs_append(path: str, data: str) @[fs] -> Result[int, str]"),
    ("print", COMPLETION_KIND_FUNCTION, "fn print(v: int) @[io] -> void"),
    ("println", COMPLETION_KIND_FUNCTION, "fn println(s: str) @[io] -> void"),
    ("assert", COMPLETION_KIND_FUNCTION, "fn assert(cond: bool) @[pure] -> void"),
];

const VEXIL_EFFECTS: &[(&str, &str)] = &[
    ("io", "algebraic effect: console and standard I/O"),
    ("net", "algebraic effect: network access"),
    ("fs", "algebraic effect: filesystem access"),
    ("dom", "algebraic effect: DOM / UI mutation"),
    ("rand", "algebraic effect: non-deterministic randomness"),
    ("clock", "algebraic effect: system clock / time"),
    ("async", "algebraic effect: structured concurrency tasks and channels"),
];

pub struct DocumentState {
    pub uri: String,
    pub version: i64,
    pub text: String,
    pub tokens: Vec<Token>,
    pub lex_errors: Vec<LexError>,
    pub module: Module,
    pub parse_errors: Vec<ParseError>,
    pub check_result: CheckResult,
    pub pre_errors: Vec<String>,
}

impl DocumentState {
    pub fn analyze(uri: String, version: i64, text: String) -> Self {
        let (tokens, lex_errors) = vexil_lexer::tokenize(&text);
        let (_parsed_mod, parse_errors) = vexil_parser::parse(&tokens);
        let (module, check_result, pre_errors) =
            vexil_typeck::check_with_speculative_patches(&text);
        DocumentState {
            uri,
            version,
            text,
            tokens,
            lex_errors,
            module,
            parse_errors,
            check_result,
            pre_errors,
        }
    }

    pub fn publish_diagnostics_params(&self) -> JsonValue {
        let mut items = Vec::new();

        for le in &self.lex_errors {
            items.push(JsonValue::object(vec![
                ("range", span_to_range(&self.text, le.span).to_json()),
                ("severity", JsonValue::Int(1)),
                ("code", JsonValue::Str("VXL-LEX".to_string())),
                ("source", JsonValue::Str("vexil".to_string())),
                ("message", JsonValue::Str(le.message.clone())),
            ]));
        }

        for pe in &self.parse_errors {
            items.push(JsonValue::object(vec![
                ("range", span_to_range(&self.text, pe.span).to_json()),
                ("severity", JsonValue::Int(1)),
                ("code", JsonValue::Str("VXL-SYN".to_string())),
                ("source", JsonValue::Str("vexil".to_string())),
                ("message", JsonValue::Str(pe.message.clone())),
            ]));
        }

        for d in &self.check_result.diagnostics {
            items.push(diagnostic_to_lsp(&self.text, d));
        }

        JsonValue::object(vec![
            ("uri", JsonValue::Str(self.uri.clone())),
            ("version", JsonValue::Int(self.version)),
            ("diagnostics", JsonValue::Array(items)),
        ])
    }

    pub fn code_actions(&self, range: Range) -> JsonValue {
        let mut actions = Vec::new();
        for d in &self.check_result.diagnostics {
            let diag_range = span_to_range(&self.text, d.span);
            for p in &d.patches {
                if !p.verified_resolves_error {
                    continue;
                }
                let patch_range = byte_range_to_lsp_range(&self.text, p.start, p.end);
                if !diag_range.overlaps(range) && !patch_range.overlaps(range) {
                    continue;
                }
                let text_edit = JsonValue::object(vec![
                    ("range", patch_range.to_json()),
                    ("newText", JsonValue::Str(p.replacement.clone())),
                ]);
                let workspace_edit = JsonValue::object(vec![(
                    "changes",
                    JsonValue::Object(vec![(self.uri.clone(), JsonValue::Array(vec![text_edit]))]),
                )]);
                let action = JsonValue::object(vec![
                    ("title", JsonValue::Str(p.description.clone())),
                    ("kind", JsonValue::Str("quickfix".to_string())),
                    ("isPreferred", JsonValue::Bool(true)),
                    (
                        "diagnostics",
                        JsonValue::Array(vec![diagnostic_to_lsp(&self.text, d)]),
                    ),
                    ("edit", workspace_edit),
                    (
                        "data",
                        JsonValue::object(vec![
                            ("verified", JsonValue::Bool(true)),
                            ("diagnosticCode", JsonValue::Str(d.code.clone())),
                            (
                                "byteSpan",
                                JsonValue::Array(vec![
                                    JsonValue::Int(p.start as i64),
                                    JsonValue::Int(p.end as i64),
                                ]),
                            ),
                        ]),
                    ),
                ]);
                actions.push(action);
            }
        }
        let mut batch: Vec<&vexil_typeck::VerifiedPatch> = self
            .check_result
            .diagnostics
            .iter()
            .flat_map(|d| d.patches.iter())
            .filter(|p| p.verified_resolves_error)
            .collect();
        batch.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
        let mut safe_edits: Vec<JsonValue> = Vec::new();
        let mut prev_start = usize::MAX;
        for p in batch {
            if p.end <= prev_start && p.start <= p.end && p.end <= self.text.len() {
                prev_start = p.start;
                safe_edits.push(JsonValue::object(vec![
                    ("range", byte_range_to_lsp_range(&self.text, p.start, p.end).to_json()),
                    ("newText", JsonValue::Str(p.replacement.clone())),
                ]));
            }
        }
        if safe_edits.len() >= 2 {
            actions.push(JsonValue::object(vec![
                ("title", JsonValue::Str(format!("Fix all {} verified issues", safe_edits.len()))),
                ("kind", JsonValue::Str("quickfix.all".to_string())),
                ("isPreferred", JsonValue::Bool(false)),
                ("edit", JsonValue::object(vec![(
                    "changes",
                    JsonValue::Object(vec![(self.uri.clone(), JsonValue::Array(safe_edits))]),
                )])),
            ]));
        }
        JsonValue::Array(actions)
    }

    pub fn hover(&self, pos: Position) -> Option<JsonValue> {
        let offset = position_to_offset(&self.text, pos);
        let tok = self.find_token_at(offset)?;
        let name = match &tok.kind {
            TokenKind::Ident(s) => s.as_str(),
            _ => return None,
        };

        let token_range = span_to_range(&self.text, tok.span);

        if let Some(f) = self.module.functions.iter().find(|f| f.name == name) {
            let sig = format_fn_signature(f);
            let h = split_hash_fn(f);
            let effects_str = if f.effects.is_empty() {
                "@[pure]".to_string()
            } else {
                format!("@[{}]", f.effects.join(", "))
            };
            let mut md = format!(
                "```vexil\n{}\n```\n**Effects:** `{}`\n**Split-Hash:** `sig:{:016x}` / `body:{:016x}`",
                sig, effects_str, h.sig_hash, h.body_hash
            );
            if !f.pre_conds.is_empty() || !f.post_conds.is_empty() {
                md.push_str(&format!(
                    "\n**Contracts:** {} pre, {} post",
                    f.pre_conds.len(),
                    f.post_conds.len()
                ));
            }
            return Some(make_hover(md, token_range));
        }

        if let Some(s) = self.module.structs.iter().find(|s| s.name == name) {
            let fields: Vec<String> = s
                .fields
                .iter()
                .map(|fl| format!("  {}: {};", fl.name, fl.ty.display_str()))
                .collect();
            let md = format!("```vexil\ntype {} {{\n{}\n}}\n```", s.name, fields.join("\n"));
            return Some(make_hover(md, token_range));
        }

        if let Some(e) = self.module.enums.iter().find(|e| e.name == name) {
            let vars: Vec<String> = e
                .variants
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    if let Some(payload) = e.variant_payloads.get(i) {
                        if !payload.is_empty() {
                            let tys: Vec<String> = payload.iter().map(|t| t.display_str()).collect();
                            return format!("{}({})", v, tys.join(", "));
                        }
                    }
                    v.clone()
                })
                .collect();
            let md = format!("```vexil\nenum {} {{ {} }}\n```", e.name, vars.join(", "));
            return Some(make_hover(md, token_range));
        }

        if let Some((target, m)) = self
            .module
            .impls
            .iter()
            .flat_map(|ib| ib.methods.iter().map(move |m| (ib.target.as_str(), m)))
            .find(|(_, m)| m.name == name)
        {
            let eff = if m.effects.is_empty() {
                "@[pure]".to_string()
            } else {
                format!("@[{}]", m.effects.join(", "))
            };
            let md = format!(
                "```vexil\nimpl {} :: {}\n```\n**Effects:** `{}`\n**Contracts:** {} pre, {} post",
                target,
                format_fn_signature(m),
                eff,
                m.pre_conds.len(),
                m.post_conds.len()
            );
            return Some(make_hover(md, token_range));
        }

        if name == "print" {
            let md = "```vexil\nfn print(v: int) @[io] -> void\n```\n**Effects:** `@[io]`\n*Vexil built-in*".to_string();
            return Some(make_hover(md, token_range));
        }
        if name == "assert" {
            let md = "```vexil\nfn assert(cond: bool) @[pure] -> void\n```\n**Effects:** `@[pure]`\n*Vexil built-in*".to_string();
            return Some(make_hover(md, token_range));
        }

        None
    }

    pub fn complete(&self, pos: Position) -> JsonValue {
        let offset = position_to_offset(&self.text, pos);
        let prefix = ident_prefix_at(&self.text, offset);

        if is_inside_effect_row(&self.text, offset) {
            let mut items = Vec::new();
            for &(eff, detail) in VEXIL_EFFECTS {
                if prefix.is_empty() || eff.starts_with(prefix) {
                    items.push(make_completion_item(eff, COMPLETION_KIND_ENUM_MEMBER, detail));
                }
            }
            return JsonValue::Array(items);
        }

        let mut items = Vec::new();
        let mut seen = BTreeSet::new();

        // 1. Document-local functions, structs, and enums
        for f in &self.module.functions {
            if (prefix.is_empty() || f.name.starts_with(prefix)) && seen.insert(f.name.clone()) {
                items.push(make_completion_item(
                    &f.name,
                    COMPLETION_KIND_FUNCTION,
                    &format_fn_signature(f),
                ));
            }
        }
        for s in &self.module.structs {
            if (prefix.is_empty() || s.name.starts_with(prefix)) && seen.insert(s.name.clone()) {
                let fields: Vec<String> = s
                    .fields
                    .iter()
                    .map(|fl| format!("{}: {}", fl.name, fl.ty.display_str()))
                    .collect();
                let detail = format!("type {} {{ {} }}", s.name, fields.join("; "));
                items.push(make_completion_item(&s.name, COMPLETION_KIND_STRUCT, &detail));
            }
        }
        for e in &self.module.enums {
            if (prefix.is_empty() || e.name.starts_with(prefix)) && seen.insert(e.name.clone()) {
                let detail = format!("enum {} {{ {} }}", e.name, e.variants.join(", "));
                items.push(make_completion_item(&e.name, COMPLETION_KIND_ENUM, &detail));
            }
        }

        // 2. Vexil v0.3 builtins
        for &(name, kind, detail) in VEXIL_BUILTINS {
            if (prefix.is_empty() || name.starts_with(prefix)) && seen.insert(name.to_string()) {
                items.push(make_completion_item(name, kind, detail));
            }
        }

        // 3. Vexil 1-token keywords
        for &(kw, detail) in VEXIL_KEYWORDS {
            if (prefix.is_empty() || kw.starts_with(prefix)) && seen.insert(kw.to_string()) {
                items.push(make_completion_item(kw, COMPLETION_KIND_KEYWORD, detail));
            }
        }

        JsonValue::Array(items)
    }

    pub fn document_symbols(&self) -> JsonValue {
        let mut entries: Vec<(usize, JsonValue)> = Vec::new();

        for s in &self.module.structs {
            let full_range = span_to_range(&self.text, s.span);
            let sel_range = self
                .find_ident_span_in(&s.name, s.span, s.span.start)
                .map(|sp| span_to_range(&self.text, sp))
                .unwrap_or(full_range);
            let fields_children: Vec<JsonValue> = s
                .fields
                .iter()
                .map(|fl| {
                    let fr = span_to_range(&self.text, fl.span);
                    let fsel = self
                        .find_ident_span_in(&fl.name, fl.span, fl.span.start)
                        .map(|sp| span_to_range(&self.text, sp))
                        .unwrap_or(fr);
                    make_document_symbol(&fl.name, Some(&fl.ty.display_str()), SYMBOL_KIND_FIELD, fr, fsel, Vec::new())
                })
                .collect();
            let detail = format!("type {}", s.name);
            entries.push((
                s.span.start,
                make_document_symbol(
                    &s.name,
                    Some(&detail),
                    SYMBOL_KIND_STRUCT,
                    full_range,
                    sel_range,
                    fields_children,
                ),
            ));
        }

        for e in &self.module.enums {
            let full_range = span_to_range(&self.text, e.span);
            let sel_range = self
                .find_ident_span_in(&e.name, e.span, e.span.start)
                .map(|sp| span_to_range(&self.text, sp))
                .unwrap_or(full_range);
            let body_start = self
                .find_token_kind_in(&TokenKind::LBrace, e.span)
                .map(|sp| sp.end)
                .unwrap_or(e.span.start);
            let variant_children: Vec<JsonValue> = e
                .variants
                .iter()
                .map(|v| {
                    let vr = self
                        .find_ident_span_in(v, e.span, body_start)
                        .map(|sp| span_to_range(&self.text, sp))
                        .unwrap_or(full_range);
                    make_document_symbol(v, Some(&e.name), SYMBOL_KIND_ENUM_MEMBER, vr, vr, Vec::new())
                })
                .collect();
            let detail = format!("enum {} {{ {} }}", e.name, e.variants.join(", "));
            entries.push((
                e.span.start,
                make_document_symbol(
                    &e.name,
                    Some(&detail),
                    SYMBOL_KIND_ENUM,
                    full_range,
                    sel_range,
                    variant_children,
                ),
            ));
        }

        for f in &self.module.functions {
            let full_range = span_to_range(&self.text, f.span);
            let sel_range = self
                .find_ident_span_in(&f.name, f.span, f.span.start)
                .map(|sp| span_to_range(&self.text, sp))
                .unwrap_or(full_range);
            let sig = format_fn_signature(f);
            entries.push((
                f.span.start,
                make_document_symbol(
                    &f.name,
                    Some(&sig),
                    SYMBOL_KIND_FUNCTION,
                    full_range,
                    sel_range,
                    Vec::new(),
                ),
            ));
        }

        for t in &self.module.tests {
            let full_range = span_to_range(&self.text, t.span);
            let sel_range = self
                .find_test_name_span_in(&t.name, t.span)
                .map(|sp| span_to_range(&self.text, sp))
                .unwrap_or(full_range);
            entries.push((
                t.span.start,
                make_document_symbol(
                    &t.name,
                    Some("test"),
                    SYMBOL_KIND_FUNCTION,
                    full_range,
                    sel_range,
                    Vec::new(),
                ),
            ));
        }

        entries.sort_by_key(|(start, _)| *start);
        JsonValue::Array(entries.into_iter().map(|(_, v)| v).collect())
    }

    pub fn format_document(&self) -> JsonValue {
        if !self.lex_errors.is_empty() || !self.parse_errors.is_empty() {
            return JsonValue::Array(Vec::new());
        }
        let formatted = vexil_parser::format_module(&self.module, false);
        if formatted == self.text {
            return JsonValue::Array(Vec::new());
        }
        let full_range = Range {
            start: Position { line: 0, character: 0 },
            end: offset_to_position(&self.text, self.text.len()),
        };
        let edit = JsonValue::object(vec![
            ("range", full_range.to_json()),
            ("newText", JsonValue::Str(formatted)),
        ]);
        JsonValue::Array(vec![edit])
    }

    pub fn oracle_check(&self) -> JsonValue {
        let raw = vexil_typeck::format_oracle_json(&self.text, &self.check_result, &self.pre_errors);
        parse_json(&raw).unwrap_or(JsonValue::Str(raw))
    }

    pub fn symbol_graph(&self) -> JsonValue {
        let structs: Vec<JsonValue> = self
            .module
            .structs
            .iter()
            .map(|s| {
                let fields: Vec<JsonValue> = s
                    .fields
                    .iter()
                    .map(|f| {
                        JsonValue::object(vec![
                            ("name", JsonValue::Str(f.name.clone())),
                            ("type", JsonValue::Str(f.ty.display_str())),
                        ])
                    })
                    .collect();
                JsonValue::object(vec![
                    ("name", JsonValue::Str(s.name.clone())),
                    ("fields", JsonValue::Array(fields)),
                    ("line", JsonValue::Int(s.span.line as i64)),
                ])
            })
            .collect();

        let enums: Vec<JsonValue> = self
            .module
            .enums
            .iter()
            .map(|e| {
                let variants: Vec<JsonValue> = e
                    .variants
                    .iter()
                    .map(|v| JsonValue::Str(v.clone()))
                    .collect();
                JsonValue::object(vec![
                    ("name", JsonValue::Str(e.name.clone())),
                    ("variants", JsonValue::Array(variants)),
                    ("line", JsonValue::Int(e.span.line as i64)),
                ])
            })
            .collect();

        let functions: Vec<JsonValue> = self
            .module
            .functions
            .iter()
            .map(|f| {
                let h = split_hash_fn(f);
                let effects: Vec<JsonValue> = if f.effects.is_empty() {
                    vec![JsonValue::Str("pure".to_string())]
                } else {
                    f.effects.iter().map(|e| JsonValue::Str(e.clone())).collect()
                };
                let mut calls = BTreeSet::new();
                collect_stmt_calls(&f.body, &mut calls);
                let calls_json: Vec<JsonValue> =
                    calls.into_iter().map(JsonValue::Str).collect();
                JsonValue::object(vec![
                    ("name", JsonValue::Str(f.name.clone())),
                    ("signature", JsonValue::Str(format_fn_signature(f))),
                    ("effects", JsonValue::Array(effects)),
                    ("ret", JsonValue::Str(f.ret_ty.display_str())),
                    ("pre_count", JsonValue::Int(f.pre_conds.len() as i64)),
                    ("post_count", JsonValue::Int(f.post_conds.len() as i64)),
                    ("sig_hash", JsonValue::Str(format!("{:016x}", h.sig_hash))),
                    ("body_hash", JsonValue::Str(format!("{:016x}", h.body_hash))),
                    ("calls", JsonValue::Array(calls_json)),
                    ("line", JsonValue::Int(f.span.line as i64)),
                ])
            })
            .collect();

        let mod_name = match &self.module.name {
            Some(n) => JsonValue::Str(n.clone()),
            None => JsonValue::Null,
        };

        JsonValue::object(vec![
            ("schema", JsonValue::Str("vexil.symbol_graph.v1".to_string())),
            ("uri", JsonValue::Str(self.uri.clone())),
            ("module", mod_name),
            ("structs", JsonValue::Array(structs)),
            ("enums", JsonValue::Array(enums)),
            ("functions", JsonValue::Array(functions)),
        ])
    }

    pub fn definition(&self, pos: Position) -> Option<JsonValue> {
        let offset = position_to_offset(&self.text, pos);
        let tok = self.find_token_at(offset)?;
        let name = match &tok.kind {
            TokenKind::Ident(s) => s.as_str(),
            _ => return None,
        };
        let target_span = if let Some(f) = self.module.functions.iter().find(|f| f.name == name) {
            self.find_ident_span_in(&f.name, f.span, f.span.start).unwrap_or(f.span)
        } else if let Some(s) = self.module.structs.iter().find(|s| s.name == name) {
            self.find_ident_span_in(&s.name, s.span, s.span.start).unwrap_or(s.span)
        } else if let Some(e) = self.module.enums.iter().find(|e| e.name == name) {
            self.find_ident_span_in(&e.name, e.span, e.span.start).unwrap_or(e.span)
        } else {
            // Check enclosing function params / local bindings
            let mut found = None;
            for f in &self.module.functions {
                if offset >= f.span.start && offset <= f.span.end {
                    if let Some(p) = f.params.iter().find(|p| p.name == name) {
                        found = Some(p.span);
                        break;
                    }
                    for st in &f.body {
                        if let Stmt::Let { name: lname, span, .. } = st {
                            if lname == name && span.start <= offset {
                                found = self.find_ident_span_in(lname, *span, span.start).or(Some(*span));
                                break;
                            }
                        }
                    }
                }
            }
            found?
        };
        Some(JsonValue::object(vec![
            ("uri", JsonValue::Str(self.uri.clone())),
            ("range", span_to_range(&self.text, target_span).to_json()),
        ]))
    }

    pub fn emit_human(&self) -> JsonValue {
        let md = vexil_parser::emit_human(&self.module);
        JsonValue::object(vec![
            ("uri", JsonValue::Str(self.uri.clone())),
            ("markdown", JsonValue::Str(md)),
        ])
    }

    fn find_token_at(&self, offset: usize) -> Option<&Token> {
        if let Some(t) = self
            .tokens
            .iter()
            .find(|t| offset >= t.span.start && offset < t.span.end)
        {
            return Some(t);
        }
        self.tokens
            .iter()
            .find(|t| offset >= t.span.start && offset <= t.span.end && t.span.start < t.span.end)
    }

    fn find_ident_span_in(&self, name: &str, container: Span, min_start: usize) -> Option<Span> {
        self.tokens
            .iter()
            .find(|t| {
                t.span.start >= min_start
                    && t.span.end <= container.end
                    && matches!(&t.kind, TokenKind::Ident(s) if s == name)
            })
            .map(|t| t.span)
    }

    fn find_token_kind_in(&self, kind: &TokenKind, container: Span) -> Option<Span> {
        self.tokens
            .iter()
            .find(|t| t.span.start >= container.start && t.span.end <= container.end && &t.kind == kind)
            .map(|t| t.span)
    }

    fn find_test_name_span_in(&self, name: &str, container: Span) -> Option<Span> {
        self.tokens
            .iter()
            .find(|t| {
                t.span.start >= container.start
                    && t.span.end <= container.end
                    && matches!(&t.kind, TokenKind::StrLit(s) | TokenKind::Ident(s) if s == name)
            })
            .map(|t| t.span)
    }
}

fn ident_prefix_at(src: &str, offset: usize) -> &str {
    let clamped = offset.min(src.len());
    let bytes = src.as_bytes();
    let mut start = clamped;
    while start > 0 {
        let b = bytes[start - 1];
        if b.is_ascii_alphanumeric() || b == b'_' {
            start -= 1;
        } else {
            break;
        }
    }
    &src[start..clamped]
}

fn is_inside_effect_row(src: &str, offset: usize) -> bool {
    let clamped = offset.min(src.len());
    let bytes = src.as_bytes();
    let mut i = clamped;
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b',' || b == b' ' || b == b'\t' {
            continue;
        }
        if b == b'[' {
            let mut j = i;
            while j > 0 && (bytes[j - 1] == b' ' || bytes[j - 1] == b'\t') {
                j -= 1;
            }
            return j > 0 && bytes[j - 1] == b'@';
        }
        return false;
    }
    false
}

fn make_completion_item(label: &str, kind: i64, detail: &str) -> JsonValue {
    JsonValue::object(vec![
        ("label", JsonValue::Str(label.to_string())),
        ("kind", JsonValue::Int(kind)),
        ("detail", JsonValue::Str(detail.to_string())),
    ])
}

fn make_document_symbol(
    name: &str,
    detail: Option<&str>,
    kind: i64,
    range: Range,
    selection_range: Range,
    children: Vec<JsonValue>,
) -> JsonValue {
    let mut fields = vec![("name", JsonValue::Str(name.to_string()))];
    if let Some(d) = detail {
        fields.push(("detail", JsonValue::Str(d.to_string())));
    }
    fields.push(("kind", JsonValue::Int(kind)));
    fields.push(("range", range.to_json()));
    fields.push(("selectionRange", selection_range.to_json()));
    if !children.is_empty() {
        fields.push(("children", JsonValue::Array(children)));
    }
    JsonValue::object(fields)
}

fn diagnostic_to_lsp(src: &str, d: &Diagnostic) -> JsonValue {
    let message = if d.cascades_suppressed > 0 {
        format!(
            "{} [CEG: {} cascading error(s) suppressed]",
            d.message, d.cascades_suppressed
        )
    } else {
        d.message.clone()
    };
    let verified_patches = d
        .patches
        .iter()
        .filter(|p| p.verified_resolves_error)
        .count();

    JsonValue::object(vec![
        ("range", span_to_range(src, d.span).to_json()),
        ("severity", JsonValue::Int(1)),
        ("code", JsonValue::Str(d.code.clone())),
        ("source", JsonValue::Str("vexil".to_string())),
        ("message", JsonValue::Str(message)),
        (
            "data",
            JsonValue::object(vec![
                ("id", JsonValue::Int(d.id as i64)),
                (
                    "cascadesSuppressed",
                    JsonValue::Int(d.cascades_suppressed as i64),
                ),
                ("verifiedPatches", JsonValue::Int(verified_patches as i64)),
            ]),
        ),
    ])
}

fn make_hover(markdown: String, range: Range) -> JsonValue {
    JsonValue::object(vec![
        (
            "contents",
            JsonValue::object(vec![
                ("kind", JsonValue::Str("markdown".to_string())),
                ("value", JsonValue::Str(markdown)),
            ]),
        ),
        ("range", range.to_json()),
    ])
}

pub fn format_fn_signature(f: &FnDecl) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            let own = match p.ownership {
                Ownership::Let => "",
                Ownership::Mut => "mut ",
                Ownership::Own => "own ",
                Ownership::Ref => "ref ",
            };
            format!("{}{}: {}", own, p.name, p.ty.display_str())
        })
        .collect();
    let eff = if f.effects.is_empty() {
        "@[pure]".to_string()
    } else {
        format!("@[{}]", f.effects.join(", "))
    };
    let tparams = if f.type_params.is_empty() {
        String::new()
    } else {
        format!("[{}]", f.type_params.join(", "))
    };
    format!(
        "fn {}{}({}) {} -> {}",
        f.name,
        tparams,
        params.join(", "),
        eff,
        f.ret_ty.display_str()
    )
}

fn collect_stmt_calls(stmts: &[Stmt], out: &mut BTreeSet<String>) {
    for st in stmts {
        match st {
            Stmt::Let { value, .. } | Stmt::Assign { value, .. } | Stmt::Fail { value, .. } => {
                collect_expr_calls(value, out);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                collect_expr_calls(cond, out);
                collect_stmt_calls(std::slice::from_ref(else_stmt.as_ref()), out);
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                collect_expr_calls(cond, out);
                collect_stmt_calls(then_body, out);
                collect_stmt_calls(else_body, out);
            }
            Stmt::While { cond, body, .. } => {
                collect_expr_calls(cond, out);
                collect_stmt_calls(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                collect_expr_calls(start, out);
                collect_expr_calls(end, out);
                collect_stmt_calls(body, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_expr_calls(iter, out);
                collect_stmt_calls(body, out);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                collect_expr_calls(scrutinee, out);
                for arm in arms {
                    collect_stmt_calls(&arm.body, out);
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    collect_expr_calls(v, out);
                }
            }
            Stmt::ExprStmt { expr, .. } => collect_expr_calls(expr, out),
            Stmt::FieldAssign { value, .. } => collect_expr_calls(value, out),
            Stmt::IndexAssign { index, value, .. } => { collect_expr_calls(index, out); collect_expr_calls(value, out); }
        }
    }
}

fn collect_expr_calls(expr: &Expr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            out.insert(callee.clone());
            for a in args {
                collect_expr_calls(a, out);
            }
        }
        ExprKind::Unary { expr: inner, .. } | ExprKind::Try(inner) => {
            collect_expr_calls(inner, out);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_calls(lhs, out);
            collect_expr_calls(rhs, out);
        }
        ExprKind::Field { target, .. } => collect_expr_calls(target, out),
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_expr_calls(v, out);
            }
        }
        ExprKind::ListLit(items) => {
            for item in items {
                collect_expr_calls(item, out);
            }
        }
        ExprKind::Index { target, index } => {
            collect_expr_calls(target, out);
            collect_expr_calls(index, out);
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            collect_expr_calls(cond, out);
            collect_expr_calls(then_expr, out);
            collect_expr_calls(else_expr, out);
        }
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Var(_)
        | ExprKind::EnumVariant { .. } => {}
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_expr_calls(receiver, out);
            for a in args { collect_expr_calls(a, out); }
        }
        ExprKind::Closure { body, .. } => {
            collect_expr_calls(body, out);
        }
    }
}
