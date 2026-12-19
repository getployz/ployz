#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

size = runpy.run_path(str(Path(__file__).with_name("docs-size.py")))


def repo(files: dict[str, int]) -> Path:
    root = Path(tempfile.mkdtemp())
    for rel, n in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text("x" * n)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class DocsSizeTest(unittest.TestCase):
    def test_a_page_past_its_ceiling_or_a_ceiling_with_no_page_fails(self):
        root = repo({"docs/user/a.md": 101, "docs/user/b/c.md": 100, "docs/user/new.md": 16_001,
                     "docs/user/STYLE.md": 20_000, "docs/user/reference/cli/server.md": 20_000})
        self.assertEqual(size["check"](root, {"a.md": 100, "b/c.md": 100, "gone.md": 5}), [
            "docs/user/a.md: 101 bytes, over its 100-byte ceiling; rewrite or delete instead of adding, see docs/user/STYLE.md",
            "docs/user/new.md: 16001 bytes, over its 16000-byte ceiling; rewrite or delete instead of adding, see docs/user/STYLE.md",
            "scripts/docs-size.py: `gone.md` is no page; drop its ceiling",
        ])


if __name__ == "__main__":
    unittest.main()
