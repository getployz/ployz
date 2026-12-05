//! When a move's catch-up pulls stop: the gap a move estimates is its last pull's time plus
//! the stop, landing and start, and it goes once that fits the move's downtime budget. A
//! pull no faster than the one before means the Service writes faster than the pulls
//! catch up, so the move changes nothing and fails.

use std::time::Duration;

/// What the stop, the landing and the start add to the last pull's time.
pub const OVERHEAD: Duration = Duration::from_secs(5);

/// What the catch-up does after the pulls it timed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Catch {
    /// Pull again.
    Pull,
    /// Pull once more, then stop the old copy and move.
    Go { estimated: Duration },
    /// Change nothing and fail the Deploy.
    Refuse { estimated: Duration },
}

/// The next step after `pulls`, oldest first, against `budget`.
#[must_use]
pub fn catch(pulls: &[Duration], budget: Duration) -> Catch {
    let Some(&last) = pulls.last() else {
        return Catch::Pull;
    };
    let estimated = last.saturating_add(OVERHEAD);
    if estimated <= budget {
        return Catch::Go { estimated };
    }
    match pulls.iter().rev().nth(1) {
        Some(&before) if last >= before => Catch::Refuse { estimated },
        _ => Catch::Pull,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(pulls: &[u64]) -> Vec<Duration> {
        pulls
            .iter()
            .map(|&secs| Duration::from_secs(secs))
            .collect()
    }

    #[test]
    fn a_move_goes_once_the_last_pull_and_its_overhead_fit_the_budget() {
        let budget = Duration::from_secs(20);
        assert_eq!(catch(&secs(&[]), budget), Catch::Pull);
        assert_eq!(catch(&secs(&[90]), budget), Catch::Pull);
        assert_eq!(catch(&secs(&[90, 30]), budget), Catch::Pull);
        assert_eq!(
            catch(&secs(&[90, 30, 15]), budget),
            Catch::Go {
                estimated: Duration::from_secs(20)
            }
        );
    }

    #[test]
    fn a_pull_no_faster_than_the_one_before_refuses_a_move_that_doesnt_fit() {
        let budget = Duration::from_secs(20);
        assert_eq!(
            catch(&secs(&[50, 55]), budget),
            Catch::Refuse {
                estimated: Duration::from_secs(60)
            }
        );
        assert_eq!(
            catch(&secs(&[50, 55]), Duration::from_secs(65)),
            Catch::Go {
                estimated: Duration::from_secs(60)
            }
        );
    }
}
