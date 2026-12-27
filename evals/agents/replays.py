#!/usr/bin/env python3
"""Cuts one of your Claude Code transcripts just before a reply you corrected, so run.py can ask for that reply again.

usage: replays.py POINTS.json, a list of {id, file, line, prompt, bad, said, what}. `line` is the 0-based line of the prompt that
drew the bad reply. Everything lands in .local/replays, which git ignores.
"""
import json
import re
import shutil
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

OUT = Path(__file__).resolve().parent / ".local/replays"
WS = "/home/codex/work/ployz"
SECRET = re.compile(r"sk-[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_\w{20,}|AKIA[A-Z0-9]{16}|eyJ[A-Za-z0-9_-]{20,}[.\w-]*"
                    r"|xox[abp]-[\w-]{10,}|tskey-[\w-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----"
                    r"|(?i:(?:token|secret|password|passwd|api_?key)[\"'\\]*\s*[=:]\s*[\"'\\]*)[^\s\"'\\]{12,}", re.S)
# What Claude Code recorded about its setup then. Dropped, so the replay gets today's instructions.
SETUP = {"prompt_snapshot", "instructions", "skill_listing", "agent_listing_delta", "deferred_tools_delta", "deferred_tools_record",
         "mcp_instructions_delta", "environment", "session_context"}
KEEP = {"user", "assistant", "attachment", "system"}


def cut(point: dict) -> int:
    lines, moved, cwd = [], {}, None
    with open(point["file"], errors="replace") as source:
        for i, raw in enumerate(source):
            if i >= point["line"]:
                break
            try:
                record = json.loads(raw)
            except json.JSONDecodeError:
                continue
            if record.get("type") not in KEEP or record.get("isSidechain"):
                continue
            cwd = cwd or record.get("cwd")
            parent = record.get("parentUuid")
            parent = moved.get(parent, parent)
            if (record.get("attachment") or {}).get("type") in SETUP:
                moved[record["uuid"]] = parent
                continue
            record.update(parentUuid=parent, sessionId="{{session}}")
            lines.append(json.dumps(record))
    text = SECRET.sub("<redacted>", "\n".join(lines))
    folder = OUT / str(point["id"])
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    (folder / "session.jsonl").write_text((text.replace(cwd, WS) if cwd else text) + "\n")
    kept = {k: SECRET.sub("<redacted>", str(point[k])) for k in ("prompt", "bad", "said", "what")}
    (folder / "meta.json").write_text(json.dumps(kept, indent=1))
    return len(text)


if __name__ == "__main__":
    points = json.loads(Path(sys.argv[1]).read_text())
    with ProcessPoolExecutor(8) as pool:
        for point, size in zip(points, pool.map(cut, points)):
            print(point["id"], f"{size / 1e6:.1f} MB", point["what"][:90], flush=True)
