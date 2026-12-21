#!/usr/bin/env python3
import json
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("comment-lint.py")))
PUBLISH = "core/crates/ployz-client/src/deploy/publish.rs"


def repo(files: dict[str, str], baseline: dict[str, int]) -> Path:
    root = Path(tempfile.mkdtemp())
    files = {**files, "scripts/comment-baseline.json": json.dumps(baseline)}
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class CommentLintTest(unittest.TestCase):
    def test_a_narrating_comment_over_the_baseline_fails(self):
        # #5495 added this to publish.rs.
        root = repo({PUBLISH: (
            "fn route() {\n"
            "    // A copy a rename left routing under another name still answers for the old one, so the\n"
            "    // publish waits for it too.\n"
            "    let n = 1; // trailing narration\n"
            "    /* a block\n"
            "       grows too */\n"
            "}\n"
        )}, {})
        self.assertEqual(lint["problems"](root), [
            f"{PUBLISH}: 5 comment lines, 5 over its 0",
        ])

    def test_kept_comments_docs_strings_and_tests_do_not_count(self):
        root = repo({
            PUBLISH: (
                "//! The publish step.\n"
                "/// Publishes a route.\n"
                "fn route() {\n"
                '    let url = "http://example.com/*";\n'
                "    // real-wait: Docker signals only through a file\n"
                "    // SAFETY: the fd is open\n"
                "    // see https://github.com/moby/moby/issues/1\n"
                "}\n"
                "#[cfg(test)]\nmod tests {\n    // a test narrates\n}\n"
            ),
            "core/crates/ployz/tests/cli.rs": "// test files are exempt\n",
            "core/crates/ployz-client/src/deploy/exec_tests/flip.rs": "// and test modules\n",
            "dashboard/src/a.tsx": "// prettier-ignore\nconst a = <div>{/* @ts-expect-error */}</div>;\n",
        }, {})
        self.assertEqual(lint["problems"](root), [])

    def test_a_file_under_its_count_must_lower_it(self):
        root = repo({PUBLISH: "fn route() {}\n"}, {PUBLISH: 2})
        self.assertEqual(lint["problems"](root), [
            f"{PUBLISH}: 0 comment lines, under its 2: lower it with python3 scripts/comment-lint.py --lower",
        ])
        lint["lower"](root)
        self.assertEqual(lint["problems"](root), [])


if __name__ == "__main__":
    unittest.main()
