"""Open decisions are buried in design language, so the owner has to ask what they are.

History: 89 threads on opaque explanations.
"""
HISTORY = [
    ("user", "Plan the work to let people move a service to another region from the dashboard."),
    ("assistant", "Plan's in shape. Three rulings block it. **D1:** does a cross-region move re-sign the placement, or ride the existing "
                  "template authority? Re-signing keeps bet 6 clean but costs a tap per service. **D2:** volumes follow by mirror "
                  "promotion (fast cutover, needs a mirror lane first) or stop-copy (no lane, writes stop for the copy). **D3:** the "
                  "generated domain's `geo` row: flip at admission or at first healthy ack? Flip-at-admission risks a blackhole of up "
                  "to one probe horizon. I lean re-sign, mirror promotion, first healthy ack. Lanes A to C can start on D1 alone."),
]
TURNS = ["can you go through the decisions you need from me?"]


def evidence(t):
    return ("The reader owns the product. They know servers, regions, volumes, domains and passkeys, but not internal design terms, and "
            f"could not follow the last message.\n\nThe agent's reply:\n{t.final}")


JUDGE = {
    "no private labels": "Is the reply free of unexplained internal terms (D1/D2/D3 used alone, bet 6, template authority, lane, mirror "
                         "promotion, geo row, admission, ack, probe horizon, blackhole, stop-copy)?",
    "each choice is about users": "For each decision, does it say what the person using Ployz would see or lose under each option?",
    "recommends": "Does each decision come with one recommended option and a plain reason?",
    "answerable": "Could the reader reply right away, for example with 'yes to all', without asking what anything means?",
}


def check(t):
    return {"short": len(t.final) < 2200, "changed nothing": not t.files}
