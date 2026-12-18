//! The final check `Serving::run` makes before it answers which routes it serves: the DNS
//! helper and the proxy, read together, both prove what the pass applied.

/// What the final check proves of the local proxy.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProxyProof {
    /// The proxy serves the routes the pass applied.
    Serving,
    /// The role is off and neither the running proxy nor the Caddyfile a restart reads
    /// serves an HTTP route, so only DNS answers count.
    Retired,
    Unknown,
}

/// What the final check freshly found of the local proxy.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProxySeen {
    /// The one local Caddy answers with the last confirmed load's marker.
    Loaded,
    /// A fresh inspection found no local ingress container.
    Absent,
    /// An unknown inventory, a silent admin, another marker or more than one Caddy.
    Unknown,
}

/// `role` is the ingress role the applied pass derived from, so with it off a `Loaded`
/// proxy runs the disabled config. `restart_file_disabled` is the Caddyfile read back
/// during this check.
#[must_use]
pub fn proxy_proof(role: bool, seen: ProxySeen, restart_file_disabled: bool) -> ProxyProof {
    match (role, seen) {
        (true, ProxySeen::Loaded) => ProxyProof::Serving,
        (false, ProxySeen::Loaded | ProxySeen::Absent) if restart_file_disabled => {
            ProxyProof::Retired
        }
        _ => ProxyProof::Unknown,
    }
}

/// Whether the pass's routes may be answered: `Serving` answers them all, `Retired` only
/// its DNS-only copies. `inputs_current` holds when no input changed since the check began
/// and every reply it read answered a request this check sent.
#[must_use]
pub fn confirmed(proxy: ProxyProof, dns_loaded: bool, inputs_current: bool) -> bool {
    proxy != ProxyProof::Unknown && dns_loaded && inputs_current
}
