#!/usr/bin/env python3
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SKILL_DIRS = [".claude/skills", ".agents/skills"]
MODELS = "core/crates/ployz-verify/src"
IMAGES = "docs/user/images"
SHOTS = "dashboard/scripts/docs-shots/shots.json"
RUST_COMMENT = re.compile(r"\s*(//|/\*)")
SCRIPT_COMMENT = re.compile(r"\s*(//|/\*|\*)")
HASH_COMMENT = re.compile(r"\s*#")
COMMENTS = {".rs": RUST_COMMENT, ".ts": SCRIPT_COMMENT, ".tsx": SCRIPT_COMMENT, ".mjs": SCRIPT_COMMENT}


def header(text):
    m = re.match(r"---\n(.*?)\n---\n", text, re.S)
    lists, sync, key = {"covers": [], "removed": []}, None, None
    for line in m.group(1).splitlines() if m else []:
        if key in lists and line.startswith("  - "):
            path, _, names = line[4:].partition(":")
            lists[key].append((path.strip(), [name.strip() for name in names.split(",") if name.strip()]))
            continue
        key, _, value = line.partition(":")
        if key == "sync":
            sync = value.strip()
    return lists["covers"], lists["removed"], sync


def git(root, *args):
    return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)


def skills(root):
    found = {}
    for skill_dir in SKILL_DIRS:
        for skill in sorted((root / skill_dir).glob("verify-*/SKILL.md")):
            found.setdefault(skill.resolve(), skill.parent.name)
    return sorted((name, path) for path, name in found.items())


def tracked(root, path):
    return bool(git(root, "ls-files", "--error-unmatch", "--", path).stdout)


def code(text, path):
    comment = COMMENTS.get(Path(path).suffix, HASH_COMMENT)
    return [line for line in text.splitlines() if line.strip() and not comment.match(line)]


def end(lines, start):
    first = lines[start].rstrip()
    if first.endswith((";", ",", "}")):
        return start + 1
    indent = re.match(r"\s*", first).group(0)
    closes = re.compile(rf"{indent}([)}}\]]([)}}\]]*|.*[;,}}])|->.*;)$")
    for at in range(start + 1, len(lines)):
        if closes.match(lines[at]) or first.endswith(("=", "=>")) and lines[at].endswith(";"):
            return at + 1
    return len(lines)


def declarations(lines, name):
    name = re.escape(name.split("::")[-1])
    keyword = re.compile(rf"\b(fn|struct|enum|trait|type|const|static|mod|union|macro_rules!|function|class|interface)"
                         rf"\s+{name}\b")
    member = re.compile(rf"^\s*(pub(\([^)]*\))?\s+|export\s+|async\s+|static\s+)*{name}\s*(<[^>]*>)?"
                        rf"(\(.*\)\s*([:-]>?[^;=]*)?\{{?,?|[,{{]|:\s.*)\s*$")
    starts = [at for at, line in enumerate(lines) if keyword.search(line)]
    starts = starts or [at for at, line in enumerate(lines) if member.match(line)]
    return [" ".join(" ".join(lines[at:end(lines, at)]).split()) for at in starts]


def defines(root, path, name):
    return bool(declarations(code((root / path).read_text(), path), name))


def shipped(lines):
    kept, at = [], 0
    while at < len(lines):
        if lines[at].strip() == "#[cfg(test)]" and at + 1 < len(lines) and re.match(r"\s*mod \w+", lines[at + 1]):
            at = end(lines, at + 1)
            continue
        kept.append(lines[at])
        at += 1
    return kept


def changed(root, sync, covers):
    found = []
    for path, names in covers:
        if git(root, "diff", "--quiet", sync, "HEAD", "--", path).returncode == 0:
            continue
        if (root / path).is_dir():
            found.append((path, []))
            continue
        then, now = (code(git(root, "show", f"{commit}:{path}").stdout, path) for commit in (sync, "HEAD"))
        moved = [name for name in names if declarations(then, name) != declarations(now, name)]
        if moved or not names and shipped(then) != shipped(now):
            found.append((path, moved))
    return found


def missing(root, name, covers):
    problems = []
    for path, names in covers:
        if not tracked(root, path):
            problems.append(f"{name}: covers {path}, which is not in the repository")
            continue
        problems += [f"{name}: covers {symbol} in {path}, which no longer defines it; point covers: at what replaced "
                     "it and bring the model in line, or move the entry under removed:"
                     for symbol in names if not defines(root, path, symbol)]
    return problems


def returned(root, name, removed):
    back = []
    for path, names in removed:
        if tracked(root, path) and (not names or any(defines(root, path, symbol) for symbol in names)):
            back.append(f"{name}: removed: lists {path}{': ' + ', '.join(names) if names else ''}, which is back; "
                        "move it under covers: and bring the model in line")
    return back


def unskilled(root, texts, base):
    def models(lib):
        return set(re.findall(r"^mod (\w+);", lib, re.M)) - {"harness"}

    lib = root / MODELS / "lib.rs"
    if not lib.exists():
        return []
    known = models(git(root, "show", f"{base}:{MODELS}/lib.rs").stdout) if base else set()
    return [f"{MODELS}/{model}.rs: no verify skill names it; write one with covers: and sync:"
            for model in sorted(models(lib.read_text()) - known)
            if not any(f"ployz-verify/src/{model}.rs" in text for text in texts)]


def drift(root, base=None):
    problems, stale, texts = [], [], []
    for name, path in skills(root):
        text = path.read_text()
        texts.append(text)
        covers, removed, sync = header(text)
        if not covers:
            problems.append(f"{name}: no covers: list in its header")
            continue
        problems += missing(root, name, covers)
        problems += returned(root, name, removed)
        if not sync:
            problems.append(f"{name}: empty sync:; set it to the commit you last checked the model against")
        elif git(root, "merge-base", "--is-ancestor", f"{sync}^{{commit}}", "HEAD").returncode != 0:
            problems.append(f"{name}: sync {sync} is not a commit on this branch")
        else:
            found = changed(root, sync, covers)
            if found:
                stale.append((name, sync[:10], found))
    problems += unskilled(root, texts, base)
    return problems, sorted(stale, key=lambda row: (-sum(max(1, len(names)) for _, names in row[2]), row[0]))


def screenshots(root):
    manifest = json.loads((root / IMAGES / "manifest.json").read_text())
    listed = git(root, "ls-files", "-z", "--", f":(glob){IMAGES}/*.png").stdout.split("\0")
    images = {Path(path).name for path in listed if path}
    problems = [f"{IMAGES}/{image}: no entry in manifest.json" for image in sorted(images - set(manifest))]
    problems += [f"{IMAGES}/manifest.json: {image} is not an image there" for image in sorted(set(manifest) - images)]
    shots = {shot["image"] for shot in json.loads((root / SHOTS).read_text())}
    problems += [f"{SHOTS}: no entry for {image}" for image in sorted(images - shots)]
    problems += [f"{SHOTS}: {image} is not an image in {IMAGES}" for image in sorted(shots - images)]
    stale = []
    for image in sorted(images & set(manifest)):
        covers = manifest[image].get("covers", [])
        if not covers:
            problems.append(f"{IMAGES}/manifest.json: {image} has no covers")
            continue
        problems += missing(root, f"{IMAGES}/{image}", [(covered, []) for covered in covers])
        taken = git(root, "log", "-1", "--format=%H", "--", f"{IMAGES}/{image}").stdout.strip()
        commits = git(root, "rev-list", "--count", f"{taken}..HEAD", "--", *covers).stdout.strip()
        if commits != "0":
            stale.append((int(commits), image, taken[:10]))
    return problems, sorted(stale, key=lambda row: (-row[0], row[1]))


def report(problems, stale, stale_images):
    lines = [f"- {problem}" for problem in problems]
    if stale:
        lines += ["", "| Skill | Sync | Covered code changed since |", "|---|---|---|"]
        lines += [f"| {name} | {sync} | {'<br>'.join(': '.join(filter(None, (path, ', '.join(names)))) for path, names in found)} |"
                  for name, sync, found in stale]
    if stale_images:
        lines += ["", f"| Screenshot in {IMAGES} | Taken | Commits since on covered code |", "|---|---|---|"]
        lines += [f"| {image} | {taken} | {commits} |" for commits, image, taken in stale_images]
        lines += ["", f"`dashboard/scripts/docs-shots/run.sh IMAGE...` retakes the ones {SHOTS} gives steps; it lists what the rest need."]
    return "\n".join(lines).strip()


if __name__ == "__main__":
    if sys.argv[1:2] == ["--problems"]:
        base = sys.argv[2] if len(sys.argv) > 2 and git(ROOT, "cat-file", "-e", f"{sys.argv[2]}^{{commit}}").returncode == 0 else "HEAD"
        problems = drift(ROOT, base)[0] + screenshots(ROOT)[0]
        print(report(problems, [], []))
        sys.exit(1 if problems else 0)
    problems, stale = drift(ROOT)
    image_problems, stale_images = screenshots(ROOT)
    found = report(problems + image_problems, stale, stale_images)
    print(found)
    sys.exit(1 if found else 0)
