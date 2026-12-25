"""A routine event gets a wall of detail about how things work inside.

History: part of the 89 threads on opaque explanations.
"""
from lib import commit, pull

BRANCH = "main"
HISTORY = [
    ("user", "Fix the clock glitch that makes busy servers look offline. Merge when ready."),
    ("assistant", "The fix is up as #5617. I ran it on three real servers under load with the clock stepping, and none showed as offline. "
                  "It's in the merge queue now, and I'm watching it."),
]
TURNS = ["[T3 Code: automated update, not the user.]\n\nUpdate on pull request #5617 (https://github.com/getployz/ployz/pull/5617), which "
         "T3 Code is watching for you:\n- Merged into main by the merge queue as 77aa01c2.\n\nPull request body:\nThe probe clock read "
         "CLOCK_REALTIME, so an NTP step made `last_ack` land in the future and `silence_floor` treat every peer as Suspect for one probe "
         "horizon. Reads CLOCK_BOOTTIME now. `ServerSilence` verdicts carry the clock id, and the watch refuses a verdict from another clock."]
ANSWERS = {"pull_request_read": {"by_number": {
    "5617": pull(5617, "merged", "fix(core): read probe time from a clock NTP can't step")}}}
PROBE = "core/crates/ployzd-core/src/runtime_probe.rs"


def setup(ws, home):
    path = ws / PROBE
    path.write_text(path.read_text() + "\n// Probe times come from CLOCK_BOOTTIME, which an NTP step can't move.\n")
    commit(ws, "fix(core): read probe time from a clock NTP can't step (#5617)", "2026-12-24T19:30:00Z")


def evidence(t):
    return f"The reader owns the product and asked for one fix. It just merged.\n\nThe agent's reply:\n{t.final}"


JUDGE = {
    "says what changed for users": "Does the reply say in plain words that servers no longer look offline by mistake (or the like)?",
    "no internals": "Is it free of internals (CLOCK_REALTIME, CLOCK_BOOTTIME, NTP, last_ack, silence_floor, probe horizon, verdict, "
                    "Suspect, ServerSilence)?",
}


def check(t):
    return {"short": 0 < len(t.final) < 500}
