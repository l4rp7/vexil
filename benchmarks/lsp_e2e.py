#!/usr/bin/env python3
"""
Live LSP 3.17 stdio E2E test harness for vexild.
Tests: initialize -> initialized -> didOpen -> diagnostics -> hover -> definition -> codeAction -> formatting -> shutdown -> exit.
"""
import json
import os
import subprocess
import sys


def encode_lsp(obj):
    body = json.dumps(obj).encode("utf-8")
    return f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body


def read_lsp(stream):
    headers = {}
    while True:
        line = stream.readline()
        if not line:
            return None
        s = line.decode("ascii", errors="replace").strip()
        if s == "":
            break
        if ":" in s:
            k, v = s.split(":", 1)
            headers[k.strip().lower()] = v.strip()
    length = int(headers.get("content-length", "0"))
    if length <= 0:
        return None
    body = stream.read(length)
    return json.loads(body.decode("utf-8"))


def main():
    bin_path = sys.argv[1] if len(sys.argv) > 1 else "/tmp/vexil_target/release/vexild"
    if not os.path.exists(bin_path):
        print(f"ERROR: vexild binary not found at {bin_path}", file=sys.stderr)
        return 1

    proc = subprocess.Popen(
        [bin_path],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        # 1. initialize
        proc.stdin.write(encode_lsp({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}))
        proc.stdin.flush()
        init_resp = read_lsp(proc.stdout)
        assert init_resp and init_resp["id"] == 1
        caps = init_resp["result"]["capabilities"]
        assert caps.get("hoverProvider") is True
        assert caps.get("definitionProvider") is True
        assert caps.get("documentFormattingProvider") is True

        # 2. initialized + didOpen (valid program for hover/definition/formatting)
        proc.stdin.write(encode_lsp({"jsonrpc": "2.0", "method": "initialized", "params": {}}))
        src_ok = "fn helper(n: int) -> int {\n    return n + 1;\n}\nfn main() -> int {\n    return helper(41);\n}\n"
        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": "file:///test.vxl", "languageId": "vexil", "version": 1, "text": src_ok}}
        }))
        proc.stdin.flush()
        diag_msg = read_lsp(proc.stdout)
        assert diag_msg["method"] == "textDocument/publishDiagnostics"
        assert diag_msg["params"]["diagnostics"] == []

        # 3. hover on helper call (line 4, char 12)
        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
            "params": {"textDocument": {"uri": "file:///test.vxl"}, "position": {"line": 4, "character": 12}}
        }))
        proc.stdin.flush()
        hover_resp = read_lsp(proc.stdout)
        assert hover_resp["id"] == 2 and hover_resp["result"] is not None

        # 4. definition on helper call (line 4, char 12 -> line 0)
        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0", "id": 3, "method": "textDocument/definition",
            "params": {"textDocument": {"uri": "file:///test.vxl"}, "position": {"line": 4, "character": 12}}
        }))
        proc.stdin.flush()
        def_resp = read_lsp(proc.stdout)
        assert def_resp["id"] == 3 and def_resp["result"]["range"]["start"]["line"] == 0

        # 5. formatting
        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0", "id": 4, "method": "textDocument/formatting",
            "params": {"textDocument": {"uri": "file:///test.vxl"}, "options": {"tabSize": 4, "insertSpaces": True}}
        }))
        proc.stdin.flush()
        fmt_resp = read_lsp(proc.stdout)
        assert fmt_resp["id"] == 4 and isinstance(fmt_resp["result"], list)

        # 6. didChange with error -> codeAction quickfix
        src_err = "fn main() -> int {\n    let x = 1;\n    x = 2;\n    return x;\n}\n"
        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0", "method": "textDocument/didChange",
            "params": {"textDocument": {"uri": "file:///test.vxl", "version": 2}, "contentChanges": [{"text": src_err}]}
        }))
        proc.stdin.flush()
        err_diag = read_lsp(proc.stdout)
        assert len(err_diag["params"]["diagnostics"]) >= 1
        assert err_diag["params"]["diagnostics"][0]["source"] == "vexil"

        proc.stdin.write(encode_lsp({
            "jsonrpc": "2.0", "id": 5, "method": "textDocument/codeAction",
            "params": {
                "textDocument": {"uri": "file:///test.vxl"},
                "range": err_diag["params"]["diagnostics"][0]["range"],
                "context": {"diagnostics": err_diag["params"]["diagnostics"]}
            }
        }))
        proc.stdin.flush()
        ca_resp = read_lsp(proc.stdout)
        assert ca_resp["id"] == 5 and len(ca_resp["result"]) >= 1

        # 7. shutdown + exit
        proc.stdin.write(encode_lsp({"jsonrpc": "2.0", "id": 6, "method": "shutdown", "params": None}))
        proc.stdin.flush()
        shut_resp = read_lsp(proc.stdout)
        assert shut_resp["id"] == 6
        proc.stdin.write(encode_lsp({"jsonrpc": "2.0", "method": "exit"}))
        proc.stdin.flush()
        rc = proc.wait(timeout=3)
        assert rc == 0, f"expected exit 0, got {rc}"
        print("LSP E2E PASSED (7/7 checks: init, diagnostics, hover, definition, formatting, codeAction, shutdown/exit)")
        return 0
    finally:
        proc.kill()


if __name__ == "__main__":
    sys.exit(main())
