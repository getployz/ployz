//! Whether a commit is still the newest one an automatic deploy rule's branch points at,
//! from what each Server read of the branch.
//!
//! GitHub says which commit is the head, and when, each time a Server reads it for a build.
//! The order of those answers is the branch's own order, so a revert, a merge, a rebase and a
//! force-push back to an earlier commit are each just the next head.

use std::time::Duration;

use ployz_core::{
    BranchHead,
    authority::{CommitSha, Timestamp, validity::CLOCK_SKEW_MILLIS},
};

/// How long ago a commit may have been read as the head for it to ship while another Server
/// doesn't answer. No push's deploy runs longer.
const RECENT: Duration = Duration::from_secs(2 * 60 * 60);

/// One answer from GitHub: the branch pointed at `commit` at `at`.
#[must_use]
pub const fn read(commit: CommitSha, at: Timestamp) -> BranchHead {
    BranchHead {
        commit,
        since: at,
        at,
        after: None,
    }
}

/// Whether a head read `at` is further ahead of `now`, this Server's clock, than clocks may
/// differ: GitHub's time is wrong, or this clock runs behind.
#[must_use]
pub fn ahead(at: Timestamp, now: Timestamp) -> bool {
    at > now.plus(CLOCK_SKEW_MILLIS)
}

/// The head `commit`, just read with a time [`ahead`] of `now`. It counts as read now, and
/// after every head in `known`, so neither the wrong time nor a clock running
/// behind holds up a push.
#[must_use]
pub fn read_now(commit: CommitSha, known: &[BranchHead], now: Timestamp) -> BranchHead {
    let after = known.iter().map(|head| head.at.plus(1)).max();
    read(commit, after.map_or(now, |after| now.max(after)))
}

/// The newest head among `heads`, with what all of them say of when it became the head.
/// GitHub's times are in whole seconds, so `asked` wins a tie.
#[must_use]
pub fn newest(heads: &[BranchHead], asked: CommitSha) -> Option<BranchHead> {
    let newest = heads
        .iter()
        .max_by_key(|head| (head.at, head.since, head.commit == asked))?;
    let after = heads
        .iter()
        .filter_map(|head| {
            if head.commit == newest.commit {
                head.after
            } else {
                Some(head.at)
            }
        })
        .max();
    let since = heads
        .iter()
        .filter(|head| head.commit == newest.commit && Some(head.since) >= after)
        .map(|head| head.since)
        .min();
    Some(BranchHead {
        since: since.unwrap_or(newest.at),
        after,
        ..*newest
    })
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Place {
    Newest,
    /// The branch moved on, or no Server ever read this commit as its head.
    Older,
    /// A Server that doesn't answer may know a newer one.
    Unknown,
}

/// Where `commit` stands on a branch whose `newest` head the answering Servers know. While
/// another is `silent`, only a commit read lately counts as the newest.
#[must_use]
pub fn place(
    newest: Option<&BranchHead>,
    commit: CommitSha,
    silent: bool,
    now: Timestamp,
) -> Place {
    let recent = |at: Timestamp| {
        let age = now.as_millis().saturating_sub(at.as_millis());
        u128::from(age) <= RECENT.as_millis()
    };
    match newest {
        Some(newest) if newest.commit != commit => Place::Older,
        Some(newest) if !silent || recent(newest.at) => Place::Newest,
        None if !silent => Place::Older,
        Some(_) | None => Place::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        BranchHead,
        authority::{CommitSha, Timestamp},
    };

    use super::{Place, ahead, newest, place, read, read_now};

    fn commit(name: char) -> CommitSha {
        CommitSha::parse(&name.to_string().repeat(40)).unwrap()
    }

    fn at(hour: u64) -> Timestamp {
        Timestamp::from_millis(hour * 3_600_000).unwrap()
    }

    fn head(name: char, since: u64, read: u64, after: Option<u64>) -> BranchHead {
        BranchHead {
            commit: commit(name),
            since: at(since),
            at: at(read),
            after: after.map(at),
        }
    }

    #[test]
    fn the_last_commit_github_named_is_the_newest() {
        for (why, heads, asked, expected) in [
            ("nothing read", vec![], 'a', None),
            (
                "read again",
                vec![head('a', 1, 1, None), read(commit('a'), at(3))],
                'a',
                Some(head('a', 1, 3, None)),
            ),
            (
                "moved on",
                vec![head('a', 1, 2, None), read(commit('b'), at(3))],
                'a',
                Some(head('b', 3, 3, Some(2))),
            ),
            (
                "an answer that came late",
                vec![head('b', 3, 3, Some(1)), read(commit('a'), at(2))],
                'a',
                Some(head('b', 3, 3, Some(2))),
            ),
            (
                "back on the first commit, by a Server that missed the second",
                vec![head('a', 1, 3, None), head('b', 2, 2, None)],
                'a',
                Some(head('a', 3, 3, Some(2))),
            ),
            (
                "back on it, once one Server kept that",
                vec![head('a', 1, 4, None), head('a', 3, 3, Some(2))],
                'a',
                Some(head('a', 3, 4, Some(2))),
            ),
            (
                "two in one second",
                vec![head('a', 1, 1, None), head('b', 1, 1, None)],
                'a',
                Some(head('a', 1, 1, Some(1))),
            ),
        ] {
            assert_eq!(newest(&heads, commit(asked)), expected, "{why}");
            let turned: Vec<_> = heads.into_iter().rev().collect();
            assert_eq!(newest(&turned, commit(asked)), expected, "{why}, turned");
        }
    }

    #[test]
    fn a_time_ahead_of_this_clock_counts_as_now_and_after_every_known_head() {
        let now = at(5);
        assert!(!ahead(now.plus(120_000), now));
        assert!(ahead(now.plus(120_001), now));
        for (why, known, kept) in [
            ("nothing known", vec![], now),
            ("older heads known", vec![head('a', 4, 4, None)], now),
            (
                "this clock runs an hour behind the other Servers'",
                vec![head('a', 4, 4, None), head('a', 6, 6, None)],
                at(6).plus(1),
            ),
        ] {
            let found = read_now(commit('b'), &known, now);
            assert_eq!(found, read(commit('b'), kept), "{why}");
        }
    }

    #[test]
    fn only_the_last_read_commit_is_the_newest_and_only_lately_while_a_server_is_silent() {
        let head = head('b', 1, 1, None);
        for (why, newest, name, silent, now, expected) in [
            ("the newest", Some(&head), 'b', false, 9, Place::Newest),
            ("an older one", Some(&head), 'a', false, 1, Place::Older),
            ("never read", None, 'b', false, 1, Place::Older),
            ("a Server is off", Some(&head), 'b', true, 3, Place::Newest),
            (
                "read too long ago",
                Some(&head),
                'b',
                true,
                4,
                Place::Unknown,
            ),
            (
                "read by the one that is off",
                None,
                'b',
                true,
                1,
                Place::Unknown,
            ),
            (
                "older, with a Server off",
                Some(&head),
                'a',
                true,
                1,
                Place::Older,
            ),
        ] {
            let found = place(newest, commit(name), silent, at(now));
            assert_eq!(found, expected, "{why}");
        }
    }
}
