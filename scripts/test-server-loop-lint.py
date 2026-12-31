#!/usr/bin/env python3
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path

lint = runpy.run_path(str(Path(__file__).with_name("server-loop-lint.py")))
REL = "core/crates/ployz-client/src/deploy/approvals.rs"
ONE_AT_A_TIME = """
async fn of(&self) {
    for server in &self.servers {
        let read = self.client.clone()
            .call::<op::ListServiceVersions>(request, Call::read().to(&MachineTarget::from(server)))
            .await;
    }
}
"""
ONE_TARGET_AT_A_TIME = """
async fn of(&self) {
    for target in &self.targets {
        self.client.call_shared::<op::Inspect>(request, Call::target_read_once(target)).await;
    }
}
"""
THROUGH_THE_FLEET = """
async fn no_copies<F: Fleet>(fleet: &F) {
    for machine in every {
        let Ok(inventory) = fleet.copies(*machine, lease).await else {
            continue;
        };
    }
}
"""
AT_ONCE = """
async fn of(&self) {
    for server in &self.servers {
        reads.spawn(async move {
            client.call::<op::ListServiceVersions>(request, Call::target_read(&MachineTarget::from(server))).await
        });
    }
    for capability in NEEDED {
        client.supports(Some(&target), capability).await?;
    }
}
#[cfg(test)]
mod tests {
""" + ONE_AT_A_TIME + "}\n"


def problems(text, allowed=None):
    root = Path(tempfile.mkdtemp())
    (root / REL).parent.mkdir(parents=True)
    (root / REL).write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return lint["problems"](root, allowed or {})


class ServerLoopLintTest(unittest.TestCase):
    def test_a_loop_that_waits_for_each_server_fails(self):
        for loop in (ONE_AT_A_TIME, ONE_TARGET_AT_A_TIME, THROUGH_THE_FLEET):
            self.assertEqual(len(problems(loop)), 1, loop)

    def test_reads_at_once_one_server_asked_twice_and_tests_pass(self):
        self.assertEqual(problems(AT_ONCE), [])

    def test_a_listed_loop_passes_until_it_is_gone(self):
        self.assertEqual(problems(ONE_AT_A_TIME, {(REL, "of"): "why"}), [])
        self.assertEqual(len(problems(AT_ONCE, {(REL, "of"): "why"})), 1)


if __name__ == "__main__":
    unittest.main()
