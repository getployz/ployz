#!/usr/bin/env python3
"""Release channels and downloads follow install.sh's PLOYZ_CHANNEL_URL and PLOYZ_GITHUB_URL."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import releases  # noqa: E402


class Channel(unittest.TestCase):
    def resolved_from(self, environment):
        asked = []

        def commands(argv):
            asked.append(argv[-1])
            return subprocess.CompletedProcess(argv, 0, stdout=b"v0.3.4\n")

        with tempfile.TemporaryDirectory() as core, mock.patch.dict(os.environ, environment, clear=True):
            Path(core, "Cargo.toml").write_text('[workspace.package]\nversion = "0.3.3"\n')
            self.assertEqual(releases.resolve("stable", commands, Path(core)), "0.3.4")
        return asked

    def test_a_channel_resolves_on_ployz_sh_by_default(self):
        self.assertEqual(self.resolved_from({}), ["https://ployz.sh/v0/stable"])
        self.assertEqual(self.resolved_from({"PLOYZ_CHANNEL_URL": ""}), ["https://ployz.sh/v0/stable"])

    def test_a_channel_resolves_on_its_minor_line_from_0_4(self):
        def resolved(workspace, published):
            asked = []

            def commands(argv):
                asked.append(argv[-1])
                return subprocess.CompletedProcess(argv, 0, stdout=f"v{published}\n".encode())

            with tempfile.TemporaryDirectory() as core, mock.patch.dict(os.environ, {}, clear=True):
                Path(core, "Cargo.toml").write_text(f'[workspace.package]\nversion = "{workspace}"\n')
                return releases.resolve("beta", commands, Path(core)), asked

        self.assertEqual(resolved("0.5.0-beta.1", "0.5.0-beta.2"), ("0.5.0-beta.2", ["https://ployz.sh/v0.5/beta"]))
        self.assertEqual(resolved("0.4.4", "0.4.5"), ("0.4.5", ["https://ployz.sh/v0.4/beta"]))
        self.assertEqual(resolved("1.0.0-beta.1", "1.2.0"), ("1.2.0", ["https://ployz.sh/v1/beta"]))
        for workspace, published in [("0.5.0-beta.1", "0.4.4"), ("0.5.0-beta.1", "1.0.0"), ("0.4.4", "0.5.0")]:
            with self.subTest(workspace=workspace, published=published), self.assertRaises(RuntimeError):
                resolved(workspace, published)

    def test_a_line_without_a_release_names_its_channel(self):
        def commands(argv):
            return subprocess.CompletedProcess(argv, 0, stdout=b"#!/bin/sh\n\nset -eu\n")

        with tempfile.TemporaryDirectory() as core, mock.patch.dict(os.environ, {}, clear=True):
            Path(core, "Cargo.toml").write_text('[workspace.package]\nversion = "0.5.0-beta.1"\n')
            with self.assertRaisesRegex(RuntimeError, r"^ployz\.sh/v0\.5/stable names no release; pass an exact version$"):
                releases.resolve("stable", commands, Path(core))

    def test_a_channel_resolves_where_ployz_channel_url_says(self):
        self.assertEqual(
            self.resolved_from({"PLOYZ_CHANNEL_URL": "https://channels.example.test/"}),
            ["https://channels.example.test/v0/stable"],
        )


class Download(unittest.TestCase):
    def base(self, environment):
        with mock.patch.dict(os.environ, environment, clear=True):
            return releases.download_base("0.3.4")

    def test_a_release_downloads_from_ployz_github_url(self):
        self.assertEqual(self.base({}), "https://github.com/getployz/ployz/releases/download/v0.3.4/")
        self.assertEqual(self.base({"PLOYZ_GITHUB_URL": ""}), "https://github.com/getployz/ployz/releases/download/v0.3.4/")
        self.assertEqual(
            self.base({"PLOYZ_GITHUB_URL": "https://staging.example.test/ployz/"}),
            "https://staging.example.test/ployz/releases/download/v0.3.4/",
        )

    @mock.patch("platform.system", return_value="Linux")
    def test_exact_releases_select_only_their_own_daemon_archive(self, _system):
        for machine, arch in [("x86_64", "amd64"), ("aarch64", "arm64")]:
            with mock.patch("platform.machine", return_value=machine):
                for version, prefix in [("0.3.4", "ployzd"), ("0.4.4", "ployzd"), ("0.5.0-beta.1", "ployzd_v1"), ("1.0.0-beta.1", "ployzd_v1")]:
                    with self.subTest(machine=machine, version=version):
                        self.assertEqual(releases.release_archive("ployzd", version)[0], f"{prefix}_linux_{arch}.tar.gz")
                        self.assertEqual(releases.release_archive("ployz", version)[0], f"ployz_linux_{arch}.tar.gz")

    def staged(self, environment):
        with mock.patch.dict(os.environ, environment, clear=True):
            return releases.staged(), releases.mirror_environment()

    def test_a_staged_release_caches_apart_and_reaches_the_guest_installer(self):
        self.assertEqual(self.staged({}), ("", []))
        self.assertEqual(self.staged({"PLOYZ_GITHUB_URL": "https://github.com/getployz/ployz/"}), ("", []))
        suffix, environment = self.staged({"PLOYZ_GITHUB_URL": "https://staging.example.test/ployz"})
        self.assertRegex(suffix, r"^-[0-9a-f]{12}$")
        self.assertEqual(environment, ["PLOYZ_GITHUB_URL=https://staging.example.test/ployz"])


if __name__ == "__main__":
    unittest.main()
