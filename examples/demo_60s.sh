#!/usr/bin/env bash
# 60-second reproducible showcase of Vexil v4.3.0
set -euo pipefail

VEXIL_BIN="${VEXIL_BIN:-$(command -v vexil || true)}"
if [ -z "$VEXIL_BIN" ] || [ ! -x "$VEXIL_BIN" ]; then
  echo "Error: vexil binary not found on PATH. Install via ./install.sh or set VEXIL_BIN=/path/to/vexil." >&2
  exit 1
fi
TMPDIR_DEMO="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_DEMO"' EXIT

echo "=== 1. Version & Catalog Search (63/63 executable tools) ==="
"$VEXIL_BIN" --version
"$VEXIL_BIN" sci-find "krawczyk" --k 3

echo ""
echo "=== 2. Native Zero-Dep Math & Physics Kernels (--receipt-mode compact) ==="
"$VEXIL_BIN" sci-exec --receipt-mode compact 'r1 = math.lin.solve([[2.0,1.0],[1.0,3.0]], [5.0,10.0])'
"$VEXIL_BIN" sci-exec --receipt-mode compact 'r2 = math.lin.eig_sym([[2.0,1.0],[1.0,2.0]])'
"$VEXIL_BIN" sci-exec --receipt-mode compact 'r3 = math.iv.krawczyk(1.41, 1.42, 0.0022249, 0.0022251, 2.82, 2.84)'
"$VEXIL_BIN" sci-exec --receipt-mode compact 'r4 = math.ode.hopf_l1(1.0, [1.0,0.0], [0.0,1.0], [-1.0,0.0])'
"$VEXIL_BIN" sci-exec --receipt-mode compact 'r5 = phys.ode.rk4_harmonic(1.0, 0.0, 1.0, 0.01, 1000)'

echo ""
echo "=== 3. Cryptographic SHA-256 Lockfile Bundling ==="
cat <<'EOF' > "$TMPDIR_DEMO/util.vxl"
fn square(x: int) -> int { return x * x; }
EOF
cat <<'EOF' > "$TMPDIR_DEMO/main.vxl"
import "./util.vxl";
fn main() -> int { return square(7); }
EOF
"$VEXIL_BIN" bundle "$TMPDIR_DEMO/main.vxl" --out "$TMPDIR_DEMO/bundled.vxl" --lock "$TMPDIR_DEMO/vexil.lock"
grep -E '"algorithm"|"bundle_hash"' "$TMPDIR_DEMO/vexil.lock"

echo ""
echo "=== 4. Reproducible Domain Bundle + Tamper-Evident Verification ==="
"$VEXIL_BIN" wrap --domain math --bundle "$TMPDIR_DEMO/math_bundle" --name "demo-math"
"$VEXIL_BIN" wrap-verify "$TMPDIR_DEMO/math_bundle"

echo ""
echo "=== Demo complete in <60s ==="
