#!/usr/bin/env bash
set -euo pipefail

PREFIX="/usr/local"
PURGE=0
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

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
    --purge|--all)
      PURGE=1
      shift
      ;;
    -h|--help)
      echo "Usage: ./uninstall.sh [--prefix PATH | --user] [--purge]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

PREFIX="${PREFIX%/}"
[ -n "$PREFIX" ] || PREFIX="/"

if [ "$PURGE" -eq 1 ] && [ -x "$SCRIPT_DIR/uninstall-full.sh" ]; then
  exec "$SCRIPT_DIR/uninstall-full.sh" --prefix "$PREFIX"
fi

main() {
  local run_as=""
  if [ "$(id -u)" -ne 0 ] && [ ! -w "$PREFIX" ]; then
    if command -v sudo >/dev/null 2>&1; then
      run_as="sudo"
    else
      echo "Error: '$PREFIX' is not writable and 'sudo' was not found." >&2
      exit 1
    fi
  fi

  $run_as rm -f \
    "$PREFIX/bin/iris" \
    "$PREFIX/share/applications/iris.desktop" \
    "$PREFIX/share/icons/hicolor/scalable/apps/iris.svg" \
    "$PREFIX/share/icons/hicolor/256x256/apps/iris.png" \
    "$PREFIX/share/iris/uninstall.sh" \
    "$PREFIX/share/iris/uninstall-full.sh" \
    "$PREFIX/share/iris/update.sh"
  # With --user, ~/.local/share/iris also stores library.json and cache/;
  # remove the directory only when no user data is left inside.
  $run_as rmdir "$PREFIX/share/iris" 2>/dev/null || true

  if command -v update-desktop-database >/dev/null 2>&1; then
    $run_as update-desktop-database -q "$PREFIX/share/applications" || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    $run_as gtk-update-icon-cache -q -t -f "$PREFIX/share/icons/hicolor" || true
  fi

  local deb_managed=0
  if command -v dpkg-query >/dev/null 2>&1; then
    if dpkg-query -W -f='${Status}\n' iris 2>/dev/null | grep -qx 'install ok installed'; then
      deb_managed=1
    fi
  fi

  if [ "$PREFIX" != "/usr" ] && [ "$PREFIX" != "${HOME}/.local" ] && [ "$deb_managed" -eq 0 ]; then
    if [ "$(id -u)" -eq 0 ] || [ -w "/usr/share/applications" ] || [ -n "$run_as" ]; then
      $run_as rm -f \
        "/usr/share/applications/iris.desktop" \
        "/usr/share/icons/hicolor/scalable/apps/iris.svg" \
        "/usr/share/icons/hicolor/256x256/apps/iris.png"
      if command -v update-desktop-database >/dev/null 2>&1; then
        $run_as update-desktop-database -q "/usr/share/applications" || true
      fi
      if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        $run_as gtk-update-icon-cache -q -t -f "/usr/share/icons/hicolor" || true
      fi
    fi
  fi

  if [ "$PREFIX" = "${HOME}/.local" ] && [ -n "${XDG_DATA_HOME:-}" ] && [ "${XDG_DATA_HOME%/}" != "$PREFIX/share" ]; then
    local xdg_share="${XDG_DATA_HOME%/}"
    rm -f \
      "$xdg_share/applications/iris.desktop" \
      "$xdg_share/icons/hicolor/scalable/apps/iris.svg" \
      "$xdg_share/icons/hicolor/256x256/apps/iris.png"
    if command -v update-desktop-database >/dev/null 2>&1; then
      update-desktop-database -q "$xdg_share/applications" || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
      gtk-update-icon-cache -q -t -f "$xdg_share/icons/hicolor" || true
    fi
  fi

  if [ "$PURGE" -eq 1 ]; then
    [ -n "${IRIS_DATA_DIR:-}" ] && rm -rf "${IRIS_DATA_DIR}"
    [ -n "${XDG_DATA_HOME:-}" ] && rm -rf "${XDG_DATA_HOME}/iris"
    rm -rf "${HOME}/.local/share/iris" "${HOME}/.cache/iris" "${HOME}/.config/iris"
    for d in "${HOME}/.iris" "${PWD}/.iris"; do
      if [ -d "$d" ] && { [ -f "$d/library.json" ] || [ -d "$d/cache" ]; }; then
        rm -rf "$d"
      fi
    done
    echo "Iris and all user data folders removed from $PREFIX."
  else
    echo "Iris removed from $PREFIX."
  fi
}

main "$@"
