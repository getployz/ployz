//! What a reader does with one side (containers or volumes) of one owner's observation.
//!
//! `G` is the exact generation the caller builds for that side: the owner, the caught-up
//! link's subscription and the digest of a complete redacted inspection. A link
//! replacement changes `G` even when the digest is the same. An unread side has no `G`.

/// What to do with the value held for one side of an owner after reading the watch map.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Read {
    /// Ask the owner directly for the announced generation, keeping any held value as stale.
    Fetch,
    /// The held value is the announced generation.
    Current,
    /// Nothing is announced. Keep the held value, labelled stale.
    Stale,
    /// Discard any held value. The caller then reads again with nothing held.
    Drop,
}

/// `same_binding` is false when the held value's owner binding is no longer authorized,
/// after a removal or a key replacement that reuses the owner's ID.
#[must_use]
pub fn read<G: Eq>(same_binding: bool, announced: Option<&G>, held: Option<&G>) -> Read {
    if !same_binding {
        return Read::Drop;
    }
    match (announced, held) {
        (Some(announced), Some(held)) if announced == held => Read::Current,
        (Some(_), _) => Read::Fetch,
        (None, Some(_)) => Read::Stale,
        (None, None) => Read::Drop,
    }
}

/// A reply to the fetch of `requested` installs only when `requested` is still the live,
/// authorized announcement and `complete` says the whole reply checked out, hash and pin.
#[must_use]
pub fn install<G: Eq>(requested: &G, current: Option<&G>, complete: bool) -> bool {
    complete && current == Some(requested)
}

/// What a pass makes of one remote Machine's copies, from its scan and its service path.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Route {
    /// A complete scan and a round trip on the service path: its copies may start a route.
    Current,
    /// A round trip on the service path but an unread or partial scan: a route it has stays,
    /// none starts.
    Stale,
    /// No path result, as when the probe could not be sent: a route it has stays, none
    /// starts, and a client reaches it only while no measured copy serves.
    Unmeasured,
    /// Sent on the service path with no reply: Down, so its copies leave the route.
    Unreachable,
}

impl Route {
    /// Whether the proxy may confirm the routes of a pass that read a Machine this way. A
    /// Machine with no reply is out of the route, so what's left is all the proxy sends to.
    #[must_use]
    pub const fn confirms(self) -> bool {
        match self {
            Self::Current | Self::Unreachable => true,
            Self::Stale | Self::Unmeasured => false,
        }
    }
}

/// `complete` says the Machine's scan was read whole. `path` is the last round trip on the
/// service path: `Some(false)` was sent with no reply, `None` has no result yet. Control
/// and management links never stand in for it.
#[must_use]
pub fn route(complete: bool, path: Option<bool>) -> Route {
    match path {
        Some(false) => Route::Unreachable,
        Some(true) if complete => Route::Current,
        Some(true) => Route::Stale,
        None => Route::Unmeasured,
    }
}
