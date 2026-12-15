#!/bin/sh
# Kept so older links keep working. Runs the installer that each release ships:
#
#   curl --proto '=https' --tlsv1.2 -LsSf https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.sh | sh
#
# CARGO_BROOM_VERSION pins a release, e.g. v0.3.0 (default: latest).
set -eu
version="${CARGO_BROOM_VERSION:-latest}"
if [ "$version" = "latest" ]; then
  url="https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.sh"
else
  url="https://github.com/casoon/broom/releases/download/${version}/cargo-broom-installer.sh"
fi
curl --proto '=https' --tlsv1.2 -LsSf "$url" | sh
