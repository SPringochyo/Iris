#!/usr/bin/env bash
set -euo pipefail

REPO="SPringochyo/Iris"
LATEST_RELEASE_URL="https://github.com/${REPO}/releases/latest"
TARBALL_URL="https://github.com/${REPO}/releases/latest/download/iris-linux-x86_64.tar.gz"
TARBALL_DIR="iris-linux-x86_64"

PREFIX=""
USER_INSTALL=0
ARCHIVE=""
DEB_PATH=""
MODE=""

usage() {
  cat <<'EOF'
Usage: ./update.sh [OPTIONS]

Updates Iris to the latest GitHub release while preserving library data,
settings, reading progress and caches.

Options:
  --prefix PATH     Update a tarball installation at PATH
  --user            Update a per-user installation in ~/.local
  --archive PATH    Use a local iris-linux-x86_64.tar.gz (offline install)
  --deb PATH        Use a local iris_*_amd64.deb (offline install)
  -h, --help        Show this help message

Without --prefix/--user/--archive the script detects an existing .deb package
and updates it via apt/dpkg, or updates a tarball installation in place.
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
      USER_INSTALL=1
      shift
      ;;
    --archive)
      ARCHIVE="${2:?Missing path for --archive}"
      shift 2
      ;;
     --archive=*)
       ARCHIVE="${1#*=}"
       shift
       ;;
    --deb)
      DEB_PATH="${2:?Missing path for --deb}"
      shift 2
      ;;
    --deb=*)
      DEB_PATH="${1#*=}"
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

if [ -n "$PREFIX" ]; then
  PREFIX="${PREFIX%/}"
  [ -n "$PREFIX" ] || PREFIX="/"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

deb_iris_installed() {
  command -v dpkg-query >/dev/null 2>&1 &&
    dpkg-query -W -f='${Status}\n' iris 2>/dev/null | grep -qx 'install ok installed'
}

detect_installation() {
  local candidate=""
  if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
    local script_dir
    script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    case "$script_dir" in
      */share/iris)
        candidate="${script_dir%/share/iris}"
        [ -x "$candidate/bin/iris" ] || candidate=""
        ;;
    esac
  fi

  if [ -z "$candidate" ]; then
    local iris_path=""
    iris_path="$(command -v iris 2>/dev/null || true)"
    if [ -n "$iris_path" ]; then
      candidate="$(dirname "$(dirname "$iris_path")")"
      [ -x "$candidate/bin/iris" ] || candidate=""
    fi
  fi

  if [ -z "$candidate" ]; then
    local prefix
    for prefix in "${HOME}/.local" "/usr/local" "/usr"; do
      if [ -x "$prefix/bin/iris" ]; then
        candidate="$prefix"
        break
      fi
    done
  fi

  if [ -n "$candidate" ]; then
    PREFIX="${candidate%/}"
    if [ "$PREFIX" = "/usr" ] && deb_iris_installed; then
      MODE="deb"
    else
      MODE="tarball"
    fi
    return
  fi

  if deb_iris_installed; then
    MODE="deb"
    PREFIX="/usr"
  else
    MODE="tarball"
    PREFIX="/usr/local"
  fi
}

if [ -n "$DEB_PATH" ]; then
  if [ ! -f "$DEB_PATH" ]; then
    echo "Error: Debian package not found: $DEB_PATH" >&2
    exit 1
  fi
  MODE="deb"
elif [ -n "$PREFIX" ]; then
  MODE="tarball"
elif [ "$USER_INSTALL" -eq 1 ]; then
  PREFIX="${HOME}/.local"
  MODE="tarball"
elif [ -n "$ARCHIVE" ]; then
  detect_installation
  if [ "$MODE" = "deb" ]; then
    echo "Error: --archive is for tarball installations; use --prefix PATH or --user." >&2
    exit 1
  fi
else
  detect_installation
fi

update_tarball() {
  local archive="${ARCHIVE}"
  if [ -z "$archive" ]; then
    if ! command -v curl >/dev/null 2>&1; then
      echo "Error: curl is required to download the latest Iris release." >&2
      exit 1
    fi
    echo "Downloading latest Iris release..."
    archive="$TMP_DIR/iris-linux-x86_64.tar.gz"
    curl -fsSL "$TARBALL_URL" -o "$archive"
  elif [ ! -f "$archive" ]; then
    echo "Error: archive not found: $archive" >&2
    exit 1
  fi

  local extract_dir="$TMP_DIR/extract"
  mkdir -p "$extract_dir"
  tar -xzf "$archive" -C "$extract_dir"

  local stage="$extract_dir/$TARBALL_DIR"
  if [ ! -x "$stage/uninstall.sh" ] || [ ! -x "$stage/install.sh" ]; then
    echo "Error: invalid Iris archive (missing uninstall.sh or install.sh)" >&2
    exit 1
  fi

  echo "Removing installed Iris files from $PREFIX (user data is preserved)..."
  "$stage/uninstall.sh" --prefix "$PREFIX"

  echo "Installing latest Iris into $PREFIX ..."
  "$stage/install.sh" --prefix "$PREFIX"

  echo
  echo "Iris updated. Library data, settings and caches were not modified."
  echo "Restart any running Iris window to use the new version."
}

update_deb() {
  local package="${DEB_PATH}"

  if [ -z "$package" ]; then
    if ! command -v curl >/dev/null 2>&1; then
      echo "Error: curl is required to download the latest Iris release." >&2
      exit 1
    fi

    echo "Downloading latest Iris Debian package..."
    local latest_url tag version package_url
    latest_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$LATEST_RELEASE_URL")"
    tag="${latest_url##*/}"
    version="${tag#v}"
    if [ -z "$tag" ] || [ "$tag" = "$version" ]; then
      echo "Error: could not determine the latest Iris release tag." >&2
      exit 1
    fi

    package="$TMP_DIR/iris_${version}_amd64.deb"
    package_url="https://github.com/${REPO}/releases/download/${tag}/iris_${version}_amd64.deb"
    curl -fsSL "$package_url" -o "$package"
  fi

  local run_as=""
  if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
      run_as="sudo"
    else
      echo "Error: root privileges or sudo are required to update the .deb package." >&2
      exit 1
    fi
  fi

  echo "Installing $package ..."
  if command -v apt-get >/dev/null 2>&1; then
    $run_as apt-get install -y "$package"
  elif command -v dpkg >/dev/null 2>&1; then
    $run_as dpkg -i "$package"
  else
    echo "Error: apt-get or dpkg is required to update the .deb package." >&2
    exit 1
  fi

  echo
  echo "Iris updated. Library data, settings and caches were not modified."
  echo "Restart any running Iris window to use the new version."
}

if [ "$MODE" = "deb" ]; then
  update_deb
else
  update_tarball
fi
