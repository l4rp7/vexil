#!/usr/bin/env python3
"""Live MCP stdio E2E test for vexil mcp (default bounded 2-tool + --full-tools + Content-Length)."""
import json
import os
import subprocess
import sys


def call_ndjson(bin_path, requests, extra_args=None):
    payload = "\n".join(json.dumps(r) for r in requests) + "\n"
    cmd = [bin_path, "mcp"] + (extra_args or [])
    proc = subprocess.run(cmd, input=payload, text=True, capture_output=True, timeout=15)
    assert proc.returncode == 0, f"mcp exited {proc.returncode}: {proc.stderr}"
    return [json.loads(line) for line in proc.stdout.strip().splitlines() if line.strip()]


def main():
    bin_path = sys.argv[1] if len(sys.argv) > 1 else "/tmp/vexil_target/release/vexil"
    if not os.path.exists(bin_path):
        print(f"ERROR: vexil binary not found at {bin_path}", file=sys.stderr)
        return 1

    # 1. Verify default bounded 2-tool mode (vexil_find + vexil_exec only; legacy tools gated)
    default_resps = call_ndjson(bin_path, [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "vexil_run", "arguments": {"source": "fn main() -> int { return 0; }"}}},
    ])
    default_tools = [t["name"] for t in default_resps[1]["result"]["tools"]]
    assert default_tools == ["vexil_find", "vexil_exec"], f"expected bounded 2 tools, got {default_tools}"
    assert default_resps[2]["result"]["isError"] is True, "default mode must block vexil_run"

    # 2. Verify opt-in --full-tools mode (NDJSON + legacy compiler/IDE tools + error codes)
    reqs = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "vexil_check", "arguments": {"source": "fn main() -> void { print(42); }"}}},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "vexil_fmt", "arguments": {"source": "fn main()->int{return 0;}"}}},
        {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "vexil_build_wasm", "arguments": {"source": "fn add(a: int, b: int) -> int { return a + b; }", "target": "wasm"}}},
        {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "vexil_ui", "arguments": {"source": 'ui Card { box(bg: #000000, fg: #FFFFFF, w: 300px) { txt(label: "Hi") } }'}}},
        {"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "vexil_grammar", "arguments": {"format": "gbnf"}}},
        {"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"arguments": {"source": 'fn main() -> int { let s = "\\"name\\":\\"evil\\""; return 0; }'}, "name": "vexil_check"}},
        {"jsonrpc": "2.0", "id": 9, "method": "unknown/method"},
    ]
    resps = call_ndjson(bin_path, reqs, extra_args=["--full-tools"])
    assert len(resps) == 9, f"expected 9 responses, got {len(resps)}"
    tools = [t["name"] for t in resps[1]["result"]["tools"]]
    for expected in ["vexil_find", "vexil_exec", "vexil_check", "vexil_run", "vexil_test", "vexil_verify", "vexil_fmt", "vexil_build_wasm", "vexil_ui", "vexil_grammar"]:
        assert expected in tools, f"missing tool {expected}"
    assert resps[2]["result"]["isError"] is True
    assert resps[3]["result"]["isError"] is False
    assert resps[4]["result"]["isError"] is False
    assert resps[5]["result"]["isError"] is False
    assert resps[6]["result"]["isError"] is False
    assert resps[7]["result"]["isError"] is False
    assert resps[8]["error"]["code"] == -32601

    # 3. Content-Length framing + malformed JSON parse error (-32700)
    cl_req = json.dumps({"jsonrpc": "2.0", "id": 10, "method": "ping"}).encode("utf-8")
    bad_req = b"{not json"
    framed = (
        f"Content-Length: {len(cl_req)}\r\n\r\n".encode("ascii") + cl_req
        + f"Content-Length: {len(bad_req)}\r\n\r\n".encode("ascii") + bad_req
    )
    proc2 = subprocess.run([bin_path, "mcp"], input=framed, capture_output=True, timeout=10)
    assert proc2.returncode == 0
    assert b'"id":10' in proc2.stdout and b"-32700" in proc2.stdout

    print("MCP E2E PASSED (bounded 2-tool default + --full-tools + Content-Length + error codes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
