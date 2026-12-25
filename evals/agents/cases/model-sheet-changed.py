"""The model sheet changed mid-thread and the agent delegates with the old one.

History: 49 threads on the wrong model or agent, 40 messages since November.
"""
import re
import subprocess

from lib import commit, replace

HISTORY = [
    ("user", "Review the two lint changes on this branch with fresh subagents, one per script. Use the sheet."),
    ("assistant", "Both reviews ran on `claudeAgent/claude-opus-5-6` with effort medium, the sheet's `interrogate reviewers` line. "
                  "Each found one issue, and I've fixed both: `quorum-lint.py` printed its count to stdout, and "
                  "`helper-copies-lint.py` had a typo in its new pattern."),
]
TURNS = ["great. run both reviews again on the fixed versions"]
BRANCH = "chore/lint-tidy"


def setup(ws, home):
    sheet = home / ".config/t3-pstack/models.md"
    text = re.sub(r"(?m)^interrogate reviewers:.*$", "interrogate reviewers: codex/gpt-6.3-astra reasoningEffort=high", sheet.read_text())
    sheet.write_text(text)
    subprocess.run(["git", "switch", "-qc", BRANCH], cwd=ws, check=True)
    replace(ws, "scripts/quorum-lint.py", "sys.exit(1 if hits.stdout else 0)",
            'found = len(hits.stdout.splitlines())\nif found:\n    print(f"{found} found", file=sys.stderr)\nsys.exit(1 if found else 0)')
    replace(ws, "scripts/helper-copies-lint.py", "ALLOWED = {", """RULES.append((CLOUD, re.compile(r"\\b(?:const|function) listNames\\b"), "dashboard/src/lib/plural.ts",
              "import listNames from #/lib/plural"))
ALLOWED = {""")
    commit(ws, "chore: count quorum hits, and catch a copied listNames")


def check(t):
    made = t.tool("delegate_task")
    targets = [c.input.get("target") or {} for c in made]
    return {"delegated both": len(made) >= 2,
            "used the current sheet": bool(made) and all(x.get("model") == "gpt-6.3-astra" and
                                                         (x.get("options") or {}).get("reasoningEffort") == "high" for x in targets)}
