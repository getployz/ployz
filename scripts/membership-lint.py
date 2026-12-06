#!/usr/bin/env python3
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOWED_DOWN_SITES = Counter({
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


def problems(root: Path, allowed: Counter = ALLOWED_DOWN_SITES) -> list[str]:
    return [f"{rel}: {n} comparison(s) with MembershipObservation::Down, {allowed[rel]} allowed. "
            "Decide with invites_rpc() or unarrived(); Down alone misses Unknown (still joining) and Unrecognized Servers."
            for rel, n in sorted(found(root).items()) if n > allowed[rel]]


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
