//! Whether a session signature stands where a version is admitted, and whether that
//! admission earns a receipt other Servers can take once the session is over.

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Window {
    /// Not ended here, and this Machine's floored clock is inside it.
    Live,
    /// Ended here, or past its end on this Machine's clock.
    Over,
}

impl Window {
    /// `ended` when this Machine recorded the session's End, `inside` when its floored clock
    /// is inside the grant's window.
    #[must_use]
    pub const fn of(ended: bool, inside: bool) -> Self {
        if !ended && inside {
            Self::Live
        } else {
            Self::Over
        }
    }
}

/// Whether a session signature stands: its window is live here, or the receipt the statement
/// carries for its own purpose verifies against a Member this Machine trusts now and was
/// issued inside the window.
#[must_use]
pub const fn stands(window: Window, receipted: bool) -> bool {
    matches!(window, Window::Live) || receipted
}

/// Whether the commit keeps an admission receipt for the version: only a recorded admission
/// while the window is live. A preview, a refusal or a late admission earns none.
#[must_use]
pub const fn keeps_receipt(window: Window, records: bool) -> bool {
    matches!(window, Window::Live) && records
}
