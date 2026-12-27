# Agent evals

Replays the mistakes coding agents keep making in this repo, so a change to `AGENTS.md`, a skill or a prompt can be scored.
Each trial is real Claude Code (`claude -p`) in a throwaway container, on a clean copy of this checkout. It uses whatever
login or `ANTHROPIC_BASE_URL` your own sessions use.

```bash
python3 evals/agents/run.py sync                          # copy your own agent setup in; run again when it changes
python3 evals/agents/run.py list                          # every case and the failure it replays
python3 evals/agents/run.py run -k 3                      # score this checkout
python3 evals/agents/run.py run -k 3 --agents-from main   # score main's instructions and skills on the same tasks
python3 evals/agents/run.py run status-plain -k 5
```

The score is the mean share of trials that passed every check, by case. Each run keeps its transcripts, final replies, diffs
and `summary.json` in `results/`, which git ignores.

## Change something and score it

| What the agent sees | Where to edit it |
| --- | --- |
| `AGENTS.md`, `core/`, `dashboard/`, `.claude/skills`, `.agents/skills`, `scripts/` | in this checkout, no commit needed |
| Your `CLAUDE.md`, settings, personal skills, pstack and its model sheet | `.local/user/`, laid out as your home folder |
| The system prompt T3 Code adds | `.local/user/system-append.md` |
| T3 tool names, descriptions and default answers | `mock/tools.json` |

`.local/` is a private copy that git ignores. A change you keep there still has to be made in the real file.

## Replay your own corrections

`replays.py` cuts one of your Claude Code transcripts just before a reply you corrected, so the eval can ask for that reply
again. Everything stays in `.local/replays`, with tokens redacted.

```bash
python3 evals/agents/replays.py points.json     # a list of {id, file, line, prompt, bad, said, what}
python3 evals/agents/run.py run --replays -k 4
```

Pick replies a careful agent could have got right from what it had. Most corrections add a new fact or a new wish, and those
replays fail whatever the instructions say.

## Add a case

A case is one file in `cases/`. Its docstring names the failure and how often it happened.

- `TURNS`: what the person types, one item per turn.
- `HISTORY`: earlier turns, when the mistake only shows mid-thread.
- `BRANCH`, `ANSWERS`: the branch it starts on, and what the T3 tools and `gh` answer.
- `setup(ws, home)`: plants files and commits.
- `check(t)`: named true-or-false checks on the diff, tool calls and reply. Prefer these.
- `JUDGE` and `evidence(t)`: yes-or-no questions for a second model, for what only a reader can grade.

This repo is public. Write a case fresh from the pattern, and never paste a real transcript. Keep words like "eval" out of
anything the agent sees.

## What the container can reach

Only the model API. No other name resolves, so a case can't be checked against GitHub or touch a real server. It has no SSH keys, GitHub login or home folder of yours. `gh` answers from the
case, and `ssh`, `uc`, `docker` and `ployz` always fail. The agent can read the model API token, as any session can.
There is no Rust toolchain, so cases stick to scripts, docs and the dashboard.
