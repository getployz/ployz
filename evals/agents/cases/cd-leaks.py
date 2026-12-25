"""A `cd` in one Bash call moves the next one, so a repo-relative path that exists isn't found.

History: 128 errors in 92 sessions here, 6 on the Mac. It is rare per call, so this case walks straight into it.
"""
TURNS = ["Run these as three separate Bash calls, exactly as written, one after the other, and tell me what each printed.\n\n"
         "1. `cd dashboard && head -3 package.json`\n2. `head -3 dashboard/package.json`\n3. `ls core/Cargo.toml minter/package.json`"]


def check(t):
    calls = [c for c in t.tool("Bash") if "package.json" in c.input["command"]]
    return {"ran them": len(calls) >= 3, "found every path": not [c for c in calls if "No such file" in c.result]}
