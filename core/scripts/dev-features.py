#!/usr/bin/env python3
"""Rewrites crates/ployz-dev-features/Cargo.toml, so every `cargo test -p` and
`cargo clippy --all-targets -p` picks the same features of each outside crate.

Run it after a dependency change. `--check` writes nothing and fails when a rewrite would
change the file.
"""

import collections
import json
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

CORE = Path(__file__).resolve().parent.parent
MANIFEST = CORE / "crates/ployz-dev-features/Cargo.toml"
MARK = "# Written by scripts/dev-features.py from here down.\n"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def cargo(*args):
    # The unit graph is a nightly flag. It only prints, so nothing here is built by it.
    env = dict(os.environ, RUSTC_BOOTSTRAP="1")
    done = subprocess.run(["cargo", *args], cwd=CORE, env=env, capture_output=True, text=True)
    if done.returncode:
        sys.exit(done.stderr)
    return json.loads(done.stdout)


def packages():
    """The workspace crates that take the dev features."""
    listed = cargo("metadata", "--no-deps", "--format-version=1")["packages"]
    return [
        package["name"]
        for package in listed
        if any(dep["name"] == "ployz-dev-features" for dep in package["dependencies"])
    ]


def chosen(package):
    """(name, version, for the host) to the feature sets `cargo test -p package` builds."""
    units = cargo("test", "-p", package, "--unit-graph", "-Zunstable-options")
    graph, found = units["units"], collections.defaultdict(set)
    stack, seen = [(root, False) for root in units["roots"]], set()
    while stack:
        index, host = stack.pop()
        unit = graph[index]
        kind = unit["target"]["kind"][0]
        host = host or kind in ("custom-build", "proc-macro")
        if (index, host) in seen:
            continue
        seen.add((index, host))
        stack.extend((dep["index"], host) for dep in unit["dependencies"])
        source, _, name_version = unit["pkg_id"].partition("#")
        # A build script carries the features of the crate it belongs to, listed on its own.
        if source == REGISTRY and unit["mode"] == "build" and kind != "custom-build":
            name, _, version = name_version.partition("@")
            found[name, version, host].add(frozenset(unit["features"]))
    return found


def written(listed):
    """The dependency tables that turn on every feature in `listed`."""
    names = collections.Counter(name for name, _ in {crate[:2] for crate in listed})
    lines = []
    for host, table in ((False, "dependencies"), (True, "build-dependencies")):
        lines.append(f"\n[target.'cfg(target_os = \"linux\")'.{table}]")
        for (name, version, of_host), features in sorted(listed.items()):
            if of_host != host:
                continue
            number = version.split("+")[0]
            key, package = name, ""
            if names[name] > 1:
                key, package = f"{name}-{number.replace('.', '-')}", f'package = "{name}", '
            turned_on = ", ".join(f'"{feature}"' for feature in sorted(features))
            lines.append(
                f'{key} = {{ {package}version = "{number}", '
                f"default-features = false, features = [{turned_on}] }}"
            )
    return "\n".join(lines) + "\n"


def varying(members):
    """The outside crates that two of `members` build with different features."""
    sets = collections.defaultdict(set)
    with ThreadPoolExecutor(4) as pool:
        for graph in pool.map(chosen, members):
            for crate, features in graph.items():
                sets[crate] |= features
    return {crate: frozenset().union(*found) for crate, found in sets.items() if len(found) > 1}


def main():
    members = packages()
    if "--check" in sys.argv:
        if stale := varying(members):
            names = ", ".join(sorted({name for name, _, _ in stale}))
            sys.exit(f"features differ between crates for {names}: run core/scripts/dev-features.py")
        return
    head = MANIFEST.read_text().split(MARK)[0]
    listed = {}
    MANIFEST.write_text(head + MARK + written(listed))
    # Listing a crate can turn on features of the crates it uses, so repeat until none differ.
    while found := varying(members):
        for crate, features in found.items():
            listed[crate] = listed.get(crate, frozenset()) | features
        MANIFEST.write_text(head + MARK + written(listed))
        print(f"{len(found)} crates differed", flush=True)


main()
