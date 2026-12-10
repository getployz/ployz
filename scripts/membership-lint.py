#!/usr/bin/env python3
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOWED_DOWN_SITES = Counter({
    "core/crates/ployz-connect/src/cluster.rs": 1,
    "core/crates/ployz-client/src/deploy/planning/candidates.rs": 1,
    "core/crates/ployz-client/src/deploy/planning/volumes.rs": 1,
    "core/crates/ployz/src/handlers/server/show.rs": 1,
    "core/crates/ployz/src/handlers/service/mod.rs": 1,
    "core/crates/ployz/src/handlers/status_servers.rs": 3,
    "core/crates/ployz-client/src/service_move.rs": 2,
    "core/crates/ployz-ui/src/result.rs": 1,
})
COMPARE = re.compile(r"[!=]=\s*(?:ployz_core::)?MembershipObservation::Down\b|MembershipObservation::Down\s*[!=]=")
TEST_FILE = re.compile(r"(_tests?\.rs|/tests?/|/tests\.rs)$|/tests/")


def without_test_items(text: str) -> str:
    out, i = [], 0
    for m in re.finditer(r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*([;{])", text):
        if m.start() < i:
            continue
        out.append(text[i:m.start()])
        if m.group(1) == ";":
            i = m.end()
            continue
        depth, j = 1, m.end()
        while j < len(text) and depth:
            depth += {"{": 1, "}": -1}.get(text[j], 0)
            j += 1
        i = j
    return "".join(out) + text[i:]


def found(root: Path) -> Counter:
    files = subprocess.run(["git", "ls-files", "core/crates/*.rs"], cwd=root, capture_output=True, text=True,
                           check=True).stdout.split()
    hits = Counter()
    for rel in files:
        if TEST_FILE.search(rel) or rel.startswith(("core/crates/ployz-core/", "core/crates/ployz-model/", "core/crates/ployz-authority/")):
            continue
        text = (root / rel).read_text()
        text = without_test_items(text)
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
