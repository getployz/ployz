import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
CORE = HERE.parents[1]
BINARY = CORE / "target/debug/ployz-mesh-lab"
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
"""


class Machine:
    def __init__(self, backend, node):
        self.backend, self.node = backend, node
        self.id = node["machine_id"]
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

    def pin(self):
        key = json.loads(self.command("init"))
        public = json.loads(self.run("python3", "-c", PUBLIC + "print(json.dumps(public))", self.root))
        if public["id"] != self.id:
            raise RuntimeError("foreign Machine")
        addrs = json.loads(self.run("ip", "-j", "-6", "address", "show", "ployz-wg"))
        [ip] = [i["local"] for i in addrs[0]["addr_info"] if i["scope"] == "global"]
        return self.id, dict(member=public, mesh=key, addr=f"[{ip}]:7570")


def rehearse(servers, operator):
    def command(cmd):
        return subprocess.check_output([BINARY, cmd, operator])

    peers = dict(s.pin() for s in servers)
    if len(peers) != len(servers):
        raise ValueError("duplicate identity")
    plan = json.dumps(dict(customer=json.loads(command("init")), peers=peers))
    (operator / "plan.json").write_text(plan)
    receipts = operator / "receipts"
    receipts.mkdir()
    for server in servers:
        server.write("plan.json", plan)
        server.run("python3", "-c", COPY, server.root)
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


def fixture(manifest):
    run = json.loads(manifest.read_text())
    if not (manifest.is_relative_to(CORE / ".verify") and run["state"] == "ready"
            and Path(run["manifest"]).resolve() == manifest and run["provider"] == "incus"
            and len(run["machines"]) in [2, 4] and "cloud" not in run and not run.get("powered_off")
            and {m["daemon"]["source"] for m in run["machines"]} in ({"checkout"}, {"0.4.4"})):
        raise ValueError("use a disposable local 2- or 4-Machine Incus fixture on checkout or 0.4.4")
    backend = VERIFY["provider"](run, VERIFY["Commands"](run))
    owner = backend.incus("project", "get", backend.project, "user.ployz.verify.run", project="default")
    if owner.stdout.decode().strip() != run["id"]:
        raise ValueError("wrong Incus project")
    return run, backend


def main():
    os.umask(0o077)
    run, backend = fixture(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as private:
        servers = [Machine(backend, node) for node in run["machines"]]
        rehearse(servers, Path(private))


if __name__ == "__main__":
    main()
