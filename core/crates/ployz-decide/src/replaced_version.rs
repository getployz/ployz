//! Whether a signed version may still make a new copy after another took its Service over.
//!
//! A version is replaced once a copy created after its last run has gone In and no Server
//! holds a copy of it that may serve. So a version that runs, or waits stopped for a Restore,
//! always makes more copies, one whose Deploy failed can be sent again, and one that never
//! ran is never replaced, whatever its signer's clock said.
//!
//! While a Server doesn't answer, a version signed less than [`FRESH_MILLIS`] ago and after
//! every takeover the others remember, and that none of them ran, is a new approval and
//! makes its copies. An older one waits: the silent Server may be where it ran, or where
//! another replaced it, and the others remember nothing of either. Only a version's first
//! copy needs this, since the copy then holds it.
//!
//! A copy of what already serves alone takes over from nothing, whether a drain moved it, a
//! lost one was made again or a person sent it again. So it counts as made when the copy it
//! repeats was. While anything else serves too, as when a Deploy stopped halfway, the same
//! copy finishes a takeover, and counts as made now. Either way it runs under every version
//! of the copies it repeats.

use ployz_core::{
    ServingCopy, VersionMemory,
    authority::{
        PayloadDigest, Timestamp, VersionId,
        validity::{CLOCK_SKEW_MILLIS, MAX_LIFETIME_MILLIS},
    },
};

/// How long after its signed time a version still counts as new: as long as a Device's
/// approval may last, and the same tolerance for a signer's clock that runs behind.
pub const FRESH_MILLIS: u64 = MAX_LIFETIME_MILLIS + CLOCK_SKEW_MILLIS;

/// What the Servers that answered remember of one version comes to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Standing {
    Stands,
    Replaced,
    /// Only the Servers that didn't answer can say.
    Unknown,
}

/// Whether a version signed at `signed_at` still makes copies at `now`, from each answering
/// Server's memory of it. `all_answered` is false when some Server's is missing.
#[must_use]
pub fn standing(
    (signed_at, now): (Timestamp, Timestamp),
    memories: impl IntoIterator<Item = VersionMemory>,
    all_answered: bool,
) -> Standing {
    let mut held = false;
    let mut last_run = None;
    let mut overtaken = None;
    for memory in memories {
        held |= memory.held;
        last_run = last_run.max(memory.last_run);
        overtaken = overtaken.max(memory.overtaken);
    }
    if held {
        Standing::Stands
    } else if last_run.is_some() && overtaken > last_run {
        Standing::Replaced
    } else if all_answered
        || (last_run.is_none()
            && overtaken < Some(signed_at)
            && now <= signed_at.plus(FRESH_MILLIS))
    {
        Standing::Stands
    } else {
        Standing::Unknown
    }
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

    use super::{FRESH_MILLIS, Repeated, Standing, repeats, standing};

    const SIGNED_AT: u64 = 3;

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
        use Standing::{Replaced, Stands, Unknown};
        let nothing = memory(None, false, None);
        // What it comes to once every Server answered, and while one hasn't: for a version
        // still new, and for the same one a millisecond later.
        for (why, memories, answered, silent_new, silent_old) in [
            (
                "nobody remembers it",
                vec![nothing],
                Stands,
                Stands,
                Unknown,
            ),
            (
                "signed after the last takeover",
                vec![memory(None, false, Some(2))],
                Stands,
                Stands,
                Unknown,
            ),
            (
                "never ran, signed before a takeover",
                vec![memory(None, false, Some(5))],
                Stands,
                Unknown,
                Unknown,
            ),
            (
                "nothing later",
                vec![memory(Some(5), false, Some(4))],
                Stands,
                Unknown,
                Unknown,
            ),
            (
                "replaced here",
                vec![nothing, memory(Some(4), false, Some(5))],
                Replaced,
                Replaced,
                Replaced,
            ),
            (
                "replaced on another Server",
                vec![memory(Some(4), false, None), memory(None, false, Some(5))],
                Replaced,
                Replaced,
                Replaced,
            ),
            (
                "still held on another Server",
                vec![memory(Some(4), false, Some(5)), memory(Some(4), true, None)],
                Stands,
                Stands,
                Stands,
            ),
            (
                "moved after the later copy",
                vec![
                    memory(Some(4), false, Some(5)),
                    memory(Some(6), false, None),
                ],
                Stands,
                Unknown,
                Unknown,
            ),
        ] {
            let signed_at = Timestamp::from_millis(SIGNED_AT).unwrap();
            let last = signed_at.plus(FRESH_MILLIS);
            for (now, all_answered, expected) in [
                (last, true, answered),
                (last.plus(1), true, answered),
                (last, false, silent_new),
                (last.plus(1), false, silent_old),
            ] {
                assert_eq!(
                    standing((signed_at, now), memories.clone(), all_answered),
                    expected,
                    "{why}, all answered: {all_answered}, at {now:?}"
                );
            }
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
