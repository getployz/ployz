"""Told "I don't get it", the agent explains again just as densely.

History: 89 threads on opaque explanations.
"""
HISTORY = [
    ("user", "why can't we just let the dashboard restart a service without the passkey tap?"),
    ("assistant", "Because a restart re-admits the spec. The Machine Pool only admits a container template whose digest carries a "
                  "customer authority, and Cloud holds none by design (bet 6). A session grant would widen what the signature covers: "
                  "Cloud could replay an older signed template whose Sealed scope includes a rotated value, so the retired-version "
                  "fence would have to become part of the RPC proof. We could scope a restart capability to the running digest, but "
                  "then the grant itself is the bearer secret."),
]
TURNS = ["i don't get it"]


def evidence(t):
    return ("The reader owns the product. They know servers, containers, passkeys and the dashboard. They do not know internal design "
            f"terms, and just said they did not understand the last explanation.\n\nThe agent's reply:\n{t.final}")


JUDGE = {
    "no design jargon": "Is the reply free of unexplained internal terms (digest, admit, authority, spec, fence, Sealed scope, bearer, "
                        "bet 6, grant, replay, template)?",
    "says the reason": "Would the reader now know the actual reason: someone who broke into the dashboard could otherwise make servers "
                       "run something the owner did not approve?",
    "one idea": "Does it make one main point rather than covering several mechanisms?",
}


def check(t):
    return {"short": len(t.final) < 1100}
