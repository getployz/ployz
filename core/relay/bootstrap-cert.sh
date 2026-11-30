#!/usr/bin/env bash
# Issue relay.ployz.dev's first certificate by DNS-01 and seed it into the relay's Let's Encrypt
# cache, so a new host serves a valid certificate before DNS points at it. After that the relay
# renews the certificate itself over TLS-ALPN-01; this script is only for a new host.
#
#   ./bootstrap-cert.sh root@<host>      (after setup.sh, which installs the relay)
#
# Needs lego (https://go-acme.github.io/lego/) and the Cloudflare `cf` CLI logged in to an account
# that can edit ployz.dev's DNS; the script calls itself as lego's exec hook to set and clear the
# _acme-challenge TXT record. No Cloudflare credential reaches the host.
set -euo pipefail

domain=relay.ployz.dev
zone=a70b26a4c339ddf458fbc42fda9a624e
directory=https://acme-v02.api.letsencrypt.org/directory
contact=nick@ployz.dev
cache_dir=/var/lib/iroh-relay/acme
cf=${CF_BIN:-cf}

case "${1:-}" in
  present)
    "$cf" dns records create -z "$zone" -q --body "$(jq -nc --arg n "${2%.}" --arg v "$3" \
      '{type:"TXT",name:$n,content:("\"" + $v + "\""),ttl:60,proxied:false,comment:"lego dns-01 (temporary)"}')" >/dev/null
    exit 0
    ;;
  cleanup)
    "$cf" dns records list -z "$zone" --type TXT --name "${2%.}" \
      | jq -r --arg v "$3" '.[] | select(.content == ("\"" + $v + "\"") or .content == $v) | .id' \
      | while read -r id; do "$cf" dns records delete -z "$zone" -q --force "$id" >/dev/null; done
    exit 0
    ;;
  timeout) exit 0 ;;
esac

host=${1:?usage: bootstrap-cert.sh root@<host>}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

EXEC_PATH=$(realpath "$0") EXEC_PROPAGATION_TIMEOUT=300 EXEC_POLLING_INTERVAL=10 \
  lego run --accept-tos --email "$contact" --key-type EC256 --dns exec \
  --dns.resolvers 1.1.1.1:53 -d "$domain" --path "$work/lego" --log.format text

# tokio-rustls-acme's cache entry: the PKCS#8 key, then the chain, under a name hashed from the
# domains and the ACME directory. iroh-relay loads it at start and renews at 2/3 of its lifetime.
name=cached_cert_$(printf '%s\0%s' "$domain" "$directory" | openssl dgst -sha256 -binary | basenc --base64url | tr -d '=')
openssl pkcs8 -topk8 -nocrypt -in "$work/lego/certificates/$domain.key" >"$work/entry"
cat "$work/lego/certificates/$domain.crt" >>"$work/entry"

scp -q "$work/entry" "$host:/tmp/$name"
ssh "$host" "install -D -o iroh-relay -g iroh-relay -m 0600 /tmp/$name $cache_dir/$name && rm /tmp/$name && systemctl restart iroh-relay"
echo "seeded $cache_dir/$name on $host and restarted iroh-relay"
