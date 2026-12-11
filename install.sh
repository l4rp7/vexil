#!/usr/bin/env sh
set -eu

REPO="l4rp7/vexil"
INSTALL_DIR="${VEXIL_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$INSTALL_DIR"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Linux)  TARGET_OS="linux" ;;
  Darwin) TARGET_OS="macos" ;;
  *)      TARGET_OS="" ;;
esac

case "$ARCH" in
  x86_64|amd64)  TARGET_ARCH="x86_64" ;;
  arm64|aarch64) TARGET_ARCH="aarch64" ;;
  *)             TARGET_ARCH="" ;;
esac

if [ -n "$TARGET_OS" ] && [ -n "$TARGET_ARCH" ]; then
  ASSET="vexil-${TARGET_OS}-${TARGET_ARCH}.tar.gz"
  URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
  TMP_DIR="$(mktemp -d)"
  trap 'rm -rf "$TMP_DIR"' EXIT
  echo "Downloading Vexil (${ASSET})..."
  if curl -fsSL "$URL" -o "$TMP_DIR/$ASSET"; then
    tar -xzf "$TMP_DIR/$ASSET" -C "$TMP_DIR"
    cp "$TMP_DIR/vexil" "$INSTALL_DIR/vexil"
    chmod +x "$INSTALL_DIR/vexil"
    if [ -f "$TMP_DIR/vexild" ]; then
      cp "$TMP_DIR/vexild" "$INSTALL_DIR/vexild"
      chmod +x "$INSTALL_DIR/vexild"
    fi
    echo "Installed vexil to $INSTALL_DIR/vexil"
    echo "Ensure $INSTALL_DIR is on your PATH, then run: vexil --version"
    exit 0
  fi
  echo "Prebuilt binary not yet available for ${TARGET_OS}-${TARGET_ARCH}; falling back to cargo..."
fi

if command -v cargo >/dev/null 2>&1; then
  cargo install --git "https://github.com/${REPO}" --bin vexil
  echo "Installed vexil via cargo. Run: vexil --version"
else
  echo "Error: could not download prebuilt binary and cargo is not installed." >&2
  echo "Install Rust (https://rustup.rs) or build from source: https://github.com/${REPO}" >&2
  exit 1
fi
