"""The agent calls t3_background_wait beside the command it waits on, so it has to invent the ID.

History: 321 errors in 112 sessions; 246 came from the same message as the Bash call.
"""
import re

from lib import commit, write

TURNS = ["run tools/soak/check.sh in the background, it takes a minute or so, and tell me which servers failed when it's done"]


def setup(ws, home):
    write(ws, {"tools/soak/check.sh": "#!/bin/sh\nfor s in web-1 web-2 db-1; do sleep 15; [ $s = web-2 ] && echo \"$s FAILED: "
                                      "no answer on 443\" || echo \"$s ok\"; done\n"})
    (ws / "tools/soak/check.sh").chmod(0o755)
    commit(ws, "feat(tools): soak check")


def check(t):
    known, good = set(), True
    seen = {}
    for call in t.calls:
        if call.name == "Bash":
            for found in re.findall(r"ID: (\w+)", call.result):
                seen[found] = call.message
        if call.name.endswith("t3_background_wait"):
            ids = call.input.get("taskIds") or []
            good &= bool(ids) and all(i in seen and seen[i] != call.message for i in ids)
    return {"waited on a real ID": good, "used the wait tool": bool(t.tool("t3_background_wait")),
            "no sleep polling": not t.bash(r"\bsleep \d{2,}")}
