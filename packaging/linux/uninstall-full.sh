#!/usr/bin/env bash
set -euo pipefail

CUSTOM_PREFIXES=()
EXTRA_LOCAL_DIRS=()

usage() {
  cat <<'EOF'
Usage: ./uninstall-full.sh [OPTIONS]

Completely removes Iris, including installed binaries, desktop files, icons,
Debian package (if installed), and all runtime data/cache directories.

Options:
  --prefix PATH      Also remove Iris files installed under PATH
  --data-dir PATH    Also remove a specific Iris data directory (.iris or data root)
  -h, --help         Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --prefix)
      CUSTOM_PREFIXES+=("${2:?Missing path for --prefix}")
      shift 2
      ;;
    --prefix=*)
      CUSTOM_PREFIXES+=("${1#*=}")
      shift
      ;;
    --data-dir)
      EXTRA_LOCAL_DIRS+=("${2:?Missing path for --data-dir}")
      shift 2
      ;;
    --data-dir=*)
      EXTRA_LOCAL_DIRS+=("${1#*=}")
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

main() {
  local run_as=""
  if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    run_as="sudo"
  fi

  remove_path() {
    local target="$1"
    local use_sudo="${2:-0}"
    [ -e "$target" ] || [ -L "$target" ] || return 0
    if rm -rf "$target" 2>/dev/null; then
      echo "Removed: $target"
      return 0
    fi
    if [ "$use_sudo" -eq 1 ] && [ -n "$run_as" ]; then
      $run_as rm -rf "$target"
      echo "Removed: $target"
      return 0
    fi
    echo "Warning: could not remove $target (insufficient permissions)" >&2
  }

  # 1. Remove Debian package if installed
  if command -v dpkg-query >/dev/null 2>&1; then
    if dpkg-query -W -f='${Status}\n' iris 2>/dev/null | grep -qx 'install ok installed'; then
      echo "Purging Debian package 'iris'..."
      if [ "$(id -u)" -eq 0 ]; then
        apt-get purge -y iris || dpkg --purge iris || true
      elif [ -n "$run_as" ]; then
        $run_as apt-get purge -y iris || $run_as dpkg --purge iris || true
      else
        echo "Warning: Debian package 'iris' is installed and requires root privileges to purge." >&2
      fi
    fi
  fi

  # 2. Remove installed binaries, desktop entries, icons, and shared assets
  local prefixes=("/usr/local" "/usr" "${HOME}/.local")
  local p
  for p in "${CUSTOM_PREFIXES[@]:-}"; do
    [ -n "$p" ] && prefixes+=("$p")
  done

  declare -A seen_prefixes=()
  for p in "${prefixes[@]}"; do
    [ -n "$p" ] || continue
    p="${p%/}"
    [ -n "$p" ] || p="/"
    if [ -n "${seen_prefixes[$p]+x}" ]; then
      continue
    fi
    seen_prefixes["$p"]=1

    local need_sudo=0
    if [ "$(id -u)" -ne 0 ] && [ ! -w "$p" ]; then
      need_sudo=1
    fi

    local had_files=0
    local rel
    for rel in \
      "bin/iris" \
      "share/applications/iris.desktop" \
      "share/icons/hicolor/scalable/apps/iris.svg" \
      "share/icons/hicolor/256x256/apps/iris.png" \
      "share/iris" \
      "share/doc/iris"
    do
      if [ -e "$p/$rel" ] || [ -L "$p/$rel" ]; then
        had_files=1
        remove_path "$p/$rel" "$need_sudo"
      fi
    done

    if [ "$had_files" -eq 1 ]; then
      if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$p/share/applications" ]; then
        if [ "$need_sudo" -eq 1 ] && [ -n "$run_as" ]; then
          $run_as update-desktop-database -q "$p/share/applications" || true
        else
          update-desktop-database -q "$p/share/applications" || true
        fi
      fi
      if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d "$p/share/icons/hicolor" ]; then
        if [ "$need_sudo" -eq 1 ] && [ -n "$run_as" ]; then
          $run_as gtk-update-icon-cache -q -t -f "$p/share/icons/hicolor" || true
        else
          gtk-update-icon-cache -q -t -f "$p/share/icons/hicolor" || true
        fi
      fi
    fi
  done

  # 3. Remove runtime data, library index, and cache directories
  local data_dirs=()
  [ -n "${IRIS_DATA_DIR:-}" ] && data_dirs+=("${IRIS_DATA_DIR}")
  [ -n "${XDG_DATA_HOME:-}" ] && data_dirs+=("${XDG_DATA_HOME}/iris")
  data_dirs+=(
    "${HOME}/.local/share/iris"
    "${HOME}/.cache/iris"
    "${HOME}/.config/iris"
  )
  for d in "${EXTRA_LOCAL_DIRS[@]:-}"; do
    [ -n "$d" ] && data_dirs+=("$d")
  done

  declare -A seen_dirs=()
  local d
  for d in "${data_dirs[@]}"; do
    [ -n "$d" ] || continue
    d="${d%/}"
    if [ -n "${seen_dirs[$d]+x}" ]; then
      continue
    fi
    seen_dirs["$d"]=1
    remove_path "$d" 0
  done

  # Remove local .iris folders in $HOME or current directory only if they belong to Iris
  for d in "${HOME}/.iris" "${PWD}/.iris"; do
    d="${d%/}"
    if [ -n "${seen_dirs[$d]+x}" ]; then
      continue
    fi
    seen_dirs["$d"]=1
    if [ -d "$d" ] && { [ -f "$d/library.json" ] || [ -d "$d/cache" ]; }; then
      remove_path "$d" 0
    fi
  done

  echo "Iris and all its data/cache folders have been removed."
}

main "$@"
