#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("helper-copies-lint.py")))


def repo(files: dict[str, str]) -> Path:
    root = Path(tempfile.mkdtemp())
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class HelperCopiesLintTest(unittest.TestCase):
    def test_a_copied_helper_fails_and_names_its_home(self):
        root = repo({
            "core/crates/ployz/src/handlers/preview.rs": "fn short(c: &CommitSha) -> String { c.as_str().chars().take(7).collect() }\n",
            "dashboard/src/modules/deploy-approval/change-summary.tsx": "const short = (commit: string) => commit.slice(0, 7);\n",
            "dashboard/src/components/inbox/inbox-button.tsx": "const plural = (n: number, one: string) => `${n} ${one}`;\n",
        })
        self.assertEqual(lint["problems"](root), [
            "core/crates/ployz/src/handlers/preview.rs:1: `.chars().take(7)` copies core/crates/ployz-ui/src/table.rs; "
            "use CommitSha::short() for a commit, or ui::short_image_digest() for an image digest",
            "dashboard/src/modules/deploy-approval/change-summary.tsx:1: `.slice(0, 7)` copies dashboard/src/lib/short-sha.ts; "
            "use shortSha() or shortDigest() from #/lib/short-sha",
            "dashboard/src/components/inbox/inbox-button.tsx:1: `const plural` copies dashboard/src/lib/plural.ts; "
            "import plural from #/lib/plural",
        ])

    def test_homes_tests_and_callers_pass(self):
        root = repo({
            "core/crates/ployz-ui/src/table.rs": "pub fn short_image_digest(d: &str) -> &str { d.get(..7).unwrap_or(d) }\n",
            "core/crates/ployz/src/handlers/preview_tests.rs": "assert_eq!(head.short(), &H[..7]); let _ = h.get(..7);\n",
            "dashboard/src/lib/short-sha.ts": "export const shortSha = (sha: string) => sha.slice(0, 7);\n",
            "dashboard/src/lib/short-sha.test.ts": "expect(x.slice(0, 7)).toBe(shortSha(x));\n",
            "dashboard/src/modules/config-store/store-applied.ts": "export const from = (c: string) => shortSha(c);\n",
        })
        self.assertEqual(lint["problems"](root), [])


if __name__ == "__main__":
    unittest.main()
