//! What a Machine reads of its host's OS setup. Ployz only reads it: the daemon never
//! changes swap, updates, SSH or listeners.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Each fact is `None` when the daemon could not read it, or the host has no mechanism
/// the daemon knows to read it from, so `None` claims nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct HostPosture {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub swap_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub swap_free_bytes: Option<u64>,
    /// Whether the OS asks for a reboot to finish an update, from Debian and Ubuntu's
    /// `/var/run/reboot-required`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub reboot_required: Option<bool>,
    /// Whether the OS installs updates on its own, through `unattended-upgrades` or
    /// `dnf-automatic`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub automatic_updates: Option<bool>,
    /// Whether `sshd_config` lets a login outside a `Match` block use a password, directly
    /// or through PAM's keyboard-interactive prompt. `None` when it sets
    /// `AuthenticationMethods`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub ssh_password_auth: Option<bool>,
    /// Sockets in the host's network namespace listening on every address or on a
    /// public one. UDP ports in the kernel's client port range are left out, since a UDP
    /// client's socket looks the same. A firewall in front of the host can still block them.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub public_listeners: Option<BTreeSet<Listener>>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
pub struct Listener {
    pub protocol: Protocol,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
    /// A value introduced after this build.
    #[serde(other)]
    Unrecognized,
}

impl HostPosture {
    /// Whether `read` differs from this published posture enough to publish: any fact
    /// but free swap, which moves on a busy host, so it counts once it moves by a tenth
    /// of the swap total.
    #[must_use]
    pub fn republishes(&self, read: &Self) -> bool {
        let swap_moved = match (self.swap_free_bytes, read.swap_free_bytes) {
            (Some(published), Some(free)) => {
                let step = read.swap_total_bytes.unwrap_or(0) / 10;
                published.abs_diff(free) > step
            }
            (published, free) => published != free,
        };
        swap_moved
            || Self {
                swap_free_bytes: None,
                ..self.clone()
            } != Self {
                swap_free_bytes: None,
                ..read.clone()
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn swap(total: u64, free: u64) -> HostPosture {
        HostPosture {
            swap_total_bytes: Some(total),
            swap_free_bytes: Some(free),
            ..HostPosture::default()
        }
    }

    #[test]
    fn free_swap_republishes_only_past_a_tenth_of_the_total() {
        let published = swap(4 * GIB, 4 * GIB);
        assert!(!published.republishes(&swap(4 * GIB, 4 * GIB - GIB / 4)));
        assert!(published.republishes(&swap(4 * GIB, 4 * GIB - GIB / 2)));
        assert!(published.republishes(&swap(8 * GIB, 4 * GIB)));
        assert!(published.republishes(&HostPosture::default()));
    }

    #[test]
    fn any_other_fact_republishes() {
        let published = HostPosture {
            reboot_required: Some(false),
            ..swap(0, 0)
        };
        assert!(!published.republishes(&published.clone()));
        assert!(published.republishes(&HostPosture {
            reboot_required: Some(true),
            ..published.clone()
        }));
        assert!(published.republishes(&HostPosture {
            public_listeners: Some(BTreeSet::from([Listener {
                protocol: Protocol::Tcp,
                port: 22,
            }])),
            ..published.clone()
        }));
    }

    #[test]
    fn unread_facts_stay_off_the_wire_and_older_rows_decode() {
        assert_eq!(
            serde_json::to_value(HostPosture::default()).unwrap(),
            serde_json::json!({})
        );
        let posture: HostPosture = serde_json::from_value(serde_json::json!({
            "swap_total_bytes": 0,
            "public_listeners": [{ "protocol": "tcp", "port": 22 }, { "protocol": "sctp", "port": 9 }],
            "a_later_fact": true,
        }))
        .unwrap();
        assert_eq!(posture.swap_total_bytes, Some(0));
        assert_eq!(posture.reboot_required, None);
        assert!(posture.public_listeners.unwrap().contains(&Listener {
            protocol: Protocol::Unrecognized,
            port: 9,
        }));
    }
}
