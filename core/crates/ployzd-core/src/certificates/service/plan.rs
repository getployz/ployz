//! What one Machine serves, keeps, pulls and orders for each certificate name, from the
//! signed policy and the material it holds. Nothing here reads a clock or a file.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_core::{CertificateHost, IngressHost, MachineId};
use ployz_decide::{
    certificate_transfer::{Policy, agrees},
    issuance::renewal_window,
};
use serde::{Deserialize, Serialize};

use crate::certificates::peer::Offer;

/// SHA-256 of a leaf certificate's DER.
pub(crate) type Digest = [u8; 32];

/// The material a hostname must be served with in the current round.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Target {
    /// The name the material is held under: the hostname, or a wildcard covering it.
    pub(crate) name: CertificateHost,
    pub(crate) generation: u64,
    /// The exact changes the round resolves from.
    pub(crate) binding: Option<Digest>,
    /// The operator's leaf, or `None` for ACME material of exactly this round.
    pub(crate) manual: Option<Digest>,
}

/// The exact name's own manual setting wins. Otherwise a manual wildcard one label up
/// covers it, as published material did in 0.4 and earlier. Otherwise ACME orders the exact name at the
/// exact name's revision, so a clear starts a new round that no older offer satisfies.
pub(crate) fn target<E>(
    host: &IngressHost,
    mut round: impl FnMut(&CertificateHost) -> Result<Policy, E>,
) -> Result<Target, E> {
    let exact = CertificateHost::from(host.clone());
    let own = round(&exact)?;
    if let Some(fingerprint) = own.manual {
        return Ok(Target {
            name: exact,
            generation: own.revision,
            binding: own.binding,
            manual: Some(fingerprint),
        });
    }
    if let Some(wildcard) = wildcard_of(host) {
        let covering = round(&wildcard)?;
        if let Some(fingerprint) = covering.manual {
            return Ok(Target {
                name: wildcard,
                generation: covering.revision,
                binding: covering.binding,
                manual: Some(fingerprint),
            });
        }
    }
    Ok(Target {
        name: exact,
        generation: own.revision,
        binding: own.binding,
        manual: None,
    })
}

impl Target {
    /// The round the material must belong to.
    pub(crate) fn policy(&self) -> Policy {
        Policy {
            revision: self.generation,
            manual: self.manual,
            binding: self.binding,
        }
    }
}

fn wildcard_of(host: &IngressHost) -> Option<CertificateHost> {
    let (_, parent) = host.as_str().split_once('.')?;
    CertificateHost::parse(format!("*.{parent}")).ok()
}

/// What this Machine keeps about one installed pair. Never key material.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Kept {
    pub(crate) manual: bool,
    /// For ACME, the round it was ordered or pulled in. For an upload, the revision the
    /// policy had when it arrived, so only a later change can retire it.
    pub(crate) generation: u64,
    /// For ACME, the exact changes of the round it belongs to.
    pub(crate) binding: Option<Digest>,
    pub(crate) fingerprint: Digest,
    pub(crate) not_before: u64,
    pub(crate) not_after: u64,
}

impl Kept {
    pub(crate) fn serves(&self, round: &Policy) -> bool {
        round.admits(
            self.manual,
            &self.fingerprint,
            self.generation,
            self.binding,
        )
    }

    pub(crate) fn usable(&self, now: SystemTime) -> bool {
        let now = seconds(now);
        self.not_before <= now && now < self.not_after
    }

    /// Whether the pair may stay on disk under `round`, the policy of the name it is held
    /// under. An upload stays until a later change of that name names another leaf, so the
    /// signature that follows it, or a dashboard wildcard sent before any hostname uses it,
    /// finds it here. An old clear cannot retire a newer upload.
    pub(crate) fn retained(&self, round: &Policy, now: SystemTime) -> bool {
        seconds(now) < self.not_after
            && (self.serves(round) || self.manual && round.revision <= self.generation)
    }

    pub(crate) fn not_after(&self) -> SystemTime {
        time(self.not_after)
    }

    pub(crate) fn not_before(&self) -> SystemTime {
        time(self.not_before)
    }
}

/// The pair to serve for `target` now: the one valid longest.
pub(crate) fn best<'k, T>(
    held: impl IntoIterator<Item = (&'k Kept, T)>,
    target: &Target,
    now: SystemTime,
) -> Option<(&'k Kept, T)> {
    let round = target.policy();
    held.into_iter()
        .filter(|(kept, _)| kept.serves(&round) && kept.usable(now))
        .max_by_key(|(kept, _)| kept.not_after)
}

/// Whether to pull rather than keep what is held: nothing usable is held, or ACME material
/// is past its renewal point and a holder offers a later one.
pub(crate) fn wants_pull(
    held: Option<&Kept>,
    target: &Target,
    renew_fraction: f64,
    now: SystemTime,
) -> bool {
    let Some(held) = held else { return true };
    target.manual.is_none()
        && renewal_window(held.not_before(), held.not_after(), renew_fraction)
            .is_none_or(|due| due <= now)
}

/// The first holder in rank order whose live offer is this exact round, later than what is
/// held, and not refused before. An offer only says where to ask: the bytes are checked again.
pub(crate) fn pull<'o>(
    target: &Target,
    held: Option<&Kept>,
    ranked: &[MachineId],
    offers: &'o BTreeMap<MachineId, Offer>,
    refused: &BTreeSet<(MachineId, Digest)>,
    now: SystemTime,
) -> Option<(MachineId, &'o Offer)> {
    let now = i64::try_from(seconds(now)).unwrap_or(i64::MAX);
    let later = |offer: &Offer| {
        held.is_none_or(|held| {
            offer.fingerprint != held.fingerprint
                && u64::try_from(offer.expires).is_ok_and(|expires| expires > held.not_after)
        })
    };
    let round = target.policy();
    ranked.iter().find_map(|machine| {
        let offer = offers.get(machine)?;
        (agrees(Some(round), offer)
            && offer.expires > now
            && later(offer)
            && !refused.contains(&(*machine, offer.fingerprint)))
        .then_some((*machine, offer))
    })
}

/// The offer for a pair this Machine serves and Caddy confirmed serving.
pub(crate) fn offer(kept: &Kept, target: &Target) -> Offer {
    Offer {
        generation: target.generation,
        fingerprint: kept.fingerprint,
        manual: kept.manual,
        expires: i64::try_from(kept.not_after).unwrap_or(i64::MAX),
    }
}

pub(crate) fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap_or(UNIX_EPOCH)
}
