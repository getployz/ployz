#!/bin/sh
set -eu

# Every ployzd here runs without the Ployz Relay, so a test Cluster never dials it.
set -- --relay none "$@"

# /var/run survives a container restart. A stale containerd pid that a new
# process reuses makes dockerd wait on it instead of starting containerd.
rm -f /var/run/docker.pid /var/run/docker.sock /var/run/docker/containerd/containerd.pid
if [ "${PLOYZ_TESTKIT_CONTAINERD_STORE:-1}" = 0 ]; then
  cp /etc/docker/daemon-overlay.json /etc/docker/daemon.json
fi
mkdir -p /run/sshd /root/.ssh
if [ ! -f /root/.ssh/id_ed25519 ]; then
  ssh-keygen -q -t ed25519 -N '' -f /root/.ssh/id_ed25519
  cp /root/.ssh/id_ed25519.pub /root/.ssh/authorized_keys
  chmod 600 /root/.ssh/authorized_keys
fi
ssh-keygen -A
/usr/sbin/sshd
mkdir -p /var/lib/docker
if [ -f /opt/ployz/docker-graph.tar ] && [ -z "$(ls -A /var/lib/docker)" ]; then
  tar -C /var/lib/docker -xf /opt/ployz/docker-graph.tar
fi
# ponytail: Corrosion uses host networking; enable a bridge when workload tests need one.
# ployzd refuses a dockerd that leaves iptables or ip6tables off: its firewall hangs off
# Docker's DOCKER-USER chains.
dockerd --bridge=none >/var/log/dockerd.log 2>&1 &
deadline=60
until docker info >/dev/null 2>&1; do
  deadline=$((deadline - 1))
  [ "$deadline" -gt 0 ] || { cat /var/log/dockerd.log >&2; exit 1; }
  sleep 1
done
if iptables -t filter -L >/dev/null 2>&1 \
    && ! iptables -t filter -L DOCKER-USER >/dev/null 2>&1; then
  iptables -t filter -N DOCKER-USER
fi

if [ ! -f /opt/ployz/docker-graph.tar ]; then
  for tar in /opt/ployz/images/*.tar; do
    docker load --input "$tar" >/dev/null
  done
fi
if [ -n "${PLOYZ_TESTKIT_HOST_API_PORT:-}" ]; then
  socat TCP-LISTEN:"$PLOYZ_TESTKIT_HOST_API_PORT",bind=0.0.0.0,reuseaddr,fork UNIX-CONNECT:/run/ployz/ployz.sock &
fi
if [ "${PLOYZ_TESTKIT_PRIME:-}" = 1 ]; then
  kill "$(cat /var/run/docker.pid)" 2>/dev/null || killall dockerd 2>/dev/null || true
  wait || true
  tar -C /var/lib/docker -cf /opt/ployz/docker-graph.tar .
  exit 0
fi
if [ ! -e /proc/sys/net/bridge/bridge-nf-call-iptables ]; then
  echo "the host running Docker hasn't loaded the br_netfilter kernel module, and a testkit Machine can't load it, so its daemon would stop once it joins a Cluster; on that host, run: sudo modprobe br_netfilter" >&2
  exit 1
fi
(
  while :; do
    ployzd "$@" volume-plugin || true
    sleep 1
  done
) &
(
  while :; do
    ployzd "$@" observe || true
    sleep 1
  done
) &
(
  while :; do
    ployzd "$@" dns &
    echo "$!" >/run/ployz-dns.pid
    wait "$!" || true
    sleep 1
  done
) &
while :; do
  ployzd --machine-api-address '[::]:7569' "$@" &
  ployzd_pid=$!
  echo "$ployzd_pid" >/run/ployzd.pid
  wait "$ployzd_pid" || exit $?
done
