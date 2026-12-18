//! Whether one end may send or keep a certificate transfer for one hostname, now.
//!
//! The source decides and picks the bundle in one step, so the bytes it sends are
//! the ones it checked. Both ends ask again whenever anything changes.

use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// A certificate a Machine serves and will hand to peers.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// The host's policy revision when this round started. Binds ACME too.
    pub generation: u64,
    pub fingerprint: [u8; 32],
    pub manual: bool,
    /// Unix seconds, for selection only. The receiver revalidates the chain.
    pub expires: i64,
}

/// The signed certificate policy of one name. Missing and cleared both leave ACME in
/// charge.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Policy {
    /// The revision of the setting, 0 while none was ever written.
    pub revision: u64,
    /// The pinned manual fingerprint, `None` while ACME serves the host.
    pub manual: Option<[u8; 32]>,
    /// Digest of the exact changes the policy resolves from, `None` while none was
    /// written. Two Servers can hold different changes at one revision; this tells
    /// them apart.
    pub binding: Option<[u8; 32]>,
}

impl Policy {
    /// Whether a pair of this kind and leaf, held at `generation` under `binding`,
    /// belongs to this round. The pinned leaf belongs at any revision that names it.
    /// ACME material belongs only to its exact round.
    #[must_use]
    pub fn admits(
        &self,
        manual: bool,
        fingerprint: &[u8; 32],
        generation: u64,
        binding: Option<[u8; 32]>,
    ) -> bool {
        match self.manual {
            Some(pinned) => manual && *fingerprint == pinned,
            None => !manual && generation == self.revision && binding == self.binding,
        }
    }
}

/// What one end knows right now about itself, the other end and the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Facts {
    /// The other end is a different Machine at its exact current binding here.
    pub bound: bool,
    /// Both ends hold certificates by their signed role and are eligible here.
    pub roles: bool,
    pub wanted: bool,
    /// `None` while the policy conflicts.
    pub policy: Option<Policy>,
}

/// A revision alone can match across two independent writes, so the offer must
/// also be of the policy's kind and, if manual, its exact fingerprint. An offer
/// carries no binding: the receiver checks that before it adopts the bytes.
#[must_use]
pub fn agrees(policy: Option<Policy>, offer: &Offer) -> bool {
    policy.is_some_and(|policy| {
        policy.revision == offer.generation
            && policy.admits(
                offer.manual,
                &offer.fingerprint,
                offer.generation,
                policy.binding,
            )
    })
}

#[must_use]
pub fn usable(offer: &Offer, now: SystemTime) -> bool {
    !remaining(offer, now).is_zero()
}

/// How long until `offer` expires, to the clock's full precision. Zero once it
/// has, or when either time falls before the Unix epoch.
#[must_use]
pub fn remaining(offer: &Offer, now: SystemTime) -> Duration {
    let (Ok(expires), Ok(now)) = (u64::try_from(offer.expires), now.duration_since(UNIX_EPOCH))
    else {
        return Duration::ZERO;
    };
    Duration::from_secs(expires).saturating_sub(now)
}

/// Whether either end may go on with a transfer of `offer`.
#[must_use]
pub fn transfer(facts: &Facts, offer: &Offer, now: SystemTime) -> bool {
    facts.bound && facts.roles && facts.wanted && agrees(facts.policy, offer) && usable(offer, now)
}

/// The bundle the source sends for `offer`: its current publication for the host,
/// only while that is exactly `offer` and the transfer stands.
#[must_use]
pub fn chosen<'a, B>(
    facts: &Facts,
    published: Option<&'a (Offer, B)>,
    offer: &Offer,
    now: SystemTime,
) -> Option<&'a B> {
    published
        .filter(|(current, _)| current == offer && transfer(facts, offer, now))
        .map(|(_, bundle)| bundle)
}

/// Shrinks `last` to the entries `next` keeps unchanged, for hints too large to
/// publish whole. A withdrawn or changed entry never stays. Returns whether
/// `last` changed.
pub fn withhold<K: Ord, V: PartialEq>(last: &mut BTreeMap<K, V>, next: &BTreeMap<K, V>) -> bool {
    let before = last.len();
    last.retain(|key, value| next.get(key) == Some(value));
    last.len() != before
}
