//! Unit and full round-trip LSP 3.17 JSON-RPC 2.0 protocol tests for `vexil_lsp` (`vexild`).

use std::io::Cursor;
use vexil_ast::split_hash_fn;
use vexil_lsp::position::{apply_content_change, offset_to_position, position_to_offset};
use vexil_lsp::{parse_json, read_message, write_message, JsonValue, Position, Range, VexilServer};

fn frame(msg: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", msg.len(), msg)
}

fn read_all_frames(bytes: &[u8]) -> Vec<JsonValue> {
    let mut cursor = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Some(raw) = read_message(&mut cursor).expect("frame decode failed") {
        out.push(parse_json(&raw).expect("invalid JSON in response"));
    }
    out
}

#[test]
fn json_roundtrip_and_escapes() {
    let input = r#"{"id":42,"ok":true,"empty":null,"pi":3.5,"text":"a\nb\t\"c\"\\d\u0041\uD83D\uDE00","arr":[1,-2,false]}"#;
    let val = parse_json(input).expect("parse failed");
    assert_eq!(val.get("id").and_then(|v| v.as_i64()), Some(42));
    assert_eq!(val.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        val.get("text").and_then(|v| v.as_str()),
        Some("a\nb\t\"c\"\\dA\u{1F600}")
    );
    let serialized = val.to_json_string();
    let reparsed = parse_json(&serialized).expect("reparse failed");
    assert_eq!(val, reparsed);
}

#[test]
fn transport_framing_multi_message_and_headers() {
    let mut wire = Vec::new();
    let m1 = r#"{"jsonrpc":"2.0","id":1,"method":"shutdown"}"#;
    let m2 = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    // Include extra Content-Type header and mixed case
    let extra = format!(
        "content-length: {}\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}",
        m1.len(),
        m1
    );
    wire.extend_from_slice(extra.as_bytes());
    write_message(&mut wire, m2).expect("write failed");

    let mut reader = Cursor::new(wire);
    assert_eq!(read_message(&mut reader).unwrap(), Some(m1.to_string()));
    assert_eq!(read_message(&mut reader).unwrap(), Some(m2.to_string()));
    assert_eq!(read_message(&mut reader).unwrap(), None);
}

#[test]
fn position_conversion_and_incremental_change() {
    let src = "fn add(a: int) -> int {\n    let x = a;\n    return x;\n}\n";
    let offset = src.find("let x").unwrap();
    let pos = offset_to_position(src, offset);
    assert_eq!(pos, Position { line: 1, character: 4 });
    assert_eq!(position_to_offset(src, pos), offset);

    let edit_range = Range {
        start: Position { line: 1, character: 4 },
        end: Position { line: 1, character: 7 },
    };
    let updated = apply_content_change(src, Some(edit_range), "mut");
    assert!(updated.contains("    mut x = a;"));
}

#[test]
fn roundtrip_lsp_lifecycle_ceg_quickfix_hover_and_custom_methods() {
    let uri = "file:///workspace/demo.vxl";
    let buggy_src = "\
mod demo;

type Point {
    x: int;
    y: int;
}

fn log_sum(a: int, b: int) @[io] -> int pre(a >= 0) {
    let total = a + b;
    total = total + 1;
    print(total);
    return total;
}

fn caller(v: int) @[io] -> int {
    return log_sum(v, 1);
}
";

    let mut input = String::new();
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(1)),
            ("method", JsonValue::Str("initialize".into())),
            ("params", JsonValue::object(vec![])),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("initialized".into())),
            ("params", JsonValue::object(vec![])),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didOpen".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![
                        ("uri", JsonValue::Str(uri.into())),
                        ("languageId", JsonValue::Str("vexil".into())),
                        ("version", JsonValue::Int(1)),
                        ("text", JsonValue::Str(buggy_src.into())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    // Line 9 is `    total = total + 1;`
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(2)),
            ("method", JsonValue::Str("textDocument/codeAction".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                    ),
                    (
                        "range",
                        Range {
                            start: Position { line: 9, character: 4 },
                            end: Position { line: 9, character: 22 },
                        }
                        .to_json(),
                    ),
                    (
                        "context",
                        JsonValue::object(vec![("diagnostics", JsonValue::Array(vec![]))]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    // Line 15 is `    return log_sum(v, 1);`, `log_sum` starts at char 11
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(3)),
            ("method", JsonValue::Str("textDocument/hover".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                    ),
                    ("position", Position { line: 15, character: 14 }.to_json()),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(4)),
            ("method", JsonValue::Str("vexil/oracleCheck".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(5)),
            ("method", JsonValue::Str("vexil/symbolGraph".into())),
            (
                "params",
                JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(6)),
            ("method", JsonValue::Str("vexil/emitHuman".into())),
            (
                "params",
                JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
            ),
        ])
        .to_json_string(),
    ));
    // Incremental change on line 8 (`    let total = a + b;` -> `    mut total = a + b;`)
    input.push_str(&frame(
        &JsonValue::object(vec![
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
                        JsonValue::Array(vec![JsonValue::object(vec![
                            (
                                "range",
                                Range {
                                    start: Position { line: 8, character: 4 },
                                    end: Position { line: 8, character: 7 },
                                }
                                .to_json(),
                            ),
                            ("text", JsonValue::Str("mut".into())),
                        ])]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(7)),
            ("method", JsonValue::Str("vexil/oracleCheck".into())),
            (
                "params",
                JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didClose".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(8)),
            ("method", JsonValue::Str("shutdown".into())),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("exit".into())),
        ])
        .to_json_string(),
    ));

    let mut reader = Cursor::new(input.as_bytes());
    let mut output = Vec::new();
    let mut server = VexilServer::new();
    let code = server
        .run_stdio(&mut reader, &mut output)
        .expect("run_stdio failed");
    assert_eq!(code, 0);
    assert_eq!(server.document_count(), 0);

    let msgs = read_all_frames(&output);
    assert_eq!(msgs.len(), 11, "unexpected message count: {:?}", msgs);

    // 0. initialize
    assert_eq!(msgs[0].get("id"), Some(&JsonValue::Int(1)));
    assert_eq!(
        msgs[0]
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|s| s.get("name"))
            .and_then(|n| n.as_str()),
        Some("vexild")
    );

    // 1. publishDiagnostics (buggy)
    assert_eq!(
        msgs[1].get("method").and_then(|m| m.as_str()),
        Some("textDocument/publishDiagnostics")
    );
    let diags = msgs[1]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(|d| d.as_array())
        .unwrap();
    assert_eq!(diags.len(), 1);
    assert_eq!(
        diags[0].get("code").and_then(|c| c.as_str()),
        Some("VXL-O001")
    );

    // 2. codeAction (verified speculative patch)
    assert_eq!(msgs[2].get("id"), Some(&JsonValue::Int(2)));
    let actions = msgs[2]
        .get("result")
        .and_then(|r| r.as_array())
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions[0].get("kind").and_then(|k| k.as_str()),
        Some("quickfix")
    );
    assert_eq!(
        actions[0]
            .get("data")
            .and_then(|d| d.get("verified"))
            .and_then(|v| v.as_bool()),
        Some(true)
    );
    let edits = actions[0]
        .get("edit")
        .and_then(|e| e.get("changes"))
        .and_then(|c| c.get(uri))
        .and_then(|arr| arr.as_array())
        .unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0].get("newText").and_then(|t| t.as_str()),
        Some("mut")
    );

    // 3. hover (signature + effects + Split-Hash)
    assert_eq!(msgs[3].get("id"), Some(&JsonValue::Int(3)));
    let hover_val = msgs[3]
        .get("result")
        .and_then(|r| r.get("contents"))
        .and_then(|c| c.get("value"))
        .and_then(|v| v.as_str())
        .unwrap();
    let (toks, _) = vexil_lexer::tokenize(buggy_src);
    let (parsed_mod, _) = vexil_parser::parse(&toks);
    let expected_hash = split_hash_fn(&parsed_mod.functions[0]);
    assert!(hover_val.contains("fn log_sum(a: int, b: int) @[io] -> int"));
    assert!(hover_val.contains("@[io]"));
    assert!(hover_val.contains(&format!("sig:{:016x}", expected_hash.sig_hash)));
    assert!(hover_val.contains(&format!("body:{:016x}", expected_hash.body_hash)));

    // 4. vexil/oracleCheck (buggy)
    assert_eq!(msgs[4].get("id"), Some(&JsonValue::Int(4)));
    let oracle_buggy = msgs[4].get("result").unwrap();
    assert_eq!(
        oracle_buggy.get("schema").and_then(|s| s.as_str()),
        Some("vexil.oracle.v1")
    );
    assert_eq!(oracle_buggy.get("ok").and_then(|b| b.as_bool()), Some(false));
    assert_eq!(oracle_buggy.get("roots").and_then(|n| n.as_i64()), Some(1));

    // 5. vexil/symbolGraph
    assert_eq!(msgs[5].get("id"), Some(&JsonValue::Int(5)));
    let graph = msgs[5].get("result").unwrap();
    assert_eq!(
        graph.get("schema").and_then(|s| s.as_str()),
        Some("vexil.symbol_graph.v1")
    );
    assert_eq!(graph.get("module").and_then(|m| m.as_str()), Some("demo"));
    let fns = graph.get("functions").and_then(|f| f.as_array()).unwrap();
    assert_eq!(fns.len(), 2);
    assert_eq!(
        fns[0].get("sig_hash").and_then(|h| h.as_str()),
        Some(format!("{:016x}", expected_hash.sig_hash).as_str())
    );
    assert_eq!(
        fns[1]
            .get("calls")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str()),
        Some("log_sum")
    );

    // 6. vexil/emitHuman
    assert_eq!(msgs[6].get("id"), Some(&JsonValue::Int(6)));
    let human_md = msgs[6]
        .get("result")
        .and_then(|r| r.get("markdown"))
        .and_then(|m| m.as_str())
        .unwrap();
    assert!(human_md.contains("# Vexil Human Audit Sheet"));
    assert!(human_md.contains("CAPABILITIES REQUIRED: [io]"));
    assert!(human_md.contains(&format!("sig:{:016x}", expected_hash.sig_hash)));

    // 7. publishDiagnostics (fixed after incremental didChange)
    let fixed_diags = msgs[7]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(|d| d.as_array())
        .unwrap();
    assert!(fixed_diags.is_empty(), "expected 0 diagnostics after fix");

    // 8. vexil/oracleCheck (fixed)
    assert_eq!(msgs[8].get("id"), Some(&JsonValue::Int(7)));
    assert_eq!(
        msgs[8]
            .get("result")
            .and_then(|r| r.get("ok"))
            .and_then(|b| b.as_bool()),
        Some(true)
    );

    // 9. publishDiagnostics (cleared on didClose)
    let closed_diags = msgs[9]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(|d| d.as_array())
        .unwrap();
    assert!(closed_diags.is_empty());

    // 10. shutdown
    assert_eq!(msgs[10].get("id"), Some(&JsonValue::Int(8)));
    assert_eq!(msgs[10].get("result"), Some(&JsonValue::Null));
}

#[test]
fn ceg_cascade_suppression_and_typo_patch_and_error_codes() {
    let mut server = VexilServer::new();
    let uri = "file:///workspace/cascade.vxl";
    let src = "\
fn compute(value: int) -> int {
    let a = valu + 1;
    let b = a + 2;
    return b + a;
}
";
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

    let out = server.handle_message(&open);
    assert_eq!(out.len(), 1);
    let notif = parse_json(&out[0]).unwrap();
    let diags = notif
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(|d| d.as_array())
        .unwrap();
    // Causal Error Graph collapses all cascading uses of `a` and `b` into 1 root error!
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].get("code").and_then(|c| c.as_str()), Some("VXL-N001"));
    let suppressed = diags[0]
        .get("data")
        .and_then(|d| d.get("cascadesSuppressed"))
        .and_then(|n| n.as_i64())
        .unwrap();
    assert!(suppressed >= 2, "expected CEG cascade suppression, got {}", suppressed);

    // Code action should surface the verified typo fix `valu` -> `value`
    let ca_req = JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".into())),
        ("id", JsonValue::Int(10)),
        ("method", JsonValue::Str("textDocument/codeAction".into())),
        (
            "params",
            JsonValue::object(vec![
                (
                    "textDocument",
                    JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                ),
                (
                    "range",
                    Range {
                        start: Position { line: 1, character: 12 },
                        end: Position { line: 1, character: 16 },
                    }
                    .to_json(),
                ),
            ]),
        ),
    ])
    .to_json_string();
    let ca_out = parse_json(&server.handle_message(&ca_req)[0]).unwrap();
    let actions = ca_out.get("result").and_then(|r| r.as_array()).unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions[0]
            .get("edit")
            .and_then(|e| e.get("changes"))
            .and_then(|c| c.get(uri))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|e| e.get("newText"))
            .and_then(|t| t.as_str()),
        Some("value")
    );

    // Unknown method returns -32601
    let unknown = r#"{"jsonrpc":"2.0","id":99,"method":"vexil/doesNotExist"}"#;
    let err_resp = parse_json(&server.handle_message(unknown)[0]).unwrap();
    assert_eq!(
        err_resp
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|c| c.as_i64()),
        Some(-32601)
    );

    // Exit without shutdown returns exit code 1
    let exit_notif = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    server.handle_message(exit_notif);
    assert_eq!(server.exit_code(), Some(1));
}

#[test]
fn roundtrip_v04_completion_document_symbol_and_formatting() {
    let uri = "file:///workspace/v04.vxl";
    let unformatted = "\
type User{id:int;score:int;}
enum Role{Admin,Guest}
fn greet(u:User) @[io] -> int {let x=u.id;return x;}
test \"greet_ok\" {assert(true);}
";

    let mut input = String::new();
    // 1. initialize
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(1)),
            ("method", JsonValue::Str("initialize".into())),
            ("params", JsonValue::object(vec![])),
        ])
        .to_json_string(),
    ));
    // 2. initialized
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("initialized".into())),
            ("params", JsonValue::object(vec![])),
        ])
        .to_json_string(),
    ));
    // 3. didOpen
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("textDocument/didOpen".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![
                        ("uri", JsonValue::Str(uri.into())),
                        ("languageId", JsonValue::Str("vexil".into())),
                        ("version", JsonValue::Int(1)),
                        ("text", JsonValue::Str(unformatted.into())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    // 4. textDocument/documentSymbol
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(2)),
            ("method", JsonValue::Str("textDocument/documentSymbol".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    // 5. textDocument/completion inside @[io] (line 2, char 21 -> right after `io`)
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(3)),
            ("method", JsonValue::Str("textDocument/completion".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                    ),
                    ("position", Position { line: 2, character: 19 }.to_json()),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    // 6. textDocument/completion general (line 2, char 31 -> right after `{`, empty prefix)
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(4)),
            ("method", JsonValue::Str("textDocument/completion".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                    ),
                    ("position", Position { line: 2, character: 31 }.to_json()),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    // 7. textDocument/formatting
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(5)),
            ("method", JsonValue::Str("textDocument/formatting".into())),
            (
                "params",
                JsonValue::object(vec![
                    (
                        "textDocument",
                        JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                    ),
                    (
                        "options",
                        JsonValue::object(vec![
                            ("tabSize", JsonValue::Int(4)),
                            ("insertSpaces", JsonValue::Bool(false)),
                        ]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    // 8. didChange to unparseable code + formatting -> empty list
    input.push_str(&frame(
        &JsonValue::object(vec![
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
                            JsonValue::Str("fn broken( -> {".into()),
                        )])]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(6)),
            ("method", JsonValue::Str("textDocument/formatting".into())),
            (
                "params",
                JsonValue::object(vec![(
                    "textDocument",
                    JsonValue::object(vec![("uri", JsonValue::Str(uri.into()))]),
                )]),
            ),
        ])
        .to_json_string(),
    ));
    // 9. shutdown + exit
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("id", JsonValue::Int(7)),
            ("method", JsonValue::Str("shutdown".into())),
        ])
        .to_json_string(),
    ));
    input.push_str(&frame(
        &JsonValue::object(vec![
            ("jsonrpc", JsonValue::Str("2.0".into())),
            ("method", JsonValue::Str("exit".into())),
        ])
        .to_json_string(),
    ));

    let mut reader = Cursor::new(input.as_bytes());
    let mut output = Vec::new();
    let mut server = VexilServer::new();
    let code = server
        .run_stdio(&mut reader, &mut output)
        .expect("run_stdio failed");
    assert_eq!(code, 0);

    let msgs = read_all_frames(&output);
    // 0: initialize
    // 1: publishDiagnostics (didOpen)
    // 2: documentSymbol (id 2)
    // 3: completion in @[...] (id 3)
    // 4: completion general (id 4)
    // 5: formatting (id 5)
    // 6: publishDiagnostics (didChange broken)
    // 7: formatting on broken doc (id 6)
    // 8: shutdown (id 7)
    assert_eq!(msgs.len(), 9, "unexpected message count: {:?}", msgs);

    // 0. initialize capabilities + version 0.4.0
    let init_res = msgs[0].get("result").unwrap();
    let caps = init_res.get("capabilities").unwrap();
    assert!(caps.get("completionProvider").is_some());
    assert_eq!(
        caps.get("documentSymbolProvider").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        caps.get("documentFormattingProvider").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        init_res
            .get("serverInfo")
            .and_then(|s| s.get("version"))
            .and_then(|v| v.as_str()),
        Some(env!("CARGO_PKG_VERSION"))
    );

    // 2. documentSymbol
    let syms = msgs[2].get("result").and_then(|r| r.as_array()).unwrap();
    assert_eq!(syms.len(), 4);
    assert_eq!(syms[0].get("name").and_then(|v| v.as_str()), Some("User"));
    assert_eq!(syms[1].get("name").and_then(|v| v.as_str()), Some("Role"));
    let role_children = syms[1].get("children").and_then(|c| c.as_array()).unwrap();
    assert_eq!(role_children.len(), 2);
    assert_eq!(role_children[0].get("name").and_then(|v| v.as_str()), Some("Admin"));
    assert_eq!(role_children[1].get("name").and_then(|v| v.as_str()), Some("Guest"));
    assert_eq!(syms[2].get("name").and_then(|v| v.as_str()), Some("greet"));
    assert_eq!(
        syms[2].get("detail").and_then(|v| v.as_str()),
        Some("fn greet(u: User) @[io] -> int")
    );
    assert_eq!(syms[3].get("name").and_then(|v| v.as_str()), Some("greet_ok"));

    // 3. completion inside @[...] -> effects only
    let eff_items = msgs[3].get("result").and_then(|r| r.as_array()).unwrap();
    let eff_labels: Vec<&str> = eff_items
        .iter()
        .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
        .collect();
    assert_eq!(eff_labels, vec!["io", "net", "fs", "dom", "rand", "clock", "async"]);

    // 4. general completion -> locals + v0.3 builtins + keywords
    let gen_items = msgs[4].get("result").and_then(|r| r.as_array()).unwrap();
    let gen_labels: Vec<&str> = gen_items
        .iter()
        .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
        .collect();
    assert!(gen_labels.contains(&"User"));
    assert!(gen_labels.contains(&"Role"));
    assert!(gen_labels.contains(&"greet"));
    assert!(gen_labels.contains(&"unwrap_or"));
    assert!(gen_labels.contains(&"map_get"));
    assert!(gen_labels.contains(&"guard"));

    // 5. formatting -> single full-document TextEdit matching vexil_parser::format_module(&m, false)
    let fmt_edits = msgs[5].get("result").and_then(|r| r.as_array()).unwrap();
    assert_eq!(fmt_edits.len(), 1);
    let edit_range = Range::from_json(fmt_edits[0].get("range").unwrap()).unwrap();
    let edit_text = fmt_edits[0].get("newText").and_then(|v| v.as_str()).unwrap();
    let (toks, _) = vexil_lexer::tokenize(unformatted);
    let (parsed, _) = vexil_parser::parse(&toks);
    let expected_fmt = vexil_parser::format_module(&parsed, false);
    assert_eq!(edit_text, expected_fmt);
    assert_eq!(
        apply_content_change(unformatted, Some(edit_range), edit_text),
        expected_fmt
    );

    // 7. formatting on broken document -> empty list
    let broken_edits = msgs[7].get("result").and_then(|r| r.as_array()).unwrap();
    assert!(broken_edits.is_empty());
}
