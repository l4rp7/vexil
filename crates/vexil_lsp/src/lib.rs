//! `vexil_lsp` — Zero-dependency pure-Rust LSP 3.17 daemon (`vexild`) for Vexil.

pub mod analysis;
pub mod json;
pub mod position;
pub mod server;
pub mod transport;

pub use analysis::DocumentState;
pub use json::{parse_json, JsonParseError, JsonValue};
pub use position::{Position, Range};
pub use server::VexilServer;
pub use transport::{read_message, write_message};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::position::apply_content_change;

    #[test]
    fn split_hash_stability_across_body_edit() {
        let mut server = VexilServer::new();
        let uri = "file:///workspace/hash.vxl";
        let v1 = "fn calc(x: int) -> int { return x + 1; }\n";
        let v2 = "fn calc(x: int) -> int { return x + 2; }\n";

        let open_v1 = JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didOpen".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![
                        ("uri", JsonValue::Str(uri.into())),
                        ("version", JsonValue::Int(1)),
                        ("text", JsonValue::Str(v1.into())),
                    ]),
                )]),
            ),
        ])
        .to_json_string();
        server.handle_message(&open_v1);

        let graph_req = JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(1)),
            ("method", JsonValue::Str("vexil/symbolGraph".into())),
            ("params", JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))])),
        ])
        .to_json_string();
        let g1 = parse_json(&server.handle_message(&graph_req)[0]).unwrap();
        let f1 = &g1.get("result").unwrap().get("functions").unwrap().as_array().unwrap()[0];
        let sig1 = f1.get("sig_hash").unwrap().as_str().unwrap().to_string();
        let body1 = f1.get("body_hash").unwrap().as_str().unwrap().to_string();

        let change_v2 = JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didChange".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![
                            ("uri", JsonValue::Str(uri.into())),
                            ("version", JsonValue::Int(2)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![JsonValue::object(vec![(
                            "text",
                            JsonValue::Str(v2.into()),
                        )])]),
                    ),
                ]),
            ),
        ])
        .to_json_string();
        server.handle_message(&change_v2);

        let g2 = parse_json(&server.handle_message(&graph_req)[0]).unwrap();
        let f2 = &g2.get("result").unwrap().get("functions").unwrap().as_array().unwrap()[0];
        let sig2 = f2.get("sig_hash").unwrap().as_str().unwrap();
        let body2 = f2.get("body_hash").unwrap().as_str().unwrap();

        assert_eq!(sig1, sig2, "sig_hash must remain stable on body-only edits");
        assert_ne!(body1, body2, "body_hash must change on body edits");
    }

    #[test]
    fn stateless_oracle_and_protocol_error_codes() {
        let mut server = VexilServer::new();

        // Parse error -> -32700
        let parse_err = parse_json(&server.handle_message("{not valid json")[0]).unwrap();
        assert_eq!(
            parse_err.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_i64()),
            Some(-32700)
        );

        // Stateless inline vexil/oracleCheck
        let inline_req = JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(2)),
            ("method", JsonValue::Str("vexil/oracleCheck".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "text",
                    JsonValue::Str("fn ok(a: int) -> int { return a; }\n".into()),
                )]),
            ),
        ])
        .to_json_string();
        let resp = parse_json(&server.handle_message(&inline_req)[0]).unwrap();
        assert_eq!(
            resp.get("result").and_then(|r| r.get("schema")).and_then(|s| s.as_str()),
            Some("vexil.oracle.v1")
        );
        assert_eq!(
            resp.get("result").and_then(|r| r.get("ok")).and_then(|b| b.as_bool()),
            Some(true)
        );

        // Request after shutdown -> -32600
        let shutdown = r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#;
        server.handle_message(shutdown);
        let after = parse_json(&server.handle_message(&inline_req)[0]).unwrap();
        assert_eq!(
            after.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_i64()),
            Some(-32600)
        );
    }

    #[test]
    fn hover_struct_enum_and_builtin() {
        let mut server = VexilServer::new();
        let uri = "file:///workspace/types.vxl";
        let src = "type Vec2 { x: int; y: int; }\nenum Dir { Up, Down }\nfn main() @[io] -> void { print(1); }\n";
        let open = JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didOpen".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![
                        ("uri", JsonValue::Str(uri.into())),
                        ("version", JsonValue::Int(1)),
                        ("text", JsonValue::Str(src.into())),
                    ]),
                )]),
            ),
        ])
        .to_json_string();
        server.handle_message(&open);

        let hover_at = |s: &mut VexilServer, line: usize, ch: usize| -> String {
            let req = JsonValue::object(vec![
                ("jsonrpc", JsonValue::Str("2.0".into())),
                ("id", JsonValue::Int(1)),
                ("method", JsonValue::Str("textDocument/hover".into())),
                (
                    "params",
                    JsonValue::object(vec![
                        ("textDocument", JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))])),
                        ("position", Position { line, character: ch }.to_json()),
                    ]),
                ),
            ])
            .to_json_string();
            let resp = parse_json(&s.handle_message(&req)[0]).unwrap();
            resp.get("result")
                .and_then(|r| r.get("contents"))
                .and_then(|c| c.get("value"))
                .and_then(|v| v.as_str())
                .unwrap()
                .to_string()
        };

        assert!(hover_at(&mut server, 0, 6).contains("type Vec2"));
        assert!(hover_at(&mut server, 1, 6).contains("enum Dir { Up, Down }"));
        assert!(hover_at(&mut server, 2, 27).contains("fn print(v: int) @[io] -> void"));
    }

    #[test]
    fn completion_keywords_builtins_effects_and_locals() {
        let src = "\
type Vec2 { x: int; y: int; }
enum Dir { Up, Down }
fn helper(a: int) @[io] -> int {
    let x = map_;
    return a;
}
fn eff_test() @[io, ] -> void { }
";
        let doc = DocumentState::analyze("file:///comp.vxl".into(), 1, src.into());

        // General completion at empty prefix (start of line 4: `    return a;`)
        let all = doc.complete(Position { line: 4, character: 4 });
        let all_items = all.as_array().unwrap();
        let labels: Vec<&str> = all_items
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
            .collect();

        // Check keywords
        for kw in &["fn", "let", "mut", "guard", "match", "return", "int", "bool", "str"] {
            assert!(labels.contains(kw), "missing keyword {}", kw);
        }
        // Check all v0.3 builtins
        for b in &[
            "Some", "None", "Ok", "Err", "is_some", "is_none", "unwrap_or", "is_ok", "is_err",
            "map_new", "map_set", "map_get", "map_has", "len",
        ] {
            assert!(labels.contains(b), "missing v0.3 builtin {}", b);
        }
        // Check document-local declarations with signatures/details
        let helper_item = all_items
            .iter()
            .find(|i| i.get("label").and_then(|l| l.as_str()) == Some("helper"))
            .expect("missing local fn helper");
        assert_eq!(
            helper_item.get("detail").and_then(|d| d.as_str()),
            Some("fn helper(a: int) @[io] -> int")
        );
        assert!(labels.contains(&"Vec2"));
        assert!(labels.contains(&"Dir"));

        // Prefix filtering: `map_` on line 3, char 16 (`    let x = map_;`)
        let map_comp = doc.complete(Position { line: 3, character: 16 });
        let map_labels: Vec<&str> = map_comp
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
            .collect();
        assert_eq!(map_labels, vec!["map_new", "map_set", "map_get", "map_has", "map_keys", "map_remove"]);

        // Inside `@[...]` effect row: line 6, char 20 (`fn eff_test() @[io, ] -> void { }`)
        let eff_comp = doc.complete(Position { line: 6, character: 20 });
        let eff_labels: Vec<&str> = eff_comp
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
            .collect();
        assert_eq!(eff_labels, vec!["io", "net", "fs", "dom", "rand", "clock", "async"]);
    }

    #[test]
    fn document_symbols_structs_enums_functions_and_tests() {
        let src = "\
type Point {
    x: int;
    y: int;
}
enum Status { Ready, Busy }
fn add(a: int, b: int) @[pure] -> int {
    return a + b;
}
test \"basic_add\" {
    assert(add(1, 2) == 3);
}
";
        let doc = DocumentState::analyze("file:///syms.vxl".into(), 1, src.into());
        let syms = doc.document_symbols();
        let arr = syms.as_array().unwrap();
        assert_eq!(arr.len(), 4);

        // 0: struct Point (line 0..3) with fields x, y
        assert_eq!(arr[0].get("name").and_then(|v| v.as_str()), Some("Point"));
        assert_eq!(arr[0].get("kind").and_then(|v| v.as_i64()), Some(23));
        assert_eq!(
            Range::from_json(arr[0].get("selectionRange").unwrap()),
            Some(Range {
                start: Position { line: 0, character: 5 },
                end: Position { line: 0, character: 10 },
            })
        );
        let fields = arr[0].get("children").and_then(|c| c.as_array()).unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].get("name").and_then(|v| v.as_str()), Some("x"));

        // 1: enum Status (line 4) with variants Ready, Busy
        assert_eq!(arr[1].get("name").and_then(|v| v.as_str()), Some("Status"));
        assert_eq!(arr[1].get("kind").and_then(|v| v.as_i64()), Some(10));
        let variants = arr[1].get("children").and_then(|c| c.as_array()).unwrap();
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].get("name").and_then(|v| v.as_str()), Some("Ready"));
        assert_eq!(variants[0].get("kind").and_then(|v| v.as_i64()), Some(22));
        assert_eq!(variants[1].get("name").and_then(|v| v.as_str()), Some("Busy"));

        // 2: fn add (line 5..7) with signature detail
        assert_eq!(arr[2].get("name").and_then(|v| v.as_str()), Some("add"));
        assert_eq!(arr[2].get("kind").and_then(|v| v.as_i64()), Some(12));
        assert_eq!(
            arr[2].get("detail").and_then(|v| v.as_str()),
            Some("fn add(a: int, b: int) @[pure] -> int")
        );

        // 3: test "basic_add" (line 8..10)
        assert_eq!(arr[3].get("name").and_then(|v| v.as_str()), Some("basic_add"));
        assert_eq!(arr[3].get("detail").and_then(|v| v.as_str()), Some("test"));
        assert_eq!(
            Range::from_json(arr[3].get("range").unwrap()).unwrap().start.line,
            8
        );
    }

    #[test]
    fn formatting_canonical_and_parse_error_empty() {
        let messy = "fn add(a:int,b:int)->int{return a+b;}";
        let doc = DocumentState::analyze("file:///fmt.vxl".into(), 1, messy.into());
        let edits = doc.format_document();
        let arr = edits.as_array().unwrap();
        assert_eq!(arr.len(), 1);

        let range = Range::from_json(arr[0].get("range").unwrap()).unwrap();
        let new_text = arr[0].get("newText").and_then(|v| v.as_str()).unwrap();
        let expected = vexil_parser::format_module(&doc.module, false);
        assert_eq!(new_text, expected);

        // Applying the edit produces the canonical text, and re-formatting is a no-op
        let applied = apply_content_change(messy, Some(range), new_text);
        assert_eq!(applied, expected);
        let doc2 = DocumentState::analyze("file:///fmt.vxl".into(), 2, applied);
        assert!(doc2.format_document().as_array().unwrap().is_empty());

        // Syntax errors must return an empty edit list
        let broken = "fn broken(a: int -> { ???";
        let broken_doc = DocumentState::analyze("file:///bad.vxl".into(), 1, broken.into());
        assert!(broken_doc.format_document().as_array().unwrap().is_empty());
    }
}
