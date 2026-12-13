use std::collections::BTreeSet;

/// A retry must ask the same questions. A caller arriving after send needs a
/// later read even when the previous batch already asked its question.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Questions<Q> {
    questions: BTreeSet<Q>,
    sent: bool,
}

impl<Q: Ord> Questions<Q> {
    pub fn first(question: Q) -> Self {
        Self {
            questions: BTreeSet::from([question]),
            sent: false,
        }
    }

    pub fn join(&mut self, question: Q) -> bool {
        if self.sent {
            return false;
        }
        self.questions.insert(question);
        true
    }

    pub const fn send(&mut self) -> &BTreeSet<Q> {
        self.sent = true;
        &self.questions
    }
}
