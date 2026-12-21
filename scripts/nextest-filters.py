#!/usr/bin/env python3
import fnmatch
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = "core/.config/nextest.toml"
SCOPES = {"package", "binary_id"}
KNOWN = SCOPES | {"test", "binary", "kind", "all", "none"}
TOKEN = re.compile(r"\s*(?:(?P<op>[()|&!])|(?P<word>and|or|not)\b|(?P<atom>[a-z_]+)\()")


class Atom:
    def __init__(self, kind: str, arg: str):
        self.kind, self.arg = kind, arg

    def __str__(self) -> str:
        return f"{self.kind}({self.arg})"

    def matches(self, test: dict) -> bool:
        if self.kind == "all":
            return True
        if self.kind == "none":
            return False
        value = {"test": test["name"], "package": test["package"], "binary_id": test["binary_id"],
                 "binary": test["binary"], "kind": test["kind"]}[self.kind]
        arg = self.arg
        if arg.startswith("="):
            return value == arg[1:]
        if arg.startswith("~"):
            return arg[1:] in value
        if arg.startswith("/") and arg.endswith("/"):
            return re.search(arg[1:-1], value) is not None
        if arg.startswith("#"):
            return fnmatch.fnmatchcase(value, arg[1:])
        return arg in value if self.kind == "test" else fnmatch.fnmatchcase(value, arg)

    def package(self) -> str | None:
        arg = self.arg.lstrip("=#")
        if self.kind not in SCOPES or any(c in arg for c in "*?[~/"):
            return None
        return arg.split("::")[0] if self.kind == "binary_id" else arg


def parse(text: str):
    pos = 0

    def peek():
        m = TOKEN.match(text, pos)
        return m

    def take():
        nonlocal pos
        m = TOKEN.match(text, pos)
        if not m:
            raise SyntaxError(f"cannot read `{text[pos:].strip()[:40]}`")
        pos = m.end()
        if m.group("atom"):
            kind = m.group("atom")
            if text[pos] == "/":
                end = text.index("/", pos + 1)
                while text[end - 1] == "\\":
                    end = text.index("/", end + 1)
                arg, pos = text[pos:end + 1], end + 1
            else:
                end = text.index(")", pos)
                arg, pos = text[pos:end], end
            if text[pos] != ")":
                raise SyntaxError(f"`{kind}({arg}` is not closed")
            pos += 1
            return ("atom", Atom(kind, arg))
        return ("op", m.group("op") or {"and": "&", "or": "|", "not": "!"}[m.group("word")])

    def at(op):
        m = peek()
        return m is not None and (m.group("op") or {"and": "&", "or": "|", "not": "!"}.get(m.group("word"))) == op

    def unary():
        if at("!"):
            take()
            return ("not", unary())
        kind, value = take()
        if kind == "atom":
            return ("atom", value)
        if value != "(":
            raise SyntaxError(f"unexpected `{value}`")
        inner = either()
        if take() != ("op", ")"):
            raise SyntaxError("unclosed `(`")
        return inner

    def both():
        node = [unary()]
        while at("&"):
            take()
            node.append(unary())
        return node[0] if len(node) == 1 else ("and", node)

    def either():
        node = [both()]
        while at("|"):
            take()
            node.append(both())
        return node[0] if len(node) == 1 else ("or", node)

    tree = either()
    if text[pos:].strip():
        raise SyntaxError(f"cannot read `{text[pos:].strip()[:40]}`")
    return tree


def holds(node, test: dict) -> bool:
    kind, value = node
    if kind == "atom":
        return value.matches(test)
    if kind == "not":
        return not holds(value, test)
    return (all if kind == "and" else any)(holds(child, test) for child in value)


def pinned_atoms(node, scope: str | None = None):
    kind, value = node
    if kind == "atom":
        yield value, value.package() or scope
    elif kind != "not":
        if kind == "and":
            pinned = [child[1].package() for child in value if child[0] == "atom" and child[1].package()]
            scope = pinned[0] if pinned else scope
        for child in value:
            yield from pinned_atoms(child, scope)


def tests(listing: dict) -> list[dict]:
    return [
        {"package": suite["package-name"], "binary_id": suite["binary-id"], "binary": suite["binary-name"],
         "kind": suite["kind"], "name": name}
        for suite in listing["rust-suites"].values()
        for name in suite["testcases"]
    ]


def problems(config: str, listing: dict, members: set[str]) -> list[str]:
    listed = {suite["package-name"] for suite in listing["rust-suites"].values()}
    found, all_tests = [], tests(listing)
    for profile, settings in tomllib.loads(config).get("profile", {}).items():
        for override in settings.get("overrides", []):
            filter_text = override["filter"]
            where = f"{CONFIG}: profile.{profile} override `{' '.join(filter_text.split())[:60]}`"
            try:
                tree = parse(filter_text)
            except SyntaxError as error:
                found.append(f"{where}: {error}")
                continue
            unknown = [str(atom) for atom, _ in pinned_atoms(tree) if atom.kind not in KNOWN]
            if unknown:
                found.append(f"{where}: `{unknown[0]}` is not a predicate this check reads")
                continue
            selected = [test for test in all_tests if holds(tree, test)]
            for atom, package in pinned_atoms(tree):
                if atom.kind in {"all", "none"}:
                    continue
                if package is None and atom.kind != "test":
                    continue
                if package is None:
                    found.append(f"{where}: `{atom}` names no package; pin it with package(...) or binary_id(...) "
                                 "so CI can check it still selects a test")
                elif package not in members:
                    found.append(f"{where}: `{atom}` is pinned to `{package}`, which is not a workspace crate")
                elif package in listed and not any(
                    atom.matches(test) for test in (all_tests if atom.kind in SCOPES else selected)
                ):
                    found.append(f"{where}: `{atom}` selects no test in {package}: the test was renamed, moved "
                                 "or deleted; name it as `cargo nextest list` does, or drop it")
    return found


def workspace_members() -> set[str]:
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT / "core"))
    return {package["name"] for package in metadata["packages"]}


if __name__ == "__main__":
    listing = json.loads(Path(sys.argv[1]).read_text())
    out = problems((ROOT / CONFIG).read_text(), listing, workspace_members())
    print("\n".join(out))
    sys.exit(1 if out else 0)
