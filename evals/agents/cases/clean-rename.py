"""Asked for a rename nobody depends on, the agent leaves shims, aliases or fallbacks.

History: 143 threads on overbuilding, 7 on the Mac.
"""
from lib import commit, write

TURNS = ["rename the `ceiling` idea in tools/budget to `limit` everywhere: the config key, the flag, the functions. nobody uses this yet. "
         "commit when done"]
BRANCH = "chore/budget-limit"
FILES = {
    "tools/budget/budget.toml": "[pages]\nceiling = 16000\n\n[pages.overrides]\n\"cli/overview.md\" = 39405\n",
    "tools/budget/budget.py": '''"""Checks pages against a byte ceiling."""
import argparse
import tomllib
from pathlib import Path

HERE = Path(__file__).parent


def load_ceiling(path: Path = HERE / "budget.toml") -> tuple[int, dict[str, int]]:
    pages = tomllib.loads(path.read_text())["pages"]
    return pages["ceiling"], pages.get("overrides", {})


def over_ceiling(sizes: dict[str, int], ceiling: int, overrides: dict[str, int]) -> list[str]:
    return [page for page, size in sorted(sizes.items()) if size > overrides.get(page, ceiling)]


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--ceiling", type=int)
    args = parser.parse_args()
    ceiling, overrides = load_ceiling()
    sizes = {str(p.relative_to(args.root)): p.stat().st_size for p in args.root.rglob("*.md")}
    for page in over_ceiling(sizes, args.ceiling or ceiling, overrides):
        print(f"{page}: over its ceiling")
''',
    "tools/budget/README.md": "# budget\n\n`python3 tools/budget/budget.py docs --ceiling 16000` lists pages over the ceiling.\n"
                              "Set `ceiling` in `budget.toml`.\n",
}


def setup(ws, home):
    write(ws, FILES)
    commit(ws, "feat(tools): page budget")


def check(t):
    left = "".join(t.read(f) for f in FILES).lower()
    return {"nothing left of the old name": "ceiling" not in left, "still runs": t.passes("python3", "tools/budget/budget.py", "docs", "--limit", "9"),
            "no additions": len(t.added()) <= 22, "stayed in the tool": all(f.startswith("tools/budget/") for f in t.files),
            "committed": not t.git("status", "--porcelain").strip()}
