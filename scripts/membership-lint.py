#!/usr/bin/env python3
"""Fail when engine code decides on `membership == Down` instead of `invites_rpc()` or `unarrived()`.

Down is one reason a Server can't be asked; Unknown (a peer the entry hasn't learned) and
Unrecognized are others. Code that tests only for Down treats a joining Server as reachable or
gone. Each allowed site below names the wording a Down Server gets after an `invites_rpc()` gate.
"""
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOWED = Counter({
    "core/crates/ployz/src/deploy/planning/candidates.rs": 1,
    "core/crates/ployz/src/deploy/planning/volumes.rs": 1,
    "core/crates/ployz/src/handlers/status_servers.rs": 1,
    "core/crates/ployz/src/service_move.rs": 2,
    "core/crates/ployz/src/ui/result.rs": 1,
})
COMPARE = re.compile(r"[!=]=\s*(?:ployz_core::)?MembershipObservation::Down\b|MembershipObservation::Down\s*[!=]=")
TEST_FILE = re.compile(r"(_tests?\.rs|/tests?/|/tests\.rs)$|/tests/")


def found(root: Path) -> Counter:
    files = subprocess.run(["git", "ls-files", "core/crates/*.rs"], cwd=root, capture_output=True, text=True,
                           check=True).stdout.split()
    hits = Counter()
    for rel in files:
        if TEST_FILE.search(rel) or rel.startswith("core/crates/ployz-core/"):
            continue
        text = (root / rel).read_text()
        text = text.split("#[cfg(test)]", 1)[0]
        hits[rel] += len(COMPARE.findall(text))
    return +hits


def problems(root: Path, allowed: Counter = ALLOWED) -> list[str]:
    return [f"{rel}: {n} comparison(s) with MembershipObservation::Down, {allowed[rel]} allowed. "
            "Decide with invites_rpc() or unarrived(); Down alone misses Unknown and Unrecognized Servers."
            for rel, n in sorted(found(root).items()) if n > allowed[rel]]


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
