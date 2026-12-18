//! Non-CLI [`Shown`] constructors extending `ployz_connect::shown`.

use std::fmt;

pub use ployz_connect::shown::{
    ExistingPath, Label, Shown, is_placeholder, may_hold_user_info, placeholder_in,
};

/// An ID or digest Cloud or a Store minted and printed, such as an approval digest or a
/// Deployment's `#12`: ASCII letters, digits and `-_.:#`, at most 128.
#[derive(Clone, Debug)]
pub struct Minted(String);

impl Minted {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let minted = (1..=128).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:#".contains(&byte));
        minted.then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn shown(&self) -> Shown {
        Shown::from_vetted(self.0.clone())
    }
}

impl fmt::Display for Minted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
