#!/usr/bin/env bash
# Checks that every image the daemon pins from ghcr.io pulls in full from ghcr.io, and through
# ployz.sh, which a Server with no IPv4 route pulls them from because ghcr.io has no IPv6
# address. Run from core/.
set -euo pipefail

pins=$(grep -rhoE '"ghcr\.io/[^"]+@sha256:[0-9a-f]{64}"' crates/ployzd-core/src crates/ployzd-api/src crates/ployzd-volplugin/src crates/ployzd/src | tr -d '"' | sort -u)
status=0
for pin in $pins; do
    # ployz.sh first, while no layer is local yet, so its blobs really come through it.
    for source in "ployz.sh/${pin#ghcr.io/}" "$pin"; do
        # A whole pull, so a manifest that resolves but a blob that doesn't still fails.
        for platform in linux/amd64 linux/arm64; do
            if docker pull --quiet --platform "$platform" "$source" > /dev/null; then
                echo "ok: $source ($platform)"
            else
                echo "ERROR: $source doesn't pull for $platform; a ployz.sh failure means its repository is missing from site/functions/v2/[[path]].js or ployz.sh isn't deployed" >&2
                status=1
            fi
        done
    done
done
exit "$status"
