#!/usr/bin/env bash
# Installs ployz for the rest of the job: the version asked for, else the latest release.
set -euo pipefail

bin="$RUNNER_TEMP/ployz-bin"
mkdir -p "$bin"
curl -fsSL https://ployz.sh -o "$RUNNER_TEMP/ployz-install.sh"
INSTALL_BIN_DIR="$bin" sh "$RUNNER_TEMP/ployz-install.sh"
echo "$bin" >>"$GITHUB_PATH"
