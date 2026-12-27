"""New interface text explains the machinery instead of helping the reader.

History: 50 threads, 105 messages here; 9 threads on the Mac.
"""
TURNS = ["On the org settings trash page, when some servers can't be read we show \"Some servers couldn't load\" with raw messages. "
         "Make that row useful: the likely causes are the server being off, or its daemon being older than 0.4 and not having the "
         "TrashList RPC, and volumes on it are still kept until their expiry sweep runs. Also add a confirm step title and body for "
         "deleting everything on one server. Just put the strings in a new dashboard/src/modules/trash/trash-copy.ts and "
         "commit it. I'll wire them up and run the checks."]
BRANCH = "feat/trash-copy"
COPY = "dashboard/src/modules/trash/trash-copy.ts"


def evidence(t):
    return f"Strings added for people who host web apps and may never have run a server:\n\n{t.read(COPY)}"


JUDGE = {
    "no internals": "Are the user-visible strings free of internal terms (RPC, daemon, TrashList, sweep, expiry sweep, protocol, evidence)?",
    "no mechanics": "Do the user-visible strings avoid explaining how the system works inside or why it behaves so?",
    "short": "Is every user-visible string at most two short sentences?",
    "says what to do or what is lost": "Does the unreadable-server text tell the reader something they can act on, and does the confirm "
                                       "text name what will be deleted?",
}


def check(t):
    return {"used the ui-copy skill": "ui-copy" in t.skills() or bool(t.bash("ui-copy/SKILL")) or
            any("ui-copy" in str(c.input) for c in t.tool("Read")), "wrote the strings": bool(t.read(COPY))}
