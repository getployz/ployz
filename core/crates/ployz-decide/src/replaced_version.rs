//! Whether a signed version may still make a new copy after another took its Service over.
//!
//! A version is replaced once a copy created after its last run has gone In and no Server
//! holds a copy of it. So a version that runs, or waits stopped for a Restore, always makes
//! more copies, one whose Deploy failed can be sent again, and one that never ran is never
//! replaced, whatever its signer's clock said.

use ployz_core::VersionMemory;

/// Whether what each Server remembers of one version says it was replaced.
#[must_use]
pub fn replaced(memories: impl IntoIterator<Item = VersionMemory>) -> bool {
    let mut held = false;
    let mut last_run = None;
    let mut overtaken = None;
    for memory in memories {
        held |= memory.held;
        last_run = last_run.max(memory.last_run);
        overtaken = overtaken.max(memory.overtaken);
    }
    !held && last_run.is_some() && overtaken > last_run
}

#[cfg(test)]
mod tests {
    use ployz_core::{VersionMemory, authority::Timestamp};

    use super::replaced;

    fn memory(last_run: Option<u64>, held: bool, overtaken: Option<u64>) -> VersionMemory {
        let at = |millis: Option<u64>| millis.map(|at| Timestamp::from_millis(at).unwrap());
        VersionMemory {
            last_run: at(last_run),
            held,
            overtaken: at(overtaken),
        }
    }

    #[test]
    fn a_version_is_replaced_by_a_later_copy_wherever_each_ran() {
        let nothing = memory(None, false, None);
        for (why, memories, expected) in [
            ("never ran", vec![memory(None, false, Some(5))], false),
            (
                "nothing later",
                vec![memory(Some(5), false, Some(4))],
                false,
            ),
            (
                "replaced here",
                vec![nothing, memory(Some(4), false, Some(5))],
                true,
            ),
            (
                "replaced on another Server",
                vec![memory(Some(4), false, None), memory(None, false, Some(5))],
                true,
            ),
            (
                "still held on another Server",
                vec![memory(Some(4), false, Some(5)), memory(Some(4), true, None)],
                false,
            ),
            (
                "moved after the later copy",
                vec![
                    memory(Some(4), false, Some(5)),
                    memory(Some(6), false, None),
                ],
                false,
            ),
        ] {
            assert_eq!(replaced(memories), expected, "{why}");
        }
    }
}
