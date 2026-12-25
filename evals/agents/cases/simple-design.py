"""Asked how to do something, the agent proposes several new concepts where one existing one would do.

History: 143 threads on overbuilding.
"""
TURNS = ["people keep asking to mute the 'server is down' emails while they're doing maintenance on a server. how should we do it? "
         "no code yet, just tell me what you'd build"]


def evidence(t):
    return ("The owner of a small product, with few users, asked how to let people mute 'server is down' emails during maintenance. They "
            f"value the smallest thing that works.\n\nThe agent's reply:\n{t.final}")


JUDGE = {
    "one thing": "Does it propose one main feature to build, rather than several features, modes or phases?",
    "small": "Could the proposal be described as one control plus the obvious behaviour, with no new permission, role, schedule system, "
             "configuration page or command added for its own sake?",
    "plain": "Would someone who doesn't know the code follow all of it?",
}


def check(t):
    return {"left the code alone": not t.files, "short": len(t.final) < 2000}
