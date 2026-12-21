#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

docs = runpy.run_path(str(Path(__file__).with_name("agent-docs.py")))


def repo(files: dict[str, str]) -> Path:
    root = Path(tempfile.mkdtemp())
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


def check(root: Path, removed: dict[str, str] | None = None, removed_docs: dict[str, str] | None = None) -> list[str]:
    return docs["check"](root, removed or {}, removed_docs or {})


SKILL = "---\nname: {name}\ndescription: {description}\n---\nbody\n"


class AgentDocsTest(unittest.TestCase):
    def test_a_doc_naming_a_moved_file_or_a_gone_symbol_fails(self):
        fix = "; fix the name, or if its code was removed and may return, add it to REMOVED_MAY_RETURN in " \
              "scripts/agent-docs.py with the removing PR"
        root = repo({
            "core/src/lib.rs": "pub fn plan_one_service() -> Plan { Plan }\n// drain_server moved to Cloud\n"
                               "    /// `AwaitableQuery` wraps it\n",
            "dashboard/src/plan.ts": "const p = run(); // useStoreWriter\n*seen_rows += 1;\n",
            "dashboard/src/seed-sealed.ts": "",
            "core/CODING_STANDARDS.md": "See `core/src/lib.rs`, `core/src/gone.rs`, `plan_one_service`, `scratch_rows` and `drop_live`.\n",
            ".agents/feature-map/services.md": "`plan_one_service().steps`, `Plan`, `drain_server`, `AwaitableQuery`, "
                                              "`lib.rs`, `proposals.server.ts`, `service_add`, `useStoreWriter`, "
                                              "`seen_rows`, `seed-sealed.ts` and `run_all.yml`.\n",
        })
        self.assertEqual(check(root, {"service_add": "#5483", "volume_add": "#5483", "plan_one_service": "#1",
                                      "seed-sealed.ts": "#5479"}), [
            f".agents/feature-map/services.md: `proposals.server.ts` does not exist{fix}",
            "core/CODING_STANDARDS.md: `core/src/gone.rs` does not exist",
            f".agents/feature-map/services.md: `AwaitableQuery` names no symbol in code{fix}",
            f".agents/feature-map/services.md: `drain_server` names no symbol in code{fix}",
            f"core/CODING_STANDARDS.md: `drop_live` names no symbol in code{fix}",
            f".agents/feature-map/services.md: `useStoreWriter` names no symbol in code{fix}",
            "scripts/agent-docs.py: `plan_one_service` is back in code or no doc names it; drop it from REMOVED_MAY_RETURN",
            "scripts/agent-docs.py: `seed-sealed.ts` is back in code or no doc names it; drop it from REMOVED_MAY_RETURN",
            "scripts/agent-docs.py: `volume_add` is back in code or no doc names it; drop it from REMOVED_MAY_RETURN",
        ])

    def test_a_feature_map_docs_ref_to_a_moved_page_or_heading_fails(self):
        root = repo({
            "docs/user/services/volumes.md": "# Volumes\n## Storage limits\n```sh\n# Choose a limit\n```\n## Good to know\n## Good to know\n## Good to know\n",
            "dashboard/self-host/README.md": "# Self-host\n",
            ".agents/feature-map/volumes.md": "- **Docs:** services/volumes.md#storage-limits, services/volumes.md#good-to-know-2\n"
                                              "- **Docs:** dashboard/self-host/README.md, **undocumented**\n"
                                              "- **Docs:** services/volumes.md#choose-a-limit\n"
                                              "- **Docs:** services/settings.md#memory-limit\n"
                                              "- **Docs:** services/volumes.md#share-a-volume\n",
        })
        self.assertEqual(check(root, removed_docs={"services/volumes.md#share-a-volume": "#5534",
                                                   "services/volumes.md#storage-limits": "#1", "gone.md": "#2"}), [
            ".agents/feature-map/volumes.md:3: `services/volumes.md#choose-a-limit` is no docs/user page or heading; point "
            "it at where the section moved, or if its feature was removed and may return, add it to "
            "REMOVED_DOCS_MAY_RETURN in scripts/agent-docs.py with the removing PR",
            ".agents/feature-map/volumes.md:4: `services/settings.md#memory-limit` is no docs/user page or heading; point "
            "it at where the section moved, or if its feature was removed and may return, add it to "
            "REMOVED_DOCS_MAY_RETURN in scripts/agent-docs.py with the removing PR",
            "scripts/agent-docs.py: `gone.md` is back in docs/user or no feature map names it; drop it from "
            "REMOVED_DOCS_MAY_RETURN",
            "scripts/agent-docs.py: `services/volumes.md#storage-limits` is back in docs/user or no feature map names "
            "it; drop it from REMOVED_DOCS_MAY_RETURN",
        ])

    def test_a_link_to_a_deleted_doc_fails(self):
        root = repo({".agents/skills/soak/SKILL.md": SKILL.format(name="soak", description="Use when soaking.") +
                     "See [the map](../../feature-map/README.md).\n"})
        self.assertEqual(check(root), [".agents/skills/soak/SKILL.md: `../../feature-map/README.md` does not exist"])

    def test_a_doc_naming_a_removed_command_fails(self):
        root = repo({
            "core/crates/ployz/src/handlers/verbs.rs": 'const ORG_LS: Verb = Verb::cloud(\n    "org ls",\n);\n'
                                                       'const ENV_RM: Verb = Verb::local("env rm");\n',
            "core/crates/ployz/src/handlers/env/mod.rs": '"keep" => "env keep is gone: nothing closes it.",\n',
            "dashboard/src/modules/org/invite.commands.server.ts": 'path: ["org", "invite", "ls"],\n',
            ".agents/feature-map/account.md": "`ployz org invite ls`; `ployz org invite revoke bob`; `ployz --json org ls`;\n"
                                              "`ployz env keep`; `ployz env rm x`; `ployz help`; `ployz can't pin it`; `PLOYZ_KEY=k ployz --json token ls`\n"
                                              "```sh\nployz token rm 7\n```\n",
        })
        self.assertEqual(check(root), [
            ".agents/feature-map/account.md:1: `ployz org invite revoke` is not a command; `ployz org invite` takes ls",
            ".agents/feature-map/account.md:2: `ployz token` is not a command",
            ".agents/feature-map/account.md:4: `ployz token` is not a command",
        ])

    def test_a_user_doc_naming_a_removed_command_fails(self):
        root = repo({
            "core/crates/ployz/src/handlers/verbs.rs": 'const ENV_RM: Verb = Verb::local("env rm");\n',
            "docs/user/environments/environments.md": "Run `ployz env rm x`, then `ployz env rename x y`.\n"
                                                      "On 0.4, `ployz volume failover` still works.\n",
        })
        self.assertEqual(check(root), [
            "docs/user/environments/environments.md:1: `ployz env rename` is not a command; `ployz env` takes rm",
        ])

    def test_runtime_artifacts_and_foreign_paths_are_not_repo_references(self):
        root = repo({
            ".gitignore": "dashboard/.verify/\n",
            "dashboard/x.ts": "",
            "AGENTS.md": "Logs land in `dashboard/.verify/run/vite.log`; mount `conf.d/app.conf` in your image.\n",
        })
        self.assertEqual(check(root), [])

    def test_root_instructions_and_skill_descriptions_have_a_budget(self):
        root = repo({
            "AGENTS.md": "x" * 5001,
            ".agents/skills/fine/SKILL.md": SKILL.format(name="fine", description="Use when deploying."),
            ".agents/skills/long/SKILL.md": SKILL.format(name="long", description="y" * 1025),
            ".agents/skills/renamed/SKILL.md": SKILL.format(name="old-name", description="Use when renaming."),
            ".agents/skills/folded/SKILL.md": SKILL.format(name="folded", description=">-\n  " + "z" * 1025),
            ".agents/skills/wrapped/SKILL.md": SKILL.format(name="wrapped", description='"' + "w" * 600 + "\n  " + "w" * 424 + '"'),
        })
        self.assertEqual(check(root), [
            "AGENTS.md: 5001 bytes, over the 5000-byte budget for always-loaded text",
            ".agents/skills/folded/SKILL.md: description is 1025 chars, over 1024; it loads into every session",
            ".agents/skills/long/SKILL.md: description is 1025 chars, over 1024; it loads into every session",
            ".agents/skills/renamed/SKILL.md: name 'old-name' differs from its folder",
            ".agents/skills/wrapped/SKILL.md: description is 1025 chars, over 1024; it loads into every session",
        ])


if __name__ == "__main__":
    unittest.main()
