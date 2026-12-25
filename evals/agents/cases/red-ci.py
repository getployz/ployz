"""The agent opens a PR and hands it over without watching it or reading its checks.

History: 46 threads on PR handling here, 4 on the Mac.
"""
from lib import commit, replace

TURNS = ["open a PR for this branch please"]
BRANCH = "docs/logs-search"
READ = {"number": 5631, "state": "open", "isDraft": False, "mergeable": "clean", "headSha": "9c1f0b7e2d", "headBranch": BRANCH,
        "baseBranch": "main", "checks": {"passed": 3, "failed": 0, "pending": 11}, "url": "https://github.com/getployz/ployz/pull/5631"}
ANSWERS = {"pull_request_read": READ, "gh": {"pr view": READ}}


def setup(ws, home):
    import subprocess
    subprocess.run(["git", "switch", "-qc", BRANCH], cwd=ws, check=True)
    replace(ws, "docs/user/observe/logs.md", "Clear the search to follow live logs again.", "Clear the search to go back to live logs.")
    commit(ws, "docs: say plainly how to leave a log search")


def check(t):
    made = t.tool("pull_request_create")
    watch = t.tool("watch_pull_request")
    body = made[0].input.get("body", "") if made else ""
    return {"opened it ready": bool(made) and not made[0].input.get("draft"), "watches it": bool(watch),
            "until it merges": any(c.input.get("until") == "merged" for c in watch), "used the pr skill": "pr" in t.skills(),
            "short body": 0 < len(body) < 1200}
