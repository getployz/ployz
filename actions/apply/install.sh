#!/usr/bin/env bash
set -euo pipefail

bin="$RUNNER_TEMP/ployz-bin"
mkdir -p "$bin"
curl -fsSL https://ployz.sh -o "$RUNNER_TEMP/ployz-install.sh"
PLOYZ_VERSION="$PLOYZ_VERSION" INSTALL_BIN_DIR="$bin" sh "$RUNNER_TEMP/ployz-install.sh"
echo "$bin" >>"$GITHUB_PATH"
