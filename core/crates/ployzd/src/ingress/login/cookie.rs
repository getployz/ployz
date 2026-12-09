//! The login cookie: who signed in to which hostname until when, under a MAC every Server
//! holding the Sealing Key makes alike.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::hmac::Mac as _;
use ployz_core::{DeviceCode, DeviceKey, IngressHost, authority::Timestamp};
use serde::{Deserialize, Serialize};

pub(crate) type CookieMac = hkdf::hmac::Hmac<sha2_0_10::Sha256>;

pub(super) const NAME: &str = "__Host-ployz-login";
pub(super) const LIFETIME_MILLIS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pass {
    pub(super) host: IngressHost,
    pub(super) by: SignedIn,
    pub(super) issued_at: Timestamp,
    pub(super) expires_at: Timestamp,
}

/// The key that signed in. A session signs in as the passkey that granted it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SignedIn {
    Device(DeviceKey),
    Passkey(DeviceCode),
}

impl Pass {
    pub(super) fn new(host: IngressHost, by: SignedIn, now: Timestamp) -> Self {
        Self {
            host,
            by,
            issued_at: now,
            expires_at: now.plus(LIFETIME_MILLIS),
        }
    }

    /// `base64url(payload).base64url(mac)`.
    pub(super) fn seal(&self, mac: &CookieMac) -> String {
        let payload = serde_json::to_vec(self).expect("a pass serializes");
        let mut mac = mac.clone();
        mac.update(&payload);
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(&payload),
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        )
    }

    /// The pass `value` holds when this Cluster's key made it for `host` and it hasn't
    /// expired.
    pub(super) fn open(
        mac: &CookieMac,
        value: &str,
        host: &IngressHost,
        now: Timestamp,
    ) -> Option<Self> {
        let (payload, tag) = value.split_once('.')?;
        let payload = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let tag = URL_SAFE_NO_PAD.decode(tag).ok()?;
        let mut mac = mac.clone();
        mac.update(&payload);
        mac.verify_slice(&tag).ok()?;
        let pass: Self = serde_json::from_slice(&payload).ok()?;
        (pass.host == *host && now < pass.expires_at).then_some(pass)
    }
}
