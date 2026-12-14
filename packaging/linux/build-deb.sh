#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_PATH="${1:-$ROOT_DIR/target/release/iris}"
RAW_VERSION="${2:-$(awk -F'"' '/^version *=/{print $2; exit}' "$ROOT_DIR/Cargo.toml")}"
VERSION="${RAW_VERSION#v}"
ARCH="${DEB_ARCH:-amd64}"
OUT_DIR="$ROOT_DIR/dist"
OUT_DEB="$OUT_DIR/iris_${VERSION}_${ARCH}.deb"

if [ ! -f "$BIN_PATH" ]; then
  echo "Error: release binary not found at '$BIN_PATH'" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

PKG_ROOT="$WORK_DIR/pkg"
install -d \
  "$PKG_ROOT/DEBIAN" \
  "$PKG_ROOT/usr/bin" \
  "$PKG_ROOT/usr/share/applications" \
  "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps" \
  "$PKG_ROOT/usr/share/iris" \
  "$PKG_ROOT/usr/share/doc/iris"

install -m 0755 "$BIN_PATH" "$PKG_ROOT/usr/bin/iris"
if command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$PKG_ROOT/usr/bin/iris" || true
fi

install -m 0755 "$ROOT_DIR/packaging/linux/uninstall-full.sh" "$PKG_ROOT/usr/share/iris/uninstall-full.sh"
install -m 0644 "$ROOT_DIR/packaging/linux/iris.desktop" "$PKG_ROOT/usr/share/applications/iris.desktop"
install -m 0644 "$ROOT_DIR/packaging/iris.svg" "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps/iris.svg"
install -m 0644 "$ROOT_DIR/packaging/iris.png" "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps/iris.png"
install -m 0644 "$ROOT_DIR/LICENSE" "$PKG_ROOT/usr/share/doc/iris/copyright"

if [ -d "$ROOT_DIR/samples" ]; then
  cp -r "$ROOT_DIR/samples" "$PKG_ROOT/usr/share/iris/samples"
  find "$PKG_ROOT/usr/share/iris/samples" -type d -exec chmod 0755 {} +
  find "$PKG_ROOT/usr/share/iris/samples" -type f -exec chmod 0644 {} +
fi

SHLIB_DEPS="libc6, libxcb1, libxkbcommon0, libxkbcommon-x11-0"
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
  SHLIB_WORK="$WORK_DIR/shlib"
  mkdir -p "$SHLIB_WORK/debian"
  cat > "$SHLIB_WORK/debian/control" <<'EOF'
Source: iris
Section: editors
Priority: optional
Maintainer: Iris Contributors <noreply@github.com>

Package: iris
Architecture: any
EOF
  if SHLIB_OUT="$(cd "$SHLIB_WORK" && dpkg-shlibdeps -O -e"$PKG_ROOT/usr/bin/iris" 2>/dev/null)"; then
    PARSED_DEPS="${SHLIB_OUT#shlibs:Depends=}"
    if [ -n "$PARSED_DEPS" ]; then
      SHLIB_DEPS="$PARSED_DEPS"
    fi
  fi
fi

INSTALLED_SIZE="$(du -sk "$PKG_ROOT/usr" | awk '{print $1}')"

cat > "$PKG_ROOT/DEBIAN/control" <<EOF
Package: iris
Version: ${VERSION}
Section: editors
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Iris Contributors <noreply@github.com>
Homepage: https://github.com/SPringochyo/Iris
Depends: ${SHLIB_DEPS}, libvulkan1, libfontconfig1
Recommends: poppler-utils, xdg-desktop-portal
Suggests: libreoffice-writer, libreoffice-impress
Description: Desktop document and e-book reader built with Rust and GPUI
 Iris is a fast desktop reader supporting PDF, DjVu, Markdown, DOCX, PPTX,
 XLSX, plain text, and source code.
 .
 LibreOffice (libreoffice-writer, libreoffice-impress) is optional: when
 installed, DOCX and PPTX files render with full page/slide layout; without it,
 Iris uses a lightweight built-in parser.
EOF

cat > "$PKG_ROOT/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$PKG_ROOT/DEBIAN/postinst"

cat > "$PKG_ROOT/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$PKG_ROOT/DEBIAN/postrm"

mkdir -p "$OUT_DIR"
dpkg-deb --root-owner-group --build "$PKG_ROOT" "$OUT_DEB"
echo "Built $OUT_DEB"
