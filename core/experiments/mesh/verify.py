"""Rehearse on private *copies* in one disposable verify-server project."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
CORE = HERE.parents[1]
BINARY = HERE / "target/debug/ployz-mesh-lab"
VERIFY = runpy.run_path(str(CORE / "scripts/verify-cluster"))
PUBLIC = """
import hashlib, json, sqlite3, sys
from pathlib import Path

target = Path(sys.argv[1])
state = Path("/var/lib/ployz")
record = (state / "machine.json").read_bytes()
machine = json.loads(record)["body"]["machine"]
public = {k:machine[k] for k in ("id", "public_key", "subnet")}
"""

COPY = PUBLIC + """
(target/"local.json").write_text(json.dumps(public))
(target/"authority.digest").write_text(hashlib.sha256(record).hexdigest())
src = sqlite3.connect("file:/var/lib/ployz/corrosion/store.db?mode=ro", uri=True)
with sqlite3.connect(target/"legacy.db") as dst:
    src.backup(dst)
print(json.dumps(public))
"""


class Machine:
    def __init__(self, backend, node):
        self.backend, self.node = backend, node
        self.root = self.run("mktemp", "-d", "/tmp/mesh-rehearsal.XXXXXXXX").decode().strip()
        self.unit = "mesh-lab-" + self.root.split(".")[-1]
        self.binary = self.root + "/mesh"
        backend.push(node, BINARY, self.binary)

    def run(self, *args):
        return self.backend.exec(self.node, list(args), timeout=45).stdout

    def write(self, name, data):
        self.run("python3", "-c",
                 "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text(sys.argv[2])",
                 self.root + "/" + name, data)

    def command(self, name):
        return self.run(self.binary, name, self.root)

    def capture(self):
        key = json.loads(self.command("init"))
        public = json.loads(self.run("python3", "-c", COPY, self.root))
        self.id = public["id"]
        return self.id, dict(member=public, mesh=key, addr=self.node["address"] + ":26951")


    def start(self):
        self.run("systemd-run", "--quiet", "--collect", "--unit=" + self.unit,
                 "--property=Restart=on-failure", "--property=RestartSec=200ms",
                 self.binary, "serve", self.root)

    def stop(self):
        self.backend.exec(self.node, ["systemctl", "stop", self.unit], check=False)

    def lookup(self):
        response = self.backend.exec(self.node, [
            "dig", "@127.0.0.1", "-p", "15153", "+tries=1", "+time=1",
            "+short", "web.lab-production.internal", "A"
        ], check=False)
        if response.returncode:
            return None
        return set(response.stdout.decode().splitlines())

    def expected(self):
        output = self.run("sh", "-ec",
                          'web=$(docker ps -q --filter name=^web); '
                          'docker exec "$web" getent ahostsv4 web.lab-production.internal')
        return {r.split()[0] for r in output.decode().splitlines()}

    def inventory(self):
        return json.loads(self.run("python3", "-c",
                         "import sqlite3,json,sys; db=sqlite3.connect(sys.argv[1]); "
                         "print(json.dumps({k:json.loads(v) for k,v in db.execute('select * from addresses')}))",
                         self.root + "/current.db"))

    def replace(self, entries):
        self.write("observed.json", json.dumps(entries))
        self.run("sh", "-ec", 'rm -f "$1/observed.ok"; systemctl kill --kill-whom=main --signal=HUP "$2"',
                 "observe", self.root, self.unit)
        wait_until(lambda: self.backend.exec(self.node, ["test", "-f", self.root + "/observed.ok"],
                                              check=False).returncode == 0, "inventory not accepted")

    def identity(self):
        return self.run("sh", "-ec",
                        "wg show ployz-wg public-key | sha256sum; "
                        "docker ps --no-trunc --format '{{.ID}} {{.Names}}' | sort; "
                        "zfs list -H -o guid | sort")


def wait_until(probe, reason):
    until = time.monotonic() + 30
    while not probe():
        if time.monotonic() >= until:
            raise TimeoutError(reason)
        time.sleep(0.1)


def match(servers, expected):
    for server in servers:
        wait_until(lambda: server.lookup() == expected, f"{server.node['name']} DNS did not converge")


def exercise(run, backend, servers):
    first, second = servers
    expected = first.expected()
    if len(expected) != 2 or expected != second.expected():
        raise ValueError("the lab needs one web replica on each Machine")
    original = [s.identity() for s in servers]
    try:
        for server in servers:
            server.start()
        match(servers, expected)
        print("live DNS and mesh agree", sorted(expected))
        inventory = second.inventory()
        web = {k:v for k,v in inventory.items() if v["service"] == "web"}
        if len(web) != 1:
            raise ValueError("one web replica per Machine required")
        removed = expected - {next(iter(web.values()))["ip"]}
        second.replace({**inventory, **dict.fromkeys(web)})
        match(servers, expected)
        print("incomplete inspection kept both answers")
        try:
            first.run("systemctl", "stop", "ployz.socket", "ployz.service")
            first.run("systemctl", "is-active", "ployz-dns")
            if first.expected() != expected:
                raise RuntimeError("live DNS changed on daemon stop")
            for ip in expected:
                first.run("curl", "--max-time", "3", "-fsS", "-o", "/dev/null", "http://" + ip)
            print("live DNS and workload HTTP survived daemon stop")
            try:
                VERIFY["partition"](run, backend, second.node, True)
                second.replace({k:v for k,v in inventory.items() if k not in web})
                match([second], removed)
                match([first], expected)
                first.run("systemctl", "kill", "--signal=KILL", "--kill-whom=main", first.unit)
                wait_until(lambda: first.run("systemctl", "show", "-p", "NRestarts", "--value",
                                             first.unit).strip() != b"0", "mesh did not restart")
                match([first], expected)
                print("isolated mesh retained the previous view across SIGKILL")
            finally:
                VERIFY["partition"](run, backend, second.node, False)
            match(servers, removed)
            second.run("systemctl", "restart", second.unit)
            match(servers, removed)
            print("the owner's restart did not republish withdrawn copies")
            second.replace(inventory)
            match(servers, expected)
            print("withdrawal and return replicated without the receiving daemon")
        finally:
            first.run("systemctl", "start", "ployz.socket", "ployz.service")
        if original != [s.identity() for s in servers]:
            raise RuntimeError("container identity, WireGuard key or dataset GUID changed")
        print("unchanged containers, WireGuard public keys and ZFS identities")
    except Exception:
        for server in servers:
            print(server.run("journalctl", "--no-pager", "-n", "14", "-u", server.unit).decode())
        raise
    finally:
        for server in servers:
            server.stop()


def rehearse(servers, operator):
    def command(cmd):
        return subprocess.check_output([BINARY, cmd, operator])

    peers = dict(s.capture() for s in servers)
    if len(peers) != len(servers):
        raise ValueError("duplicate identity")
    plan = json.dumps(dict(customer=json.loads(command("init")), peers=peers))
    (operator / "plan.json").write_text(plan)
    receipts = operator / "receipts"
    receipts.mkdir()
    for server in servers:
        server.write("plan.json", plan)
        server.command("prepare")
        server.command("prepare")
        receipt = server.run("cat", server.root + "/ready.json")
        (receipts / server.id).write_bytes(receipt)
        print(server.node["name"], "prepared", json.loads(receipt)["body"]["shared"][:12])
    command("commit")
    decision = (operator / "decision.json").read_text()
    for server in reversed(servers):
        server.write("incoming.json", decision)
        server.command("install")
        server.command("install")
        server.command("check")
        server.command("provision")
        server.command("provision")
        print(server.node["name"], "active copy verified and catalog provisioned twice")


def main():
    os.umask(0o077)
    manifest = Path(sys.argv[1]).resolve()
    run = json.loads(manifest.read_text())
    if not (manifest.is_relative_to(CORE / ".verify") and run["state"] == "ready"
            and Path(run["manifest"]).resolve() == manifest and run["provider"] == "incus"
            and len(run["machines"]) == 2):
        raise ValueError("pass a ready disposable two-Machine Incus manifest from this checkout")
    backend = VERIFY["provider"](run, VERIFY["Commands"](run))
    owner = backend.incus("project", "get", backend.project, "user.ployz.verify.run", project="default")
    if owner.stdout.decode().strip() != run["id"]:
        raise ValueError("wrong Incus project")
    with tempfile.TemporaryDirectory() as private:
        servers = [Machine(backend, node) for node in run["machines"]]
        rehearse(servers, Path(private))
        exercise(run, backend, servers)


if __name__ == "__main__":
    main()
