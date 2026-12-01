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
            if docker buildx imagetools inspect "$pin" > /dev/null; then
                echo "ok: $pin"
            else
                echo "ERROR: ployz.sh doesn't serve $pin; add its repository to site/functions/v2/[[path]].js and deploy ployz.sh" >&2
                status=1
            fi
            ;;
    esac
done
exit "$status"
