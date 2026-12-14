#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="/usr/local"
WITH_LIBREOFFICE=0

usage() {
  cat <<'EOF'
Usage: ./install.sh [OPTIONS]

Options:
  --prefix PATH         Install prefix (default: /usr/local)
  --user                Install for current user into ~/.local
  --with-libreoffice    Install optional LibreOffice (for full DOCX/PPTX layout)
  -h, --help            Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --prefix)
      PREFIX="${2:?Missing path for --prefix}"
      shift 2
      ;;
    --prefix=*)
      PREFIX="${1#*=}"
      shift
      ;;
    --user)
      PREFIX="${HOME}/.local"
      shift
      ;;
    --with-libreoffice)
      WITH_LIBREOFFICE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

PREFIX="${PREFIX%/}"
[ -n "$PREFIX" ] || PREFIX="/"

RUN_AS=""
if [ "$(id -u)" -ne 0 ]; then
  probe_dir="$PREFIX"
  while [ ! -d "$probe_dir" ] && [ "$probe_dir" != "/" ]; do
    probe_dir="$(dirname "$probe_dir")"
  done
  if [ ! -w "$probe_dir" ]; then
    if command -v sudo >/dev/null 2>&1; then
      RUN_AS="sudo"
    else
      echo "Error: '$PREFIX' is not writable and 'sudo' was not found. Use --user to install into ~/.local." >&2
      exit 1
    fi
  fi
fi

BIN_DIR="$PREFIX/bin"
SHARE_DIR="$PREFIX/share"
APP_DIR="$SHARE_DIR/applications"
ICON_SVG_DIR="$SHARE_DIR/icons/hicolor/scalable/apps"
ICON_PNG_DIR="$SHARE_DIR/icons/hicolor/256x256/apps"
DATA_DIR="$SHARE_DIR/iris"

echo "Installing Iris to $PREFIX ..."
$RUN_AS install -d "$BIN_DIR" "$APP_DIR" "$ICON_SVG_DIR" "$ICON_PNG_DIR" "$DATA_DIR"
$RUN_AS install -m 0755 "$SCRIPT_DIR/iris" "$BIN_DIR/iris"
$RUN_AS install -m 0755 "$SCRIPT_DIR/uninstall.sh" "$DATA_DIR/uninstall.sh"
$RUN_AS install -m 0755 "$SCRIPT_DIR/uninstall-full.sh" "$DATA_DIR/uninstall-full.sh"
$RUN_AS install -m 0644 "$SCRIPT_DIR/iris.svg" "$ICON_SVG_DIR/iris.svg"
$RUN_AS install -m 0644 "$SCRIPT_DIR/iris.png" "$ICON_PNG_DIR/iris.png"

TMP_DESKTOP="$(mktemp)"
trap 'rm -f "$TMP_DESKTOP"' EXIT
awk -v bin_path="${BIN_DIR}/iris" '
  /^Exec=/ { print "Exec=" bin_path " %F"; print "TryExec=" bin_path; next }
  { print }
' "$SCRIPT_DIR/iris.desktop" > "$TMP_DESKTOP"

install_desktop_and_icons() {
  local target_share="$1"
  local use_sudo="${2:-}"
  $use_sudo install -d \
    "$target_share/applications" \
    "$target_share/icons/hicolor/scalable/apps" \
    "$target_share/icons/hicolor/256x256/apps"
  $use_sudo install -m 0644 "$SCRIPT_DIR/iris.svg" "$target_share/icons/hicolor/scalable/apps/iris.svg"
  $use_sudo install -m 0644 "$SCRIPT_DIR/iris.png" "$target_share/icons/hicolor/256x256/apps/iris.png"
  $use_sudo install -m 0644 "$TMP_DESKTOP" "$target_share/applications/iris.desktop"
  if command -v update-desktop-database >/dev/null 2>&1; then
    $use_sudo update-desktop-database -q "$target_share/applications" || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    $use_sudo gtk-update-icon-cache -q -t -f "$target_share/icons/hicolor" || true
  fi
}

$RUN_AS install -m 0644 "$TMP_DESKTOP" "$APP_DIR/iris.desktop"

if [ -d "$SCRIPT_DIR/samples" ]; then
  $RUN_AS rm -rf "$DATA_DIR/samples"
  $RUN_AS cp -r "$SCRIPT_DIR/samples" "$DATA_DIR/samples"
  $RUN_AS find "$DATA_DIR/samples" -type d -exec chmod 0755 {} +
  $RUN_AS find "$DATA_DIR/samples" -type f -exec chmod 0644 {} +
fi

if command -v update-desktop-database >/dev/null 2>&1; then
  $RUN_AS update-desktop-database -q "$APP_DIR" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  $RUN_AS gtk-update-icon-cache -q -t -f "$SHARE_DIR/icons/hicolor" || true
fi

# Many Linux distros/launchers omit /usr/local/share from XDG_DATA_DIRS,
# so register the desktop entry & icons in /usr/share as well for system installs
# (when not managed by the .deb package).
DEB_MANAGED=0
if command -v dpkg-query >/dev/null 2>&1; then
  if dpkg-query -W -f='${Status}\n' iris 2>/dev/null | grep -qx 'install ok installed'; then
    DEB_MANAGED=1
  fi
fi

if [ "$PREFIX" != "/usr" ] && [ "$PREFIX" != "${HOME}/.local" ] && [ "$DEB_MANAGED" -eq 0 ]; then
  if [ "$(id -u)" -eq 0 ] || [ -w "/usr/share/applications" ] || [ -n "$RUN_AS" ]; then
    if [ -d "/usr/share/applications" ]; then
      install_desktop_and_icons "/usr/share" "$RUN_AS"
    fi
  fi
fi

if [ "$PREFIX" = "${HOME}/.local" ] && [ -n "${XDG_DATA_HOME:-}" ] && [ "${XDG_DATA_HOME%/}" != "$SHARE_DIR" ]; then
  install_desktop_and_icons "${XDG_DATA_HOME%/}" ""
fi

if [ "$WITH_LIBREOFFICE" -eq 1 ]; then
  echo "Installing optional LibreOffice components..."
  SUDO_PKG=""
  [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1 && SUDO_PKG="sudo"
  if command -v apt-get >/dev/null 2>&1; then
    $SUDO_PKG apt-get update
    $SUDO_PKG apt-get install -y libreoffice-writer libreoffice-impress
  elif command -v pacman >/dev/null 2>&1; then
    $SUDO_PKG pacman -S --needed --noconfirm libreoffice-fresh
  elif command -v dnf >/dev/null 2>&1; then
    $SUDO_PKG dnf install -y libreoffice-writer libreoffice-impress
  elif command -v zypper >/dev/null 2>&1; then
    $SUDO_PKG zypper install -y libreoffice-writer libreoffice-impress
  else
    echo "Package manager not recognized. Please install LibreOffice manually for full DOCX/PPTX layout."
  fi
fi

echo
echo "Iris installed to: $BIN_DIR/iris"
echo "Desktop entry:     $APP_DIR/iris.desktop"
echo "Uninstall command: $DATA_DIR/uninstall.sh --prefix $PREFIX"
echo "Full wipe (data):  $DATA_DIR/uninstall-full.sh --prefix $PREFIX"
if ! command -v pdftoppm >/dev/null 2>&1; then
  echo "Note: 'pdftoppm' (poppler-utils / poppler) was not found in PATH; install it for PDF support."
fi
if ! command -v soffice >/dev/null 2>&1; then
  echo "Optional: LibreOffice ('soffice') is not installed. DOCX/PPTX will open in lightweight fallback mode."
fi
if ! printf '%s' "$PATH" | tr ':' '\n' | grep -qx "$BIN_DIR"; then
  echo "Tip: add '$BIN_DIR' to your PATH to launch with 'iris'."
fi
