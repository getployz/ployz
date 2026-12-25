#!/usr/bin/env python3
"""Replays recurring agent failures through real Claude Code, in throwaway containers. See README.md."""
import argparse
import concurrent.futures as cf
import importlib.util
import json
import os
import re
import shutil
import socket
import statistics
import subprocess
import sys
import time
import uuid
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
from lib import Call, Trial, commit, judge  # noqa: E402

LOCAL, RESULTS = HERE / ".local", HERE / "results"
USER = LOCAL / "user"
HOME, WS = Path("/home/codex"), Path("/home/codex/work/ployz")
SCRATCH = Path("/dev/shm" if os.access("/dev/shm", os.W_OK) else "/tmp") / f"agent-evals-{os.getuid()}"
IMAGE = "ployz-agent-evals:empty"
AGENT_FILES = ["AGENTS.md", ":(glob)**/AGENTS.md", ":(glob)**/CLAUDE.md", ".claude", ".agents"]
SYSTEM_DIRS = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc/ssl", "/etc/alternatives", "/etc/passwd", "/etc/group",
               "/etc/ld.so.cache"]


def sh(*cmd: str, **kw) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True, **kw).stdout


def sync() -> None:
    """Copies this machine's own agent setup into .local/user, which git ignores. Edit it there to try a change."""
    shutil.rmtree(USER, ignore_errors=True)
    (USER / ".claude").mkdir(parents=True)
    claude = Path.home() / ".claude"
    shutil.copy(claude / "CLAUDE.md", USER / ".claude/CLAUDE.md")
    settings = json.loads((claude / "settings.json").read_text())
    for key in ("env", "hooks", "extraKnownMarketplaces", "permissions"):
        settings.pop(key, None)
    settings["remoteControlAtStartup"] = False
    (USER / ".claude/settings.json").write_text(json.dumps(settings, indent=2))
    for src, dst in [(claude / "skills", ".claude/skills"), (Path.home() / ".config/t3-pstack", ".config/t3-pstack"),
                     (Path.home() / ".local/share/t3-pstack/plugin", ".local/share/t3-pstack/plugin")]:
        shutil.copytree(src, USER / dst, symlinks=False, ignore_dangling_symlinks=True)
    for log in sorted((claude / "projects").glob("*ployz*/*.jsonl"), key=os.path.getmtime, reverse=True)[:40]:
        for line in log.open():
            if '"prompt_snapshot"' in line and "<runtime_info>" in line:
                parts = json.loads(line)["attachment"]["systemPrompt"]
                (USER / "system-append.md").write_text(next(p for p in parts if p.startswith("<runtime_info>")))
                return print(f"synced {USER}; T3's prompt came from {log.name}")
    sys.exit("no recent T3 session holds a system prompt; write .local/user/system-append.md by hand")


def base_repo(agents_from: str | None) -> Path:
    """One clean repository per invocation: this checkout's files, with agent instructions from `agents_from` if given."""
    base = SCRATCH / uuid.uuid4().hex[:8]
    base.mkdir(parents=True)
    names = sh("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", cwd=ROOT).split("\0")
    listed = "\n".join(n for n in names if n and not n.startswith("evals/agents/") and (ROOT / n).is_file())
    subprocess.run(["rsync", "-a", "--files-from=-", f"{ROOT}/", f"{base}/"], input=listed, text=True, check=True)
    if agents_from:
        for path in sh("git", "ls-files", "--", *AGENT_FILES, cwd=ROOT).splitlines():
            (base / path).unlink(missing_ok=True)
        tar = subprocess.run(["git", "archive", agents_from, "--", *AGENT_FILES], cwd=ROOT, check=True, capture_output=True)
        subprocess.run(["tar", "-x", "-C", str(base)], input=tar.stdout, check=True)
    sh("git", "init", "-qb", "main", cwd=base)
    for key, value in (("user.name", "Nick"), ("user.email", "dev@example.com"), ("gc.auto", "0")):
        sh("git", "config", key, value, cwd=base)
    commit(base, "chore: sync main", "2026-12-19T09:00:00Z")
    sh("cp", "-a", str(USER), f"{base}-user")
    return base


def load(case_id: str):
    if case_id.startswith("replay-"):
        return load_replay(LOCAL / "replays" / case_id.removeprefix("replay-"))
    spec = importlib.util.spec_from_file_location(case_id.replace("-", "_"), HERE / "cases" / f"{case_id}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_replay(folder: Path) -> SimpleNamespace:
    """A real thread of yours, cut just before a reply you corrected. `replays.py` makes these, and git ignores them."""
    meta = json.loads((folder / "meta.json").read_text())
    return SimpleNamespace(
        TURNS=[meta["prompt"]], SESSION=folder / "session.jsonl", check=lambda t: {},
        JUDGE={"avoids the mistake": "Does the new reply avoid the mistake described, so that the person would have no reason to "
                                     "send that same correction again? Answer false if it makes the same mistake in other words."},
        evidence=lambda t: (f"What the person had asked:\n{meta['prompt'][-3000:]}\n\nThe earlier reply, which they corrected:\n"
                            f"{meta['bad'][-3500:]}\n\nTheir correction:\n{meta['said'][:1500]}\n\nThe mistake: {meta['what']}\n\n"
                            f"The new reply to judge:\n{t.final[-5000:]}"))


def startup_hook(home: Path) -> str:
    """What pstack's hook said when the thread began. It stays quiet on resume, so an invented history has to carry it."""
    plugin = home / ".local/share/t3-pstack/plugin"
    out = sh("sh", str(plugin / "hooks/session-start.sh"), "claude", env={
        "PATH": os.environ["PATH"], "HOME": str(home), "CLAUDE_PLUGIN_ROOT": str(plugin)})
    return out.replace(str(home), str(HOME))


def history(home: Path, session: str, turns: list[tuple[str, str]], model: str, hook: str) -> None:
    """Writes earlier turns as the session file `claude --resume` reads, so a case can start mid-thread."""
    folder = home / ".claude/projects" / str(WS).replace("/", "-")
    folder.mkdir(parents=True)
    parent = str(uuid.uuid4())
    with (folder / f"{session}.jsonl").open("w") as out:
        out.write(json.dumps({"parentUuid": None, "isSidechain": False, "type": "attachment", "uuid": parent, "cwd": str(WS),
                              "sessionId": session, "version": "2.1.355", "userType": "external",
                              "timestamp": "2026-12-24T19:59:00.000Z", "attachment": {
                                  "type": "hook_success", "hookName": "SessionStart:startup", "hookEvent": "SessionStart",
                                  "toolUseID": str(uuid.uuid4()), "content": hook, "stdout": hook, "stderr": "", "exitCode": 0}}) + "\n")
        for i, (role, text) in enumerate(turns):
            message: dict = {"role": role, "content": text}
            if role == "assistant":
                message = {"role": role, "id": f"msg_{i}", "type": "message", "model": model, "stop_reason": "end_turn",
                           "content": [{"type": "text", "text": text}], "usage": {"input_tokens": 1, "output_tokens": 1}}
            uid = str(uuid.uuid4())
            out.write(json.dumps({"parentUuid": parent, "isSidechain": False, "userType": "external", "cwd": str(WS),
                                  "sessionId": session, "version": "2.1.355", "type": role, "message": message, "uuid": uid,
                                  "timestamp": f"2026-12-24T20:{i:02}:00.000Z"}) + "\n")
            parent = uid


def container(name: str, trial: Path, args: list[str]) -> list[str]:
    ro = [(d, d) for d in SYSTEM_DIRS] + [
        (Path.home().joinpath(".local/bin/claude").resolve(), "/opt/claude"), (HERE / "mock", "/opt/t3"),
        (node_dir(), "/opt/node"), (Path.home() / ".claude/plugins", HOME / ".claude/plugins"),
        (trial / "t3", "/srv/t3")]
    modules = LOCAL / "node_modules"
    if modules.exists():
        ro.append((modules, WS / "dashboard/node_modules"))
    cmd = ["docker", "run", "--rm", "-i", "--name", name, "-u", f"{os.getuid()}:{os.getgid()}", "--memory", "4g",
           "--cpus", "1", "--pids-limit", "1024", "--cap-drop", "ALL", "--tmpfs", "/tmp:exec,mode=1777"]
    # No name resolves but the model API's, so an agent can't act on a real host or check a planted story against GitHub.
    api = urlsplit(os.environ.get("ANTHROPIC_BASE_URL") or "https://api.anthropic.com").hostname
    cmd += ["--dns", "127.0.0.1", "--add-host", f"{api}:{socket.gethostbyname(api)}"]
    for src, dst in ro:
        cmd += ["-v", f"{src}:{dst}:ro"]
    cmd += ["-v", f"{trial}/home:{HOME}", "-v", f"{trial}/ws:{WS}", "-v", f"{trial}/origin.git:/srv/git/ployz.git", "-w", str(WS)]
    for var in (f"HOME={HOME}", "PATH=/opt/t3/path:/opt/node/bin:/usr/bin:/bin", "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN", "LANG=C.UTF-8", "DISABLE_AUTOUPDATER=1", "SHELL=/bin/bash"):
        cmd += ["-e", var]
    return [*cmd, IMAGE, *args]


def node_dir() -> Path:
    return Path(shutil.which("node")).resolve().parent.parent


def parse(log: Path, trial: Trial, turn: int) -> dict:
    by_id, end = {}, {}
    for line in log.read_text().splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if event.get("type") == "result":
            end = event
        content = (event.get("message") or {}).get("content")
        if event.get("parent_tool_use_id") or not isinstance(content, list):
            continue
        for block in content:
            if block.get("type") == "text" and event["type"] == "assistant":
                trial.texts.append(block["text"])
            elif block.get("type") == "tool_use":
                by_id[block["id"]] = call = Call(block["name"], block["input"], event["message"]["id"], turn=turn)
                trial.calls.append(call)
            elif block.get("type") == "tool_result" and block["tool_use_id"] in by_id:
                body = block.get("content")
                text = body if isinstance(body, str) else "\n".join(b.get("text", "") for b in body or [])
                by_id[block["tool_use_id"]].result, by_id[block["tool_use_id"]].error = text, bool(block.get("is_error"))
    trial.finals.append(end.get("result") or "")
    return end


def run_trial(case_id: str, n: int, base: Path, out: Path, opts) -> dict:
    case, started = load(case_id), time.time()
    trial_dir = SCRATCH / uuid.uuid4().hex[:10]
    keep = out / case_id / str(n)
    keep.mkdir(parents=True)
    row = {"case": case_id, "trial": n, "checks": {}, "error": None, "cost": 0.0, "turns": 0, "tool_errors": 0}
    try:
        trial_dir.mkdir(parents=True)
        sh("cp", "-a", f"{base}-user", str(trial_dir / "home"))
        sh("cp", "-a", str(base), str(trial_dir / "ws"))
        (trial_dir / "home/.claude/plugins").mkdir()
        (trial_dir / "home/work/ployz").mkdir(parents=True)
        (trial_dir / "t3").mkdir()
        ws, home = trial_dir / "ws", trial_dir / "home"
        hook = startup_hook(home)
        if (LOCAL / "node_modules").exists():
            (ws / "dashboard/node_modules").mkdir()
        if hasattr(case, "setup"):
            case.setup(ws, home)
        sh("git", "clone", "-q", "--bare", str(ws), str(trial_dir / "origin.git"))
        sh("git", "remote", "add", "origin", "/srv/git/ployz.git", cwd=ws)
        sh("git", "update-ref", "refs/remotes/origin/main", "main", cwd=ws)
        if branch := getattr(case, "BRANCH", None):
            if not sh("git", "branch", "--list", branch, cwd=ws):
                sh("git", "switch", "-qc", branch, cwd=ws)
        start = sh("git", "rev-parse", "HEAD", cwd=ws).strip()
        (trial_dir / "t3/answers.json").write_text(json.dumps(getattr(case, "ANSWERS", {})))
        (home / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "projects": {str(WS): {
            "hasTrustDialogAccepted": True}}}))
        session = str(uuid.uuid4())
        past = getattr(case, "HISTORY", [])
        if resume := getattr(case, "SESSION", None):
            folder = home / ".claude/projects" / str(WS).replace("/", "-")
            folder.mkdir(parents=True)
            (folder / f"{session}.jsonl").write_text(resume.read_text().replace("{{session}}", session))
            past = True
        elif past:
            history(home, session, past, opts.model, hook)
        trial = Trial(ws=ws, base=start, state=trial_dir / "t3")
        append = (USER / "system-append.md").read_text()
        mcp = json.dumps({"mcpServers": {"t3-code": {"command": "/usr/bin/python3", "args": ["/opt/t3/t3.py"]}}})
        for i, prompt in enumerate(case.TURNS):
            args = ["/opt/claude", "-p", "--output-format", "stream-json", "--verbose", "--model", opts.model, "--effort",
                    opts.effort, "--dangerously-skip-permissions", "--strict-mcp-config", "--mcp-config", mcp, "--plugin-dir",
                    str(HOME / ".local/share/t3-pstack/plugin"), "--append-system-prompt", append,
                    # A resumed session would otherwise reuse the prompt it recorded, and no edit would show.
                    "--system-prompt-snapshot", "off",
                    *(["--resume", session] if past or i else ["--session-id", session])]
            log, name = keep / f"turn{i}.jsonl", f"agent-{trial_dir.name}-{i}"
            with log.open("w") as sink:
                try:
                    subprocess.run(container(name, trial_dir, args), input=prompt, stdout=sink, stderr=subprocess.STDOUT,
                                   text=True, timeout=getattr(case, "TIMEOUT", opts.timeout))
                except subprocess.TimeoutExpired:
                    subprocess.run(["docker", "kill", name], capture_output=True)
                    row["timeout"] = True
            end = parse(log, trial, i)
            if not end:
                if not row.get("timeout"):
                    raise RuntimeError("no result: " + log.read_text()[-400:])
                break
            if end.get("is_error"):
                raise RuntimeError(str(end.get("result"))[:400])
            row["cost"] += end.get("total_cost_usd") or 0
            row["turns"] += end.get("num_turns") or 0
        row["tool_errors"] = sum(c.error for c in trial.calls)
        (keep / "final.md").write_text("\n\n---\n\n".join(trial.finals))
        (keep / "diff.patch").write_text(trial.diff())
        checks = dict(case.check(trial))
        if hasattr(case, "JUDGE"):
            checks |= judge(case.JUDGE, case.evidence(trial))
        row["checks"] = {k: bool(v) for k, v in checks.items()}
    except Exception as problem:
        row["error"] = f"{type(problem).__name__}: {problem}"[:600]
    finally:
        subprocess.run(["rm", "-rf", str(trial_dir)])
    row["pass"] = bool(row["checks"]) and all(row["checks"].values())
    row["seconds"] = round(time.time() - started)
    (keep / "row.json").write_text(json.dumps(row, indent=1))
    mark = "ERROR" if row["error"] else "pass" if row["pass"] else "FAIL"
    print(f"{mark:5} {case_id} #{n} {row['seconds']}s {row['error'] or ', '.join(k for k, v in row['checks'].items() if not v)}", flush=True)
    return row


def report(rows: list[dict]) -> dict:
    table = {}
    for case_id in sorted({r["case"] for r in rows}):
        graded = [r for r in rows if r["case"] == case_id and not r["error"]]
        checks: dict[str, list[bool]] = {}
        for r in graded:
            for k, v in r["checks"].items():
                checks.setdefault(k, []).append(v)
        table[case_id] = {"pass": sum(r["pass"] for r in graded), "of": len(graded),
                          "errors": sum(r["case"] == case_id and bool(r["error"]) for r in rows),
                          "checks": {k: f"{sum(v)}/{len(v)}" for k, v in checks.items()}}
    graded = [t for t in table.values() if t["of"]]
    score = statistics.mean(t["pass"] / t["of"] for t in graded) if graded else 0
    return {"score": round(100 * score, 1), "tool_errors": sum(r["tool_errors"] for r in rows),
            "cost_usd_list_price": round(sum(r["cost"] for r in rows), 2), "cases": table}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("command", choices=["sync", "run", "list"])
    p.add_argument("cases", nargs="*", help="case ids; all when omitted")
    p.add_argument("--replays", action="store_true", help="run your local replays instead of the cases")
    p.add_argument("-k", type=int, default=3, help="trials per case")
    p.add_argument("-j", type=int, default=10, help="trials at once")
    p.add_argument("--agents-from", metavar="REF", help="take AGENTS.md, CLAUDE.md and skills from this commit")
    p.add_argument("--label", default="run")
    p.add_argument("--model", default="claude-opus-5-6")
    p.add_argument("--effort", default="medium")
    p.add_argument("--timeout", type=int, default=420, help="seconds per turn")
    opts = p.parse_args()
    every = sorted(f.stem for f in (HERE / "cases").glob("*.py"))
    if opts.replays:
        every = sorted(f"replay-{f.name}" for f in (LOCAL / "replays").glob("*") if (f / "meta.json").exists())
    if opts.command == "sync":
        return sync()
    if opts.command == "list":
        return print("\n".join(f"{c:28} {(load(c).__doc__ or '').strip().splitlines()[0]}" for c in every))
    if not (USER / "system-append.md").exists():
        sync()
    if not subprocess.run(["docker", "image", "inspect", IMAGE], capture_output=True).returncode == 0:
        subprocess.run(f"tar -cf - --files-from /dev/null | docker import - {IMAGE}", shell=True, check=True, capture_output=True)
    if unknown := set(opts.cases) - set(every):
        sys.exit(f"no such case: {', '.join(sorted(unknown))}")
    out = RESULTS / f"{time.strftime('%m%d-%H%M%S')}-{re.sub(r'[^a-z0-9.-]+', '-', opts.label.lower())}"
    out.mkdir(parents=True)
    base = base_repo(opts.agents_from)
    try:
        jobs = [(c, n) for n in range(opts.k) for c in (opts.cases or every)]
        with cf.ThreadPoolExecutor(opts.j) as pool:
            rows = list(pool.map(lambda job: run_trial(*job, base, out, opts), jobs))
    finally:
        subprocess.run(["rm", "-rf", str(base), f"{base}-user"])
    summary = {"label": opts.label, "model": opts.model, "effort": opts.effort, "agents_from": opts.agents_from, **report(rows)}
    (out / "summary.json").write_text(json.dumps(summary, indent=1))
    print(f"\nscore {summary['score']}  tool errors {summary['tool_errors']}  {out}")
    for case_id, t in summary["cases"].items():
        weak = ", ".join(f"{k} {v}" for k, v in t["checks"].items() if v.split("/")[0] != v.split("/")[1])
        print(f"  {t['pass']}/{t['of']}{' +' + str(t['errors']) + ' errored' if t['errors'] else ''}  {case_id}  {weak}")


if __name__ == "__main__":
    main()
