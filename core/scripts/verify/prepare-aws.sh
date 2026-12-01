#!/usr/bin/env bash
# Bakes the AWS image: only what each run's installer would spend minutes downloading. No Ployz, no
# images and no ZFS decision, so every Machine still runs the real `ployzd install --storage zfs`.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=l
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl openssh-server wireguard-tools iproute2 iputils-ping dnsutils socat
# The installer installs Docker the same way when it finds none.
curl -fsSL https://get.docker.com | sh
# Ubuntu's kernel ships the ZFS module; the installer installs these tools from the cache.
apt-get install -y -qq --download-only zfsutils-linux
systemctl enable ssh docker
