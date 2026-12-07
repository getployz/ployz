#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Window {
    /// Not ended here, and this Machine's floored clock is inside it.
    Live,
    /// Ended here, or past its end on this Machine's clock.
    Over,
}

#[must_use]
pub const fn admits(window: Window, admitted_while_live: bool) -> bool {
    matches!(window, Window::Live) || admitted_while_live
}

#[must_use]
pub const fn leaves_evidence(window: Window, records: bool) -> bool {
    matches!(window, Window::Live) && records
}
