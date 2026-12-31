# Security Policy

## Supported Versions

Only the latest `v4.3.x` release line of `l4rp7/vexil` receives active security fixes.

| Version | Supported |
| :--- | :--- |
| `4.3.x` | Yes |
| `< 4.3.0` | No |

## Scope

Security reports are welcome for:
- **Soundness or bypasses in `vexil-kernel-1.2`** (for example, a forged witness accepted as `VALID`, or an interval enclosure that omits a true mathematical root/value).
- **Memory safety, panics, or DoS** in the `vexil` compiler, `vexild` LSP server, or MCP stdio server (`vexil mcp`) when parsing untrusted `.vxl` source, `vexil.lock` files, or JSON-RPC payloads.
- **Supply-chain or installer issues** in `install.sh` (such as SHA-256 checksum verification bypasses) or `vexil.lock` integrity checks.
- **Sandbox/isolation issues** in the optional `[S]`-tier Python sidecar invocation boundary.

## Reporting a Vulnerability

Please report security issues privately using **GitHub Security Advisories** (`Security` → `Report a vulnerability` on [`l4rp7/vexil`](https://github.com/l4rp7/vexil/security/advisories/new)) rather than opening a public issue.

Include:
1. The affected version (`vexil --version`) and platform.
2. A minimal reproducing `.vxl` file, witness JSON, or MCP JSON-RPC input.
3. Expected vs. observed behavior.

Initial acknowledgement target: within 72 hours. Valid reports will be patched on `main`, covered by a regression test in CI, and credited in release notes unless anonymity is requested.
