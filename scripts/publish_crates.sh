#!/usr/bin/env bash
# Publish all 13 zero-dependency Vexil v4.3.0 workspace crates to crates.io in topological dependency order.
# Usage:
#   ./scripts/publish_crates.sh --dry-run
#   CARGO_REGISTRY_TOKEN=... ./scripts/publish_crates.sh
set -euo pipefail

DRY_RUN=""
if [[ "${1:-}" == "--dry-run" ]]; then
  DRY_RUN="--dry-run"
fi

CRATES=(
  vexil_lexer
  vexil_pkg
  vexil_ui
  vexil_ast
  vexil_parser
  vexil_ir
  vexil_verify
  vexil_codegen_c
  vexil_codegen_wasm
  vexil_typeck
  vexil_lsp
  vexil_repl
  vexil_cli
)

for crate in "${CRATES[@]}"; do
  echo "=== Publishing ${crate} ${DRY_RUN} ==="
  cargo publish -p "$crate" $DRY_RUN
  if [[ -z "$DRY_RUN" ]]; then
    echo "Waiting 25s for crates.io index propagation..."
    sleep 25
  fi
done
echo "All 13 Vexil crates processed successfully."
