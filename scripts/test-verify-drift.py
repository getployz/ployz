#!/usr/bin/env python3
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

drift = runpy.run_path(str(Path(__file__).with_name("verify-drift.py")))


def skill(root, name, covers, sync):
    path = root / ".claude/skills" / name / "SKILL.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = "".join(f"  - {covered}\n" for covered in covers)
    path.write_text(f"---\nname: {name}\ndescription: A model.\ncovers:\n{lines}sync: {sync}\n---\n\n# {name}\n")


class VerifyDriftTest(unittest.TestCase):
    def test_lists_skills_whose_covered_code_changed_since_sync_or_with_no_sync(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            git = lambda *args: subprocess.run(["git", *args], cwd=root, check=True, capture_output=True,
                                               text=True).stdout.strip()
            git("init", "-q")
            git("config", "user.email", "test@example.test")
            git("config", "user.name", "test")
            (root / "core").mkdir()
            for name in ["moved.rs", "kept.rs"]:
                (root / "core" / name).write_text("fn a() {}\n")
            git("add", ".")
            git("commit", "-qm", "base")
            sync = git("rev-parse", "HEAD")
            (root / "core/moved.rs").write_text("fn b() {}\n")
            git("commit", "-qam", "change moved.rs")

            skill(root, "verify-stale", ["core/moved.rs"], sync)
            skill(root, "verify-fresh", ["core/kept.rs"], sync)
            skill(root, "verify-unsynced", ["core/kept.rs"], "")
            skill(root, "verify-gone", ["core/gone.rs"], sync)
            skill(root, "verify-bare", [], "")
            skill(root, "verify-foreign", ["core/kept.rs"], "0" * 40)
            git("add", ".")
            git("commit", "-qm", "skills")

            problems, stale, unsynced = drift["drift"](root)
            self.assertEqual(stale, [(1, "verify-stale", sync[:10])])
            self.assertEqual(unsynced, ["verify-unsynced"])
            self.assertEqual(problems, [
                "verify-bare: no covers: list in its header",
                f"verify-foreign: sync {'0' * 40} is not a commit on this branch",
                "verify-gone: covers core/gone.rs, which is not in the repository",
            ])

    def test_lists_screenshots_whose_covered_code_changed_since_taken_and_unlisted_images(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            git = lambda *args: subprocess.run(["git", *args], cwd=root, check=True, capture_output=True,
                                               text=True).stdout.strip()
            git("init", "-q")
            git("config", "user.email", "test@example.test")
            git("config", "user.name", "test")
            images = root / "docs/user/images"
            images.mkdir(parents=True)
            (root / "dashboard").mkdir()
            for name in ["moved.tsx", "kept.tsx"]:
                (root / "dashboard" / name).write_text("export {}\n")
            for name in ["stale.png", "fresh.png", "unlisted.png", "bare.png", "gone.png"]:
                (images / name).write_bytes(b"png")
            (images / "manifest.json").write_text(json.dumps({
                "stale.png": {"covers": ["dashboard/moved.tsx"]},
                "fresh.png": {"covers": ["dashboard/kept.tsx"]},
                "bare.png": {"covers": []},
                "gone.png": {"covers": ["dashboard/gone.tsx"]},
                "deleted.png": {"covers": ["dashboard/kept.tsx"]},
            }))
            shots = root / "dashboard/scripts/docs-shots"
            shots.mkdir(parents=True)
            (shots / "shots.json").write_text(json.dumps([
                {"image": name} for name in ["stale.png", "fresh.png", "unlisted.png", "bare.png", "renamed.png"]
            ]))
            git("add", ".")
            git("commit", "-qm", "base")
            taken = git("rev-parse", "HEAD")
            (root / "dashboard/moved.tsx").write_text("export const a = 1\n")
            git("commit", "-qam", "change moved.tsx")

            problems, stale = drift["screenshots"](root)
            self.assertEqual(stale, [(1, "stale.png", taken[:10])])
            self.assertEqual(problems, [
                "docs/user/images/unlisted.png: no entry in manifest.json",
                "docs/user/images/manifest.json: deleted.png is not an image there",
                "dashboard/scripts/docs-shots/shots.json: no entry for gone.png",
                "dashboard/scripts/docs-shots/shots.json: renamed.png is not an image in docs/user/images",
                "docs/user/images/manifest.json: bare.png has no covers",
                "docs/user/images/gone.png: covers dashboard/gone.tsx, which is not in the repository",
            ])


if __name__ == "__main__":
    unittest.main()
