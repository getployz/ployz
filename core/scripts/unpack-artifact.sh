#!/usr/bin/env bash

# Download a workflow artifact by ID and unpack it. Python's zipfile writes every entry as a plain
# file inside the directory.

set -euo pipefail

[ $# = 2 ] || { echo "usage: $0 <artifact-id> <directory>" >&2; exit 1; }
id=$1
directory=$2

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$id/zip" > "$work/artifact.zip"
mkdir -p "$directory"
python3 -I -m zipfile -e "$work/artifact.zip" "$directory"
