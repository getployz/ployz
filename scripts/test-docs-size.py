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

    def test_a_ceiling_over_the_budget_can_not_rise(self):
        root = repo({"docs/user/big.md": 20_100, "docs/user/small.md": 900, "docs/user/new.md": 17_000,
                     "docs/user/moved.md": 18_000})
        base = {"big.md": 20_000, "small.md": 800, "old.md": 18_000}
        ceilings = {"big.md": 20_100, "small.md": 900, "new.md": 17_000, "moved.md": 18_000}
        self.assertEqual(size["check"](root, ceilings, base), [
            "scripts/docs-size.py: `big.md` ceiling rises from 20000 to 20100, over the 16000-byte budget; a page over "
            "its budget can only shrink, so rewrite the paragraph you touched instead, see docs/user/STYLE.md",
        ])
        del base["old.md"]
        self.assertEqual(size["check"](root, ceilings, base)[1:], [
            "scripts/docs-size.py: `moved.md` ceiling rises from 16000 to 18000, over the 16000-byte budget; a page over "
            "its budget can only shrink, so rewrite the paragraph you touched instead, see docs/user/STYLE.md",
            "scripts/docs-size.py: `new.md` ceiling rises from 16000 to 17000, over the 16000-byte budget; a page over "
            "its budget can only shrink, so rewrite the paragraph you touched instead, see docs/user/STYLE.md",
        ])


if __name__ == "__main__":
    unittest.main()
