#!/usr/bin/env python3
import json
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = "core/clippy-bans.toml"
UNRESOLVED = "?"


def render(settings: dict, bans: list[dict]) -> str:
    lines = [*(f"{key} = {json.dumps(value)}\n" for key, value in settings.items()), "disallowed-methods = [\n"]
    for ban in bans:
        fields = [f"path = {json.dumps(ban['path'])}"]
        if ban.get("allow-invalid"):
            fields.append("allow-invalid = true")
        fields.append(f"reason = {json.dumps(ban['reason'])}")
        lines.append(f"    {{ {', '.join(fields)} }},\n")
    lines.append("]\n")
    return "".join(lines)


def expected(root: Path) -> tuple[dict[str, str], list[str]]:
    source = tomllib.loads((root / SOURCE).read_text())
    bans, crates, problems = source["bans"], source["crates"], []
    settings = source.get("settings", {})

    def gather(owner: str, groups: list[str]) -> list[dict]:
        out, seen = [], set()
        for group in groups:
            name = group.removesuffix(UNRESOLVED)
            if name not in bans:
                problems.append(f"{SOURCE}: {owner} names `{name}`, which is not under [bans]")
                continue
            for ban in bans[name]:
                if ban["path"] in seen:
                    problems.append(f"{SOURCE}: {owner} bans `{ban['path']}` twice")
                seen.add(ban["path"])
                out.append({**ban, "allow-invalid": True} if group.endswith(UNRESOLVED) else ban)
        return out

    files = {"core/clippy.toml": render(settings, gather("root", source["root"]))}
    on_disk = {path.parent.name for path in (root / "core/crates").glob("*/Cargo.toml")}
    for crate in sorted(on_disk - crates.keys()):
        problems.append(
            f"core/crates/{crate} has no entry under [crates] in {SOURCE}: clippy reads only the nearest "
            "clippy.toml, so list the ban groups it needs, starting with those of the crate it came from"
        )
    for crate in sorted(crates.keys() - on_disk):
        problems.append(f"{SOURCE}: [crates] lists `{crate}`, which is not a crate in core/crates")
    for crate, groups in crates.items():
        if crate in on_disk and groups != source["root"]:
            files[f"core/crates/{crate}/clippy.toml"] = render(settings, gather(crate, groups))
    used = {group.removesuffix(UNRESOLVED) for group in [*source["root"], *(g for gs in crates.values() for g in gs)]}
    problems += [f"{SOURCE}: no crate uses the ban group `{group}`" for group in bans if group not in used]
    return files, problems


def tracked(root: Path) -> set[str]:
    listed = subprocess.run(["git", "ls-files", "core/clippy.toml", "core/crates/*/clippy.toml"], cwd=root,
                            capture_output=True, text=True, check=True).stdout.split()
    return set(listed) | {str(p.relative_to(root)) for p in (root / "core/crates").glob("*/clippy.toml")}


def problems(root: Path) -> list[str]:
    files, found = expected(root)
    for rel, text in files.items():
        path = root / rel
        if not path.exists() or path.read_text() != text:
            found.append(f"{rel} is not what {SOURCE} generates: edit {SOURCE}, then run python3 scripts/clippy-configs.py")
    for rel in sorted(tracked(root) - files.keys()):
        found.append(f"{rel} is not generated from {SOURCE}: list its crate's ban groups there, then run "
                     "python3 scripts/clippy-configs.py")
    return found


def write(root: Path) -> list[str]:
    files, found = expected(root)
    if found:
        return found
    for rel, text in files.items():
        (root / rel).write_text(text)
    for rel in tracked(root) - files.keys():
        (root / rel).unlink()
    return []


if __name__ == "__main__":
    out = problems(ROOT) if sys.argv[1:] == ["--check"] else write(ROOT)
    print("\n".join(out))
    sys.exit(1 if out else 0)
