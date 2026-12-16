#!/bin/sh
# asciinema-vim installer: download the pre-built archive from a GitHub Release,
# verify its sha256 and install it into a user directory.
#
#   curl -LsSf https://raw.githubusercontent.com/mixsoulgithub/asciinema-vim/main/install.sh | sh
#   ... | sh -s -- --version 0.1.0
#   ... | sh -s -- --dir "$HOME/bin"
#
# needs curl, tar and sha256sum or shasum; no sudo.
set -eu

REPO=mixsoulgithub/asciinema-vim
VERSION=
DIR=${ASCIINEMA_VIM_INSTALL_DIR:-$HOME/.local/bin}

usage() {
  cat <<'EOF'
usage: install.sh [--version <v>] [--dir <path>]

  --version <v>   install a specific release (for example 0.1.0); default: latest
  --dir <path>    install directory (default: $ASCIINEMA_VIM_INSTALL_DIR or ~/.local/bin)
  -h, --help      show this help
EOF
}

die() {
  printf 'asciinema-vim: %s\n' "$1" >&2
  exit 1
}

while [ $# -gt 0 ]; do
  case $1 in
    --version)
      [ $# -ge 2 ] || die "--version needs a value"
      VERSION=$2
      shift 2
      ;;
    --dir)
      [ $# -ge 2 ] || die "--dir needs a value"
      DIR=$2
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1 (try --help)"
      ;;
  esac
done

command -v curl >/dev/null 2>&1 || die "curl is required"
command -v tar >/dev/null 2>&1 || die "tar is required"

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux)
    case "$arch" in
      x86_64|amd64) target=x86_64-unknown-linux-musl ;;
      *) die "unsupported Linux architecture: $arch (x86_64 only)" ;;
    esac
    ;;
  Darwin)
    case "$arch" in
      arm64|aarch64) target=aarch64-apple-darwin ;;
      x86_64) target=x86_64-apple-darwin ;;
      *) die "unsupported macOS architecture: $arch" ;;
    esac
    ;;
  *)
    die "unsupported OS: $os (Linux x86_64 or macOS)"
    ;;
esac

if [ -n "$VERSION" ]; then
  case "$VERSION" in
    v*) VERSION=${VERSION#v} ;;
  esac
  base="https://github.com/$REPO/releases/download/v$VERSION"
  label="v$VERSION"
else
  base="https://github.com/$REPO/releases/latest/download"
  label=latest
fi

archive="asciinema-vim-$target.tar.gz"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/asciinema-vim.XXXXXX") || die "cannot create a temporary directory"
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

fetch() {
  curl -fsSL --retry 3 --retry-delay 2 --connect-timeout 15 -o "$2" "$1"
}

printf 'asciinema-vim: downloading %s (%s)\n' "$label" "$target" >&2
fetch "$base/$archive" "$tmp/$archive" || die "cannot download $base/$archive"
fetch "$base/asciinema-vim-$target.sha256" "$tmp/asciinema-vim-$target.sha256" || die "cannot download the checksum"

want=$(awk 'NR == 1 { print $1 }' "$tmp/asciinema-vim-$target.sha256")
case "$want" in
  *[!0-9a-fA-F]*|'') die "invalid checksum file" ;;
esac
[ ${#want} -eq 64 ] || die "invalid checksum length"

if command -v sha256sum >/dev/null 2>&1; then
  got=$(sha256sum "$tmp/$archive")
else
  command -v shasum >/dev/null 2>&1 || die "sha256sum or shasum is required"
  got=$(shasum -a 256 "$tmp/$archive")
fi
got=${got%% *}
[ "$got" = "$want" ] || die "sha256 mismatch (expected $want, got $got)"

tar -xzf "$tmp/$archive" -C "$tmp" || die "cannot unpack $archive"
[ -f "$tmp/asciinema-vim" ] || die "archive does not contain asciinema-vim"

mkdir -p "$DIR" || die "cannot create $DIR"
install -m 755 "$tmp/asciinema-vim" "$DIR/asciinema-vim" || die "cannot install to $DIR"

printf 'installed %s\n' "$DIR/asciinema-vim" >&2
"$DIR/asciinema-vim" --version || true
case ":$PATH:" in
  *":$DIR:"*) ;;
  *) printf 'note: %s is not on PATH\n' "$DIR" >&2 ;;
esac
