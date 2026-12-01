#!/usr/bin/env bash
# Checks that every image the daemon pins pulls from a registry with an IPv6 address, so a
# Server with no IPv4 sets up: each ployz.sh pin must resolve there, and no pin may name
# ghcr.io, which has no IPv6 address. Run from core/.
set -euo pipefail

pins=$(grep -rhoE '"[a-z0-9.-]+/[^"]+@sha256:[0-9a-f]{64}"' crates/ployzd/src | tr -d '"' | sort -u)
status=0
for pin in $pins; do
    case $pin in
        ghcr.io/*)
            echo "ERROR: $pin pulls from ghcr.io, which a Server with no IPv4 can't reach; pin it as ployz.sh/${pin#ghcr.io/} and add its repository to site/functions/v2/[[path]].js" >&2
            status=1
            ;;
        ployz.sh/*)
            # A whole pull, so a manifest that resolves but a blob that doesn't still fails.
            for platform in linux/amd64 linux/arm64; do
                if docker pull --quiet --platform "$platform" "$pin" > /dev/null; then
                    echo "ok: $pin ($platform)"
                else
                    echo "ERROR: ployz.sh doesn't serve $pin for $platform; add its repository to site/functions/v2/[[path]].js and deploy ployz.sh" >&2
                    status=1
                fi
            done
            ;;
    esac
done
exit "$status"
