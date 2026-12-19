#!/usr/bin/env python3
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SKILL_DIRS = [".claude/skills", ".agents/skills"]
IMAGES = "docs/user/images"
SHOTS = "dashboard/scripts/docs-shots/shots.json"


def header(text):
    m = re.match(r"---\n(.*?)\n---\n", text, re.S)
    covers, sync, key = [], None, None
    for line in m.group(1).splitlines() if m else []:
        if key == "covers" and line.startswith("  - "):
            covers.append(line[4:].strip())
            continue
        key, _, value = line.partition(":")
        if key == "sync":
            sync = value.strip()
    return covers, sync


def git(root, *args):
    return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)


def skills(root):
    found = {}
    for skill_dir in SKILL_DIRS:
        for skill in sorted((root / skill_dir).glob("verify-*/SKILL.md")):
            found.setdefault(skill.resolve(), skill.parent.name)
    return sorted((name, path) for path, name in found.items())


def missing(root, name, covers):
    return [f"{name}: covers {covered}, which is not in the repository"
            for covered in covers if not git(root, "ls-files", "--error-unmatch", "--", covered).stdout]


def drift(root):
    problems, stale, unsynced = [], [], []
    for name, path in skills(root):
        covers, sync = header(path.read_text())
        if not covers:
            problems.append(f"{name}: no covers: list in its header")
            continue
        problems += missing(root, name, covers)
        if not sync:
            unsynced.append(name)
        elif git(root, "merge-base", "--is-ancestor", f"{sync}^{{commit}}", "HEAD").returncode != 0:
            problems.append(f"{name}: sync {sync} is not a commit on this branch")
        else:
            commits = git(root, "rev-list", "--count", f"{sync}..HEAD", "--", *covers).stdout.strip()
            if commits != "0":
                stale.append((int(commits), name, sync[:10]))
    return problems, sorted(stale, key=lambda row: (-row[0], row[1])), unsynced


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
        problems += missing(root, f"{IMAGES}/{image}", covers)
        taken = git(root, "log", "-1", "--format=%H", "--", f"{IMAGES}/{image}").stdout.strip()
        commits = git(root, "rev-list", "--count", f"{taken}..HEAD", "--", *covers).stdout.strip()
        if commits != "0":
            stale.append((int(commits), image, taken[:10]))
    return problems, sorted(stale, key=lambda row: (-row[0], row[1]))


def report(problems, stale, unsynced, stale_images):
    lines = [f"- {problem}" for problem in problems]
    if stale:
        lines += ["", "| Skill | Sync | Commits since on covered code |", "|---|---|---|"]
        lines += [f"| {name} | {sync} | {commits} |" for commits, name, sync in stale]
    if unsynced:
        lines += ["", "No sync commit: " + ", ".join(unsynced)]
    if stale_images:
        lines += ["", f"| Screenshot in {IMAGES} | Taken | Commits since on covered code |", "|---|---|---|"]
        lines += [f"| {image} | {taken} | {commits} |" for commits, image, taken in stale_images]
        lines += ["", f"`dashboard/scripts/docs-shots/run.sh IMAGE...` retakes the ones {SHOTS} gives steps; it lists what the rest need."]
    return "\n".join(lines).strip()


if __name__ == "__main__":
    problems, stale, unsynced = drift(ROOT)
    image_problems, stale_images = screenshots(ROOT)
    found = report(problems + image_problems, stale, unsynced, stale_images)
    print(found)
    sys.exit(1 if found else 0)
