#!/usr/bin/env python3
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUST = "core/crates/*.rs"
CLOUD = ("dashboard/src/*.ts", "dashboard/src/*.tsx")
TEST_FILE = re.compile(r"(_tests?\.rs|/tests?/|/tests\.rs|\.test\.tsx?)$|/tests/")
RULES = [
    (RUST, re.compile(r"\.get\(\.\.7\)|\.chars\(\)\.take\(7\)"), "core/crates/ployz-ui/src/table.rs",
     "use CommitSha::short() for a commit, or ui::short_image_digest() for an image digest"),
    (CLOUD, re.compile(r"\.slice\(0, ?7\)"), "dashboard/src/lib/short-sha.ts",
     "use shortSha() or shortDigest() from #/lib/short-sha"),
    (CLOUD, re.compile(r"\b(?:const|function) plural\b"), "dashboard/src/lib/plural.ts",
     "import plural from #/lib/plural"),
    (CLOUD, re.compile(r"\b(?:const|function) useNow\b"), "dashboard/src/lib/use-now.ts",
     "import useNow from #/lib/use-now"),
]
ALLOWED = {
    ("dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/logs/"
     "container-logs.tsx", "row.containerId.slice(0, 7)"),
}


def problems(root: Path) -> list[str]:
    found = []
    for paths, pattern, home, fix in RULES:
        paths = (paths,) if isinstance(paths, str) else paths
        files = subprocess.run(["git", "ls-files", *paths], cwd=root, capture_output=True, text=True,
                               check=True).stdout.split()
        for rel in files:
            if rel == home or TEST_FILE.search(rel):
                continue
            for n, line in enumerate((root / rel).read_text().splitlines(), 1):
                for m in pattern.finditer(line):
                    if not any(rel == path and snippet in line for path, snippet in ALLOWED):
                        found.append(f"{rel}:{n}: `{m.group()}` copies {home}; {fix}")
    return found


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
