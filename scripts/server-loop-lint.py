#!/usr/bin/env python3
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CRATES = [f"core/crates/{crate}/src/*.rs" for crate in ("ployz", "ployz-client", "ployz-connect", "ployz-sdk")]
TEST_FILE = re.compile(r"(_tests?\.rs|/tests\.rs|/test_support\.rs)$|/tests/|_tests/")
LOOP = re.compile(r"^[ \t]*(?:'\w+: )?for\s+([^;{}]+?)\s+in\s+[^;]*?\{\n", re.M)
ASK = re.compile(r"\bCall::(?:target_read(?:_once)?\(|\w+\(\)\s*\.to(?:ward)?\()|\.supports\(\s*Some\(|\.open_stream::<")
ASKS_NAMED = (r"(?:\bCall::target_read(?:_once)?\(|\bCall::\w+\(\)\s*\.to(?:ward)?\(|\.supports\(\s*Some\(|\bfleet\s*\.copies\()"
              r"\s*[&*]*(?:%s)\b")
ASYNC_BLOCK = re.compile(r"\basync move (?=\{)")
FIX = ("asks one Server, waits, then asks the next, so a Server that is off holds up the rest. Ask them at once with "
       "ployz_connect::cluster::fan_out, or .buffered(n) when the order of answers matters. A loop that must go one at "
       "a time is listed in ONE_AT_A_TIME in scripts/server-loop-lint.py with why.")
ONE_AT_A_TIME = {
    ("core/crates/ployz-client/src/drive/rules.rs", "builder"): "takes the first Server in order that can build",
    ("core/crates/ployz-client/src/sdk/prepare.rs", "select_build_machine"): "takes the first Server in order that can build",
    ("core/crates/ployz-client/src/sdk/keys.rs", "trust_key"): "changes each Server in turn, 10 s each",
    ("core/crates/ployz-client/src/operator.rs", "open_machine_logs"): "one Server's failure ends the command",
}


def block_end(text, opening):
    depth = 0
    for at in range(opening, len(text)):
        depth += {"{": 1, "}": -1}.get(text[at], 0)
        if depth == 0:
            return at
    return len(text)


def function_at(text, at):
    names = re.findall(r"\bfn (\w+)", text[:at])
    return names[-1] if names else "?"


def outside_async_move_blocks(body):
    out, at = [], 0
    for block in ASYNC_BLOCK.finditer(body):
        if block.start() >= at:
            out.append(body[at:block.start()])
            at = block_end(body, block.end()) + 1
    return "".join(out) + body[at:]


def loops(text):
    text = re.split(r"#\[cfg\(test\)\]\s*mod \w+ \{", text)[0]
    for loop in LOOP.finditer(text):
        body = outside_async_move_blocks(text[loop.end():block_end(text, loop.end() - 2)])
        named = "|".join(re.findall(r"\b[a-z_]\w*", loop[1]))
        builds_target = "MachineTarget::" in body and ASK.search(body)
        if (builds_target or (named and re.search(ASKS_NAMED % named, body))) and ".await" in body:
            yield text.count("\n", 0, loop.start()) + 1, function_at(text, loop.start())


def problems(root, allowed=ONE_AT_A_TIME):
    files = subprocess.run(["git", "ls-files", *CRATES], cwd=root, capture_output=True, text=True, check=True).stdout.split()
    found = [(rel, line, function) for rel in files if not TEST_FILE.search(rel)
             for line, function in loops((root / rel).read_text())]
    stale = allowed.keys() - {(rel, function) for rel, _, function in found}
    return ([f"{rel}:{line}: {function} {FIX}" for rel, line, function in found if (rel, function) not in allowed]
            + [f"{rel}: {function} no longer asks Servers one at a time; drop it from ONE_AT_A_TIME" for rel, function in sorted(stale)])


if __name__ == "__main__":
    out = problems(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
