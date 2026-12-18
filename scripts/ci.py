#!/usr/bin/env python3
"""Select PR checks and verify their aggregate result without optional failures going green."""
import argparse
import functools
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
JOBS = {"contracts", "rust-lint", "rust-tests", "uptime", "minter", "cloud", "release-contracts"}
NORMAL = JOBS - {"release-contracts"}
RUST = {"rust-lint", "rust-tests"}
# Checks main's run makes after a commit lands: none of them can catch two PRs breaking each other.
AFTER_MERGE = {"macos-cli", "release-contracts"}
# What a change that could reach anything selects; select drops the macOS check, which main's run makes.
EVERYTHING = NORMAL | {"macos-cli"}
CONTRACT_SCRIPTS = {
    "check-layer3-runner.sh",
    "run-layer3-tests.sh", "test-cli-installer.sh", "test-daemon-lifecycle.sh",
    "uninstall.sh", "stage-ployz-sh-site.sh",
    "check-release-tag.sh", "release-tag.sh", "promote-release.sh",
    "publish-github-release.sh",
    "agent-docs.py", "test-agent-docs.py", "docs-size.py", "test-docs-size.py", "membership-lint.py", "test-membership-lint.py",
    "helper-copies-lint.py", "test-helper-copies-lint.py",
    "quorum-lint.py", "verify-drift.py", "test-verify-drift.py", "bytes-lint.py", "test-bytes-lint.py",
}


def select(paths):
    """The checks a PR or merge queue run gates on."""
    selected = select_normal(paths) - {"macos-cli"}
    if release_inputs_changed(paths):
        selected.add("release-contracts")
    return selected


def after_merge(paths):
    """What main's run checks once a commit lands. A Cargo-only change leaves the release builds to main: two
    macOS builds cost a PR more than every other check together, and they almost never fail where the Linux
    checks pass. The macOS check runs here too: macOS minutes cost ten times Linux ones, and over two weeks it
    never failed on a PR without another check failing too."""
    cargo_changed = any(
        path.startswith("core/.cargo/") or (path.startswith("core/") and Path(path).name in {"Cargo.toml", "Cargo.lock"})
        for path in paths
    )
    selected = select_normal(paths) & {"macos-cli"}
    if cargo_changed and not release_inputs_changed(paths):
        selected.add("release-contracts")
    return selected


# Everything the Store group's tests compile or read: ployz-store and ployz-agent-tools, their path
# dependencies, the docs ployz-agent-tools embeds, and two fixtures.
STORE_INPUTS = (
    "core/crates/ployz-store/", "core/crates/ployz-agent-tools/", "core/crates/ployz-core/", "core/crates/ployz-decide/",
    "core/crates/ployz-model/", "core/crates/ployz-authority/",
    "docs/user/", "templates/",
    "core/crates/ployz/tests/fixtures/published-manifest.json",
)


def store_postgres(paths):
    """Whether rust-tests reruns the Store group's tests on Postgres; their result can't change otherwise."""
    return select_normal(paths) == EVERYTHING or any(
        path.startswith(STORE_INPUTS) or path.startswith("core/.cargo/") or Path(path).name in {"Cargo.toml", "Cargo.lock"}
        for path in paths
    )


def release_inputs_changed(paths):
    # Batches keep a huge diff under the kernel's argument length limit.
    return any(
        subprocess.check_output(
            ["bash", str(ROOT / "core/scripts/release-artifacts-needed.sh"), "pull_request", *paths[i : i + 1000]],
            text=True,
        ).strip() == "true"
        for i in range(0, len(paths), 1000)
    )


def select_normal(paths):
    selected = {"contracts"}
    for path in paths:
        # ployz-agent-tools embeds the user docs: the docs tool's catalog entry and its ranking test read them.
        if path.startswith("docs/user/") and path.endswith(".md"):
            selected |= RUST
            continue
        if path.endswith(".md") or path.startswith(("docs/", ".agents/", ".claude/", ".cursor/", "core/site/")):
            continue
        # templates/ holds the catalog fixture the Rust and Cloud tests read, and the template types the SDK test checks.
        if path.startswith("templates/"):
            selected |= RUST | {"cloud", "macos-cli"}
            continue
        # The minter imports nothing from the rest of the repository.
        if path.startswith("minter/"):
            selected.add("minter")
            continue
        # The uptime crate is its own Cargo workspace, so its manifests select only its job.
        if path.startswith("dashboard/uptime/"):
            selected.add("uptime")
            continue
        # The verify-dashboard harness: Cloud typechecks its TypeScript, but lint skips scripts/,
        # the tests read only src/, and the image copies none of it.
        if path.startswith("dashboard/scripts/verify/") and not path.endswith((".ts", ".tsx")):
            continue
        if path.startswith(".github/") or Path(path).name in {"Cargo.toml", "Cargo.lock"}:
            return EVERYTHING.copy()
        if path.startswith("dashboard/"):
            selected.add("cloud")
            # The uptime tests apply every migration and read the dashboard's incident fence.
            if path.startswith(("dashboard/drizzle/", "dashboard/src/modules/uptime/")):
                selected.add("uptime")
        elif path.startswith("core/crates/"):
            if path.count("/") < 3:
                return EVERYTHING.copy()
            _, _, crate, relative = path.split("/", 3)
            selected |= RUST
            if crate in {"ployz-model", "ployz-authority", "ployz-core"} and not relative.startswith("tests/"):
                selected.add("uptime")
            if crate == "ployzd":
                continue
            selected.add("macos-cli")
            if crate == "ployz-testkit":
                continue
            if crate == "ployz":
                # Cloud's parity tests read the CLI's MCP sources and shared JSON fixtures.
                if (
                    relative.startswith(("src/handlers/mcp", "tests/fixtures/"))
                    or relative == "src/agent_call/mcp.rs"
                ):
                    selected.add("cloud")
                continue
            if crate not in sdk_and_config_wasm_crates():
                return EVERYTHING.copy()
            # The Cloud's parity tests read ployz-agent-tools' snapshots.
            if not relative.startswith("tests/") or crate == "ployz-sdk" or relative.startswith("tests/snapshots/"):
                selected.add("cloud")
        elif path == "core/install.sh" or path.startswith("core/relay/"):
            continue
        elif path in {"core/scripts/build-cloud-sdk.sh", "core/scripts/build-config-wasm.sh", "core/scripts/check-sdk-types.sh"}:
            selected.add("cloud")
        # A ployz integration test embeds this script.
        elif path == "core/scripts/verify/dns-soak.sh":
            selected |= RUST | {"macos-cli"}
        # The verify-cluster harness runs on developer machines; contracts runs its Python tests.
        elif path == "core/scripts/verify-cluster" or path.startswith("core/scripts/verify/"):
            continue
        elif path == "core/scripts/test-missing-ssh-client.sh":
            selected |= RUST
        elif path.startswith(("scripts/", "core/scripts/")) and Path(path).name in CONTRACT_SCRIPTS:
            continue
        elif not release_inputs_changed([path]):
            return EVERYTHING.copy()
    return selected


@functools.cache
def sdk_and_config_wasm_crates():
    metadata = json.loads(
        subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT / "core")
    )
    path_deps = {
        package["name"]: {
            dep["name"] for dep in package["dependencies"] if dep.get("path") and dep["kind"] in (None, "build")
        }
        for package in metadata["packages"]
    }
    shipped, pending = set(), ["ployz-sdk", "ployz-config-wasm"]
    while pending:
        name = pending.pop()
        if name in path_deps and name not in shipped:
            shipped.add(name)
            pending.extend(path_deps[name])
    return shipped


def changed_paths(base, head):
    # --no-renames includes both the removed and added path, so moving a fixture into
    # production code cannot retain the fixture's smaller selection.
    output = subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", base, head, "--"])
    return os.fsdecode(output).rstrip("\0").split("\0") if output else []


def check_result(needs):
    changes = needs["changes"]
    if changes["result"] != "success":
        raise ValueError("check selection did not succeed")
    selected = json.loads(changes["outputs"]["jobs"])
    if not isinstance(selected, list) or not all(isinstance(job, str) for job in selected):
        raise ValueError("invalid check selection")
    if "contracts" not in selected or not set(selected) <= JOBS:
        raise ValueError("check selection is missing contracts or contains an unknown job")
    for job in sorted(JOBS):
        result = needs[job]["result"]
        allowed = {"success"} if job in selected else {"success", "skipped"}
        if result not in allowed:
            raise ValueError(f"{job}: {result} ({'required' if job in selected else 'unselected'})")


NIGHTLY_ISSUE = "Nightly Main run is failing"


def open_issue_number(title, gh):
    found = json.loads(gh(["gh", "issue", "list", "--state", "open", "--search", f'in:title "{title}"',
                           "--json", "number,title"]))
    return next((str(issue["number"]) for issue in found if issue["title"] == title), None)


def report_issue(title, body, gh=subprocess.check_output, replace=False):
    number = open_issue_number(title, gh)
    if number and replace:
        gh(["gh", "issue", "edit", number, "--body", body])
    elif number:
        gh(["gh", "issue", "comment", number, "--body", body])
    else:
        gh(["gh", "issue", "create", "--title", title, "--body", body])


def close_issue(title, gh=subprocess.check_output):
    number = open_issue_number(title, gh)
    if number:
        gh(["gh", "issue", "close", number, "--comment", "Passing again."])


def failed_jobs(needs):
    return sorted(job for job, data in needs.items() if data["result"] not in {"success", "skipped"})


def nightly_body(needs, failed, run_url):
    return f"[Nightly run]({run_url}) failed: " + ", ".join(f"{job} ({needs[job]['result']})" for job in failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ["select", "after-merge"]:
        command = commands.add_parser(name)
        command.add_argument("base", nargs="?", default="")
        command.add_argument("head", nargs="?", default="HEAD")
    commands.add_parser("ready")
    commands.add_parser("nightly")
    report = commands.add_parser("report-issue")
    report.add_argument("title")
    report.add_argument("--replace", action="store_true")
    commands.add_parser("close-issue").add_argument("title")
    args = parser.parse_args()
    if args.command == "after-merge":
        # A push whose before is unknown (a new branch, or a force push) gets every after-merge check.
        known = args.base and set(args.base) != {"0"} and subprocess.run(
            ["git", "cat-file", "-e", f"{args.base}^{{commit}}"], stderr=subprocess.DEVNULL).returncode == 0
        selected = after_merge(changed_paths(args.base, args.head)) if known else AFTER_MERGE
        output = json.dumps(sorted(selected))
        print(output)
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a") as file:
                file.write(f"jobs={output}\n")
    elif args.command == "select":
        # The queue runs what a PR runs, on the PR merged with main and the entries ahead of it.
        # A manual quick run covers every normal check, without release/cluster work.
        if args.base and set(args.base) != {"0"}:
            paths = changed_paths(args.base, args.head)
            selected, postgres = select(paths), store_postgres(paths)
        else:
            selected, postgres = NORMAL, True
        output = json.dumps(sorted(selected))
        print(output)
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a") as file:
                file.write(f"jobs={output}\npostgres={str(postgres).lower()}\n")
        if os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as file:
                file.write("| Check | Selection |\n|---|---|\n")
                for job in sorted(JOBS):
                    file.write(f"| {job} | {'Run' if job in selected else 'Skipped: inputs unchanged'} |\n")
    elif args.command == "report-issue":
        report_issue(args.title, sys.stdin.read(), replace=args.replace)
    elif args.command == "close-issue":
        close_issue(args.title)
    elif args.command == "nightly":
        needs = json.loads(os.environ["CI_NEEDS"])
        failed = failed_jobs(needs)
        if failed:
            body = nightly_body(needs, failed, os.environ["RUN_URL"])
            report_issue(NIGHTLY_ISSUE, body)
            print(body)
        else:
            close_issue(NIGHTLY_ISSUE)
            print("Nightly run passed.")
    else:
        needs = json.loads(os.environ["CI_NEEDS"])
        if os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as file:
                file.write("| Check | Result |\n|---|---|\n")
                for job, data in sorted(needs.items()):
                    file.write(f"| {job} | {data['result']} |\n")
        check_result(needs)
        print("All selected checks passed.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        print(f"CI: {error}", file=sys.stderr)
        sys.exit(1)
