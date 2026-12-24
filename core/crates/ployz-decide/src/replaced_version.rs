//! Whether a signed version may still make a new copy after another took its Service over.
//!
//! A version is replaced once a copy created after its last run has gone In and no Server
//! holds a copy of it. So a version that runs, or waits stopped for a Restore, always makes
//! more copies, one whose Deploy failed can be sent again, and one that never ran is never
//! replaced, whatever its signer's clock said.
//!
//! A copy of what already serves alone takes over from nothing, whether a drain moved it, a
//! lost one was made again or a person sent it again. So it counts as made when the copy it
//! repeats was. While anything else serves too, as when a Deploy stopped halfway, the same
//! copy finishes a takeover, and counts as made now. Either way it runs under every version
//! of the copies it repeats.

use ployz_core::{
    ServingCopy, VersionMemory,
    authority::{PayloadDigest, Timestamp, VersionId},
};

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

/// What a new copy takes from the copies already serving that run the same thing.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Repeated {
    /// When the first of them was made, if nothing else serves. `None` counts as made now.
    pub since: Option<Timestamp>,
    pub versions: Vec<VersionId>,
}

/// What a new copy of `digest` repeats of the copies `serving`.
#[must_use]
pub fn repeats(digest: PayloadDigest, serving: &[ServingCopy]) -> Repeated {
    let same = || (serving.iter()).filter(|copy| copy.digest == Some(digest));
    let mut versions = Vec::new();
    for version in same().flat_map(|copy| &copy.versions) {
        if !versions.contains(version) {
            versions.push(*version);
        }
    }
    let alone = same().count() == serving.len();
    Repeated {
        since: same().map(|copy| copy.since).max().filter(|_| alone),
        versions,
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        ServingCopy, VersionMemory,
        authority::{PayloadDigest, Timestamp, VersionId},
    };

    use super::{Repeated, repeats, replaced};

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

    #[test]
    fn a_copy_takes_over_from_nothing_only_when_it_repeats_what_serves_alone() {
        let digest = |byte| PayloadDigest::from_bytes([byte; 32]);
        let version = |byte| VersionId::from_bytes([byte; 32]);
        let at = |millis| Timestamp::from_millis(millis).unwrap();
        let copy = |of: Option<u8>, since, versions: &[u8]| ServingCopy {
            digest: of.map(digest),
            since: at(since),
            versions: versions.iter().copied().map(version).collect(),
        };
        let repeated = |since: Option<u64>, versions: &[u8]| Repeated {
            since: since.map(at),
            versions: versions.iter().copied().map(version).collect(),
        };
        for (why, serving, expected) in [
            ("nothing serves", vec![], repeated(None, &[])),
            (
                "it serves on two Servers",
                vec![copy(Some(1), 4, &[7]), copy(Some(1), 5, &[7, 8])],
                repeated(Some(5), &[7, 8]),
            ),
            (
                "made with nothing signed",
                vec![copy(Some(1), 4, &[])],
                repeated(Some(4), &[]),
            ),
            (
                "a rollback caught halfway",
                vec![copy(Some(1), 5, &[7]), copy(Some(2), 4, &[8])],
                repeated(None, &[7]),
            ),
            (
                "beside a copy nobody can name",
                vec![copy(Some(1), 5, &[7]), copy(None, 4, &[])],
                repeated(None, &[7]),
            ),
        ] {
            assert_eq!(repeats(digest(1), &serving), expected, "{why}");
        }
    }
}
