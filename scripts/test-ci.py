#!/usr/bin/env python3
"""Rung 1: check routing and prevent an incomplete CI result from passing."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("ci.py").resolve()
ci = runpy.run_path(str(SCRIPT))


class CiTest(unittest.TestCase):
    def test_selects_checks_for_actual_consumers(self):
        cases = [
            (["core/DESIGN.md"], {"contracts"}),
            (["docs/user/services/domains.md"], {"contracts", "rust-lint", "rust-tests"}),
            (["templates/catalog/n8n.ts"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["templates/fixture/index.json"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["docs/readme/platforms.svg"], {"contracts"}),
            (["core/relay/iroh-relay.toml"], {"contracts"}),
            (["dashboard/src/app.tsx"], {"contracts", "cloud"}),
            (["core/crates/ployz/tests/management_connect.rs"], {"contracts", "rust-lint", "rust-tests"}),
            (["core/crates/ployzd/src/main.rs"], {"contracts", "rust-lint", "rust-tests"}),
            (["core/crates/ployz-core/src/rpc.rs"], {"contracts", "rust-lint", "rust-tests", "uptime", "cloud"}),
            (["core/crates/ployz-core/tests/rpc.rs"], {"contracts", "rust-lint", "rust-tests"}),
            (["core/crates/ployz-store/src/lib.rs"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz-agent-tools/tests/snapshots/agent_tools.json"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz-decide/src/order.rs"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz-client/src/deploy/planning.rs"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz/src/main.rs"], {"contracts", "rust-lint", "rust-tests"}),
            (["core/crates/ployz/src/agent_call/mcp.rs"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz/tests/fixtures/enrollment-refusals.json"], {"contracts", "rust-lint", "rust-tests", "cloud"}),
            (["core/crates/ployz-core/src/volume_copy.rs"], {"contracts", "rust-lint", "rust-tests", "uptime", "cloud"}),
            (["core/crates/ployz-model/src/domain/rotation.rs"], {"contracts", "rust-lint", "rust-tests", "uptime", "cloud"}),
            (["core/crates/ployz-model/src/value.rs"], {"contracts", "rust-lint", "rust-tests", "uptime", "cloud"}),
            (["minter/src/routes.ts"], {"contracts", "minter"}),
            (["minter/pnpm-lock.yaml"], {"contracts", "minter"}),
            (["dashboard/uptime/src/main.rs"], {"contracts", "uptime"}),
            (["dashboard/uptime/Cargo.lock"], {"contracts", "uptime"}),
            (["dashboard/uptime/Dockerfile"], {"contracts", "uptime"}),
            (["dashboard/drizzle/20261011044514_uptime_checks/migration.sql"], {"contracts", "cloud", "uptime"}),
            (["dashboard/src/modules/uptime/incident-fence.ts"], {"contracts", "cloud", "uptime"}),
            (["core/scripts/build-cloud-sdk.sh"], {"contracts", "cloud"}),
            (["core/scripts/check-sdk-types.sh"], {"contracts", "cloud"}),
            (["core/scripts/pack-release.sh"], {"contracts", "release-contracts"}),
            (["core/scripts/verify/boat.py", "core/scripts/verify/test_boat.py"], {"contracts"}),
            (["core/scripts/verify-cluster", "core/scripts/verify/releases.py"], {"contracts"}),
            (["core/scripts/verify/dns-soak.sh"], {"contracts", "rust-lint", "rust-tests"}),
            (["dashboard/scripts/verify/up.sh", "dashboard/scripts/verify/runner.mjs"], {"contracts"}),
            (["dashboard/scripts/verify/up.sh", "dashboard/scripts/verify/seed.ts"], {"contracts", "cloud"}),
            (["dashboard/scripts/pr-check.sh"], {"contracts", "cloud"}),
        ]
        for paths, expected in cases:
            with self.subTest(paths=paths):
                self.assertEqual(ci["select"](paths), expected)
        for path in [".github/workflows/ci.yml", "core/crates/new-config", "core/crates/not-a-member/src/lib.rs", "unknown.config",
                     "core/Cargo.lock", "core/Cargo.toml", "core/crates/ployzd/Cargo.toml", "core/.cargo/config.toml", "core/vendor/netwatch/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertEqual(ci["select"]([path]), ci["NORMAL"])
        for path in [".github/workflows/release.yml", ".github/workflows/release-contracts.yml"]:
            with self.subTest(path=path):
                self.assertEqual(ci["select"]([path]), ci["JOBS"])
        for path in [".github/workflows/release-contracts.yml", "core/.goreleaser.yaml", "core/crates/ployz-core/release-archives.txt", "core/scripts/release-archives.sh", "core/crates/sqlite-probe/src/main.rs", "core/crates/sqlite-probe/Cargo.toml"]:
            with self.subTest(path=path):
                self.assertIn("release-contracts", ci["select"]([path]))
        self.assertIn("release-contracts", ci["select"]([".github/workflows/ci.yml", "core/.goreleaser.yaml"]))
        self.assertIn("cloud", ci["select"](["core/crates/ployz-sdk/tests/config-contract.mjs"]))
        for path in ["core/crates/ployz/src/main.rs", ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertNotIn("macos-cli", ci["select"]([path]))

    def test_main_runs_what_cant_catch_two_prs_breaking_each_other(self):
        # A Cargo-only change leaves the release builds to main; a PR changing release inputs ran them already.
        for path in ["core/Cargo.lock", "core/Cargo.toml", "core/crates/ployzd/Cargo.toml", "core/.cargo/config.toml", "core/vendor/netwatch/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertIn("release-contracts", ci["after_merge"]([path]))
        for path in ["core/.goreleaser.yaml", "dashboard/src/app.tsx", "core/crates/ployzd/src/main.rs"]:
            with self.subTest(path=path):
                self.assertNotIn("release-contracts", ci["after_merge"]([path]))
        # The macOS check follows the CLI's sources, which the daemon's aren't.
        for path in ["core/crates/ployz/src/main.rs", "core/crates/ployz-core/src/rpc.rs", ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertIn("macos-cli", ci["after_merge"]([path]))
        for path in ["core/crates/ployzd/src/main.rs", "dashboard/src/app.tsx", "core/DESIGN.md"]:
            with self.subTest(path=path):
                self.assertNotIn("macos-cli", ci["after_merge"]([path]))

    def test_store_postgres_reruns_only_when_its_inputs_change(self):
        for paths in [["core/crates/ployz-store/src/lib.rs"], ["core/crates/ployz-core/src/rpc.rs"], ["core/crates/ployz-decide/src/github_build.rs"], ["docs/user/services/domains.md"],
                      ["templates/fixture/index.json"],
                      ["core/crates/ployz/tests/fixtures/published-manifest.json"], ["core/Cargo.lock"], [".github/workflows/ci.yml"], ["unknown.config"]]:
            with self.subTest(paths=paths):
                self.assertTrue(ci["store_postgres"](paths))
        for paths in [["core/crates/ployz/src/main.rs"], ["core/crates/ployzd/src/main.rs"], ["dashboard/src/app.tsx"]]:
            with self.subTest(paths=paths):
                self.assertFalse(ci["store_postgres"](paths))
        # STORE_INPUTS names ployz-store's path dependencies by hand; a new one must join it. Its
        # dev-dependency on itself turns on test-support.
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=SCRIPT.parent.parent / "core"))
        path_deps = {p["name"]: {d["name"] for d in p["dependencies"] if d.get("path") and d["name"] != p["name"]} for p in metadata["packages"]}
        self.assertEqual(
            path_deps["ployz-store"] | path_deps["ployz-core"] | path_deps["ployz-authority"],
            {"ployz-core", "ployz-decide", "ployz-model", "ployz-authority"},
        )

    def test_only_dns_soak_reaches_rust_from_the_verify_harness(self):
        # select runs no Rust check for core/scripts/verify/; a crate that reads another of its files must join dns-soak.sh.
        read = subprocess.check_output(["git", "grep", "-ho", "scripts/verify/[A-Za-z0-9_.-]*", "--", "core/crates"], cwd=SCRIPT.parent.parent, text=True)
        self.assertEqual(read.split(), ["scripts/verify/dns-soak.sh"])

    def test_sdk_and_config_wasm_crates_follow_their_path_dependencies(self):
        self.assertEqual(
            ci["sdk_and_config_wasm_crates"](),
            {"ployz-sdk", "ployz-config-wasm", "ployz-client", "ployz-core", "ployz-model", "ployz-authority", "ployz-decide", "ployz-store", "ployz-agent-tools", "ployz-build", "ployz-host", "ployz-ui", "ployz-connect"},
        )

    def test_agent_tool_changes_run_the_tool_tests(self):
        # Cloud's `pnpm test` drives the sidebar's tools against the Store; rust-tests drives them through `ployz mcp`.
        for path in ["core/crates/ployz-agent-tools/src/lib.rs", "core/crates/ployz/src/handlers/mcp.rs", "core/crates/ployz/src/agent_call/mcp.rs", "dashboard/src/modules/agent/agent-tools.ts"]:
            with self.subTest(path=path):
                self.assertIn("cloud", ci["select"]([path]))
        for path in ["core/crates/ployz-agent-tools/src/lib.rs", "core/crates/ployz/src/handlers/mcp.rs"]:
            with self.subTest(path=path):
                self.assertIn("rust-tests", ci["select"]([path]))

    def test_renames_and_deletions_include_the_old_production_path(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args):
                return subprocess.check_output(["git", "-c", "user.name=CI test", "-c", "user.email=ci@example.invalid", *args], cwd=root, stderr=subprocess.DEVNULL, text=True).strip()
            git("init", "--quiet")
            source = root / "core/crates/ployz-core/src/rpc.rs"
            source.parent.mkdir(parents=True)
            source.write_text("production\n")
            git("add", ".")
            git("commit", "--quiet", "-m", "base")
            base = git("rev-parse", "HEAD")
            source.rename(root / "notes.md")
            git("add", "-A")
            git("commit", "--quiet", "-m", "move")
            env = {key: value for key, value in os.environ.items() if key not in {"GITHUB_OUTPUT", "GITHUB_STEP_SUMMARY"}}
            output = subprocess.check_output([sys.executable, str(SCRIPT), "select", base], cwd=root, env=env, text=True)
            self.assertIn("cloud", json.loads(output))
            failed = subprocess.run([sys.executable, str(SCRIPT), "select", "missing-base"], cwd=root, env=env, capture_output=True)
            self.assertNotEqual(failed.returncode, 0)

    def test_a_merge_queue_run_selects_what_a_pr_does(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args):
                return subprocess.check_output(["git", "-c", "user.name=CI test", "-c", "user.email=ci@example.invalid", *args], cwd=root, stderr=subprocess.DEVNULL, text=True).strip()
            git("init", "--quiet")
            manifest = root / "core/Cargo.toml"
            manifest.parent.mkdir(parents=True)
            manifest.write_text("[workspace]\nmembers = [\"crates/ployzd\"]\n")
            daemon = root / "core/crates/ployzd/src/main.rs"
            daemon.parent.mkdir(parents=True)
            daemon.write_text("fn main() {}\n")
            (root / "core/crates/ployzd/Cargo.toml").write_text("[package]\nname = \"ployzd\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
            git("add", ".")
            git("commit", "--quiet", "-m", "base")
            base = git("rev-parse", "HEAD")
            daemon.write_text("fn main() {}\n// changed\n")
            git("commit", "--quiet", "-am", "daemon")
            manifest.write_text("[workspace]\nmembers = [\"crates/ployzd\"]\nresolver = \"3\"\n")
            git("commit", "--quiet", "-am", "bump")
            env = {key: value for key, value in os.environ.items() if key not in {"GITHUB_OUTPUT", "GITHUB_STEP_SUMMARY"}}
            # The daemon-only change leaves Postgres out of both, which the queue once reran whatever changed.
            for head, postgres in [("HEAD~", "false"), ("HEAD", "true")]:
                outputs = {}
                for event in ["pull_request", "merge_group"]:
                    written = root / f"{event}.out"
                    subprocess.check_output([sys.executable, str(SCRIPT), "select", base, head], cwd=root, env={**env, "GITHUB_EVENT_NAME": event, "GITHUB_OUTPUT": str(written)}, text=True)
                    outputs[event] = written.read_text()
                    written.unlink()
                with self.subTest(head=head):
                    self.assertEqual(outputs["pull_request"], outputs["merge_group"])
                    self.assertIn(f"postgres={postgres}", outputs["merge_group"])
                    self.assertNotIn("release-contracts", outputs["merge_group"])
            # Main's run makes the release builds the Cargo change skipped, and a push of unknown before makes every one.
            landed = json.loads(subprocess.check_output([sys.executable, str(SCRIPT), "after-merge", base], cwd=root, env=env, text=True))
            self.assertIn("release-contracts", landed)
            for unknown in ["0" * 40, "1" * 40]:
                landed = json.loads(subprocess.check_output([sys.executable, str(SCRIPT), "after-merge", unknown], cwd=root, env=env, text=True))
                self.assertEqual(set(landed), ci["AFTER_MERGE"])

    def test_required_missing_failed_or_cancelled_checks_do_not_pass(self):
        selected = ["contracts", "rust-lint", "rust-tests"]
        needs = {job: {"result": "success" if job in selected else "skipped"} for job in ci["JOBS"]}
        needs["changes"] = {"result": "success", "outputs": {"jobs": json.dumps(selected)}}
        ci["check_result"](needs)
        for status in ["failure", "cancelled", "skipped"]:
            with self.subTest(status=status):
                needs["rust-tests"]["result"] = status
                with self.assertRaises(ValueError):
                    ci["check_result"](needs)
        needs["rust-tests"]["result"] = "success"
        del needs["rust-tests"]
        with self.assertRaises(KeyError):
            ci["check_result"](needs)
        needs["rust-tests"] = {"result": "success"}
        needs["changes"]["result"] = "failure"
        with self.assertRaises(ValueError):
            ci["check_result"](needs)
        needs["changes"]["result"] = "success"
        for jobs in [[], ["contracts", "unknown"], None]:
            needs["changes"]["outputs"]["jobs"] = json.dumps(jobs)
            with self.assertRaises(ValueError):
                ci["check_result"](needs)

    def test_ci_ready_skips_a_draft_and_runs_after_any_check_result(self):
        workflow = (SCRIPT.parent.parent / ".github/workflows/ci.yml").read_text()
        job = workflow.split("\n  ready:\n", 1)[1].split("\n\n  ", 1)[0]
        condition = next(line for line in job.splitlines() if line.startswith("    if:"))
        # always(): a failed or cancelled check must still reach the step that fails CI ready.
        self.assertIn("always()", condition)
        # A draft can't merge, and the queue runs CI ready again, so a draft reports skipped.
        self.assertIn("!github.event.pull_request.draft", condition)
        self.assertNotIn("exit 1", job)

    def test_a_red_nightly_opens_bumps_and_closes_one_issue(self):
        run = "https://example.test/run/1"
        red = {"models": {"result": "failure"}, "commit": {"result": "skipped"}, "macos-cli": {"result": "cancelled"}}
        green = {"models": {"result": "success"}, "commit": {"result": "skipped"}}
        self.assertEqual(ci["failed_jobs"](green), [])
        failed = ci["failed_jobs"](red)
        self.assertEqual(failed, ["macos-cli", "models"])
        self.assertEqual(ci["nightly_body"](red, failed, run), f"[Nightly run]({run}) failed: macos-cli (cancelled), models (failure)")

        def gh_with(open_issues):
            calls = []

            def gh(args):
                calls.append(args[1:4] if args[2] in {"comment", "close", "edit"} else args[1:3])
                return json.dumps(open_issues) if args[1:3] == ["issue", "list"] else ""
            return gh, calls

        other = {"number": 4, "title": f"Not the {ci['NIGHTLY_ISSUE']}"}
        mine = {"number": 7, "title": ci["NIGHTLY_ISSUE"]}
        report = lambda gh: ci["report_issue"](ci["NIGHTLY_ISSUE"], "red", gh)
        replace = lambda gh: ci["report_issue"](ci["NIGHTLY_ISSUE"], "red", gh, replace=True)
        close = lambda gh: ci["close_issue"](ci["NIGHTLY_ISSUE"], gh)
        for open_issues, action, last in [
            ([other], report, ["issue", "create"]),
            ([other, mine], report, ["issue", "comment", "7"]),
            ([other, mine], replace, ["issue", "edit", "7"]),
            ([other], replace, ["issue", "create"]),
            ([other, mine], close, ["issue", "close", "7"]),
            ([other], close, ["issue", "list"]),
        ]:
            with self.subTest(open_issues=open_issues, last=last):
                gh, calls = gh_with(open_issues)
                action(gh)
                self.assertEqual(calls[-1], last)

    def test_the_nightly_issue_waits_on_every_main_job(self):
        workflow = (SCRIPT.parent.parent / ".github/workflows/main.yml").read_text()
        jobs_section = workflow.split("\njobs:\n", 1)[1]
        jobs = {line[2:-1] for line in jobs_section.splitlines() if line.startswith("  ") and not line.startswith("   ")
                and line.endswith(":")}
        job = jobs_section.split("\n  nightly-issue:\n", 1)[1].split("\n\n  ", 1)[0]
        needs = next(line for line in job.splitlines() if line.startswith("    needs:"))
        listed = {name.strip() for name in needs.split("[", 1)[1].rstrip("]").split(",")}
        self.assertEqual(listed, jobs - {"nightly-issue"}, "nightly-issue must need every job in main.yml")

    def test_cloud_stage_runs_alone_and_preserves_failure(self):
        script = SCRIPT.parent.parent / "dashboard/scripts/pr-check.sh"
        with tempfile.TemporaryDirectory() as directory:
            pnpm = Path(directory) / "pnpm"
            pnpm.write_text('#!/bin/sh\nprintf "%s\\n" "$*"\nexit "${CHECK_EXIT:-0}"\n')
            pnpm.chmod(0o755)
            for status in [0, 7]:
                env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}", "CHECK_EXIT": str(status)}
                result = subprocess.run(["bash", str(script), "typecheck"], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0 if status == 0 else 1)
                self.assertIn("\ntypecheck\n", result.stdout)
                self.assertEqual(result.stdout.count("Starting "), 1)
            result = subprocess.run(["bash", str(script), "unknown"], capture_output=True)
            self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
