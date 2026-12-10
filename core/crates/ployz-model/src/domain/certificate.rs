//! Redacted certificate status: what a runtime row says of one certificate hostname.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{CertificateHost, IssuanceFailure, Refusal};

crate::value::open_string_enum!(CertificateAvailability, Unrecognized {
    Available => "available",
    Pending => "pending",
    Failure => "failure",
    Unknown => "unknown",
});

crate::value::open_string_enum!(CertificateFailureKind, Unrecognized {
    DoesNotResolve => "does_not_resolve",
    Unreachable => "unreachable",
    RedirectsToHttps => "redirects_to_https",
    ReachesElsewhere => "reaches_elsewhere",
    Authority => "authority",
});

impl From<IssuanceFailure> for CertificateFailureKind {
    fn from(failure: IssuanceFailure) -> Self {
        match failure {
            IssuanceFailure::Refused(Refusal::DoesNotResolve) => Self::DoesNotResolve,
            IssuanceFailure::Refused(Refusal::Unreachable) => Self::Unreachable,
            IssuanceFailure::Refused(Refusal::RedirectsToHttps) => Self::RedirectsToHttps,
            IssuanceFailure::Refused(Refusal::ReachesElsewhere) => Self::ReachesElsewhere,
            IssuanceFailure::Authority => Self::Authority,
        }
    }
}

impl CertificateFailureKind {
    /// The failure this kind names. `None` for a spelling this reader does not know.
    #[must_use]
    pub fn issuance_failure(&self) -> Option<IssuanceFailure> {
        Some(match self {
            Self::DoesNotResolve => IssuanceFailure::Refused(Refusal::DoesNotResolve),
            Self::Unreachable => IssuanceFailure::Refused(Refusal::Unreachable),
            Self::RedirectsToHttps => IssuanceFailure::Refused(Refusal::RedirectsToHttps),
            Self::ReachesElsewhere => IssuanceFailure::Refused(Refusal::ReachesElsewhere),
            Self::Authority => IssuanceFailure::Authority,
            Self::Unrecognized(_) => return None,
        })
    }
}

/// Why a Machine orders no certificate for a hostname though nothing failed. A hold has no
/// field of its own: it travels as the sentence in the row's `last_error`, which older readers
/// and the dashboard show as written and which every reader recognizes by its exact spelling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CertificateHold {
    /// Every Server uses the Tunnel Door, so Cloudflare serves the certificate.
    TunnelServes,
}

impl CertificateHold {
    const TUNNEL_SERVES: &'static str =
        "Cloudflare serves the certificate while every Server uses the Tunnel Door";

    /// The sentence recorded in `last_error` for this hold.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::TunnelServes => Self::TUNNEL_SERVES,
        }
    }

    /// The hold `last_error` records, if it is exactly one hold's sentence.
    #[must_use]
    pub fn of_sentence(last_error: &str) -> Option<Self> {
        (last_error == Self::TUNNEL_SERVES).then_some(Self::TunnelServes)
    }
}

/// Shared backoff clock after a refusal or an authority failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct CertificateBackoff {
    pub failure_kind: CertificateFailureKind,
    pub next_attempt_at: String,
    pub failures: u32,
}

/// Redacted certificate status keyed by certificate hostname.
///
/// Never carries Certificate Material or HTTP-01 challenge bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct CertificateObservation {
    pub hostname: CertificateHost,
    pub status: CertificateAvailability,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub backoff: Option<CertificateBackoff>,
    /// The issued certificate was ordered through a proxy in front of this Cluster.
    #[serde(default)]
    pub via_proxy: bool,
}

impl CertificateObservation {
    /// The hold that withholds this certificate. A certificate a Machine still serves, or one
    /// still being ordered, is not withheld, whatever sentence `last_error` lingers with.
    #[must_use]
    pub fn hold(&self) -> Option<CertificateHold> {
        if self.status != CertificateAvailability::Failure {
            return None;
        }
        self.last_error
            .as_deref()
            .and_then(CertificateHold::of_sentence)
    }
}
