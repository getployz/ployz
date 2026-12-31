#!/usr/bin/env python3
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

drift = runpy.run_path(str(Path(__file__).with_name("verify-drift.py")))


def skill(root, name, covers, sync, removed=(), model=""):
    path = root / ".claude/skills" / name / "SKILL.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = "".join(f"  - {covered}\n" for covered in covers)
    gone = "removed:\n" + "".join(f"  - {entry}\n" for entry in removed) if removed else ""
    path.write_text(f"---\nname: {name}\ndescription: A model.\ncovers:\n{lines}{gone}sync: {sync}\n---\n\n# {name}\n{model}")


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
            (root / "core/symbols.rs").write_text("// fn gone() {}\n/* fn gone() {} */\nuse other::moved;\npub(crate) async fn kept() {\n    moved(1);\n"
                                                 "    let local = 2;\n}\nenum E {\n    Variant(u8),\n}\n")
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
            skill(root, "verify-symbols", ["core/symbols.rs: kept, E::Variant, gone, moved, local"], sync)
            skill(root, "verify-removed", ["core/kept.rs"], sync,
                  ["core/gone.rs", "core/symbols.rs: gone", "core/moved.rs: b", "core/symbols.rs: gone, kept"])
            git("add", ".")
            git("commit", "-qm", "skills")

            problems, stale = drift["drift"](root)
            self.assertEqual(stale, [("verify-stale", sync[:10], [("core/moved.rs", [])])])
            self.assertEqual(problems, [
                "verify-bare: no covers: list in its header",
                f"verify-foreign: sync {'0' * 40} is not a commit on this branch",
                "verify-gone: covers core/gone.rs, which is not in the repository",
                "verify-removed: removed: lists core/moved.rs: b, which is back; move it under covers: and bring the model "
                "in line",
                "verify-removed: removed: lists core/symbols.rs: gone, kept, which is back; move it under covers: and "
                "bring the model in line",
                "verify-symbols: covers gone in core/symbols.rs, which no longer defines it; point covers: at what "
                "replaced it and bring the model in line, or move the entry under removed:",
                "verify-symbols: covers moved in core/symbols.rs, which no longer defines it; point covers: at what "
                "replaced it and bring the model in line, or move the entry under removed:",
                "verify-symbols: covers local in core/symbols.rs, which no longer defines it; point covers: at what "
                "replaced it and bring the model in line, or move the entry under removed:",
                "verify-unsynced: empty sync:; set it to the commit you last checked the model against",
            ])

    def test_lists_only_the_covered_functions_whose_code_changed_since_sync(self):
        before = """impl Lease {
    // Lasts a minute.
    pub fn renew(
        &self,
        id: u64,
    ) -> Result<(), Error>
    where
        Self: Sized,
    {
        if id == 0 {
            *self.last = 1;
        }
        self.write("a } b")
    }

    fn release(&self) {
        self.write("released");
    }

    fn caller(&self) {
        self.renew(1);
    }
}

trait Leaving {
    fn withdraw(&self, id: u64)
    -> Result<(), Error>;

    fn target(&self) -> u64;
}

pub enum Work {
    Create(u64),
    Stop,
}

pub const TTL: Duration =
    Duration::from_secs(60);

#[cfg(test)]
mod tests {
    fn proves_nothing() {}
}
"""
        script = "export const gate = Effect.fn(\"gate\")(function* (id: string) {\n  return yield* ask(`${id}`);\n});\n"
        run = "#!/usr/bin/env python3\nstart(\n    *names,\n)\n"
        edits = [
            ("a comment", "Lasts a minute.", "Lasts two minutes.", []),
            ("a test", "fn proves_nothing() {}", "fn proves_something() {}", []),
            ("another function", 'self.write("released");', 'self.forget("released");', [("core/lease.rs", [])]),
            ("the method after a wrapped signature", "fn target(&self) -> u64;", "fn target(&self) -> u32;", [("core/lease.rs", [])]),
            ("a line a script starts with *", "*names", "*others", [("core/run", [])]),
            ("a caller", "self.renew(1);", "self.renew(2);", [("core/lease.rs", [])]),
            ("a line past the where clause", "*self.last = 1;", "*self.last = 2;", [("core/lease.rs", ["Lease::renew"]), ("core/lease.rs", [])]),
            ("the last line", 'self.write("a } b")', 'self.write("a } c")', [("core/lease.rs", ["Lease::renew"]), ("core/lease.rs", [])]),
            ("a variant", "Create(u64)", "Create(u32)", [("core/lease.rs", ["Work::Create"]), ("core/lease.rs", [])]),
            ("a const's value", "from_secs(60)", "from_secs(90)", [("core/lease.rs", ["TTL"]), ("core/lease.rs", [])]),
            ("a script's function", "ask(`${id}`)", "tell(`${id}`)", [("core/gate.ts", ["gate"])]),
        ]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            git = lambda *args: subprocess.run(["git", *args], cwd=root, check=True, capture_output=True,
                                               text=True).stdout.strip()
            git("init", "-q")
            git("config", "user.email", "test@example.test")
            git("config", "user.name", "test")
            (root / "core").mkdir()
            for edit, old, new, expected in edits:
                with self.subTest(edit):
                    (root / "core/lease.rs").write_text(before)
                    (root / "core/gate.ts").write_text(script)
                    (root / "core/run").write_text(run)
                    git("add", ".")
                    git("commit", "-qm", "before", "--allow-empty")
                    sync = git("rev-parse", "HEAD")
                    (root / "core/lease.rs").write_text(before.replace(old, new))
                    (root / "core/gate.ts").write_text(script.replace(old, new))
                    (root / "core/run").write_text(run.replace(old, new))
                    skill(root, "verify-lease", ["core/lease.rs: Lease::renew, Leaving::withdraw, Work::Create, TTL", "core/gate.ts: gate",
                                                 "core/lease.rs", "core/run"], sync)
                    git("add", ".")
                    git("commit", "-qm", edit)
                    self.assertEqual(drift["drift"](root), ([], [("verify-lease", sync[:10], expected)] if expected else []))

    def test_lists_models_no_skill_names_or_only_those_added_since_a_base(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            git = lambda *args: subprocess.run(["git", *args], cwd=root, check=True, capture_output=True,
                                               text=True).stdout.strip()
            git("init", "-q")
            git("config", "user.email", "test@example.test")
            git("config", "user.name", "test")
            models = root / "core/crates/ployz-verify/src"
            models.mkdir(parents=True)
            (models / "lib.rs").write_text("#[cfg(test)]\nmod harness;\n#[cfg(test)]\nmod old;\nmod named;\n")
            git("add", ".")
            git("commit", "-qm", "base")
            base = git("rev-parse", "HEAD")
            (models / "lib.rs").write_text((models / "lib.rs").read_text() + "mod fresh;\n")
            skill(root, "verify-named", ["core/crates/ployz-verify/src/lib.rs"], base,
                  model="The model in core/crates/ployz-verify/src/named.rs.\n")
            git("add", ".")
            git("commit", "-qm", "fresh")

            orphan = "core/crates/ployz-verify/src/{}.rs: no verify skill names it; write one with covers: and sync:"
            self.assertEqual(drift["drift"](root)[0], [orphan.format("fresh"), orphan.format("old")])
            self.assertEqual(drift["drift"](root, base)[0], [orphan.format("fresh")])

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
