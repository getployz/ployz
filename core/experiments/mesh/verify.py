"""Rehearse on private *copies* in one disposable verify-server project."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
CORE = HERE.parents[1]
BINARY = HERE / "target/debug/ployz-mesh-lab"
VERIFY = runpy.run_path(str(CORE / "scripts/verify-cluster"))
COPY = """
import hashlib, json, sqlite3, sys
from pathlib import Path

target = Path(sys.argv[1])
state = Path("/var/lib/ployz")
record = (state / "machine.json").read_bytes()
machine = json.loads(record)["body"]["machine"]
public = {k:machine[k] for k in ("id", "public_key", "subnet")}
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
        print(server.node["name"], "active copy verified")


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


if __name__ == "__main__":
    main()
