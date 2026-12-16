use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::hmac::Mac as _;
use ployz_core::IngressHost;

pub(crate) type PassMac = hkdf::hmac::Hmac<sha2_0_10::Sha256>;

#[must_use]
pub(crate) fn mint(mac: &PassMac, host: &IngressHost) -> String {
    let mut mac = mac.clone();
    mac.update(host.as_str().as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

pub(super) fn admits(mac: &PassMac, host: &IngressHost, presented: &str) -> bool {
    let Ok(tag) = URL_SAFE_NO_PAD.decode(presented) else {
        return false;
    };
    let mut mac = mac.clone();
    mac.update(host.as_str().as_bytes());
    mac.verify_slice(&tag).is_ok()
}
