#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from collections import Counter
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("membership-lint.py")))


def repo(files: dict[str, str]) -> Path:
    root = Path(tempfile.mkdtemp())
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class MembershipLintTest(unittest.TestCase):
    def test_a_planner_that_reads_down_as_unreachable_fails(self):
        root = repo({"core/crates/ployz/src/deploy/planning.rs":
                     "fn away(m: &M) -> bool { m.membership == MembershipObservation::Down }\n"})
        self.assertEqual(len(lint["problems"](root, Counter())), 1)

    def test_a_comparison_after_a_test_module_still_counts(self):
        root = repo({"core/crates/ployz/src/deploy/planning.rs":
                     "#[cfg(test)]\nmod planning_tests;\n#[cfg(test)]\nmod inline { fn f() { let _ = {}; } }\n"
                     "fn away(m: &M) -> bool { m.membership == MembershipObservation::Down }\n"})
        self.assertEqual(len(lint["problems"](root, Counter())), 1)

    def test_invites_rpc_tests_and_allowed_wording_pass(self):
        root = repo({
            "core/crates/ployz/src/deploy/planning.rs": "fn away(m: &M) -> bool { !m.invites_rpc() }\n"
                                                        "#[cfg(test)]\nmod t { fn f(m: M) { m.membership == MembershipObservation::Down; } }\n",
            "core/crates/ployz/src/deploy/planning_tests.rs": "fn f(m: M) { assert!(m.membership == MembershipObservation::Down) }\n",
            "core/crates/ployz/src/service_move.rs": "fn why(m: &M) -> W { if m.membership == ployz_core::MembershipObservation::Down { W::Down } else { W::Unreached } }\n",
        })
        self.assertEqual(lint["problems"](root, Counter({"core/crates/ployz/src/service_move.rs": 1})), [])


if __name__ == "__main__":
    unittest.main()
