#!/usr/bin/env python3
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOWED = Counter({
    "core/crates/ployz-core/src/framing.rs": 1,
    "core/crates/ployz-core/src/stream.rs": 1,
    "core/crates/ployz-model/src/bytes.rs": 2,
    "core/crates/ployz-model/src/labels.rs": 1,
    "core/crates/ployzd-core/src/network/linux/wireguard.rs": 5,
    "core/crates/ployzd-volplugin/src/volume_send/begin.rs": 1,
    "dashboard/src/modules/config-store/store-configs.ts": 1,
})
RUST = re.compile(r"\{[^{}\"]*\}[- ](?:bytes?|B)\b")
TS = re.compile(r"\$\{[^}]*\}[- ]?(?:bytes?|B)\b")
TEST = re.compile(r"(_tests?\.rs|/tests?/|/tests\.rs|\.test\.tsx?|\.verify-fixture\.ts)$|/tests/|/evals/")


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
    files = subprocess.run(["git", "ls-files", "core/crates/*.rs", "dashboard/src/*.ts", "dashboard/src/*.tsx"],
                           cwd=root, capture_output=True, text=True, check=True).stdout.split()
    hits = Counter()
    for rel in files:
        if TEST.search(rel) or rel.startswith(("core/crates/ployz-testkit/", "core/crates/ployz-verify/")):
            continue
        text = (root / rel).read_text()
        if rel.endswith(".rs"):
            text = without_test_items(text)
        lines = [line for line in text.splitlines() if not line.lstrip().startswith(("//", "*", "/*"))]
        hits[rel] += sum(len((RUST if rel.endswith(".rs") else TS).findall(line)) for line in lines)
    return +hits


def problems(root: Path, allowed: Counter = ALLOWED) -> list[str]:
    return [f"{rel}: {n} byte count(s) printed as raw bytes, {allowed[rel]} allowed. "
            "Say sizes with ployz_core::Bytes (Rust) or bytesText (dashboard); --json keeps the exact number."
            for rel, n in sorted(found(root).items()) if n > allowed[rel]]


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
