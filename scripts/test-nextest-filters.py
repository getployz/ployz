#!/usr/bin/env python3
import runpy
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("nextest-filters.py")))
MEMBERS = {"ployz", "ployz-build", "ployzd", "ployzd-api"}


def listing(**binaries: list[str]) -> dict:
    suites = {}
    for binary_id, names in binaries.items():
        binary_id = binary_id.replace("__", "::").replace("_", "-")
        package, _, binary = binary_id.partition("::")
        suites[binary_id] = {"package-name": package, "binary-id": binary_id, "binary-name": binary or package,
                             "kind": "test" if binary else "lib", "testcases": {name: {} for name in names}}
    return {"rust-suites": suites}


def config(filter_text: str) -> str:
    return f'[[profile.default.overrides]]\nfilter = """\n{filter_text}\n"""\npriority = 100\n'


class NextestFiltersTest(unittest.TestCase):
    def test_a_test_the_daemon_split_moved_fails(self):
        old = config("package(ployzd) & (\n  test(/^build::tests::/)\n  | test(=daemon::tests::startup)\n)")
        found = lint["problems"](old, listing(ployzd=["daemon::tests::startup", "main::tests::parse"]), MEMBERS)
        self.assertEqual(len(found), 1)
        self.assertIn("`test(/^build::tests::/)` selects no test in ployzd", found[0])

    def test_a_deleted_test_fails_only_where_its_package_is_listed(self):
        text = config("binary_id(ployz-build) & (test(=tests::kept) | test(=tests::deleted))\n"
                      "| binary_id(ployzd-api) & test(=build_tests::gone)")
        found = lint["problems"](text, listing(ployz_build=["tests::kept"]), MEMBERS)
        self.assertEqual(len(found), 1)
        self.assertIn("`test(=tests::deleted)` selects no test in ployz-build", found[0])

    def test_a_name_in_another_binary_of_the_same_package_does_not_count(self):
        text = config("binary_id(ployz::integration) & test(=cloud_init::slow)")
        found = lint["problems"](text, listing(ployz=["cloud_init::slow"], ployz__integration=["other"]), MEMBERS)
        self.assertEqual(len(found), 1)

    def test_an_unpinned_name_fails_because_no_shard_can_check_it(self):
        found = lint["problems"](config("test(=config_item::gone)"), listing(ployz=["x"]), MEMBERS)
        self.assertEqual(len(found), 1)
        self.assertIn("names no package", found[0])

    def test_a_scope_naming_a_deleted_crate_fails(self):
        found = lint["problems"](config("package(ployz-store) & test(=x)"), listing(ployz=["x"]), MEMBERS)
        self.assertEqual(len(found), 2)
        self.assertIn("`package(ployz-store)` is pinned to `ployz-store`, which is not a workspace crate", found[0])

    def test_a_predicate_the_check_cannot_read_is_reported(self):
        found = lint["problems"](config("package(ployz) & deps(ployz-core)"), listing(ployz=["x"]), MEMBERS)
        self.assertEqual(len(found), 1)
        self.assertIn("`deps(ployz-core)` is not a predicate this check reads", found[0])

    def test_live_filters_pass(self):
        text = config("binary_id(ployz::integration) & (\n  test(=cloud_init::recovery::a)\n"
                      "  | test(=cloud_init::recovery::b)\n)\n| package(ployz-build) & test(/^tests::/)")
        found = lint["problems"](
            text,
            listing(ployz__integration=["cloud_init::recovery::a", "cloud_init::recovery::b"],
                    ployz_build=["tests::x"]),
            MEMBERS,
        )
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
