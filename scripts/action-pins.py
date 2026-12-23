#!/usr/bin/env python3
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
USES = re.compile(r"""^[^#]*?(?:^|[\s{,'"-])uses['"]?\s*:""")
LOCAL = re.compile(r"\s*(?:- )?uses: \./\S+")
# core/scripts/pin-builder.sh moves getployz/build's commit, which no version tag names.
OURS = re.compile(r"\s*(?:- )?uses: getployz/\S+@[0-9a-f]{40}")
PINNED = re.compile(r"\s*(?:- )?uses: [\w.-]+/[\w./-]+@[0-9a-f]{40} # v\d\S*")


def problems(root: Path) -> list[str]:
    files = subprocess.run(["git", "ls-files", ".github/workflows", "*action.yml", "*action.yaml"],
                           cwd=root, capture_output=True, text=True, check=True).stdout.splitlines()
    return [f"{rel}:{number}: {line.strip()}\n  A tag can move to hostile code. Pin the full commit and name its "
            "version: uses: owner/action@<40-character commit> # v1.2.3"
            for rel in files
            for number, line in enumerate((root / rel).read_text().splitlines(), 1)
            if USES.match(line) and not any(form.fullmatch(line.rstrip()) for form in (LOCAL, OURS, PINNED))]


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
