#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_PATH="${1:-$ROOT_DIR/target/release/iris}"
OUT_DIR="$ROOT_DIR/dist"
PKG_NAME="iris-linux-x86_64"
OUT_TAR="$OUT_DIR/${PKG_NAME}.tar.gz"

if [ ! -f "$BIN_PATH" ]; then
  echo "Error: release binary not found at '$BIN_PATH'" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

STAGE="$WORK_DIR/$PKG_NAME"
install -d "$STAGE"
install -m 0755 "$BIN_PATH" "$STAGE/iris"
if command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$STAGE/iris" || true
fi

install -m 0755 "$ROOT_DIR/packaging/linux/install.sh" "$STAGE/install.sh"
install -m 0755 "$ROOT_DIR/packaging/linux/uninstall.sh" "$STAGE/uninstall.sh"
install -m 0755 "$ROOT_DIR/packaging/linux/uninstall-full.sh" "$STAGE/uninstall-full.sh"
install -m 0644 "$ROOT_DIR/packaging/linux/iris.desktop" "$STAGE/iris.desktop"
install -m 0644 "$ROOT_DIR/packaging/iris.svg" "$STAGE/iris.svg"
install -m 0644 "$ROOT_DIR/packaging/iris.png" "$STAGE/iris.png"
install -m 0644 "$ROOT_DIR/LICENSE" "$STAGE/LICENSE"
install -m 0644 "$ROOT_DIR/README.md" "$STAGE/README.md"

if [ -d "$ROOT_DIR/samples" ]; then
  cp -r "$ROOT_DIR/samples" "$STAGE/samples"
  find "$STAGE/samples" -type d -exec chmod 0755 {} +
  find "$STAGE/samples" -type f -exec chmod 0644 {} +
fi

mkdir -p "$OUT_DIR"
tar -C "$WORK_DIR" -czf "$OUT_TAR" "$PKG_NAME"
echo "Built $OUT_TAR"
