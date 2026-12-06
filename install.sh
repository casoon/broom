#!/usr/bin/env bash
# Installs a prebuilt cargo-broom release binary.
#
#   curl -fsSL https://raw.githubusercontent.com/casoon/broom/main/install.sh | bash
#
# Environment:
#   CARGO_BROOM_VERSION  release tag to install, e.g. v0.2.0 (default: latest)
#   INSTALL_DIR          install here instead of /usr/local/bin (with ~/bin fallback)
set -euo pipefail

REPO="casoon/broom"
BIN="cargo-broom"

err() { echo "error: $*" >&2; exit 1; }

case "$(uname -s)" in
  Darwin) os="apple-darwin" ;;
  Linux)  os="unknown-linux-musl" ;;
  *) err "unsupported OS '$(uname -s)'. On Windows download the .zip from https://github.com/${REPO}/releases or run 'cargo install cargo-broom'." ;;
esac

case "$(uname -m)" in
  arm64|aarch64) arch="aarch64" ;;
  x86_64|amd64)  arch="x86_64" ;;
  *) err "unsupported architecture '$(uname -m)'" ;;
esac

target="${arch}-${os}"
archive="${BIN}-${target}.tar.gz"

version="${CARGO_BROOM_VERSION:-latest}"
if [ "$version" = "latest" ]; then
  base="https://github.com/${REPO}/releases/latest/download"
else
  base="https://github.com/${REPO}/releases/download/${version}"
fi

command -v curl >/dev/null 2>&1 || err "curl is required"
if command -v sha256sum >/dev/null 2>&1; then
  hash_of() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  hash_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  err "sha256sum or shasum is required to verify the download"
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading ${archive} (${version})..."
curl -fsSL "${base}/${archive}" -o "${tmp}/${archive}" \
  || err "download failed: ${base}/${archive}"
curl -fsSL "${base}/${archive}.sha256" -o "${tmp}/${archive}.sha256" \
  || err "download failed: ${base}/${archive}.sha256"

echo "Verifying checksum..."
expected="$(cut -d' ' -f1 < "${tmp}/${archive}.sha256")"
actual="$(hash_of "${tmp}/${archive}")"
case "$expected" in
  [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]*) ;;
  *) err "malformed checksum file for ${archive}" ;;
esac
[ "${#expected}" -eq 64 ] && [ "$expected" = "$actual" ] \
  || err "checksum mismatch for ${archive}; refusing to install"

tar -xzf "${tmp}/${archive}" -C "$tmp"
binary="${tmp}/${BIN}-${target}/${BIN}"
[ -f "$binary" ] || err "binary not found in archive"

if [ -n "${INSTALL_DIR:-}" ]; then
  dir="$INSTALL_DIR"
elif [ -w /usr/local/bin ]; then
  dir="/usr/local/bin"
else
  dir="${HOME}/bin"
fi
mkdir -p "$dir"
install -m 0755 "$binary" "${dir}/${BIN}"

echo "Installed ${BIN} to ${dir}/${BIN}"
case ":${PATH}:" in
  *":${dir}:"*) ;;
  *) echo "Note: ${dir} is not on your PATH." ;;
esac
echo "Run 'cargo broom --help' to get started."
