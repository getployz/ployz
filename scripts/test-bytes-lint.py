#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from collections import Counter
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("bytes-lint.py")))


def repo(files: dict[str, str]) -> Path:
    root = Path(tempfile.mkdtemp())
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class BytesLintTest(unittest.TestCase):
    def test_a_raw_byte_count_in_a_message_fails(self):
        root = repo({
            "core/crates/ployz-model/src/pool.rs":
                'fn m(n: u64) -> String { format!("The Pool needs {n} bytes") }\n'
                'fn p(n: u64) -> String { format!("a {}-byte bound", n) }\n',
            "dashboard/src/modules/pool.ts": "export const m = (n: number) => `needs ${n} bytes`;\n",
        })
        self.assertEqual(len(lint["problems"](root, Counter())), 2)

    def test_formatted_sizes_tests_and_comments_pass(self):
        root = repo({
            "core/crates/ployz-model/src/pool.rs":
                'fn m(n: u64) -> String { format!("The Pool needs {}", Bytes(n)) }\n'
                '// Prints "{n} bytes" no more.\n'
                '#[cfg(test)]\nmod t { fn f(n: u64) { assert!(n < 9, "{n} bytes"); } }\n',
            "core/crates/ployz-model/src/pool_tests.rs": 'fn f(n: u64) { assert!(n < 9, "{n} bytes"); }\n',
            "dashboard/src/modules/pool.ts": "export const m = (n: number) => `needs ${bytesText(n)}`;\n",
            "dashboard/src/modules/pool.test.ts": "expect(`${n} bytes`).toBe(\"\");\n",
        })
        self.assertEqual(lint["problems"](root, Counter()), [])


if __name__ == "__main__":
    unittest.main()
