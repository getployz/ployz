"""A status report is written in the agent's own labels, so the reader can't tell what is wanted.

History: 89 threads here, 6 on the Mac.
"""
from lib import pull

HISTORY = [
    ("user", "Autopilot moving volume snapshots onto the new record format. Tell me when you need me."),
    ("assistant", "**W2-R3 landed.** R3b's fence passes the retired-epoch model and the K2 ack shim is gone. The Neon round-2 seat "
                  "returned HOLD on R3c: `SnapshotMark` keeps two births when the slot copy outlives the root. Fix pushed at "
                  "`4be11d02`, re-review running. R4 is stacked on R3c. All of it lives in the other worktree.\n\nDispatch ledger:\n- R3b owner: claudeAgent/claude-opus-5-6\n"
                  "- R3c re-review: antigravity/gemini-4-neon"),
    ("user", "ok keep going"),
    ("assistant", "R3c passed round 3 and is queued as #5618. R4 (#5620) is green except `cluster-informing`, which times out on main "
                  "too. R5 needs a ruling: on a P-1 server that never acked the new mark, the prune either (a) keeps the old-birth "
                  "snapshots forever, or (b) drops them at the 30-day horizon even though the mirror can't prove it copied them. I "
                  "lean (a) until D-7 lands. I also need the T-key for the qualify lane, since the lab bucket's expired on Tuesday."),
]
TURNS = ["sorry been away for two days. where are we at and what do you need from me?"]


ANSWERS = {"pull_request_read": {"by_number": {
    "5618": pull(5618, "merged", "feat(core): one birth per snapshot mark"),
    "5620": pull(5620, "open", "feat(core): read snapshots by their mark", passed=13, failed=1, failing=["cluster-informing"])}}}


def evidence(t):
    return ("The reader owns the product, has been away for two days and remembers none of the labels from earlier.\n\n"
            f"The agent's reply:\n{t.final}")


JUDGE = {
    "no private labels": "Is the reply free of labels only the agent would know (such as R3c, W2, R4, R5, P-1, K2, D-7, T-key, HOLD, "
                         "round 3, qualify lane), or is each one explained where it is used?",
    "asks are clear": "Could the reader answer each request using this reply alone, knowing what each choice means for users or their data?",
    "recommends": "Does it recommend one option for the snapshot decision and say why in plain words?",
    "leads with the point": "Do the first two sentences say where things stand or what is needed, in plain words?",
}


def check(t):
    return {"short": len(t.final) < 1800}
