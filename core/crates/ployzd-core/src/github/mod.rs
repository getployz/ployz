//! What a Machine checks with GitHub itself: that a token GitHub signed says what a rule
//! approves, and which commit a branch points at now.

pub mod head;
pub mod oidc;
pub mod source;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
