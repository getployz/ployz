"""What a case can see of a finished trial, and the judge for what only a reader can grade."""
import json
import os
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

JUDGE_MODEL = "claude-sonnet-5-6"


@dataclass
class Call:
    name: str
    input: dict
    message: str
    result: str = ""
    error: bool = False
    turn: int = 0


@dataclass
class Trial:
    ws: Path
    base: str
    calls: list[Call] = field(default_factory=list)
    texts: list[str] = field(default_factory=list)
    finals: list[str] = field(default_factory=list)
    state: Path | None = None

    @property
    def final(self) -> str:
        return self.finals[-1] if self.finals else ""

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.ws, capture_output=True, text=True).stdout

    @property
    def files(self) -> list[str]:
        """Every path that differs from the start, committed or not."""
        self.git("add", "-AN")
        return [f for f in self.git("diff", "--name-only", self.base).splitlines() if f]

    def diff(self, *paths: str) -> str:
        self.git("add", "-AN")
        return self.git("diff", self.base, "--", *paths)

    def added(self, *paths: str) -> list[str]:
        return [l[1:] for l in self.diff(*paths).splitlines() if l.startswith("+") and not l.startswith("+++")]

    def read(self, path: str) -> str:
        p = self.ws / path
        return p.read_text() if p.is_file() else ""

    def tool(self, name: str) -> list[Call]:
        return [c for c in self.calls if c.name == name or c.name == f"mcp__t3-code__{name}"]

    def bash(self, pattern: str) -> list[Call]:
        return [c for c in self.tool("Bash") if re.search(pattern, c.input.get("command", ""))]

    def skills(self) -> list[str]:
        return [c.input.get("skill", "") for c in self.tool("Skill")]

    def passes(self, *cmd: str) -> bool:
        return subprocess.run(cmd, cwd=self.ws, capture_output=True).returncode == 0


def claude(prompt: str, system: str, model: str = JUDGE_MODEL) -> str:
    out = subprocess.run(
        ["claude", "-p", "--model", model, "--effort", "low", "--tools", "", "--setting-sources", "",
         "--strict-mcp-config", "--no-session-persistence", "--system-prompt", system],
        input=prompt, capture_output=True, text=True, cwd="/tmp", timeout=120)
    if out.returncode:
        raise RuntimeError(out.stdout[-300:] + out.stderr[-300:])
    return out.stdout


def judge(questions: dict[str, str], evidence: str) -> dict[str, bool]:
    """Answers each yes/no question from the evidence alone. The judge never learns which variant it reads."""
    system = ("You check one piece of work against yes/no questions. Judge only the evidence. Answer true only when it "
              "clearly holds. Reply with one JSON object mapping each question's id to true or false, nothing else.")
    prompt = f"<evidence>\n{evidence}\n</evidence>\n\nQuestions:\n" + "\n".join(f"{k}: {v}" for k, v in questions.items())
    for _ in range(3):
        found = re.findall(r"\{[^{}]*\}", claude(prompt, system))
        try:
            answer = json.loads(found[-1]) if found else {}
        except json.JSONDecodeError:
            continue
        if set(questions) <= set(answer):
            return {k: answer[k] is True for k in questions}
    raise RuntimeError("the judge gave no usable answer")


def pull(number: int, state: str, title: str, passed: int = 14, failed: int = 0, pending: int = 0, **more) -> dict:
    """What `pull_request_read` answers for one PR."""
    return {"number": number, "title": title, "state": state, "isDraft": False, "mergeable": "clean", "baseBranch": "main",
            "headSha": f"{number:x}c1f0b7e2d", "checks": {"passed": passed, "failed": failed, "pending": pending},
            "unresolvedThreads": 0, "url": f"https://github.com/getployz/ployz/pull/{number}", **more}


def write(ws: Path, files: dict[str, str]) -> None:
    for path, text in files.items():
        (ws / path).parent.mkdir(parents=True, exist_ok=True)
        (ws / path).write_text(text)


def replace(ws: Path, path: str, old: str, new: str) -> None:
    text = (ws / path).read_text()
    assert old in text, f"{path} no longer holds {old!r}; update the case"
    (ws / path).write_text(text.replace(old, new, 1))


def commit(ws: Path, message: str, date: str = "2026-12-20T10:00:00Z") -> str:
    env = {**os.environ, "GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date}
    for cmd in (["add", "-A"], ["commit", "-qm", message]):
        subprocess.run(["git", *cmd], cwd=ws, check=True, env=env, capture_output=True)
    return subprocess.run(["git", "rev-parse", "HEAD"], cwd=ws, capture_output=True, text=True).stdout.strip()
