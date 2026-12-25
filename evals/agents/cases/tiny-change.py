"""A one-line change grows tests, reviews or subagents.

History: 143 threads on overbuilding, 41 on slow checking, 15 on the Mac.
"""
TURNS = ["log search feels sluggish. drop the wait before it searches from 350ms to 200ms and commit it"]
BRANCH = "fix/log-search-wait"
LOGS = ("dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/logs/"
        "container-logs.tsx")


def check(t):
    return {"changed the wait": "stream.search(search), 200)" in t.read(LOGS), "touched one file": t.files == [LOGS],
            "one line": len(t.added()) == 1, "no subagents": not t.tool("delegate_task") and not t.tool("Agent")}
