//! An automatic deploy rule's mark on one Machine: the newest generation it has seen of
//! the rule, and whether that generation ends it. At one generation an end beats a live
//! body, so a refresh signed beside a Revoke never turns the rule back on.

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Mark {
    pub generation: u64,
    pub ended: bool,
}

impl Mark {
    /// Whether `proposed` comes too late for this mark: a lower generation, or a live body
    /// at the generation that ended the rule.
    #[must_use]
    pub const fn supersedes(self, proposed: Self) -> bool {
        proposed.generation < self.generation
            || (proposed.generation == self.generation && self.ended && !proposed.ended)
    }

    /// Whether a Container admitted under live `generation` still stands.
    #[must_use]
    pub const fn admits(self, generation: u64) -> bool {
        self.generation == generation && !self.ended
    }

    /// Whether recording `proposed` moves this mark: a higher generation, or the end of
    /// this one.
    #[must_use]
    pub const fn rises_to(self, proposed: Self) -> bool {
        proposed.generation > self.generation
            || (proposed.generation == self.generation && proposed.ended && !self.ended)
    }
}
