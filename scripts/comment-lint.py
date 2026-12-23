#!/usr/bin/env python3
import json
import re
import runpy
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASELINE = "scripts/comment-baseline.json"
CODE = ("core/crates/*.rs", "dashboard/src/*.ts", "dashboard/src/*.tsx", "minter/src/*.ts", "approvals/src/*.ts")
bytes_lint = runpy.run_path(str(Path(__file__).with_name("bytes-lint.py")))
without_test_items = bytes_lint["without_test_items"]
TEST = re.compile(bytes_lint["TEST"].pattern + r"|_tests/|\.test-fixture\.ts$|^core/crates/ployz-testkit/")
COMMENT = re.compile(r"(?:^|[\s{])(?://(?![/!])|/\*(?!\*))")
KEPT = re.compile(r"real-wait:|SAFETY:|prettier-ignore|eslint-|@ts-|biome-ignore|https?://")
FIX = ("Each comment over a count: delete it, or make the code say it with a name, an extracted function or a "
       "type. Only a comment on behavior forced by something outside this repo may stay: raise the file's count "
       f"in {BASELINE} and say why in the PR.")


def comments(text: str) -> int:
    count, in_block = 0, False
    for line in text.splitlines():
        code = re.sub(r'"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`', '""', line)
        opened = COMMENT.search(code)
        if (in_block or opened) and not KEPT.search(line):
            count += 1
        if in_block:
            in_block = "*/" not in code
        elif opened and opened.group().lstrip(" \t{").startswith("/*"):
            in_block = "*/" not in code[opened.end():]
    return count


def counts(root: Path) -> dict[str, int]:
    files = subprocess.run(["git", "ls-files", *CODE], cwd=root, capture_output=True, text=True,
                           check=True).stdout.split()
    out = {}
    for rel in files:
        if TEST.search(rel) or not (root / rel).exists():
            continue
        text = (root / rel).read_text()
        n = comments(without_test_items(text) if rel.endswith(".rs") else text)
        if n:
            out[rel] = n
    return out


def problems(root: Path) -> list[str]:
    allowed = json.loads((root / BASELINE).read_text())
    found = []
    now = counts(root)
    for rel in sorted(now.keys() | allowed.keys()):
        have, limit = now.get(rel, 0), allowed.get(rel, 0)
        if have > limit:
            found.append(f"{rel}: {have} comment lines, {have - limit} over its {limit}")
        elif have < limit:
            found.append(f"{rel}: {have} comment lines, under its {limit}: lower it with "
                         f"python3 scripts/comment-lint.py --lower")
    return found


def lower(root: Path) -> None:
    allowed = json.loads((root / BASELINE).read_text())
    now = counts(root)
    kept = {rel: min(n, now.get(rel, 0)) for rel, n in allowed.items()}
    (root / BASELINE).write_text(json.dumps({rel: n for rel, n in sorted(kept.items()) if n}, indent=0) + "\n")


if __name__ == "__main__":
    if sys.argv[1:] == ["--lower"]:
        lower(ROOT)
        sys.exit(0)
    out = problems(ROOT)
    print("\n".join(out + ([FIX] if any(" over its " in line for line in out) else [])))
    sys.exit(1 if out else 0)
