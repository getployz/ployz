#!/usr/bin/env bash
# Install or update the Ployz Relay on its host. Run from core/relay/ on a machine with SSH
# access to the host:  ./setup.sh root@<host>
# Idempotent: installs the pinned iroh-relay binary, the config and the systemd unit, then
# restarts the relay only when one of them changed. On a new host it leaves the relay stopped
# until bootstrap-cert.sh has seeded the first certificate.
set -euo pipefail

host=${1:?usage: setup.sh root@<host>}
version=v1.2.0
asset=iroh-relay-$version-x86_64-unknown-linux-musl.tar.gz
sha256=de0093dbcb51b9dc17cd54fc31a60d27600535ae86617354f2fe0594e593abe5

cd "$(dirname "$0")"
scp -q iroh-relay.toml iroh-relay.service "$host":/tmp/
ssh "$host" VERSION="$version" ASSET="$asset" SHA256="$sha256" bash -s <<'REMOTE'
set -euo pipefail
changed=0

if ! /usr/local/bin/iroh-relay --version 2>/dev/null | grep -qx "iroh-relay ${VERSION#v}"; then
  tmp=$(mktemp -d)
  curl -fsSL -o "$tmp/$ASSET" "https://github.com/n0-computer/iroh/releases/download/$VERSION/$ASSET"
  echo "$SHA256  $tmp/$ASSET" | sha256sum -c --quiet
  tar -xzf "$tmp/$ASSET" -C "$tmp" ./iroh-relay
  install -m 0755 "$tmp/iroh-relay" /usr/local/bin/iroh-relay
  rm -rf "$tmp"
  changed=1
fi

id iroh-relay >/dev/null 2>&1 || useradd --system --home-dir /var/lib/iroh-relay --shell /usr/sbin/nologin iroh-relay
install -d -o iroh-relay -g iroh-relay -m 0700 /var/lib/iroh-relay /var/lib/iroh-relay/acme

for pair in "iroh-relay.toml:/etc/iroh-relay/iroh-relay.toml" "iroh-relay.service:/etc/systemd/system/iroh-relay.service"; do
  src=/tmp/${pair%%:*} dst=${pair#*:}
  if ! cmp -s "$src" "$dst"; then
    install -D -m 0644 "$src" "$dst"
    changed=1
  fi
  rm -f "$src"
done

systemctl daemon-reload
systemctl enable --quiet iroh-relay
if ! compgen -G "/var/lib/iroh-relay/acme/cached_cert_*" >/dev/null; then
  echo "no certificate in /var/lib/iroh-relay/acme yet: run bootstrap-cert.sh, which starts the relay"
  exit 0
fi
if [ "$changed" = 1 ] || ! systemctl is-active --quiet iroh-relay; then
  systemctl restart iroh-relay
fi
systemctl --no-pager --lines=0 status iroh-relay | head -3
REMOTE
