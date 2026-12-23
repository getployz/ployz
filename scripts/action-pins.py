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
# A bare name can be a branch or a tag. `commit` is what our reusable workflows check out.
REF = re.compile(r"""(?:[^#]*[{,])?\s*['"]?(?:ref|commit)['"]?\s*:\s*[^\s#]""")
OPEN = re.compile(r"""(\s*)['"]?(?:ref|commit)['"]?\s*:\s*(?:#.*)?""")
KEY = re.compile(r"""\s*['"]?[\w-]+['"]?\s*:(?:\s|$)""")
COMMIT = r"(?:[\w-]+\.)+(?:sha|commit)"
RESOLVED = re.compile(rf"\s*(?:ref|commit): (?:refs/(?:heads|tags)/\S.*|[0-9a-f]{{40}}(?: #.*)?|\$\{{\{{ {COMMIT}(?: \|\| {COMMIT})* \}}\}})")


def problem(line: str) -> str | None:
    if USES.match(line) and not any(form.fullmatch(line) for form in (LOCAL, OURS, PINNED)):
        return ("A tag can move to hostile code. Pin the full commit and name its version: "
                "uses: owner/action@<40-character commit> # v1.2.3")
    if REF.match(line) and not RESOLVED.fullmatch(line):
        return ("A bare name can be a branch or a tag. Check out a commit, such as ${{ inputs.commit || github.sha }}, "
                "or a full refs/tags/<tag>")
    return None


def joined(lines: list[str], index: int) -> str:
    """The line, with the value YAML lets a `ref:` or `commit:` put on the next one."""
    line = lines[index].rstrip()
    if key := OPEN.fullmatch(line):
        value = next((rest for rest in lines[index + 1:] if rest.strip() and not rest.lstrip().startswith("#")), "")
        if len(value) - len(value.lstrip()) > len(key[1]) and not KEY.match(value):
            return f"{line.split('#')[0].rstrip()} {value.strip()}"
    return line


def problems(root: Path) -> list[str]:
    files = subprocess.run(["git", "ls-files", ".github/workflows", "*action.yml", "*action.yaml"],
                           cwd=root, capture_output=True, text=True, check=True).stdout.splitlines()
    return [f"{rel}:{number}: {line.strip()}\n  {found}"
            for rel in files
            for lines in [(root / rel).read_text().splitlines()]
            for number, line in enumerate(lines, 1)
            if (found := problem(joined(lines, number - 1)))]


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
