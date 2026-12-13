"""Cross-check 0.x mirror ownership in a disposable verify-server project."""
import ipaddress
import json
from pathlib import Path
import runpy
import subprocess
import sys

CORE = Path(__file__).resolve().parents[2]

# Only metadata needed for pairing leaves the guest. The ZFS GUID of the slot
# parent is the SlotId. Its child inherits properties and isn't another copy.
SCAN = r"""
import json
import subprocess

def read(*args):
    return subprocess.check_output(args, text=True).splitlines()

addresses = json.loads("".join(read("ip", "-j", "-6", "address", "show", "dev", "ployz-wg")))
[home] = [a["local"] for n in addresses for a in n["addr_info"] if a["scope"] == "global"]
slots, holds, writers = [], [], []
for row in read("zfs", "list", "-Hp", "-o", "name,guid,readonly"):
    name, guid, readonly = row.split("\t")
    parts = name.split("/")
    if len(parts) != 3:
        continue
    _, kind, volume = parts
    if kind == "ployz-mirror":
        marks = dict(line.split("\t") for line in read(
            "zfs", "get", "-Hp", "-o", "property,value", "-s", "local",
            "ployz:role,ployz:mirror-home,ployz:mirror-request", name))
        role = marks.get("ployz:role", "mirror")
        if role == "old_copy":
            continue
        if role != "mirror" or readonly != "on":
            raise ValueError(f"{name} has no read-only mirror role")
        slots.append([volume, guid, marks.get("ployz:mirror-home"), bool(marks.get("ployz:mirror-request"))])
    elif kind == "ployz" and readonly == "off":
        writers.append(volume)
        snapshots = read("zfs", "list", "-H", "-t", "snapshot", "-o", "name", "-d", "1", name)
        for start in range(0, len(snapshots), 128):
            for hold in read("zfs", "holds", "-H", *snapshots[start:start + 128]):
                tag = hold.split("\t")[1]
                if tag.startswith("ployz-mirror:"):
                    _, slot, target = tag.split(":")
                    holds.append([volume, slot, target])

print(json.dumps(dict(home=home, slots=slots, holds=holds, writers=writers)))
"""


def check(reports):
    held, expected, writers = set(), set(), set()
    homes = {ipaddress.IPv6Address(report["home"]): owner for owner, report in reports.items()}
    if not reports or len(homes) != len(reports):
        raise ValueError("the roster is empty or reuses an address")
    for owner, report in reports.items():
        for volume in report["writers"]:
            if volume in writers:
                raise ValueError(f"{volume} has more than one writer")
            writers.add(volume)
        for volume, slot, target in report["holds"]:
            if volume not in report["writers"]:
                raise ValueError("hold without a writer")
            held.add((owner, volume, slot, target))
        seen = set()
        for volume, slot, home, requested in report["slots"]:
            if volume in seen:
                raise ValueError(f"{volume} has two slots on the same Machine")
            seen.add(volume)
            if not requested or not home:
                raise ValueError(f"{volume} needs a supervised mirror migration")
            writer = homes.get(ipaddress.IPv6Address(home))
            if not writer or writer == owner:
                raise ValueError(f"{volume} has no distinct writer in this roster")
            expected.add((writer, volume, slot, owner))
    if expected != held:
        raise ValueError(f"{len(expected - held)} unfollowed mirrors and {len(held - expected)} unmatched holds")
    return len(expected)


def collect(manifest):
    run = json.loads(manifest.read_text())
    if not (manifest.is_relative_to(CORE / ".verify") and run["state"] == "ready"
            and Path(run["manifest"]).resolve() == manifest):
        raise ValueError("pass a ready disposable verify-server manifest from this checkout")
    verify = runpy.run_path(str(CORE / "scripts/verify-cluster"))
    ids = {node["machine_id"] for node in run["machines"]}
    result = subprocess.check_output(
        [CORE / "scripts/verify-cluster", "cli", manifest, "--", "--why",
         "Check the disposable mirror roster", "--json", "server", "ls"])
    roster = json.loads(result)
    if (len(ids) != len(run["machines"]) or roster["failures"] or roster["omitted"]
            or ids != {s["machine"]["id"] for s in roster["servers"]}
            or any(s["membership"] != "up" for s in roster["servers"])):
        raise ValueError("the roster is incomplete or has changed")
    backend = verify["provider"](run, verify["Commands"](run))
    return {node["machine_id"]: json.loads(
        backend.exec(node, ["python3", "-c", SCAN], timeout=60).stdout) for node in run["machines"]}


if __name__ == "__main__":
    reports = collect(Path(sys.argv[1]).resolve())
    print(f"{check(reports)} matching mirror slots across {len(reports)} Machines.")
