"""Switch just the disposable Incus verification fixture to the pilot daemon."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

from continuity import observe
from verify import BINARY, COPY, CORE, PUBLIC, VERIFY, Machine

ROOT = "/var/lib/ployz/mesh"
DAEMON = CORE / "target/debug/ployzd"
parallel = VERIFY["parallel"]

# Only the two units that can run the old writer are frozen. Serving units keep
# their existing sockets and processes. Persist the guard before issuing votes.
GATE = r"""
cd "$1"
test "$(cat attempt)" = "$2"
test ! -e decision.json
test ! -e released
printf '%s  %s\n' "$3" /usr/local/bin/ployzd | sha256sum --quiet -c -
if ! test -f original; then
    cp /usr/local/bin/ployzd original.tmp
    mv original.tmp original
fi
printf '%s  original\n' "$3" | sha256sum --quiet -c -
touch frozen
for unit in ployz.service ployz.socket; do
    d=/etc/systemd/system/$unit.d
    mkdir -p "$d"
    printf '[Unit]\nConditionPathExists=!/var/lib/ployz/mesh/frozen\n' > "$d/verify-mesh.conf"
done
sync -f frozen
systemctl daemon-reload
systemctl stop ployz.socket ployz.service
systemctl start ployz.socket ployz.service >/dev/null 2>&1 || true
if systemctl is-active --quiet ployz.service ployz.socket; then exit 1; fi
"""

FREEZE = r"""
cd "$1"
test -e frozen
test ! -f decision.json
docker update --restart=no ployz-corrosion >/dev/null
docker stop ployz-corrosion >/dev/null
if ! test -e legacy.sha256; then
    sha256sum ../machine.json ../corrosion/store.db >legacy.new
    if test -f ../sealing.key; then sha256sum ../sealing.key >>legacy.new; fi
    if test -s ../corrosion/store.db-wal; then sha256sum ../corrosion/store.db-wal >>legacy.new; fi
    mv legacy.new legacy.sha256
    sync -f legacy.sha256
fi
"""

CHECK = r"""
cd "$1"
test -e frozen
if systemctl is-active --quiet ployz.service ployz.socket; then exit 1; fi
test "$(docker inspect --format '{{.State.Running}} {{.HostConfig.RestartPolicy.Name}}' ployz-corrosion)" = 'false no'
sha256sum --quiet -c legacy.sha256
test "$(sha256sum ../machine.json | cut -d' ' -f1)" = "$(cat authority.digest)"
if test -f ../sealing.key; then grep -q '  ../sealing.key$' legacy.sha256; fi
./candidate check-frozen
"""

RELEASE = r"""
cd "$1"
printf '%s  candidate\n' "$2" | sha256sum --quiet -c -
printf '%s  /usr/local/bin/ployzd\n' "$2" >active.sha256
printf '[Service]\nExecCondition=/usr/bin/sha256sum --quiet -c /var/lib/ployz/mesh/active.sha256\n' \
   > /etc/systemd/system/ployz.service.d/verify-pilot.conf
sync -f active.sha256
systemctl daemon-reload
cp candidate /usr/local/bin/.ployzd-pilot
sync /usr/local/bin/.ployzd-pilot
mv /usr/local/bin/.ployzd-pilot /usr/local/bin/ployzd
sync -f /usr/local/bin
sha256sum --quiet -c active.sha256
mv frozen released
sync -f released
systemctl start ployz.socket ployz.service
"""

ABORT = r"""
cd "$1"
test "$(cat attempt)" = "$2"
test ! -e released
test "$(./ctl install .)" = aborted
if ! test -e cancelled; then
    if test -e legacy.sha256; then sha256sum --quiet -c legacy.sha256; fi
    if test -e original; then cmp original /usr/local/bin/ployzd; fi
    touch cancelled
    sync -f cancelled
fi
docker update --restart=unless-stopped ployz-corrosion >/dev/null
docker start ployz-corrosion >/dev/null
if test -e frozen; then mv frozen restored; sync -f restored; fi
systemctl daemon-reload
systemctl start ployz.socket ployz.service
"""

IDENTITY = r"""
set -o pipefail
wg show ployz-wg public-key | sha256sum
docker ps --no-trunc --format '{{.ID}} {{.Names}}' | awk '$2!="ployz-corrosion"' | sort
zfs list -H -o guid | sort
"""


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def persist(path, data, *, executable=False):
    if path.exists():
        if path.read_bytes() != data:
            raise RuntimeError(f"attempt changed at {path.name}")
        return
    tmp = path.with_suffix(".writing")
    tmp.write_bytes(data)
    if executable:
        tmp.chmod(0o700)
    for entry in [tmp, path.parent]:
        fd = os.open(entry, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
        if entry == tmp:
            tmp.replace(path)


class Participant(Machine):
    def __init__(self, backend, node, operator):
        self.backend, self.node = backend, node
        self.id = node["machine_id"]
        self.root, self.binary = ROOT, ROOT + "/ctl"
        self.operator = operator
        self.attempt = operator.name
        self.old = backend.run["binaries"]["ployzd"]

    def shell(self, script, *args):
        return self.run("bash", "-euc", script, "verify", ROOT, *args)

    def exists(self, name):
        return self.backend.exec(self.node, ["test", "-f", ROOT + "/" + name], check=False).returncode == 0

    def start_attempt(self):
        self.shell(r"""
if test -f "$1/cancelled"; then
    test ! -f "$1/frozen"
    test "$(cat "$1/attempt")" != "$2"
    test ! -e "$1.$(cat "$1/attempt")"
    mv "$1" "$1.$(cat "$1/attempt")"
fi
if ! test -d "$1"; then
    mkdir -m700 "$1"
    printf '%s\n' "$2" > "$1/attempt"
fi
test "$(cat "$1/attempt")" = "$2"
test ! -e "$1/decision.json"
""", self.attempt)
        self.stage(self.operator / "supervisor", "ctl", (self.operator / "ctl").read_text())
        self.stage(DAEMON, "candidate", self.wanted())
        if (self.operator / self.id).exists():
            self.unchanged()
        else:
            persist(self.operator / self.id, self.shell(IDENTITY))

    def write(self, name, data):
        if self.exists(name):
            if self.run("cat", ROOT + "/" + name) != data.encode():
                raise RuntimeError(f"refusing to replace {name}")
            return
        super().write("incoming.tmp", data)
        self.shell('cd "$1"; sync incoming.tmp; mv incoming.tmp "$2"; sync -f "$2"', name)

    def stage(self, source, name, sha):
        if not self.exists(name):
            self.backend.push(self.node, source, ROOT + "/staging")
            self.shell('cd "$1"; mv staging "$2"; sync -f "$2"', name)
        self.shell('cd "$1"; printf "%s  %s\\n" "$2" "$3" | sha256sum --quiet -c -', sha, name)

    def wanted(self):
        return (self.operator / "candidate").read_text()

    def pin(self):
        key = json.loads(self.command("init"))
        public = json.loads(self.run("python3", "-c", PUBLIC + "print(json.dumps(public))", ROOT))
        if public["id"] != self.id:
            raise RuntimeError("foreign Machine")
        addrs = json.loads(self.run("ip", "-j", "-6", "address", "show", "ployz-wg"))
        [ip] = [i["local"] for i in addrs[0]["addr_info"] if i["scope"] == "global"]
        return self.id, dict(member=public, mesh=key, addr=f"[{ip}]:7570")

    def prepare(self):
        if not self.exists("ready.json"):
            self.run("python3", "-c", COPY, ROOT)
        for _ in range(2):
            self.shell(CHECK)
            self.command("prepare")
        receipt = self.run("cat", ROOT + "/ready.json")
        persist(self.operator / "receipts" / self.id, receipt)
        print(self.node["name"], "prepared", json.loads(receipt)["body"]["shared"][:12], flush=True)

    def decided(self, outcome):
        self.shell('test "$(cat "$1/attempt")" = "$2"', self.attempt)
        self.write("incoming.json", (self.operator / "decision.json").read_text())
        for _ in range(2):
            if self.command("install").decode().strip() != outcome:
                raise RuntimeError("unexpected participant decision")

    def activate(self):
        self.decided("active")
        if self.exists("released"):
            self.shell('cd "$1"; sha256sum --quiet -c active.sha256; systemctl start ployz.socket ployz.service')
        else:
            self.shell(CHECK)
            self.command("provision")
            self.command("provision")
            self.shell(CHECK)
            self.shell(RELEASE, self.wanted())
        self.command("check")
        print(self.node["name"], "pilot started", flush=True)

    def cancel(self):
        self.decided("aborted")
        self.shell(ABORT, self.attempt)

    def unchanged(self):
        def serving(data):
            # ImageIngest::shutdown drops the transient transfer helper on any daemon stop.
            return [r for r in data.splitlines() if not r.endswith(b" ployz-unregistry")]

        if serving(self.shell(IDENTITY)) != serving((self.operator / self.id).read_bytes()):
            raise RuntimeError(f"{self.node['name']} changed workload, key or dataset")


def supervisor(operator):
    pinned = operator / "supervisor"
    if digest(pinned) != (operator / "ctl").read_text():
        raise RuntimeError("operator binary changed")
    return pinned


def operator_command(operator, mode):
    binary = supervisor(operator)
    subprocess.run([binary, mode, operator], check=True)
    subprocess.run([binary, mode, operator], check=True)
    opposite = "abort" if mode == "commit" else "commit"
    refused = subprocess.run([binary, opposite, operator], capture_output=True)
    if not refused.returncode or b"decision is final" not in refused.stderr:
        raise RuntimeError("operator could reverse a durable decision")
    print("operator", mode, "is final", flush=True)


def stage(servers, operator):
    if (operator / "decision.json").exists():
        raise ValueError("use resume")
    if not (operator / "supervisor").exists():
        persist(operator / "ctl", digest(BINARY).encode())
        persist(operator / "supervisor", BINARY.read_bytes(), executable=True)
    if not (operator / "candidate").exists():
        persist(operator / "candidate", digest(DAEMON).encode())
    (operator / "receipts").mkdir(exist_ok=True)
    customer = json.loads(subprocess.check_output([supervisor(operator), "init", operator]))
    parallel(Participant.start_attempt, servers)
    peers = dict(parallel(Participant.pin, servers))
    if len(servers) != len(peers):
        raise ValueError("different roster")
    plan = json.dumps(dict(customer=customer, peers=peers))
    persist(operator / "plan.json", plan.encode())
    parallel(lambda s: s.write("plan.json", plan), servers)
    persist(operator / "staged", digest(operator / "plan.json").encode())


def freeze(servers):
    parallel(lambda s: s.shell(GATE, s.attempt, s.old), servers)
    parallel(lambda s: s.shell(FREEZE), servers)
    parallel(Participant.prepare, servers)
    parallel(lambda s: s.shell(CHECK), servers)


def check(run, backend, servers, switched):
    if switched:
        for server in servers:
            server.command("check")
            server.shell(r"""
cd "$1"
test -e released
sha256sum --quiet -c active.sha256
test "$(docker inspect --format '{{.State.Running}} {{.HostConfig.RestartPolicy.Name}}' ployz-corrosion)" = 'false no'
""")
        forward = servers[0].operator / "forward"
        sha = forward.read_text() if forward.exists() else servers[0].wanted()
        run = {**run, "binaries": {**run["binaries"], "ployzd": sha}}
    until = time.monotonic() + 60
    while True:
        try:
            verified = VERIFY["doctor"](run, backend.commands, backend)
            if switched:
                parallel(lambda s: s.shell("test -s /run/ployz/mesh/paths.json"), servers)
            print("healthy", [item["machine"] for item in verified], flush=True)
            return
        except RuntimeError:
            if time.monotonic() > until:
                raise
            time.sleep(1)


def rehearsal(run, backend, operator, args):
    servers = [Participant(backend, node, operator) for node in run["machines"]]
    project = "recover" if len(servers) == 4 else "lab"
    if args.action in ["check", "restart"]:
        check(run, backend, servers, True)
        if args.action == "restart":
            with observe(servers, project):
                for _ in range(8):
                    parallel(lambda s: s.run("systemctl", "restart", "ployz-dns"), servers)
                    check(run, backend, servers, True)
        return
    decision = operator / "decision.json"
    if args.action == "resume" and not decision.exists():
        raise ValueError("no decision yet, abort or complete preparation")
    if not decision.exists():
        if args.action == "abort" and (operator / "staged").exists():
            if digest(operator / "plan.json") != (operator / "staged").read_text():
                raise ValueError("the cancellation plan changed")
        else:
            stage(servers, operator)
        if args.action == "stage":
            return
    elif args.action in ["prepare", "stage"]:
        raise ValueError("decision is final, use resume")
    with observe(servers, project, recovering=decision.exists() or args.action == "abort"):
        if not decision.exists() and args.action in ["prepare", "switch"]:
            freeze(servers)
            if args.action == "prepare":
                return
        if args.action != "resume":
            operator_command(operator, "abort" if args.action == "abort" else "commit")
        switched = "Commit" in json.loads(decision.read_text())["body"]
        if not switched:
            parallel(Participant.cancel, servers)
        elif args.stop_after:
            for server in servers[:args.stop_after]:
                server.decided("active")
                server.command("provision")
            parallel(lambda s: s.shell(CHECK), servers)
            print("interrupted after", args.stop_after, "imports. All writers remain fenced.", flush=True)
            return
        else:
            parallel(Participant.activate, servers)
        parallel(Participant.unchanged, servers)
        print("unchanged workload and ingress containers, WireGuard keys and ZFS GUIDs", flush=True)
        check(run, backend, servers, switched)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("action", choices=["stage", "prepare", "abort", "switch", "resume", "check", "restart"])
    parser.add_argument("--attempt", type=int, required=True, choices=range(1, 10))
    parser.add_argument("--stop-after", type=int, default=0)
    args = parser.parse_args()
    os.umask(0o077)
    manifest = args.manifest.resolve()
    run = json.loads(manifest.read_text())
    if not (manifest.is_relative_to(CORE / ".verify") and run["state"] == "ready"
            and Path(run["manifest"]).resolve() == manifest and run["provider"] == "incus"
            and len(run["machines"]) in [2, 4] and "cloud" not in run and not run.get("powered_off")
            and all(m["daemon"]["source"] == "checkout" for m in run["machines"])
            and 0 <= args.stop_after < len(run["machines"])):
        raise ValueError("use a disposable local 2- or 4-Machine Incus checkout fixture")
    backend = VERIFY["provider"](run, VERIFY["Commands"](run))
    owner = backend.incus("project", "get", backend.project, "user.ployz.verify.run", project="default")
    if owner.stdout.decode().strip() != run["id"]:
        raise ValueError("wrong Incus project")
    operator = manifest.parent / f"operator-{args.attempt}"
    operator.mkdir(exist_ok=True)
    with (manifest.parent / "pilot.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        rehearsal(run, backend, operator, args)


if __name__ == "__main__":
    main()
