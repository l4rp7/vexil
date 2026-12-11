//! Stateful LSP 3.17 JSON-RPC 2.0 daemon (`VexilServer`).

use std::collections::HashMap;
use std::io::{self, BufRead, Write};

use crate::analysis::DocumentState;
use crate::json::{parse_json, JsonValue};
use crate::position::{apply_content_change, Position, Range};
use crate::transport::{read_message, write_message};

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

pub struct VexilServer {
    documents: HashMap<String, DocumentState>,
    initialized: bool,
    shutdown_requested: bool,
    exit_code: Option<i32>,
}

impl Default for VexilServer {
    fn default() -> Self {
        Self::new()
    }
}

impl VexilServer {
    pub fn new() -> Self {
        VexilServer {
            documents: HashMap::new(),
            initialized: false,
            shutdown_requested: false,
            exit_code: None,
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    pub fn document_count(&self) -> usize {
        self.documents.len()
    }

    /// Runs the framed `Content-Length` stdio event loop until `exit` or EOF.
    pub fn run_stdio<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> io::Result<i32> {
        while self.exit_code.is_none() {
            let raw = match read_message(reader)? {
                Some(msg) => msg,
                None => break,
            };
            let outgoing = self.handle_message(&raw);
            for out in outgoing {
                write_message(writer, &out)?;
            }
        }
        Ok(self.exit_code.unwrap_or(0))
    }

    /// Processes a single JSON-RPC 2.0 payload and returns zero or more JSON-RPC payloads
    /// (responses and/or server-initiated notifications).
    pub fn handle_message(&mut self, raw: &str) -> Vec<String> {
        let msg = match parse_json(raw) {
            Ok(v) => v,
            Err(e) => {
                return vec![jsonrpc_error(
                    JsonValue::Null,
                    ERR_PARSE,
                    &e.to_string(),
                )];
            }
        };

        let id = msg.get("id").cloned();
        let method = match msg.get("method").and_then(|m| m.as_str()) {
            Some(m) => m,
            None => {
                if let Some(req_id) = id {
                    return vec![jsonrpc_error(
                        req_id,
                        ERR_INVALID_REQUEST,
                        "missing `method` field",
                    )];
                }
                return Vec::new();
            }
        };
        let params = msg.get("params");

        if self.shutdown_requested && method != "exit" {
            if let Some(req_id) = id {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_REQUEST,
                    "server is shutting down",
                )];
            }
            return Vec::new();
        }

        match method {
            "initialize" => self.handle_initialize(id),
            "initialized" => {
                self.initialized = true;
                Vec::new()
            }
            "shutdown" => {
                self.shutdown_requested = true;
                match id {
                    Some(req_id) => vec![jsonrpc_result(req_id, JsonValue::Null)],
                    None => Vec::new(),
                }
            }
            "exit" => {
                self.exit_code = Some(if self.shutdown_requested { 0 } else { 1 });
                Vec::new()
            }
            "textDocument/didOpen" => self.handle_did_open(params),
            "textDocument/didChange" => self.handle_did_change(params),
            "textDocument/didClose" => self.handle_did_close(params),
            "textDocument/didSave" => self.handle_did_save(params),
            "textDocument/definition" => self.handle_definition(id, params),
            "textDocument/codeAction" => self.handle_code_action(id, params),
            "textDocument/hover" => self.handle_hover(id, params),
            "textDocument/completion" => self.handle_completion(id, params),
            "textDocument/documentSymbol" => self.handle_document_symbol(id, params),
            "textDocument/formatting" => self.handle_formatting(id, params),
            "vexil/oracleCheck" => self.handle_oracle_check(id, params),
            "vexil/symbolGraph" => self.handle_symbol_graph(id, params),
            "vexil/emitHuman" => self.handle_emit_human(id, params),
            _ => match id {
                Some(req_id) => vec![jsonrpc_error(
                    req_id,
                    ERR_METHOD_NOT_FOUND,
                    &format!("method not found: {}", method),
                )],
                None => Vec::new(),
            },
        }
    }

    fn handle_initialize(&mut self, id: Option<JsonValue>) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let result = JsonValue::object(vec![
            (
                "capabilities",
                JsonValue::object(vec![
                    (
                        "textDocumentSync",
                        JsonValue::object(vec![
                            ("openClose", JsonValue::Bool(true)),
                            ("change", JsonValue::Int(2)), // Incremental (+ full fallback)
                            ("save", JsonValue::object(vec![("includeText", JsonValue::Bool(true))])),
                        ]),
                    ),
                    ("hoverProvider", JsonValue::Bool(true)),
                    ("definitionProvider", JsonValue::Bool(true)),
                    (
                        "completionProvider",
                        JsonValue::object(vec![(
                            "triggerCharacters",
                            JsonValue::Array(vec![
                                JsonValue::Str("[".to_string()),
                                JsonValue::Str(".".to_string()),
                                JsonValue::Str(":".to_string()),
                            ]),
                        )]),
                    ),
                    ("documentSymbolProvider", JsonValue::Bool(true)),
                    ("documentFormattingProvider", JsonValue::Bool(true)),
                    (
                        "codeActionProvider",
                        JsonValue::object(vec![(
                            "codeActionKinds",
                            JsonValue::Array(vec![JsonValue::Str("quickfix".to_string())]),
                        )]),
                    ),
                    (
                        "experimental",
                        JsonValue::object(vec![(
                            "vexil",
                            JsonValue::object(vec![
                                ("oracleCheck", JsonValue::Bool(true)),
                                ("symbolGraph", JsonValue::Bool(true)),
                                ("emitHuman", JsonValue::Bool(true)),
                            ]),
                        )]),
                    ),
                ]),
            ),
            (
                "serverInfo",
                JsonValue::object(vec![
                    ("name", JsonValue::Str("vexild".to_string())),
                    (
                        "version",
                        JsonValue::Str(env!("CARGO_PKG_VERSION").to_string()),
                    ),
                ]),
            ),
        ]);
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_did_open(&mut self, params: Option<&JsonValue>) -> Vec<String> {
        let td = match params.and_then(|p| p.get("textDocument")) {
            Some(v) => v,
            None => return Vec::new(),
        };
        let uri = match td.get("uri").and_then(|v| v.as_str()) {
            Some(u) => u.to_string(),
            None => return Vec::new(),
        };
        let version = td.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
        let text = td
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let state = DocumentState::analyze(uri.clone(), version, text);
        let diag_params = state.publish_diagnostics_params();
        self.documents.insert(uri, state);
        vec![jsonrpc_notification(
            "textDocument/publishDiagnostics",
            diag_params,
        )]
    }

    fn handle_did_change(&mut self, params: Option<&JsonValue>) -> Vec<String> {
        let params = match params {
            Some(p) => p,
            None => return Vec::new(),
        };
        let td = match params.get("textDocument") {
            Some(v) => v,
            None => return Vec::new(),
        };
        let uri = match td.get("uri").and_then(|v| v.as_str()) {
            Some(u) => u.to_string(),
            None => return Vec::new(),
        };
        let version = td.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
        let changes = match params.get("contentChanges").and_then(|v| v.as_array()) {
            Some(arr) => arr,
            None => return Vec::new(),
        };

        let mut text = self
            .documents
            .get(&uri)
            .map(|d| d.text.clone())
            .unwrap_or_default();

        for ch in changes {
            let new_text = match ch.get("text").and_then(|v| v.as_str()) {
                Some(t) => t,
                None => continue,
            };
            let range = ch.get("range").and_then(Range::from_json);
            text = apply_content_change(&text, range, new_text);
        }

        let state = DocumentState::analyze(uri.clone(), version, text);
        let diag_params = state.publish_diagnostics_params();
        self.documents.insert(uri, state);
        vec![jsonrpc_notification(
            "textDocument/publishDiagnostics",
            diag_params,
        )]
    }

    fn handle_did_save(&mut self, params: Option<&JsonValue>) -> Vec<String> {
        let params = match params {
            Some(p) => p,
            None => return Vec::new(),
        };
        let uri = match params
            .get("textDocument")
            .and_then(|t| t.get("uri"))
            .and_then(|u| u.as_str())
        {
            Some(u) => u.to_string(),
            None => return Vec::new(),
        };
        if let Some(text) = params.get("text").and_then(|t| t.as_str()) {
            let ver = self.documents.get(&uri).map(|d| d.version).unwrap_or(0);
            let state = DocumentState::analyze(uri.clone(), ver, text.to_string());
            let diag_params = state.publish_diagnostics_params();
            self.documents.insert(uri, state);
            return vec![jsonrpc_notification(
                "textDocument/publishDiagnostics",
                diag_params,
            )];
        }
        if let Some(doc) = self.documents.get(&uri) {
            return vec![jsonrpc_notification(
                "textDocument/publishDiagnostics",
                doc.publish_diagnostics_params(),
            )];
        }
        Vec::new()
    }

    fn handle_definition(&self, id: Option<JsonValue>, params: Option<&JsonValue>) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/definition",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let pos = match params.get("position").and_then(Position::from_json) {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing or invalid position",
                )];
            }
        };
        let loc = self
            .documents
            .get(uri)
            .and_then(|d| d.definition(pos))
            .unwrap_or(JsonValue::Null);
        vec![jsonrpc_result(req_id, loc)]
    }

    fn handle_did_close(&mut self, params: Option<&JsonValue>) -> Vec<String> {
        let uri = match params
            .and_then(|p| p.get("textDocument"))
            .and_then(|td| td.get("uri"))
            .and_then(|v| v.as_str())
        {
            Some(u) => u.to_string(),
            None => return Vec::new(),
        };
        self.documents.remove(&uri);
        let clear = JsonValue::object(vec![
            ("uri", JsonValue::Str(uri)),
            ("diagnostics", JsonValue::Array(Vec::new())),
        ]);
        vec![jsonrpc_notification(
            "textDocument/publishDiagnostics",
            clear,
        )]
    }

    fn handle_code_action(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/codeAction",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let range = match params.get("range").and_then(Range::from_json) {
            Some(r) => r,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing or invalid range",
                )];
            }
        };
        let result = match self.documents.get(uri) {
            Some(doc) => doc.code_actions(range),
            None => JsonValue::Array(Vec::new()),
        };
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_hover(&self, id: Option<JsonValue>, params: Option<&JsonValue>) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/hover",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let pos = match params.get("position").and_then(Position::from_json) {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing or invalid position",
                )];
            }
        };
        let result = self
            .documents
            .get(uri)
            .and_then(|doc| doc.hover(pos))
            .unwrap_or(JsonValue::Null);
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_completion(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/completion",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let pos = match params.get("position").and_then(Position::from_json) {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing or invalid position",
                )];
            }
        };
        let result = match self.documents.get(uri) {
            Some(doc) => doc.complete(pos),
            None => JsonValue::Array(Vec::new()),
        };
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_document_symbol(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/documentSymbol",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let result = match self.documents.get(uri) {
            Some(doc) => doc.document_symbols(),
            None => JsonValue::Array(Vec::new()),
        };
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_formatting(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params for textDocument/formatting",
                )];
            }
        };
        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing textDocument.uri",
                )];
            }
        };
        let result = match self.documents.get(uri) {
            Some(doc) => doc.format_document(),
            None => JsonValue::Array(Vec::new()),
        };
        vec![jsonrpc_result(req_id, result)]
    }

    fn handle_oracle_check(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        self.with_resolved_doc(id, params, |doc| doc.oracle_check())
    }

    fn handle_symbol_graph(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        self.with_resolved_doc(id, params, |doc| doc.symbol_graph())
    }

    fn handle_emit_human(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
    ) -> Vec<String> {
        self.with_resolved_doc(id, params, |doc| doc.emit_human())
    }

    fn with_resolved_doc<F>(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
        f: F,
    ) -> Vec<String>
    where
        F: FnOnce(&DocumentState) -> JsonValue,
    {
        let req_id = match id {
            Some(i) => i,
            None => return Vec::new(),
        };
        let params = match params {
            Some(p) => p,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing params",
                )];
            }
        };

        // Support either an open document URI or inline `{ "text": "..." }` for stateless AI calls
        if let Some(inline_text) = params.get("text").and_then(|v| v.as_str()) {
            let uri = extract_uri(params).unwrap_or("inmemory://vexil.vxl");
            let temp = DocumentState::analyze(uri.to_string(), 0, inline_text.to_string());
            return vec![jsonrpc_result(req_id, f(&temp))];
        }

        let uri = match extract_uri(params) {
            Some(u) => u,
            None => {
                return vec![jsonrpc_error(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "missing `textDocument.uri`, `uri`, or `text`",
                )];
            }
        };

        match self.documents.get(uri) {
            Some(doc) => vec![jsonrpc_result(req_id, f(doc))],
            None => vec![jsonrpc_error(
                req_id,
                ERR_INVALID_PARAMS,
                &format!("document not open: {}", uri),
            )],
        }
    }
}

fn extract_uri(params: &JsonValue) -> Option<&str> {
    params
        .get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(|v| v.as_str())
        .or_else(|| params.get("uri").and_then(|v| v.as_str()))
}

fn jsonrpc_result(id: JsonValue, result: JsonValue) -> String {
    JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".to_string())),
        ("id", id),
        ("result", result),
    ])
    .to_json_string()
}

fn jsonrpc_error(id: JsonValue, code: i64, message: &str) -> String {
    JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".to_string())),
        ("id", id),
        (
            "error",
            JsonValue::object(vec![
                ("code", JsonValue::Int(code)),
                ("message", JsonValue::Str(message.to_string())),
            ]),
        ),
    ])
    .to_json_string()
}

fn jsonrpc_notification(method: &str, params: JsonValue) -> String {
    JsonValue::object(vec![
        ("jsonrpc", JsonValue::Str("2.0".to_string())),
        ("method", JsonValue::Str(method.to_string())),
        ("params", params),
    ])
    .to_json_string()
}
