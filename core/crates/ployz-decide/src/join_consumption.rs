//! A confirmation for the exact registration held by this Machine.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirmation {
    Refuse,
    Settle,
    Replay,
}

#[must_use]
pub fn confirm(settled: bool, valid_mac: bool) -> Confirmation {
    match (settled, valid_mac) {
        (_, false) => Confirmation::Refuse,
        (false, true) => Confirmation::Settle,
        (true, true) => Confirmation::Replay,
    }
}
