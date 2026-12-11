#!/usr/bin/env python3
import json, subprocess, sys

BIN = sys.argv[1] if len(sys.argv) > 1 else "./target/release/vexil"
proc = subprocess.Popen(
    [BIN, "mcp"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
)

def rpc(req):
    proc.stdin.write(json.dumps(req) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    return json.loads(line)

try:
    r1 = rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
    assert r1["result"]["serverInfo"]["name"] == "vexil", r1
    r2 = rpc({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
    names = [t["name"] for t in r2["result"]["tools"]]
    assert set(["vexil_check", "vexil_run", "vexil_test", "vexil_verify", "vexil_grammar"]).issubset(names), names

    # 1. Broken code -> deterministic oracle patch
    r3 = rpc({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "vexil_check", "arguments": {"source": "fn main() -> void { print(7); }"}}
    })
    assert r3["result"]["isError"] is True, r3
    assert "@[io]" in r3["result"]["content"][0]["text"], r3

    # 2. Valid code -> live native execution
    r4 = rpc({
        "jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": {"name": "vexil_run", "arguments": {"source": "fn main() @[io] -> void { print(6 * 7); }"}}
    })
    assert r4["result"]["isError"] is False, r4
    assert "42" in r4["result"]["content"][0]["text"], r4

    print("MCP E2E OK (4/4): initialize, tools/list, vexil_check self-repair oracle, vexil_run live execution")
finally:
    proc.terminate()
    proc.wait(timeout=5)
