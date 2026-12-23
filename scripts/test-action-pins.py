#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("action-pins.py")))
SHA = "11d5960a326750d5838078e36cf38b85af677262"


def flagged(line: str, path: str = ".github/workflows/ci.yml") -> bool:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / path).parent.mkdir(parents=True)
        (root / path).write_text(f"jobs:\n{line}\n")
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        return bool(lint["problems"](root))


class ActionPinsTest(unittest.TestCase):
    def test_an_action_that_can_move_fails(self):
        for line in [
            "      - uses: actions/checkout@v4",
            "      - uses: actions/checkout@main # v4.4.0",
            f"      - uses: actions/checkout@{SHA[:12]} # v4.4.0",
            f"      - uses: actions/checkout@{SHA}",
            "      - uses: getployz/build@v1",
            "      - uses: docker://alpine:3",
            "        uses: 'actions/checkout@v4'",
            "      - {name: x, uses: actions/checkout@v4}",
            '      - "uses": actions/checkout@v4',
            "      - uses:\n          actions/checkout@v4",
            "    uses: other/repo/.github/workflows/build.yml@v1",
        ]:
            with self.subTest(line=line):
                self.assertTrue(flagged(line))
        self.assertTrue(flagged("    - uses: actions/cache@v4", ".github/actions/setup/action.yml"))

    def test_a_pinned_or_local_action_passes(self):
        for line in [
            f"      - uses: actions/checkout@{SHA} # v4.4.0",
            f"        uses: github/codeql-action/init@{SHA} # v3",
            f"      - uses: getployz/build@{SHA}",
            "      - uses: ./.github/actions/setup-rust",
            "    uses: ./.github/workflows/cloud.yml",
            "      # uses: actions/checkout@v4",
        ]:
            with self.subTest(line=line):
                self.assertFalse(flagged(line))

    def test_a_checkout_of_a_bare_name_fails(self):
        for line in [
            "          ref: ${{ env.RELEASE_TAG }}",
            "          ref: ${{ inputs.release-tag || github.sha }}",
            "          ref: ${{ github.ref_name }}",
            "          ref: 'v1.2.3'",
            "        with: {fetch-depth: 0, ref: v1.2.3}",
            "          ref: >-\n            ${{ inputs.tag }}",
            "      commit: ${{ inputs.tag || github.ref_name }}",
            "          ref:\n            v1.2.3",
            "          ref: # the tag\n\n            # to build\n            ${{ inputs.tag }}",
            f"          ref: {SHA[:12]}",
        ]:
            with self.subTest(line=line):
                self.assertTrue(flagged(line))

    def test_a_checkout_of_a_commit_or_full_ref_passes(self):
        for line in [
            "          ref: ${{ inputs.commit || github.sha }}",
            "          ref: ${{ needs.tag.outputs.sha }}",
            "          ref: refs/tags/${{ env.RELEASE_TAG }}",
            "      commit:\n        type: string",
            "          ref:\n          path: core",
            "          ref:\n            ${{ needs.tag.outputs.sha }}",
            f"          ref: {SHA}",
            f"          ref: {SHA} # v1.2.3",
        ]:
            with self.subTest(line=line):
                self.assertFalse(flagged(line))


if __name__ == "__main__":
    unittest.main()
