#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("clippy-configs.py")))
SOURCE = """root = ["tls"]

[crates]
ployz = ["tls", "masked-output"]
ployz-ui = ["tls", "masked-output?"]
ployz-core = ["tls"]

[bans]
tls = [
    { path = "reqwest::get", reason = "use ployz_core::http_client()" },
]
masked-output = [
    { path = "std::io::stdout", reason = "write through ployz_ui" },
    { path = "ployz_ui::out::Run::call", reason = "only Verb::call" },
]
"""


def repo(source: str = SOURCE) -> Path:
    root = Path(tempfile.mkdtemp())
    (root / "core/clippy-bans.toml").parent.mkdir(parents=True)
    (root / "core/clippy-bans.toml").write_text(source)
    for crate in ("ployz", "ployz-ui", "ployz-core"):
        (root / "core/crates" / crate).mkdir(parents=True)
        (root / "core/crates" / crate / "Cargo.toml").write_text("")
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    return root


class ClippyConfigsTest(unittest.TestCase):
    def test_written_configs_check_clean_and_unresolved_groups_allow_invalid_paths(self):
        root = repo()
        self.assertEqual(lint["write"](root), [])
        self.assertEqual(lint["problems"](root), [])
        self.assertFalse((root / "core/crates/ployz-core/clippy.toml").exists())
        self.assertIn('{ path = "ployz_ui::out::Run::call", allow-invalid = true, reason = "only Verb::call" },',
                      (root / "core/crates/ployz-ui/clippy.toml").read_text())
        self.assertIn('{ path = "ployz_ui::out::Run::call", reason = "only Verb::call" },',
                      (root / "core/crates/ployz/clippy.toml").read_text())

    def test_a_ban_added_to_one_copy_by_hand_fails(self):
        root = repo()
        lint["write"](root)
        ui = root / "core/crates/ployz-ui/clippy.toml"
        ui.write_text(ui.read_text().replace(
            "]\n", '    { path = "std::io::IsTerminal::is_terminal", reason = "use ployz_ui::unasked()" },\n]\n'))
        self.assertEqual(lint["problems"](root), [
            "core/crates/ployz-ui/clippy.toml is not what core/clippy-bans.toml generates: edit "
            "core/clippy-bans.toml, then run python3 scripts/clippy-configs.py",
        ])

    def test_a_new_crate_without_an_entry_fails_and_names_the_fix(self):
        root = repo()
        lint["write"](root)
        (root / "core/crates/ployz-connect").mkdir()
        (root / "core/crates/ployz-connect/Cargo.toml").write_text("")
        found = lint["problems"](root)
        self.assertEqual(len(found), 1)
        self.assertTrue(found[0].startswith("core/crates/ployz-connect has no entry under [crates]"))

    def test_a_hand_written_config_and_an_unknown_group_fail(self):
        root = repo(SOURCE.replace('ployz-core = ["tls"]', 'ployz-core = ["tls", "host-programs"]'))
        self.assertEqual(lint["write"](root), [
            "core/clippy-bans.toml: ployz-core names `host-programs`, which is not under [bans]",
        ])
        root = repo()
        lint["write"](root)
        (root / "core/crates/ployz-core/clippy.toml").write_text("disallowed-methods = []\n")
        self.assertEqual(lint["problems"](root), [
            "core/crates/ployz-core/clippy.toml is not generated from core/clippy-bans.toml: list its crate's ban "
            "groups there, then run python3 scripts/clippy-configs.py",
        ])


if __name__ == "__main__":
    unittest.main()
