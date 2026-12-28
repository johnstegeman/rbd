#!/bin/sh
# rbd installer for macOS and Linux. POSIX sh only: no bashisms.
#
# The repository owner/name placeholder; the owner value comes from bead rbd-kt5.
set -eu

RBD_REPO="OWNER/REPO"
RBD_VERSION="${RBD_VERSION:-0.1.0}"

usage() {
  cat <<EOF
Install rbd.

Usage: install.sh [--dir <path>] [--help]

Options:
  --dir <path>  install into <path> (default: \$HOME/.local/bin)
  --help        show this help and exit

Environment:
  RBD_VERSION       version to install (default: $RBD_VERSION)
  RBD_RELEASE_BASE  release download base (default: https://github.com/$RBD_REPO/releases/download)
EOF
}

dest=
while [ $# -gt 0 ]; do
  case "$1" in
    --dir)
      if [ $# -lt 2 ]; then
        echo "error: --dir needs a path" >&2
        exit 2
      fi
      dest=$2
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$dest" ]; then
  if [ -z "${HOME:-}" ]; then
    echo "error: HOME is not set; pass --dir <path>" >&2
    exit 1
  fi
  dest="$HOME/.local/bin"
fi

# Drop a trailing slash so the PATH comparison sees `/tmp/bin` for `--dir /tmp/bin/`;
# the root directory itself keeps its slash.
case "$dest" in
  /) ;;
  *) dest=${dest%/} ;;
esac

release_base=${RBD_RELEASE_BASE:-https://github.com/$RBD_REPO/releases/download}

os_name=$(uname -s)
case "$os_name" in
  Darwin) target_os=apple-darwin ;;
  Linux) target_os=unknown-linux-gnu ;;
  *)
    echo "error: unsupported operating system: $os_name (supported: Darwin, Linux)" >&2
    exit 1
    ;;
esac

arch_name=$(uname -m)
case "$arch_name" in
  arm64|aarch64) target_arch=aarch64 ;;
  x86_64|amd64) target_arch=x86_64 ;;
  *)
    echo "error: unsupported architecture: $arch_name (supported: aarch64, x86_64)" >&2
    exit 1
    ;;
esac

target="$target_arch-$target_os"
archive="rbd-$RBD_VERSION-$target.tar.gz"

fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$2" "$1"
  else
    echo "error: neither curl nor wget is available" >&2
    exit 1
  fi
}

checksum_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1"
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1"
  else
    echo "error: neither sha256sum nor shasum is available" >&2
    exit 1
  fi
}

tmpdir=$(mktemp -d "${TMPDIR:-/tmp}/rbd-install.XXXXXX")
cleanup() {
  rm -rf "$tmpdir"
}
trap cleanup EXIT HUP INT TERM

is_remote=1
local_base=
case "$release_base" in
  file://*)
    is_remote=0
    local_base=${release_base#file://}
    ;;
  *)
    if [ -d "$release_base" ]; then
      is_remote=0
      local_base=$release_base
    fi
    ;;
esac

if [ "$is_remote" -eq 0 ]; then
  source_dir="$local_base/v$RBD_VERSION"
  if [ ! -d "$source_dir" ]; then
    echo "error: release directory not found: $source_dir" >&2
    exit 1
  fi
  cp "$source_dir/$archive" "$tmpdir/$archive"
  cp "$source_dir/SHA256SUMS" "$tmpdir/SHA256SUMS"
else
  url_base=${release_base%/}
  fetch "$url_base/v$RBD_VERSION/$archive" "$tmpdir/$archive"
  fetch "$url_base/v$RBD_VERSION/SHA256SUMS" "$tmpdir/SHA256SUMS"
fi

actual=$(checksum_of "$tmpdir/$archive")
actual=${actual%% *}

expected=
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in
    *"  $archive") expected=${line%%  *} ;;
  esac
done <"$tmpdir/SHA256SUMS"

if [ -z "$expected" ]; then
  echo "error: no checksum for $archive in SHA256SUMS" >&2
  exit 1
fi
if [ "$actual" != "$expected" ]; then
  echo "error: checksum mismatch for $archive" >&2
  exit 1
fi

(cd "$tmpdir" && tar xzf "$archive")
source_bin="$tmpdir/rbd-$RBD_VERSION-$target/rbd"
if [ ! -f "$source_bin" ]; then
  echo "error: archive did not contain rbd-$RBD_VERSION-$target/rbd" >&2
  exit 1
fi

mkdir -p "$dest"
cp "$source_bin" "$dest/rbd"
chmod 755 "$dest/rbd"
echo "installed rbd $RBD_VERSION to $dest/rbd"

case ":${PATH:-}:" in
  *":$dest:"*) ;;
  *)
    echo "export PATH=\"$dest:\$PATH\""
    ;;
esac
