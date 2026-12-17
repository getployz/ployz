//! What one Machine serves, keeps, pulls and orders for each certificate name, from the
//! signed policy and the material it holds. Nothing here reads a clock or a file.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_core::{CertificateHost, IngressHost, MachineId};
use ployz_decide::issuance::renewal_window;
use serde::{Deserialize, Serialize};

use crate::certificates::peer::Offer;

/// SHA-256 of a leaf certificate's DER.
pub(crate) type Digest = [u8; 32];

/// The signed policy of one certificate name: the operator's leaf if one is set, and the
/// revision of the setting, 0 while none was ever written. A clear and a missing setting
/// both leave ACME in charge.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Round {
    pub(crate) manual: Option<Digest>,
    pub(crate) revision: u64,
    /// Digest of the exact changes the policy resolves from, `None` while none was written.
    /// Two Servers can hold different changes at one revision; this tells them apart.
    pub(crate) binding: Option<Digest>,
}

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
/// covers it, as published material did in 0.x. Otherwise ACME orders the exact name at the
/// exact name's revision, so a clear starts a new round that no older offer satisfies.
pub(crate) fn target<E>(
    host: &IngressHost,
    mut round: impl FnMut(&CertificateHost) -> Result<Round, E>,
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
    pub(crate) fn serves(&self, target: &Target) -> bool {
        match target.manual {
            Some(fingerprint) => self.manual && self.fingerprint == fingerprint,
            None => {
                !self.manual
                    && self.generation == target.generation
                    && self.binding == target.binding
            }
        }
    }

    pub(crate) fn usable(&self, now: SystemTime) -> bool {
        let now = seconds(now);
        self.not_before <= now && now < self.not_after
    }

    /// Whether the pair may stay on disk under `round`, the policy of the name it is held
    /// under. An upload stays until a later change of that name names another leaf, so the
    /// signature that follows it, or a dashboard wildcard sent before any hostname uses it,
    /// finds it here. An old clear cannot retire a newer upload.
    pub(crate) fn retained(&self, round: Round, now: SystemTime) -> bool {
        if seconds(now) >= self.not_after {
            return false;
        }
        if self.manual {
            round.manual == Some(self.fingerprint) || round.revision <= self.generation
        } else {
            round.manual.is_none()
                && round.revision == self.generation
                && round.binding == self.binding
        }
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
    held.into_iter()
        .filter(|(kept, _)| kept.serves(target) && kept.usable(now))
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
    ranked.iter().find_map(|machine| {
        let offer = offers.get(machine)?;
        let round = offer.generation == target.generation
            && offer.manual == target.manual.is_some()
            && target
                .manual
                .is_none_or(|fingerprint| offer.fingerprint == fingerprint);
        (round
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
