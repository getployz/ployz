//! The capped doubling delay the daemon's retrying loops share.

use std::time::Duration;

/// `delay` cut by up to half at random, so loops that failed together retry apart.
pub(crate) fn jitter(delay: Duration) -> Duration {
    delay.mul_f64(1.0 - fastrand::f64() / 2.0)
}

/// A delay that starts at `floor` and doubles on each take until it reaches `cap`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Doubling {
    floor: Duration,
    cap: Duration,
    next: Duration,
}

impl Doubling {
    pub(crate) fn between(floor: Duration, cap: Duration) -> Self {
        Self {
            floor,
            cap,
            next: floor,
        }
    }

    /// The current delay; the next take is double, up to the cap.
    pub(crate) fn take(&mut self) -> Duration {
        let delay = self.next;
        self.next = (delay * 2).min(self.cap);
        delay
    }

    /// [`Self::take`], with [`jitter`].
    pub(crate) fn take_jittered(&mut self) -> Duration {
        jitter(self.take())
    }

    pub(crate) fn reset(&mut self) {
        self.next = self.floor;
    }
}

#[cfg(test)]
mod tests {
    use super::Doubling;
    use std::time::Duration;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn take_doubles_to_the_cap_and_reset_returns_to_the_floor() {
        let mut backoff = Doubling::between(secs(1), secs(10));
        let taken: Vec<_> = (0..6).map(|_| backoff.take()).collect();
        assert_eq!(
            taken,
            [secs(1), secs(2), secs(4), secs(8), secs(10), secs(10)]
        );
        backoff.reset();
        assert_eq!(backoff.take(), secs(1));
    }

    #[test]
    fn jitter_keeps_at_least_half_the_delay_and_never_adds() {
        for _ in 0..1000 {
            let jittered = super::jitter(secs(10));
            assert!((secs(5)..=secs(10)).contains(&jittered), "{jittered:?}");
        }
    }
}
