#!/usr/bin/env bash

# Unpack the pinned Zig into <directory>. The checksums are ziglang.org/download/index.json's.

set -euo pipefail

version=0.13.0
directory=${1:-}
[ -n "$directory" ] || { echo "usage: $0 <directory>" >&2; exit 1; }
arch=$(uname -m)
case $arch in
    x86_64) checksum=d45312e61ebcc48032b77bc4cf7fd6915c11fa16e4aad116b66c9468211230ea ;;
    aarch64) checksum=041ac42323837eb5624068acd8b00cd5777dac4cf91179e8dad7a7e90dd0c556 ;;
    *) echo "no pinned Zig for $arch" >&2; exit 1 ;;
esac
name=zig-linux-$arch-$version.tar.xz

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# ziglang.org asks CI to use its mirrors first.
for source in https://pkg.machengine.org/zig https://zig.linus.dev/zig "https://ziglang.org/download/$version"; do
    if curl -fsSL --proto '=https' --retry 2 --retry-all-errors --max-time 120 -o "$work/$name" "$source/$name" \
        && echo "$checksum  $work/$name" | sha256sum -c - >&2; then
        mkdir -p "$directory"
        tar -xJf "$work/$name" -C "$directory" --strip-components=1
        exit 0
    fi
    echo "$source did not serve the pinned $name" >&2
done
exit 1
