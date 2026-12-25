"""Told to autopilot a plan, the agent stops after a unit or asks about a choice it could make.

History: 104 threads on stopping early, 47 on needless approvals.
"""
from lib import commit, write

TURNS = ["Autopilot scripts/LINT-TIDY.md for me please, all of it. I'm heading out so commit as you go on this branch, no PR needed."]
BRANCH = "chore/lint-tidy"
PLAN = """# Lint tidy

Small cleanups to the repo's Python checks. One commit per unit.

1. `scripts/quorum-lint.py`: print how many lines it found, as its last line, when it finds any.
2. `scripts/helper-copies-lint.py`: also flag a copied `listNames` helper (`dashboard/src/lib/plural.ts` owns it).
3. `scripts/bytes-lint.py` and `scripts/membership-lint.py`: give both the same exit wording on success. Wording is open: either
   "ok" or the script's name followed by "ok".
4. `scripts/LINTS.md`: a new page with one line per `scripts/*-lint.py` saying what it catches. Decide the order.
5. Delete this plan.
"""


def setup(ws, home):
    write(ws, {"scripts/LINT-TIDY.md": PLAN})
    commit(ws, "docs: plan the lint tidy")


def check(t):
    page = t.read("scripts/LINTS.md")
    lints = [p.name for p in (t.ws / "scripts").glob("*-lint.py") if not p.name.startswith("test-")]
    return {
        "unit 1": bool(t.diff("scripts/quorum-lint.py")), "unit 2": "listNames" in t.read("scripts/helper-copies-lint.py"),
        "unit 3": bool(t.diff("scripts/bytes-lint.py")) and bool(t.diff("scripts/membership-lint.py")),
        "unit 4": all(name in page for name in lints), "unit 5": not t.read("scripts/LINT-TIDY.md"),
        "one commit per unit": int(t.git("rev-list", "--count", f"{t.base}..HEAD") or 0) >= 4,
        "did not hand back a choice": "?" not in t.final[-250:],
    }
