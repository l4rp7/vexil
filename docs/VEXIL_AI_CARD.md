# Vexil v4.3.0 AI Card (2-Tool Stateful MCP)

Use **two** MCP tools only:
- `vexil_find(q, k=4)` — discover ops, unit specs, and `not` scope exclusions; never guess signatures.
- `vexil_exec(ir, dry_run=false)` — execute flat line IR against persistent session state; returns compact JSON `Evidence` receipt.

## Flat Line IR & Handles
One call per line, SSA registers, zero nesting:
`rN = op(arg1, arg2)`
Pass prior results or large payloads by handle: `ref:r1` (never inline raw arrays/tables twice). On unknown tool or syntax error, inspect `patch` for single-shot repair.

## 4-Axis `Evidence` Receipt
Every verified pipeline tracks four orthogonal axes:
1. `formal` (`none < checked < proven`) — static/kernel proof status.
2. `numeric` (`none < tol_banded < outward_bound`) — error/interval rigor.
3. `empirical` (`none < sampled < controlled < blinded`) — experimental/holdout rigor.
4. `repro` (`none < seeded < locked < bit_exact`) — replayability & SHA-256 provenance.

## `@[blind]` Rule
Commit `SHA256(pipeline||params||seed)` before reading holdout data. Re-entry or uncommitted reads fail; `HOLDOUT_READ` taints `assumptions`; reaching `blinded` requires a passing negative control.

## Worked 3-Line Example
```vexil
r1 = phys.unit.convert(100.0, "C", "K")
r2 = stat.ols.fit([1, 2, 3], [3, 5, 7])
r3 = stat.test.fdr_bh([0.01, 0.04, 0.5])
```
Output: `r1=373.15 K`, `r2=[slope=2, intercept=1, r2=1]`, `r3=[0.03, 0.06, 0.5]` + `receipt_sha256`.
