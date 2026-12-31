"""Boat sandbox backend for verify-cluster's disposable-Machine contract."""

from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import fcntl
import hashlib
import host
import ipaddress
import json
import os
from pathlib import Path
import re
import releases
import shlex
import shutil
import signal
import socket
import stat
import subprocess
import sys
import threading
import time
import uuid

# Boat's plain Ubuntu after prepare-guest.sh with SNAPSHOT_RELEASE; prepare() saves it again when the account lost it.
SNAPSHOT = "ployz-verify-024"
# The release ployzd install put in SNAPSHOT; Machines booting it skip the install.
SNAPSHOT_RELEASE = "0.2.4"
SIZE = "small"
# Launches per Machine before start() gives up on landing it on a node no peer uses and every peer reaches; most nodes
# lack public IPv6.
PLACEMENTS = 12
UNIQUE_LOCAL = ipaddress.ip_network("fc00::/7")
MEMORY = 4 * host.GiB
TTL = int(os.environ.get("PLOYZ_VERIFY_BOAT_TTL", 3600))
# prepare-guest.sh pulls these into the Incus image; SNAPSHOT keeps no Docker images, so each Machine pulls them at boot.
IMAGES = ["caddy:2", "nginx:1.29-alpine", "nginx:1.27-alpine", "postgres:16-alpine", "alpine:3.20", "traefik/whoami:v1.10.3"]
UP_STATES = {"ready", "idle", "running", "cloning"}
# Registry states of a sandbox the run no longer holds.
GONE = {"deleted", "parked"}
REGISTRY = Path.home() / ".cache" / "ployz" / "verify" / "boat"
# prepare() bakes SNAPSHOT plus BAKE into a named snapshot whose authorized_keys holds this key, so Machines
# skip the image pulls and `boat exec`.
BOOTSTRAP = REGISTRY / "bootstrap"
BAKED = "ployz-verify-boat-"
# A Boat snapshot drops images no container uses, so BAKE leaves a created, never started holder per image.
# Boat restores containers after boot, so the holders stay; tmpfs over each image VOLUME keeps them volume-free.
# Bakes past the newest few are removed, and SNAPSHOT never is. NAMED is at most the account's named snapshot allowance.
KEEP_BAKED = 3
NAMED = 10
BAKE_NAME = re.compile(re.escape(BAKED) + "[0-9a-f]{10}")
# Bakes this host made; another host or person may share the account and the name prefix.
BAKES = REGISTRY / "bakes.ledger"
BAKE = """
printf '%s\\n' "$@" | xargs -P8 -n1 docker pull -q >/dev/null
caddy_version=$(docker run --rm --entrypoint caddy caddy:2 version)
caddy_version=${caddy_version%% *}
docker tag caddy:2 "caddy:${caddy_version#v}"
for image in "$@" "caddy:${caddy_version#v}"; do
    mounts=$(docker image inspect -f '{{range $path, $_ := .Config.Volumes}}--mount=type=tmpfs,dst={{$path}} {{end}}' "$image")
    docker create --label ployz.verify.hold=1 $mounts "$image" >/dev/null
done
if ! command -v wg >/dev/null || ! command -v zstd >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get install -y -qq zstd wireguard-tools >/dev/null || { apt-get update -qq && apt-get install -y -qq zstd wireguard-tools >/dev/null; }
fi
# Boat boots its own kernel. Once the kernel image goes, its meta package's unmet dependency fails every later
# apt install, the installer's ZFS step among them.
DEBIAN_FRONTEND=noninteractive apt-get remove -y -qq linux-image-virtual >/dev/null
sync
"""
# A bare host keeps Boat's UFW, which drops inbound IPv6, the only address a sandbox serves the internet on.
OPEN_WEB = "ufw allow 80/tcp >/dev/null; ufw allow 443/tcp >/dev/null"
# A clone can carry an sshd listener that systemd no longer tracks, so restarting ssh later fails with
# port 22 in use. Kill only listeners, so open SSH sessions survive.
LISTENER = shlex.quote(r"^sshd: [^ ]*sshd -D \[listener\]")
# A clone resumes while Boat's agent still queues systemd jobs, and restarting ssh under them can drop
# systemctl's bus connection. Two idle readings in a row mark the restore done.
SETTLE = ("idle=0; for i in $(seq 120); do if [ -z \"$(systemctl list-jobs --no-legend)\" ]; then idle=$((idle+1));"
          " [ $idle = 2 ] && break; else idle=0; fi; sleep 0.5; done; ")
# Boat's restore hydrates /var/lib/docker under the running dockerd and replaces volumes/metadata.db. dockerd
# keeps writing Volume labels to the unlinked file, so the next boot drops them and a Deploy refuses the
# Volume (#3384). Once hydration is done, restart Docker onto the live file.
REOPEN_DOCKER = ("if journalctl -b -q --no-pager -g 'LAZY RESTORE START' >/dev/null; then for i in $(seq 120); do"
                 " journalctl -b -q --no-pager -g 'hydration done' >/dev/null && break; sleep 1; done; fi; "
                 "if find /proc/$(pidof dockerd)/fd -lname '/var/lib/docker/volumes/metadata.db (deleted)' 2>/dev/null"
                 " | grep -q .; then systemctl restart docker; fi; ")
# The ployz units live in /etc/systemd/system, where `systemctl mask` refuses them, so power off disables those.
PLOYZ_UNITS = "ployz.socket ployz.service ployz-volume-plugin.socket"
DOCKER_UNITS = "docker.service docker.socket containerd.service"
# `down` parks a sandbox it proved clean here, and the next `up` of the same bake claims it instead of spending a start.
POOL = REGISTRY / "pool.ledger"
# Pool entries being deleted. Checkouts before it existed read only POOL, so none of them claims a sandbox this one retires.
RETIRING = REGISTRY / "retiring.ledger"
POOL_SIZE = int(os.environ.get("PLOYZ_VERIFY_BOAT_POOL", 6))
# The bake's own ployz install, relative to /; a run's install overwrites it, so reset restores it from STASH.
INSTALLED = ("usr/local/bin/ployz* etc/systemd/system/ployz* etc/systemd/system/*.wants/ployz* "
             "etc/systemd/system/docker.service.d/ployz* etc/docker/daemon.json "
             "etc/modprobe.d/ployz* etc/modules-load.d/ployz* etc/default/ployz*")
# Files a run replaces outside INSTALLED: a check may swap runc for a wrapper and keeps runc.<tag>-original.
REPLACED = "usr/bin/runc"
STASH = "/var/lib/ployz-verify-bake.tar"
# `up --bare` hosts skip the bake: Boat's plain base is Ubuntu 24.04 with Docker, and Boat has no Debian base,
# so a Debian 12 host is the Debian cloud image under KVM inside a plain sandbox, reached through it.
DISTROS = ["ubuntu-24.04", "debian-12"]
GUEST_PORT = 2222
GUEST = f"""
{SETTLE}
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq --no-install-recommends qemu-system-x86 qemu-utils cloud-image-utils >/dev/null
install -d /var/lib/ployz-verify-guest
cd /var/lib/ployz-verify-guest
curl -fsSL --retry 3 -o debian.qcow2 https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-amd64.qcow2
qemu-img resize -q debian.qcow2 40G
{{ printf '#cloud-config\\ndisable_root: false\\nusers:\\n  - name: root\\n    ssh_authorized_keys:\\n'
   for key in "$@"; do printf '      - %s\\n' "$key"; done; }} > user-data
printf 'instance-id: ployz-verify\\nlocal-hostname: debian\\n' > meta-data
cloud-localds seed.img user-data meta-data
qemu-system-x86_64 -enable-kvm -cpu host -smp "$(nproc)" -m "$(( $(awk '/MemTotal/ {{print $2}}' /proc/meminfo) * 3 / 4 / 1024 ))" \\
    -display none -daemonize -pidfile qemu.pid -serial file:serial.log \\
    -drive file=debian.qcow2,if=virtio -drive file=seed.img,if=virtio,format=raw \\
    -netdev user,id=net,hostfwd=tcp:127.0.0.1:{GUEST_PORT}-:22 -device virtio-net-pci,netdev=net
"""


def scratch(depth=""):
    """find over the directories a run can litter that the base image fills itself, relative to /, before its action.

    Boat's agent keeps live state in var/tmp/ariana and root/.kimi-code, and systemd names new private directories every boot, so all are skipped."""
    return f"find root srv var/tmp -mindepth 1 {depth}\\( -path 'var/tmp/systemd-private-*' -o -path var/tmp/ariana -o -path root/.kimi-code \\) -prune -o"


# Linux's default ip_local_port_range: avahi, Boat's wg0 and the kernel pick a new port here on every boot.
EPHEMERAL = (32768, 60999)
# Each repo:tag and image id a fresh clone holds once Docker restored the bake's containers; reset brings the tags back
# and removes every other image.
TAGS = STASH + ".tags"
IMAGE_TAGS = "docker image ls --no-trunc --format '{{.Repository}}:{{.Tag}} {{.ID}}' | LC_ALL=C sort -u"
# Boat restores the bake's containers lazily after boot; until every holder is back, Docker's state is still moving.
HOLDS = (f"for i in $(seq 240); do [ \"$(docker ps -aq --filter label=ployz.verify.hold=1 | wc -l)\" -ge {len(IMAGES) + 1} ]"
         " && break; sleep 0.5; done; ")
RECORD_IMAGES = HOLDS + f"[ -e {TAGS} ] || {{ " + IMAGE_TAGS + f" > {TAGS}.next && mv {TAGS}.next {TAGS}; }}\n"
# Puts back each tag a run moved, untags what the bake lacks, removes every image the bake did not hold, and empties
# the build cache, which a fresh clone holds none of.
IMAGE_RESET = r"""
[ -s "$stash.tags" ] || { echo "no record of the bake's images" >&2; exit 1; }
while read -r tag id; do case $tag in *"<none>"*) ;; *) docker tag "$id" "$tag" ;; esac; done < "$stash.tags"
for tag in $(""" + IMAGE_TAGS + r""" | LC_ALL=C comm -13 "$stash.tags" - | awk '$1 !~ /<none>/ {print $1}'); do
    docker rmi -f "$tag" >/dev/null
done
extra=$(docker image ls -q --no-trunc | LC_ALL=C sort -u | LC_ALL=C comm -23 - <(awk '{print $2}' "$stash.tags" | LC_ALL=C sort -u))
if [ -n "$extra" ]; then docker rmi -f $extra >/dev/null; fi
docker builder prune -af >/dev/null
"""
KEEP_INSTALL = f"""
if [ ! -e {STASH} ]; then
    cd / && shopt -s nullglob && found=()
    # Reset deletes every scratch path this listing lacks.
    {scratch()} -print0 2>/dev/null | LC_ALL=C sort -z > {STASH}.scratch
    for path in {INSTALLED} {REPLACED} var/lib/ployz; do if [ -e "$path" ] || [ -L "$path" ]; then found+=("$path"); fi; done
    tar -cpf {STASH}.next "${{found[@]}}" && sync {STASH}.next && mv {STASH}.next {STASH}
fi
"""
# What a run can leave behind, as a fresh clone of the bake shows it; reset must bring every section back.
FINGERPRINT = SETTLE + HOLDS + r"""
section() { printf '== %s\n' "$1"; }
section containers; docker ps -a --format '{{.Names}}|{{.Image}}|{{.State}}|{{.Label "ployz.verify.hold"}}' 2>&1
section images; """ + IMAGE_TAGS + r""" 2>&1
section build-cache; docker system df --format '{{.Type}} {{.TotalCount}}' 2>&1 | grep -i build
section volumes; docker volume ls --format '{{.Driver}} {{.Name}}' 2>&1
section networks; docker network ls --format '{{.Name}} {{.Driver}}' 2>&1
section zpools; if command -v zpool >/dev/null; then zpool list -H -o name 2>&1; fi
section links; ip -br link | awk '{print $1}'
section paths; find /var/lib /run /opt -mindepth 1 -maxdepth 1 -name '*ployz*' -printf '%p %y\n' 2>/dev/null
find /var/lib/ployz /run/ployz /var/lib/ployz-volumes /var/lib/ployz-mirror /var/lib/ployz-machine-pool \
    /opt/ployz-verify /run/ployz-containerd -mindepth 1 -printf '%p %y\n' 2>/dev/null
section units; find /etc/systemd/system /run/systemd/system -name 'ployz*' -printf '%p %y %l\n' 2>/dev/null
section contents; find /usr/local/bin /etc/systemd/system /etc/docker /etc/modprobe.d /etc/modules-load.d -maxdepth 1 \
    -type f \( -name 'ployz*' -o -name daemon.json \) -exec sha256sum {} + 2>/dev/null
find /var/lib/ployz -type f -exec sha256sum {} + 2>/dev/null
section unit-files; systemctl list-unit-files --no-legend 'ployz*'
section enabled; systemctl list-unit-files --no-legend --state=enabled | awk '{print $1}'
section listening; ss -Hlntup | awk '{print $1, $5, $7}'
section authorized; sha256sum /root/.ssh/authorized_keys
section replaced; sha256sum /usr/bin/runc 2>&1; find /usr/bin -maxdepth 1 -name 'runc.*' 2>/dev/null
section scratch; cd / && """ + scratch("-maxdepth 2 ") + r""" -printf '%p %y\n' 2>/dev/null
true
"""
# Puts back the bake's files from "$stash", relative to the working directory, which reset makes /.
RESTORE = r"""
shopt -s nullglob
rm -rf """ + INSTALLED + " " + REPLACED + " " + REPLACED + r""".* run/systemd/system/ployz*
# /var/lib/ployz can be a mount point, so it stays and only its contents go.
find var/lib/ployz -mindepth 1 -delete
find var/lib run opt -mindepth 1 -maxdepth 1 -name '*ployz*' ! -path var/lib/ployz ! -path "${stash#/}*" -exec rm -rf {} +
[ -e "$stash.scratch" ] || { echo "no record of the bake's scratch paths" >&2; exit 1; }
""" + scratch() + r""" -print0 2>/dev/null | LC_ALL=C sort -z | LC_ALL=C comm -z -13 "$stash.scratch" - | xargs -0r rm -rf --
tar -xpf "$stash" -C .
"""
# Drops the run's logs, relative to the working directory, which reset makes /: journald closes its files so
# they become archives, and the archives and every other machine's journal go. The next boot logs to a fresh file.
JOURNAL_RESET = r"""
journalctl --rotate
if [ -d var/log/journal ]; then
    machine=$(cat etc/machine-id)
    find var/log/journal -mindepth 1 -maxdepth 1 ! -name "$machine" -exec rm -rf {} +
    find "var/log/journal/$machine" -mindepth 1 -name '*@*' -delete
fi
"""
# Returns the guest to the bake: what uninstall.sh removes, everything else a run makes, then the bake's install.
RESET = r"""
stash=$1 key=$2
tar -tf "$stash" """ + REPLACED + r""" >/dev/null || { echo "the bake's install keeps no runc" >&2; exit 1; }
systemctl unmask docker.service docker.socket containerd.service >/dev/null
# Docker asks the volume plugin about each `ployz` Volume it removes, so the plugin outlives the volume removal.
# Docker requires the fence unit, so stopping it would stop Docker; the reboot after reset ends it.
units=$(systemctl list-units --all --plain --no-legend 'ployz*' | awk '$1 !~ /^ployz-(volume-plugin|fence)\./ {print $1}')
if [ -n "$units" ]; then systemctl stop $units; fi
systemctl start docker
plugin=$([ ! -e /etc/systemd/system/ployz-volume-plugin.socket ] || echo ployz-volume-plugin.socket)
if [ -n "$plugin" ]; then systemctl start $plugin; fi
others=$(docker ps -aq --filter label=ployz.verify.hold=1 | sort | comm -13 - <(docker ps -aq | sort))
if [ -n "$others" ]; then docker rm -f $others >/dev/null; fi
volumes=$(docker volume ls -q)
if [ -n "$volumes" ]; then docker volume rm -f $volumes >/dev/null; fi
if [ -n "$plugin" ]; then systemctl stop $plugin ployz-volume-plugin.service; fi
networks=$(docker network ls --format '{{.Name}}' | grep -vxE 'bridge|host|none' || true)
if [ -n "$networks" ]; then docker network rm $networks >/dev/null; fi
""" + IMAGE_RESET + r"""
observe="$(docker info -f '{{.DockerRootDir}}')/ployz-observe"
if command -v zpool >/dev/null; then for pool in $(zpool list -H -o name); do zpool destroy -f "$pool"; done; fi
# Boat's own WireGuard link is wg0; only ployz's links go.
for link in $(ip -o link show | awk -F': ' '{print $2}' | cut -d@ -f1 | grep '^ployz' || true); do ip link del "$link"; done
rm -rf "$observe"
cd /
""" + RESTORE + r"""
install -d -m 700 /root/.ssh
printf '%s\n' "$key" > /root/.ssh/authorized_keys
chmod 600 /root/.ssh/authorized_keys
""" + JOURNAL_RESET + r"""
sync
"""


def cli():
    return [os.environ.get("BOAT_CLI", "boat"), "--no-update"]


def each(function, items):
    if not items:
        return []
    with ThreadPoolExecutor(max_workers=len(items)) as workers:
        return list(workers.map(function, items))


def error(result):
    """The `{"event":"error"}` line a failed Boat command ends with, or None."""
    for line in reversed(result.stdout.decode(errors="replace").splitlines()):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict) and event.get("event") == "error":
            return event
    return None


def exited(result):
    """The stderr of a command `boat exec` ran that exited non-zero, or None."""
    try:
        ran = json.loads(result.stdout)
    except ValueError:
        return None
    if isinstance(ran, dict) and ran.get("exitCode"):
        return f"exit {ran['exitCode']}: {ran.get('stderr', '').strip()}"
    return None


def events(result):
    found = []
    for line in result.stdout.decode(errors="replace").splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict):
            found.append(event)
    return found


def endpoint(text):
    """Host and port from a sandbox's sshEndpoint, such as 213.32.24.158:19040."""
    address, _, port = text.rpartition(":")
    return address.strip("[]"), int(port)


RELAY = "relay.ployz.dev"
# The relay's addresses, refused even when its name doesn't resolve here, so a DNS failure never opens the way.
RELAY_ADDRESSES = ("5.9.85.203", "2a01:4f8:162:4cb::2")


BLOCK_UNIT = "verify-relay-block.service"
# The units that reach the network for ployz; each requires the block, so none starts without it.
BLOCKED_UNITS = ("docker.service", "ployz.service", "ployz.socket")


def relay_block(blocked=True, root=""):
    """A guest script that keeps a test Machine off the production relay: the name points at loopback, and new
    https connections to its addresses, resolved here at run time, are refused. Replies to connections the relay's host
    opens, such as this host's SSH when it is the same box, are not new, so they pass. A run paired with Cloud needs
    the relay to enroll, so `blocked=False` takes the block back out of a sandbox an earlier run or a bake left it in.
    Boat saves a sandbox's iptables rules every minute and appends the bake's to a fresh clone after this script ran,
    so accept rules go in ahead of wherever those land.

    iptables rules don't survive a reboot, and a boot starts Docker and ployz before any script here runs, so the rules
    also go in a boot unit those services require: a rule that won't install keeps them stopped. Run under `-e`, the
    script stops the same way. `root` moves every file it writes, for tests."""
    try:
        resolved = {info[4][0] for info in socket.getaddrinfo(RELAY, 443, proto=socket.IPPROTO_TCP)}
    except socket.gaierror:
        resolved = set()
    addresses = sorted(resolved | set(RELAY_ADDRESSES))
    # The relay speaks only https, and its host serves other things a test may need, so only port 443 is refused.
    rules = [(table, f"OUTPUT -d {address} -p {protocol} --dport 443 -m conntrack --ctstate NEW -j REJECT")
             for address in addresses for table in ["ip6tables" if ":" in address else "iptables"]
             for protocol in ["tcp", "udp"]]
    accepts = [(table, rule.replace("REJECT", "ACCEPT")) for table, rule in rules]

    def delete(rules):
        return "".join(f"while {table} -C {rule} 2>/dev/null; do {table} -D {rule}; done\n" for table, rule in rules)

    def insert(rules):
        return "".join(f"{table} -C {rule} 2>/dev/null || {table} -I {rule.replace('OUTPUT', 'OUTPUT 1', 1)}\n"
                       for table, rule in rules)

    hosts, units, program = f"{root}/etc/hosts", f"{root}/etc/systemd/system", f"{root}/usr/local/sbin/verify-relay-block"
    drop_ins = [f"{units}/{unit}.d/verify-relay-block.conf" for unit in BLOCKED_UNITS]
    if not blocked:
        # /etc/hosts can be a bind mount, which a rename like sed -i's can't replace, so it is rewritten in place.
        return (f"hosts=$(grep -v ' {RELAY}$' {hosts} || true); printf '%s\\n' \"$hosts\" > {hosts}\n"
                f"systemctl disable {BLOCK_UNIT} >/dev/null 2>&1 || true\n"
                f"rm -f {units}/{BLOCK_UNIT} {program} {' '.join(drop_ins)}\n"
                "systemctl daemon-reload\n" + delete(rules) + insert(accepts))
    unit = (f"[Unit]\nDescription=Keep this test Machine off the production relay\nDefaultDependencies=no\n"
            f"After=local-fs.target\nBefore=network-pre.target\n\n[Service]\nType=oneshot\nRemainAfterExit=yes\n"
            f"ExecStart={program.removeprefix(root)}\n\n[Install]\nWantedBy=multi-user.target\n")
    requires = f"[Unit]\nRequires={BLOCK_UNIT}\nAfter={BLOCK_UNIT}\n"
    return (f"grep -q ' {RELAY}$' {hosts} || printf '127.0.0.1 {RELAY}\\n::1 {RELAY}\\n' >> {hosts}\n"
            f"mkdir -p {os.path.dirname(program)} {' '.join(os.path.dirname(drop_in) for drop_in in drop_ins)}\n"
            f"cat > {program} <<'RULES'\n#!/bin/sh\nset -e\n{delete(accepts)}{insert(rules)}RULES\n"
            f"chmod 755 {program}\n"
            f"cat > {units}/{BLOCK_UNIT} <<'UNIT'\n{unit}UNIT\n" +
            "".join(f"cat > {drop_in} <<'UNIT'\n{requires}UNIT\n" for drop_in in drop_ins) +
            "systemctl daemon-reload\n"
            f"systemctl enable {BLOCK_UNIT} >/dev/null 2>&1\n"
            f"{program}\n")


def boat_node(address):
    """The Boat node a sandbox runs on: each node hands out one IPv6 /80."""
    return str(ipaddress.IPv6Network(f"{address}/80", strict=False))


def unreachable(ip):
    """Whether a sandbox runs on a node without public IPv6, which no peer on another node reaches."""
    return ipaddress.ip_address(ip) in UNIQUE_LOCAL


def avoided(ip, ssh):
    """Whether a sandbox runs on a node PLOYZ_VERIFY_BOAT_AVOID_NODES names, each by its IPv4 or an IPv6 in its /80."""
    nodes = set()
    for address in filter(None, (part.strip() for part in os.environ.get("PLOYZ_VERIFY_BOAT_AVOID_NODES", "").split(","))):
        nodes.add(boat_node(address) if ipaddress.ip_address(address).version == 6 else address)
    return bool(nodes) and (boat_node(ip) in nodes or endpoint(ssh)[0] in nodes)


def registry(run_id):
    return REGISTRY / f"{run_id}.json"


def read(path):
    try:
        return json.loads(path.read_text())
    except FileNotFoundError:
        return None


def records():
    """Every run record in REGISTRY; a corrupt one is skipped with a warning so it never hides the others."""
    for path in sorted(REGISTRY.glob("*.json")):
        try:
            record = read(path)
        except ValueError:
            print(f"Skipping unreadable Boat run record {path}", file=sys.stderr)
            continue
        if record:
            yield record


def write(path, record):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(f".{os.getpid()}.{threading.get_ident()}.tmp")
    temporary.write_text(json.dumps(record, indent=2) + "\n")
    temporary.replace(path)


COMPRESSED = {}
COMPRESSING = threading.Lock()


def compressed(source):
    """zstd of `source`, made once per content for every Machine that receives it."""
    stat = os.stat(source)
    key = (os.path.realpath(source), stat.st_size, stat.st_mtime_ns)
    with COMPRESSING:
        if key not in COMPRESSED:
            COMPRESSED[key] = subprocess.run(["zstd", "-3", "-T0", "-qc", source], capture_output=True, check=True).stdout
        return COMPRESSED[key]


def bootstrap():
    """The public half of the key every baked snapshot authorizes, made on first use."""
    BOOTSTRAP.mkdir(parents=True, exist_ok=True, mode=0o700)
    with (BOOTSTRAP / "key.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (BOOTSTRAP / "id_ed25519").exists():
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "ployz-verify-boat",
                            "-f", BOOTSTRAP / "id_ed25519"], check=True)
    return (BOOTSTRAP / "id_ed25519.pub").read_text().strip()


def stale_bakes(named, current, ours, in_use):
    """Bakes to remove before baking `current`, oldest first: only bakes this host made that no run still uses."""
    older = sorted((snapshot for snapshot in named if snapshot["name"] in ours and BAKE_NAME.fullmatch(snapshot["name"])
                    and snapshot["name"] != current and snapshot["name"] not in in_use),
                   key=lambda snapshot: snapshot["createdAt"])
    # The account keeps at most NAMED snapshots, so a full account gives up more of our older bakes.
    # A failed or unfinished `current` is saved over, so it takes no extra slot.
    taken = sum(snapshot["name"] != current for snapshot in named)
    surplus = max(len(older) - (KEEP_BAKED - 1), taken - (NAMED - 1), 0)
    return [snapshot["name"] for snapshot in older[:surplus]]


def images_in_use():
    return ({record["image"] for record in records() if record.get("image")}
            | {entry["image"] for entry in read(POOL) or []})


def registered():
    """Ids some run's registry holds and has neither deleted nor parked."""
    return {entry["id"] for record in records() for entry in record.get("sandboxes", {}).values()
            if entry.get("id") and entry.get("state") not in GONE}


@contextmanager
def locked(name):
    """REGISTRY/name, locked against every other run and thread on this host."""
    REGISTRY.mkdir(parents=True, exist_ok=True)
    with (REGISTRY / name).open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


@contextmanager
def pool():
    """The parked and retiring sandboxes, locked against every other run on this host; changes to the list are saved on exit."""
    with locked("pool.lock"):
        retiring = [dict(entry, retiring=True) for entry in read(RETIRING) or []]
        doomed = {entry["id"] for entry in retiring}
        entries = [entry for entry in read(POOL) or [] if entry["id"] not in doomed] + retiring
        yield entries
        save(entries)


def save(entries):
    """Write pool()'s entries to the ledgers; RETIRING first, so a crash between the writes leaves an entry in both, and retiring wins."""
    write(RETIRING, [entry for entry in entries if entry.get("retiring")])
    write(POOL, [entry for entry in entries if not entry.get("retiring")])


def pick(entries, image, want):
    """Parked sandboxes of `image` a run may claim, newest first and one per node; tidy() the entries first."""
    picked, nodes = [], set()
    for entry in sorted(entries, key=lambda entry: -entry["parked_at"]):
        if (entry["image"] == image and not entry.get("retiring") and len(picked) < want and boat_node(entry["ip"]) not in nodes
                and not avoided(entry["ip"], entry["ssh"]) and not (want > 1 and unreachable(entry["ip"]))):
            picked.append(entry)
            nodes.add(boat_node(entry["ip"]))
    return picked


def sandbox_states():
    """The state of every sandbox this Boat key can see, by id."""
    return {sandbox["id"]: sandbox["state"] for sandbox in boat_json("list", "--all")["sandboxes"]}


def kept_bakes():
    """Bakes this host still keeps or a run still uses; a parked sandbox of any other bake is retired.

    Another checkout can run a newer bake than this one, so no single checkout's bake decides which bakes are old."""
    return set(read(BAKES) or []) | {record["image"] for record in records() if record.get("image")}


def stale(entries, states, kept, force=False):
    """Parked sandboxes to remove, with why: gone, stopped, of a retired bake, or every one under --force."""
    found = []
    for entry in entries:
        state = states.get(entry["id"])
        if state is None:
            found.append((entry, "gone"))
        elif state not in UP_STATES:
            found.append((entry, state))
        elif entry.get("retiring"):
            found.append((entry, "retiring"))
        elif entry["image"] not in kept:
            found.append((entry, "retired bake"))
        elif force:
            found.append((entry, "--force"))
    return found


def tidy(entries, states, owned):
    """Drop entries some run holds and mark stale() ones retiring; returns those for the caller to retire() off the lock."""
    entries[:] = [entry for entry in entries if entry["id"] not in owned]
    dead = [entry for entry, reason in stale(entries, states, kept_bakes())]
    for entry in dead:
        entry["retiring"] = True
    return dead


def deleted(result):
    """Whether a `boat delete` left the sandbox gone."""
    return not result.returncode or (error(result) or {}).get("status") == 404


def forbidden(result):
    """Whether a Boat command failed because this key lacks the scope for it, which no retry changes."""
    failure = error(result) or {}
    return failure.get("status") == 403 and failure.get("code") == "api_key_action_forbidden"


def failed(result):
    """The first line of why a Boat command failed."""
    return (str(error(result) or result.stderr.decode(errors="replace").strip()) or f"exit {result.returncode}").splitlines()[0]


def retire(dead, states, boat):
    """Delete retiring pool entries and drop from the pool each one Boat confirms gone or stopped; returns each entry's
    action: "removed", "stopped", or why it stays.

    An entry stays in the pool until then, so a failed delete, a failed stop or a crash leaves it for the next tidy() rather
    than orphaned. A key without sandbox.delete-own never deletes one, so retire stops it instead, as destroy does; one
    `states` already lists as down needs no stop."""
    def delete(entry):
        result = boat("delete", entry["id"], "--yes")
        if deleted(result):
            return "removed"
        if not forbidden(result):
            return failed(result)
        if states.get(entry["id"]) in UP_STATES:
            stopped = boat("stop", entry["id"])
            if stopped.returncode:
                return f"this Boat key may not delete it, and boat stop failed: {failed(stopped)}"
            print(f"Stopped {entry['id']} instead of deleting it: this Boat key may not delete it; it needs the "
                  f"sandbox.delete-own scope.", file=sys.stderr)
        return "stopped"
    actions = each(delete, dead)
    gone = {entry["id"] for entry, action in zip(dead, actions) if action in ("removed", "stopped")}
    if gone:
        with pool() as entries:
            entries[:] = [entry for entry in entries if entry["id"] not in gone]
    return actions


def forget_fingerprints(image):
    """Remove every fingerprint of `image` that fingerprints() named under any key."""
    saved = re.compile(re.escape(image) + r"(\.[0-9a-f]{10})?\.fingerprint")
    for path in REGISTRY.glob(f"{image}.*fingerprint"):
        if saved.fullmatch(path.name):
            path.unlink(missing_ok=True)


# Boat's own units and processes. Its platform updates add and drop them under a bake, whatever a run did.
BOATS_OWN = "ascii-"


def fingerprint(text):
    """FINGERPRINT's output by section, without hold container names, ephemeral ports, pids, or Boat's own services."""
    fields, current = {}, None
    for line in text.splitlines():
        if line.startswith("== "):
            current = fields.setdefault(line[3:], [])
        elif current is not None and line.strip():
            if line.count("|") == 3 and line.endswith("|1"):
                line = "hold|" + line.split("|", 1)[1]
            elif current is fields.get("enabled") and line.startswith(BOATS_OWN):
                continue
            elif current is fields.get("listening"):
                names = re.findall(r'\("([^"]+)"', line)
                if names and all(name.startswith(BOATS_OWN) for name in names):
                    continue
                line = listener(line)
            current.append(line)
    return {name: sorted(lines) for name, lines in fields.items()}


def listener(line):
    """`proto address:port users:(...)` without pids, ephemeral ports or lease addresses, so clones compare equal."""
    proto, address, *users = line.split(maxsplit=2)
    host, _, port = address.rpartition(":")
    if "%" in host:
        # An interface-bound listener, such as the DHCP client, holds that sandbox's own lease address.
        host = "%" + host.split("%")[1]
    if port.isdigit() and EPHEMERAL[0] <= int(port) <= EPHEMERAL[1]:
        port = "ephemeral"
    names = sorted(set(re.findall(r'\("([^"]+)"', users[0]))) if users else []
    return " ".join([proto, f"{host}:{port}", *names])


def differences(expected, actual):
    """Each section that differs, with the lines only one side has."""
    found = []
    for name in sorted(expected.keys() | actual.keys()):
        if expected.get(name) != actual.get(name):
            lost = sorted((Counter(expected.get(name, [])) - Counter(actual.get(name, []))).elements())
            gained = sorted((Counter(actual.get(name, [])) - Counter(expected.get(name, []))).elements())
            found.append(f"{name} (-{lost[:3]} +{gained[:3]})")
    return found


# Bump when fingerprint() or listener() read FINGERPRINT's output differently, so no saved fingerprint outlives its reading.
NORMALIZE = 2
# A platform update also changes files every fresh clone holds, so a fingerprint older than this is taken again from the
# next fresh clone. A stale one matches nothing, and every sandbox would be reset, rebooted and then deleted.
FINGERPRINT_SECONDS = 86400


def fingerprints(image):
    """Where the first fresh clone's fingerprint of `image` lives; a new FINGERPRINT script or reading starts a new one."""
    # The relay block's boot unit is part of every clone, so a fingerprint from before it starts over.
    script = hashlib.sha256(f"{NORMALIZE}\n{FINGERPRINT}\n{BLOCK_UNIT}".encode()).hexdigest()[:10]
    return REGISTRY / f"{image}.{script}.fingerprint"


def fingerprint_due(image):
    try:
        return time.time() - fingerprints(image).stat().st_mtime > FINGERPRINT_SECONDS
    except FileNotFoundError:
        return True


def bake_name():
    recipe = json.dumps([SNAPSHOT, BAKE, SETTLE, IMAGES, bootstrap()])
    return BAKED + hashlib.sha256(recipe.encode()).hexdigest()[:10]


def pooled():
    """How many sandboxes are parked, per bake."""
    counts = {}
    for entry in read(POOL) or []:
        counts[entry["image"]] = counts.get(entry["image"], 0) + 1
    return counts


def reap_pool(force, yes):
    """Pool rows for reap: sandboxes stale() names; with yes, delete them and drop them from the pool."""
    with pool() as entries:
        # States read under the lock cannot miss a sandbox a run parks or claims meanwhile. A run can hold a retiring
        # entry too: a crash between pool()'s two writes leaves it in pool.ledger, where main's claim takes it.
        owned = registered()
        entries[:] = [entry for entry in entries if entry["id"] not in owned]
        states = sandbox_states()
        found = stale(entries, states, kept_bakes(), force)
        if yes:
            for entry, reason in found:
                entry["retiring"] = True
    rows = [dict(id=entry["id"], reason=reason, action="remove") for entry, reason in found]
    if not yes:
        return rows
    actions = retire([entry for entry, reason in found], states, lambda *args: subprocess.run(
        [*cli(), *args, "--json"], stdin=subprocess.DEVNULL, capture_output=True, timeout=60))
    for row, action in zip(rows, actions):
        if action in ("removed", "stopped"):
            row.update(action=action)
        else:
            row.update(action="failed", reason=action)
    return rows


def boat_json(*args):
    result = subprocess.run([*cli(), *args, "--json"], stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    if result.returncode:
        found = error(result) or {}
        raise RuntimeError(f"boat {args[0]} failed: {found.get('code') or result.stderr.decode(errors='replace').strip()}")
    return json.loads(result.stdout)


def end_tunnel(pid):
    try:
        # The pid may have been reused since the tunnel exited.
        command = pid and subprocess.run(["ps", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True).stdout
        if command and b"ExitOnForwardFailure" in command:
            os.kill(pid, signal.SIGTERM)
    except OSError:
        pass


def status(state):
    return "Running" if state in UP_STATES else (state or "gone").capitalize()


def runs():
    """Every Boat verify run this user's registry holds, from any checkout."""
    found = list(records())
    if not found:
        return []
    states = sandbox_states()
    return [dict(id=record["run"], provider="boat", owner=record.get("owner", {}), created=record.get("created"),
                 machines=sorted((dict(name=name, sandbox=entry["id"], status=status(states.get(entry["id"])), rss=0,
                                       memory=MEMORY, created=entry.get("created", record.get("created")))
                                  for name, entry in record["sandboxes"].items() if entry["state"] not in GONE),
                                 key=lambda machine: machine["name"]))
            for record in found]


def shortfalls(machines, limits):
    """Why Boat cannot start `machines` sandboxes now, or an empty list."""
    problems = []
    headroom = limits["maxActiveSandboxes"] - limits["activeSandboxes"]
    if machines > headroom:
        problems.append(f"Active sandboxes: need {machines}, {headroom} of {limits['maxActiveSandboxes']} free")
    if limits["starts"].get("unlimited"):
        return problems
    # Relaunches wait on a boot, so only the first placements share a minute; the rate_limited retry absorbs the rest.
    for window, need in [("minute", machines), ("hour", machines * PLACEMENTS), ("day", machines * PLACEMENTS)]:
        remaining = limits["starts"][window]["remaining"]
        if need > remaining:
            problems.append(f"Starts this {window}: need up to {need}, {remaining} left")
    return problems


def preflight(machines):
    fresh = machines
    if POOL_SIZE:
        entries = read(POOL) or []
        tidy(entries, sandbox_states(), registered())
        fresh -= len(pick(entries, bake_name(), machines))
    problems = shortfalls(fresh, boat_json("limits"))
    if problems:
        raise RuntimeError("Boat cannot start the run now.\n" + "\n".join(problems))


class Provider:
    def __init__(self, run, commands, core):
        self.run, self.commands, self.core = run, commands, core
        self.registry = registry(run["id"])
        self.private = Path(run["manifest"]).parent / "private"
        # A socket path must fit in 108 bytes with ssh's 17-character bind suffix; neither the run nor the registry directory does.
        # The per-user runtime directory is private when it is ours; /tmp is the fallback options() checks.
        runtime = os.environ.get("XDG_RUNTIME_DIR")
        try:
            ours = bool(runtime) and os.stat(runtime).st_uid == os.getuid() and Path(runtime).is_dir()
        except OSError:
            ours = False
        private = Path(runtime or "/") / "ployz-boat"
        # "/<8>-<%C as 40>" plus the bind suffix is 67 more characters.
        self.control = private if ours and len(os.fsencode(private)) + 67 <= 107 else Path(f"/tmp/ployz-boat-{os.getuid()}")

    def boat(self, *args, **kwargs):
        return self.commands([*cli(), *args, "--json"], **kwargs)

    def record(self, update=None, missing_ok=False):
        """The run's registry; `update` changes it under a host-wide lock, since another process can park or remove it.

        An update to a registry `down` already removed raises, unless `missing_ok` makes it a no-op."""
        with locked("registry.lock"):
            record = read(self.registry)
            if update and record is None and not missing_ok:
                raise RuntimeError(f"Boat registry for this run is gone: {self.registry}")
            if update and record is not None:
                update(record)
                write(self.registry, record)
            return record

    def sandbox(self, node):
        return self.record()["sandboxes"][node["name"]]

    def mark(self, name, **fields):
        self.record(lambda record: record["sandboxes"].setdefault(name, {}).update(fields))

    def create(self):
        if self.registry.exists():
            raise RuntimeError(f"Boat registry already exists for this run: {self.registry}")
        write(self.registry, dict(run=self.run["id"], manifest=self.run["manifest"], owner=self.run.get("owner", {}),
                                  image=self.run.get("image"), created=int(time.time()), sandboxes={},
                                  # Each sandbox is claimed or launched with a full TTL after this, so it bounds the last extend.
                                  extended=int(time.time())))
        if POOL_SIZE and self.run.get("image") not in (None, SNAPSHOT):
            self.claim()

    def claim(self):
        """Give Machines parked sandboxes of this bake, each proven clean again; start() launches the rest."""
        names = [node["name"] for node in self.run.get("machines", [])]
        with pool() as entries:
            # A park marks its run's entry parked under this lock, so ownership and states read here cannot go stale.
            states = sandbox_states()
            dead = tidy(entries, states, registered())
            picked = pick(entries, self.run["image"], len(names))
            entries[:] = [entry for entry in entries if entry not in picked]
            # The registry takes them before the pool lets go, so no other run or reap can.
            self.record(lambda record: record["sandboxes"].update(
                {name: dict(id=entry["id"], state="running", created=int(time.time()), ip=entry["ip"], ssh=entry["ssh"],
                            reused=True) for name, entry in zip(names, picked)}))
        retire(dead, states, lambda *args: self.boat(*args, check=False))
        expected = read(fingerprints(self.run["image"]))

        def verify(name):
            node, sandbox = dict(name=name), self.sandbox(dict(name=name))["id"]
            extended = self.boat("extend", sandbox, "--ttl", TTL, check=False)
            if extended.returncode:
                return self.discard(name, f"extend failed: {error(extended) or extended.stderr.decode(errors='replace').strip()}")
            found = differences(expected or {}, self.fingerprint(node)) if expected else ["no fingerprint of this bake"]
            if found:
                return self.discard(name, "differs from a fresh clone in " + "; ".join(found))
        each(verify, names[:len(picked)])
        # preflight counted every candidate as covered; a discarded one needs a start preflight never budgeted.
        reused = sum(bool(entry.get("reused")) for name, entry in self.record()["sandboxes"].items() if name in names)
        problems = shortfalls(len(names) - reused, boat_json("limits")) if reused < len(names) else []
        if problems:
            raise RuntimeError("Boat cannot start the Machines the pool did not cover now.\n" + "\n".join(problems))

    def discard(self, name, why):
        sandbox = (self.record()["sandboxes"].get(name) or {}).get("id")
        if not sandbox:
            return
        print(f"{name}: deleting {sandbox}: {why}", file=sys.stderr)
        gone = deleted(self.boat("delete", sandbox, "--yes", check=False))

        def drop(record):
            entry = record["sandboxes"].pop(name)
            if not gone:
                # down deletes it; it never runs as a Machine.
                record["sandboxes"][f"{name}-discarded"] = {**entry, "reused": False, "discarded": True}
        self.record(drop)

    def fingerprint(self, node):
        result = self.exec(node, ["bash", "-c", FINGERPRINT], check=False, timeout=120)
        if result.returncode:
            return {"ssh": [f"exit {result.returncode}: {result.stderr.decode(errors='replace').strip()[-200:]}"]}
        return fingerprint(result.stdout.decode(errors="replace"))

    def launch(self, node):
        before = time.time()
        for attempt in range(10):
            size = "default" if self.run.get("distro") == "debian-12" else SIZE
            result = self.boat("new", *(["--from", self.run["image"]] if self.run["image"] else []), "--type", size, "--ttl", TTL, check=False)
            found = events(result)
            created = next((event["id"] for event in found if event.get("event") == "created"), None)
            if created:
                self.mark(node["name"], id=created, state="running", created=int(before))
            failure = error(result)
            if not result.returncode and created:
                return created
            if failure and failure.get("code") == "boat_starting" and not created:
                time.sleep(min(2 ** attempt, 10))
                continue
            if failure and failure.get("code") == "rate_limited" and not created:
                # Other runs can spend this minute's starts after our preflight read them.
                time.sleep(15)
                continue
            if failure and failure.get("code") == "boat_direct_failed" and not created:
                # The create may have run without telling us its id; never retry it blind.
                known = ({entry["id"] for record in records() for entry in record.get("sandboxes", {}).values()}
                         | {entry["id"] for entry in (read(POOL) or []) + (read(RETIRING) or [])})
                unknown = [sandbox["id"] for sandbox in boat_json("list", "--all")["sandboxes"]
                           if sandbox["id"] not in known and sandbox["createdAt"] >= time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(before - 5))]
                raise RuntimeError(f"{node['name']}: boat new failed with boat_direct_failed; sandboxes created since then "
                                   f"that no run owns: {', '.join(unknown) or 'none'}. Delete any that are yours.")
            raise RuntimeError(f"{node['name']}: boat new failed: {failure or result.stderr.decode(errors='replace')}")
        raise RuntimeError(f"{node['name']}: boat new kept answering boat_starting or rate_limited")

    def place(self, name, info):
        """Record a sandbox's address unless a peer in this run holds its node, it is avoided, or its peers can't reach it; True when recorded."""
        placed, peers = [], len(self.run.get("machines", [])) > 1

        def claim(record):
            taken = {boat_node(entry["ip"]) for other, entry in record["sandboxes"].items()
                     if other != name and entry.get("ip") and entry.get("state") != "deleted"}
            if boat_node(info["ip"]) not in taken and not avoided(info["ip"], info["sshEndpoint"]) and not (peers and unreachable(info["ip"])):
                record["sandboxes"][name].update(ssh=info["sshEndpoint"], ip=info["ip"])
                placed.append(True)
        self.record(claim)
        return bool(placed)

    def start(self, node):
        reused = self.record()["sandboxes"].get(node["name"], {}).get("reused")
        for attempt in range(0 if reused else PLACEMENTS):
            sandbox = self.launch(node)
            info = json.loads(self.boat("info", sandbox).stdout)["sandbox"]
            if self.place(node["name"], info):
                break
            # Peers on one node share an on-link /80 and their WireGuard over IPv6 never handshakes; an avoided node is suspect.
            self.boat("delete", sandbox, "--yes")
        else:
            if not reused:
                raise RuntimeError(f"{node['name']}: Boat kept placing the sandbox on a node another Machine uses, "
                                   "one without public IPv6, or one PLOYZ_VERIFY_BOAT_AVOID_NODES names")
        if self.run["image"] in (SNAPSHOT, None):
            self.install_key(node, sandbox)
        self.wait_agent(node)
        if self.run.get("bare"):
            self.exec(node, ["sh", "-ec", relay_block(not self.run.get("cloud_relay")) + OPEN_WEB])
            if self.run.get("distro") == "debian-12":
                key = (self.private / "id_ed25519.pub").read_text().strip()
                self.exec(node, ["bash", "-ec", GUEST, "guest", key], timeout=900)
                self.mark(node["name"], guest=True)
                # The guest's first boot runs cloud-init before sshd answers.
                self.wait_agent(node, 600)
            return
        # A baked sandbox already holds BAKE's result; it keeps its own ployz install for reset to restore.
        # Every clone waits out Boat's image restore: on a slow node it saturates the disk for minutes, and an
        # install under it times out writing its units.
        bake = BAKE if self.run["image"] == SNAPSHOT else KEEP_INSTALL + (RECORD_IMAGES if POOL_SIZE else HOLDS)
        self.exec(node, ["bash", "-ec", f"""
{SETTLE}
main=$(systemctl show -p MainPID --value ssh.service)
for pid in $(pgrep -f {LISTENER}); do [ "$pid" = "$main" ] || kill "$pid"; done
if [ -n "$(ss -Hlun 'sport = :51820')" ]; then echo "UDP port 51820 is taken" >&2; exit 1; fi
# Boat turns UFW back on in every clone, so the bake cannot keep it off.
ufw disable >/dev/null
{relay_block(not self.run.get("cloud_relay"))}{REOPEN_DOCKER}
{bake}""", "boot", *IMAGES], timeout=600)
        if (POOL_SIZE and not reused and self.run["image"] != SNAPSHOT and not self.run.get("cloud_relay")
                and fingerprint_due(self.run["image"])):
            # The day's first fresh clone of a bake records what reset must return every later sandbox to.
            captured = self.fingerprint(node)
            if "ssh" not in captured:
                write(fingerprints(self.run["image"]), captured)

    def install_key(self, node, sandbox):
        key = (self.private / "id_ed25519.pub").read_text().strip()
        install = (SETTLE + f"install -d -m 700 /root/.ssh && printf '%s\\n' {shlex.quote(key)} > /root/.ssh/authorized_keys"
                   " && chmod 600 /root/.ssh/authorized_keys && systemctl stop ssh.service ssh.socket"
                   f" && {{ pkill -f {LISTENER}; for i in $(seq 50); do pgrep -f {LISTENER} >/dev/null || break; sleep 0.1; done; }}"
                   " && systemctl start ssh.socket")
        deadline = time.monotonic() + 120
        while True:
            result = self.boat("exec", sandbox, "--timeout", "60", "--", "sudo", "sh", "-c", install, check=False)
            if not result.returncode:
                return
            failure = error(result)
            if (failure or {}).get("code") != "boat_starting" or time.monotonic() >= deadline:
                why = failure or exited(result) or result.stderr.decode(errors="replace")
                raise RuntimeError(f"{node['name']}: could not install the root key: {why}")
            time.sleep(1)

    def power_off(self, node):
        # No sync beyond the unit links: a reset loses the page cache, as `incus stop --force` does.
        # `boat stop` is not used because a resumed sandbox can land on another host with a new address.
        self.exec(node, ["bash", "-ec", f"""
systemctl mask {DOCKER_UNITS} >/dev/null
observe=
if [ -e /etc/systemd/system/ployz-observe.service ]; then observe=ployz-observe.service; fi
systemctl disable {PLOYZ_UNITS} $observe >/dev/null 2>&1
sync /etc/systemd/system /etc/systemd/system/*.wants
setsid sh -c 'sleep 1; echo b > /proc/sysrq-trigger' >/dev/null 2>&1 < /dev/null &
"""])
        time.sleep(5)
        host, port = endpoint(self.sandbox(node)["ssh"])
        self.commands(["ssh", *self.options(), "-p", port, "-O", "exit", "root@" + host], check=False)

    def power_on(self, node):
        # Boot order: the volume plugin socket listens before Docker restores containers that mount `ployz` Volumes.
        self.wait_agent(node)
        # The reboot dropped the relay's iptables rules, which nothing persists, so they go back before ployz starts.
        self.exec(node, ["bash", "-ec", f"""
{relay_block(not self.run.get("cloud_relay"))}
systemctl unmask {DOCKER_UNITS} >/dev/null
observe=
if [ -e /etc/systemd/system/ployz-observe.service ]; then observe=ployz-observe.service; fi
systemctl enable {PLOYZ_UNITS} $observe
systemctl start ployz.socket ployz-volume-plugin.socket
systemctl start docker ployz.service $observe
"""])

    def state(self, node):
        if node["name"] in self.run.get("powered_off", []):
            return "STOPPED"
        sandbox = self.record()["sandboxes"].get(node["name"], {})
        if not sandbox.get("id") or sandbox.get("state") == "deleted":
            return ""
        result = self.boat("info", sandbox["id"], check=False)
        if result.returncode:
            return "" if (error(result) or {}).get("status") == 404 else "UNKNOWN"
        state = json.loads(result.stdout)["sandbox"]["state"]
        return "RUNNING" if state in UP_STATES else state.upper()

    def stop_cause(self, node):
        return None

    def refresh(self):
        """Push each live sandbox's auto-stop TTL seconds out once half the TTL is spent, so a long suite keeps its Machines."""
        record, now = self.record(), time.time()
        if not record or now - record.get("extended", 0) < TTL / 2:
            return
        ids = [entry["id"] for entry in record.get("sandboxes", {}).values()
               if entry.get("id") and entry.get("state") == "running"]
        if not ids:
            return
        results = each(lambda sandbox: self.boat("extend", sandbox, "--ttl", TTL, check=False), ids)
        failed = [sandbox for sandbox, result in zip(ids, results) if result.returncode]
        if failed:
            print(f"Could not extend the auto-stop of {', '.join(failed)}; they stop on their earlier deadline.", file=sys.stderr)
        else:
            self.record(lambda record: record.update(extended=int(now)), missing_ok=True)

    def wait_agent(self, node, seconds=180):
        deadline = time.monotonic() + seconds
        while True:
            if not self.exec(node, ["true"], check=False, timeout=10).returncode:
                return
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{node['name']}: root SSH to the sandbox did not answer")
            time.sleep(1)

    def options(self, control=True):
        if not control:
            return ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                    "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "IdentitiesOnly=yes",
                    "-i", str(self.private / "id_ed25519"), "-o", "ControlMaster=no", "-o", "ControlPath=none"]
        self.control.mkdir(parents=True, exist_ok=True, mode=0o700)
        # /tmp is shared; a directory someone else planted could hand our ssh to their fake control master.
        found = os.lstat(self.control)
        if not stat.S_ISDIR(found.st_mode) or found.st_uid != os.getuid() or found.st_mode & 0o077:
            raise RuntimeError(f"{self.control} must be a directory only you can open; remove it")
        # The endpoint comes from the authenticated Boat API, and up regenerates host keys after the first connection.
        return ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "IdentitiesOnly=yes",
                "-i", str(self.private / "id_ed25519"), "-i", str(BOOTSTRAP / "id_ed25519"), "-o", "ControlMaster=auto", "-o", "ControlPersist=300",
                "-o", "ControlPath=" + self.control_path()]

    def control_path(self):
        return str(self.control / (hashlib.sha1(self.run["id"].encode()).hexdigest()[:8] + "-%C"))

    def target(self, node, control=True):
        entry = (self.record() or {}).get("sandboxes", {}).get(node["name"]) or {}
        if not entry.get("ssh"):
            raise RuntimeError(f"{node['name']} has no SSH endpoint yet")
        host, port = endpoint(entry["ssh"])
        sandbox = ["ssh", *self.options(control), "-p", str(port), "root@" + host]
        if not entry.get("guest"):
            return sandbox
        # ssh expands % in a ProxyCommand; the sandbox's control path keeps its own %C.
        jump = shlex.join([*sandbox, "-W", f"127.0.0.1:{GUEST_PORT}"]).replace("%", "%%")
        return ["ssh", *self.options(False), "-o", "ProxyCommand=" + jump, "-p", str(GUEST_PORT), "root@127.0.0.1"]

    def exec(self, node, args, **kwargs):
        return self.commands([*self.target(node), shlex.join(args)], **kwargs)

    def tunnel(self, node, port):
        end_tunnel(self.sandbox(node).get("tunnel"))
        with (self.commands.evidence / f"tunnel-{node['name']}.log").open("ab") as log:
            process = subprocess.Popen([*self.target(node, control=False), "-N", "-o", "ExitOnForwardFailure=yes",
                                        "-R", f"{port}:localhost:{port}"],
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        self.mark(node["name"], tunnel=process.pid)

    def push(self, node, source, destination):
        directory = os.path.dirname(destination)
        if self.run["image"] in (SNAPSHOT, None) or os.path.getsize(source) < 1 << 20:
            with open(source, "rb") as content:
                self.exec(node, ["sh", "-ec", 'install -d "$1"; cat > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                                 "push", directory, destination], stdin=content, timeout=600)
            return
        # The upload from this host is the slow link; zstd cuts a release binary about fivefold.
        self.exec(node, ["sh", "-ec", 'install -d "$1"; zstd -dqc > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                         "push", directory, destination], input=compressed(source), timeout=600)

    def address(self, node):
        address = json.loads(self.boat("info", self.sandbox(node)["id"]).stdout)["sandbox"]["ip"]
        if not address:
            raise RuntimeError(f"{node['name']}: sandbox has no IPv6 address")
        return address

    def ssh(self, node):
        host, port = endpoint(self.sandbox(node)["ssh"])
        return f"root@{host}:{port}"

    def destroy(self):
        record = read(self.registry)
        if record is None:
            return
        if record["run"] != self.run["id"]:
            raise RuntimeError(f"Refusing to delete another run's sandboxes: {self.registry}")
        for entry in record["sandboxes"].values():
            end_tunnel(entry.get("tunnel"))
        if POOL_SIZE and self.run.get("image") not in (None, SNAPSHOT):
            each(self.park, [name for name, entry in record["sandboxes"].items()
                             if entry.get("state") == "running" and entry.get("ssh") and not entry.get("discarded")])
            record = read(self.registry)
        failures = []
        for name, entry in record["sandboxes"].items():
            if entry.get("state") in GONE or not entry.get("id"):
                continue
            result = self.boat("delete", entry["id"], "--yes", check=False)
            if deleted(result):
                self.mark(name, state="deleted")
                continue
            if not forbidden(result):
                failures.append(f"boat delete {entry['id']} failed: {error(result) or result.stderr.decode(errors='replace')}")
                continue
            if entry.get("state") != "stopped":
                stopped = self.boat("stop", entry["id"], check=False)
                if stopped.returncode:
                    failures.append(f"boat stop {entry['id']} failed: {error(stopped) or stopped.stderr.decode(errors='replace')}")
                    continue
                self.mark(name, state="stopped")
            print(f"Stopped {entry['id']} ({name}): this Boat key may not delete it; it needs the sandbox.delete-own scope "
                  f"and to have created the sandbox.", file=sys.stderr)
        if failures:
            raise RuntimeError("\n".join(failures))
        # Under the registry lock, so no update lands between the check and the unlink.
        with locked("registry.lock"):
            record = read(self.registry)
            if record and all(entry.get("state") in GONE for entry in record["sandboxes"].values()):
                self.registry.unlink()

    def park(self, name):
        """Reset a sandbox to its bake, prove it, and put it in the pool; anything unproven is left for delete."""
        node, entry, image = dict(name=name), self.sandbox(dict(name=name)), self.run["image"]
        expected = read(fingerprints(image))
        try:
            if not expected:
                raise RuntimeError("no fingerprint of this bake to prove it against")
            # The pool hands sandboxes to runs not paired with Cloud too, so each one goes back blocked.
            reset = self.exec(node, ["bash", "-ec", relay_block() + RESET, "reset", STASH, bootstrap()], check=False,
                              timeout=300)
            if reset.returncode:
                raise RuntimeError(f"reset exited {reset.returncode}: {reset.stderr.decode(errors='replace').strip()[-300:]}")
            self.reboot(node)
            found = differences(expected, self.fingerprint(node))
            if found:
                raise RuntimeError("differs from a fresh clone in " + "; ".join(found))
            extended = self.boat("extend", entry["id"], "--ttl", TTL, check=False)
            if extended.returncode:
                raise RuntimeError(f"extend failed: {error(extended) or extended.stderr.decode(errors='replace').strip()}")
        except (RuntimeError, subprocess.TimeoutExpired) as why:
            print(f"Deleting {entry['id']} ({name}) instead of reusing it: {why}", file=sys.stderr)
            return
        # Each pass reads the pool afresh: a concurrent park of an older bake can take the slot an earlier pass freed.
        while True:
            try:
                with pool() as entries:
                    states = sandbox_states()
                    dead = tidy(entries, states, registered())
                    room = self.make_room(entries, dead)
                    if room == "admit":
                        entries.append(dict(id=entry["id"], image=image, ip=entry["ip"], ssh=entry["ssh"], parked_at=int(time.time())))
                        # The pool holds it before the registry lets it go: a crash between leaves it pooled and still
                        # running, which tidy() drops from the pool and down deletes, never parked and in neither.
                        save(entries)
                        self.mark(name, state="parked")
            except RuntimeError as why:
                print(f"Deleting {entry['id']} ({name}) instead of reusing it: {why}", file=sys.stderr)
                return
            actions = retire(dead, states, lambda *args: self.boat(*args, check=False))
            if room == "admit":
                return
            if room == "full" or not any(action in ("removed", "stopped") for action in actions):
                break
        print(f"Deleting {entry['id']} ({name}): the pool already holds {POOL_SIZE} of this bake or newer ones.", file=sys.stderr)

    def make_room(self, entries, dead):
        """Whether the pool admits one more sandbox of this run's bake now ("admit"), once Boat confirms deletes ("wait"),
        or not at all ("full"). It marks retiring, and adds to `dead`, what this pass displaces; park() reads the pool
        again after each pass that confirmed a delete, and gives up after one that confirmed none.

        Counts toward POOL_SIZE   every entry: live of any bake, and retiring until Boat confirms it gone or stopped
        May be displaced          live entries of a bake bakes.ledger lists strictly before this one, oldest first
        surplus                   len(entries) + 1 - POOL_SIZE
        admit                     surplus <= 0, whatever else is retiring
        displace                  surplus beyond what the retiring entries free once deleted
        full                      the surplus exceeds the retiring and displaceable entries together

        All bakes together keep POOL_SIZE, so idle sandboxes never eat the account's active headroom."""
        image, order = self.run["image"], read(BAKES) or []
        rank = lambda bake: order.index(bake) if bake in order else -1
        surplus = len(entries) + 1 - POOL_SIZE
        if surplus <= 0:
            return "admit"
        older = sorted((other for other in entries if not other.get("retiring") and rank(other["image"]) < rank(image)),
                       key=lambda other: (rank(other["image"]), other["parked_at"]))
        displace = surplus - len(dead)
        if displace > len(older):
            return "full"
        for other in older[:max(displace, 0)]:
            other["retiring"] = True
            dead.append(other)
        return "wait"

    def reboot(self, node):
        """Reboot the guest, which costs no Boat start, and wait until SSH answers from the new boot."""
        boot = self.exec(node, ["cat", "/proc/sys/kernel/random/boot_id"], timeout=30).stdout
        self.exec(node, ["sh", "-c", "sync; setsid sh -c 'sleep 1; echo b > /proc/sysrq-trigger' >/dev/null 2>&1 < /dev/null &"])
        host, port = endpoint(self.sandbox(node)["ssh"])
        time.sleep(3)
        self.commands(["ssh", *self.options(), "-p", port, "-O", "exit", "root@" + host], check=False)
        deadline = time.monotonic() + 240
        while time.monotonic() < deadline:
            result = self.exec(node, ["cat", "/proc/sys/kernel/random/boot_id"], check=False, timeout=15)
            if not result.returncode and result.stdout and result.stdout != boot:
                return
            if not result.returncode:
                time.sleep(1)
                self.commands(["ssh", *self.options(), "-p", port, "-O", "exit", "root@" + host], check=False)
            time.sleep(2)
        raise RuntimeError("SSH did not answer from a new boot within 240 s")

    def base(self):
        """Save SNAPSHOT from Boat's plain Ubuntu as incus.py makes its image: prepare-guest.sh installs SNAPSHOT_RELEASE."""
        print(f"Saving Boat snapshot {SNAPSHOT}, the base every bake starts from (the account has none).", file=sys.stderr)
        artifacts = BOOTSTRAP / "base"
        releases.acquire(SNAPSHOT_RELEASE, self.commands, artifacts)
        maker = Provider(dict(id="base-" + uuid.uuid4().hex[:10], manifest=str(artifacts / "cluster.json"),
                              owner=self.run.get("owner", {}), image=None), self.commands, self.core)
        maker.private = BOOTSTRAP
        node = dict(name="base")
        try:
            maker.create()
            sandbox = maker.launch(node)
            if not maker.place(node["name"], json.loads(maker.boat("info", sandbox).stdout)["sandbox"]):
                raise RuntimeError("Boat placed the base sandbox on a node PLOYZ_VERIFY_BOAT_AVOID_NODES names")
            maker.install_key(node, sandbox)
            maker.wait_agent(node)
            maker.push(node, artifacts / "ployzd", "/opt/ployz-verify/ployzd")
            maker.push(node, self.core / "scripts" / "verify" / "prepare-guest.sh", "/opt/ployz-verify/prepare-guest.sh")
            maker.exec(node, ["env", *releases.mirror_environment(), "bash", "/opt/ployz-verify/prepare-guest.sh",
                              SNAPSHOT_RELEASE], timeout=1200)
            self.boat("snapshot", sandbox, SNAPSHOT, timeout=1800)
        finally:
            maker.destroy()

    def prepare(self):
        if not shutil.which(cli()[0]):
            raise RuntimeError(f"Boat CLI not found: {cli()[0]}; install it or set BOAT_CLI")
        if not shutil.which("zstd"):
            raise RuntimeError("zstd not found; install it")
        if self.run.get("bare"):
            self.run["image"] = None
            return
        self.run["bootstrap_release"] = SNAPSHOT_RELEASE
        self.run["image"] = bake_name()
        # One baked snapshot per recipe; simultaneous runs don't bake it twice.
        with (REGISTRY / "bake.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            named = boat_json("snapshots")["named"]
            ours = read(BAKES) or []
            if any(snapshot["name"] == self.run["image"] and snapshot["status"] == "ready" for snapshot in named):
                return

            # Prune first; the account caps named snapshots.
            for name in stale_bakes(named, self.run["image"], ours, images_in_use()):
                if not self.boat("snapshot", "rm", name, check=False).returncode:
                    ours.remove(name)
                    forget_fingerprints(name)
            if not any(snapshot["name"] == SNAPSHOT and snapshot["status"] == "ready" for snapshot in named):
                self.base()
            # The name hashes this host's bootstrap key, so it is ours even if the save outlives a timeout here.
            write(BAKES, list(dict.fromkeys([*ours, self.run["image"]])))
            print(f"Baking Boat snapshot {self.run['image']} (first run of this recipe only).", file=sys.stderr)
            bake = Provider(dict(id="bake-" + uuid.uuid4().hex[:10], manifest=str(BOOTSTRAP / "bake" / "cluster.json"),
                                 owner=self.run.get("owner", {}), image=SNAPSHOT),
                            self.commands, self.core)
            bake.private = BOOTSTRAP
            node = dict(name="bake")
            try:
                bake.create()
                bake.start(node)
                self.boat("snapshot", bake.sandbox(node)["id"], self.run["image"], timeout=1800)
            except BaseException:
                try:
                    bake.destroy()
                except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                    print(f"Deleting the bake sandbox also failed: {error}", file=sys.stderr)
                raise
            bake.destroy()
