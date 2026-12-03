//! Fresh operator telemetry from one Machine.

use serde::{Deserialize, Deserializer, Serialize, de};
use thiserror::Error;

use crate::AddressPart;

/// Consistent usable, attached, and free endpoint counts for the Ployz bridge.
///
/// Attached endpoints may exceed the currently usable IPAM range when live
/// Docker state is overcommitted. In that state free capacity is zero.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, ts_rs::TS)]
pub struct BridgeEndpointCapacity {
    #[serde(rename = "bridge_usable_endpoints")]
    usable_endpoints: u64,
    #[serde(rename = "bridge_attached_endpoints")]
    attached_endpoints: u64,
    #[serde(rename = "bridge_free_endpoints")]
    free_endpoints: u64,
    #[serde(rename = "bridge_free_addresses")]
    free_addresses: FreeAddresses,
}

/// Addresses no Container holds or is pinned to, in each part of the Machine Subnet. A
/// new Container takes an address only in its own part, so a part fills before the
/// bridge does.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct FreeAddresses {
    pub open: u64,
    pub preview: u64,
    pub signed_data: u64,
    pub free: u64,
}

impl FreeAddresses {
    /// The same count in every part.
    #[must_use]
    pub const fn each(count: u64) -> Self {
        Self {
            open: count,
            preview: count,
            signed_data: count,
            free: count,
        }
    }

    #[must_use]
    pub const fn get(self, part: AddressPart) -> u64 {
        match part {
            AddressPart::Open => self.open,
            AddressPart::Preview => self.preview,
            AddressPart::SignedData => self.signed_data,
            AddressPart::Free => self.free,
        }
    }
}

impl BridgeEndpointCapacity {
    /// Build counts from live usable and attached endpoints, and the free addresses in
    /// each part.
    #[must_use]
    pub fn new(
        usable_endpoints: u64,
        attached_endpoints: u64,
        free_addresses: FreeAddresses,
    ) -> Self {
        Self {
            usable_endpoints,
            attached_endpoints,
            free_endpoints: usable_endpoints.saturating_sub(attached_endpoints),
            free_addresses,
        }
    }

    /// Endpoints a new Container in `part` can still take: free on the bridge and free
    /// in its part.
    #[must_use]
    pub fn free_in(&self, part: AddressPart) -> u64 {
        self.free_endpoints.min(self.free_addresses.get(part))
    }

    /// Usable bridge endpoints not currently attached.
    #[must_use]
    pub fn free_endpoints(&self) -> u64 {
        self.free_endpoints
    }
}

/// Fresh telemetry requested from a Machine inspection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum InspectTelemetry {
    /// Do not probe telemetry.
    #[default]
    None,
    /// Probe only Ployz bridge endpoint capacity for admission.
    BridgeCapacity,
    /// Probe host telemetry and Ployz bridge endpoint capacity.
    Full,
}

impl<'de> Deserialize<'de> for BridgeEndpointCapacity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            bridge_usable_endpoints: u64,
            bridge_attached_endpoints: u64,
            bridge_free_endpoints: u64,
            #[serde(default)]
            bridge_free_addresses: FreeAddresses,
        }

        let wire = Wire::deserialize(deserializer)?;
        let capacity = Self::new(
            wire.bridge_usable_endpoints,
            wire.bridge_attached_endpoints,
            wire.bridge_free_addresses,
        );
        if capacity.free_endpoints != wire.bridge_free_endpoints {
            return Err(de::Error::custom("bridge endpoint counts are inconsistent"));
        }
        Ok(capacity)
    }
}

/// Fresh operator telemetry from one Machine. It is not placement scoring data.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, ts_rs::TS)]
pub struct MachineTelemetry {
    /// Unix timestamp when this observation began.
    pub observed_at_unix_seconds: u64,
    /// Ployz-managed Docker Container count.
    pub managed_containers: u64,
    /// Host logical CPU count.
    pub cpu_count: u64,
    /// One-minute host load average multiplied by 1,000.
    pub load_average_milli: u64,
    /// Host memory total in bytes.
    memory_total_bytes: u64,
    /// Host memory available in bytes.
    memory_available_bytes: u64,
    /// Docker-root filesystem size in bytes.
    docker_root_total_bytes: u64,
    /// Docker-root filesystem free bytes.
    docker_root_free_bytes: u64,
    /// Free bytes a build keeps on the Docker root before it frees cache. Absent from a
    /// Machine that takes no Builds, keeps no such floor, or predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub build_cache_floor_bytes: Option<u64>,
}

/// Under this much free space on a Docker root a pull fails or soon will.
pub const DOCKER_ROOT_NEARLY_FULL_BYTES: u64 = 1_000_000_000;

/// A total byte count and a usable subset that cannot exceed it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ByteCapacity {
    total: u64,
    available: u64,
}

/// An available byte count exceeded its resource total.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("available bytes exceed total bytes")]
pub struct ByteCapacityError;

/// Fresh telemetry returned by a requested Machine inspection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case", tag = "scope")]
pub enum TelemetryObservation {
    /// Only bridge endpoint capacity was requested.
    BridgeCapacity {
        /// Fresh Ployz bridge endpoint capacity.
        bridge: BridgeEndpointCapacity,
    },
    /// Host telemetry and bridge endpoint capacity were requested together.
    Full {
        host: MachineTelemetry,
        /// Fresh Ployz bridge endpoint capacity.
        bridge: BridgeEndpointCapacity,
    },
}

impl TelemetryObservation {
    /// Take the fresh Ployz bridge endpoint capacity from either observation.
    #[must_use]
    pub fn into_bridge(self) -> BridgeEndpointCapacity {
        match self {
            Self::BridgeCapacity { bridge } | Self::Full { bridge, .. } => bridge,
        }
    }
}

impl ByteCapacity {
    /// Parse a total byte count and its available subset.
    ///
    /// # Errors
    ///
    /// Returns [`ByteCapacityError`] when `available` exceeds `total`.
    pub fn parse(total: u64, available: u64) -> Result<Self, ByteCapacityError> {
        (available <= total)
            .then_some(Self { total, available })
            .ok_or(ByteCapacityError)
    }

    #[must_use]
    pub fn total(self) -> u64 {
        self.total
    }

    #[must_use]
    pub fn available(self) -> u64 {
        self.available
    }
}

impl MachineTelemetry {
    /// Build telemetry from validated memory and Docker-root capacities.
    #[must_use]
    pub fn new(
        observed_at_unix_seconds: u64,
        managed_containers: u64,
        cpu_count: u64,
        load_average_milli: u64,
        memory: ByteCapacity,
        docker_root: ByteCapacity,
    ) -> Self {
        Self {
            observed_at_unix_seconds,
            managed_containers,
            cpu_count,
            load_average_milli,
            memory_total_bytes: memory.total(),
            memory_available_bytes: memory.available(),
            docker_root_total_bytes: docker_root.total(),
            docker_root_free_bytes: docker_root.available(),
            build_cache_floor_bytes: None,
        }
    }

    /// Host memory and how much of it is available.
    #[must_use]
    pub fn memory(&self) -> ByteCapacity {
        ByteCapacity {
            total: self.memory_total_bytes,
            available: self.memory_available_bytes,
        }
    }

    /// The Docker-root filesystem and how much of it is free.
    #[must_use]
    pub fn docker_root(&self) -> ByteCapacity {
        ByteCapacity {
            total: self.docker_root_total_bytes,
            available: self.docker_root_free_bytes,
        }
    }
}

impl<'de> Deserialize<'de> for MachineTelemetry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            observed_at_unix_seconds: u64,
            managed_containers: u64,
            cpu_count: u64,
            load_average_milli: u64,
            memory_total_bytes: u64,
            memory_available_bytes: u64,
            docker_root_total_bytes: u64,
            docker_root_free_bytes: u64,
            #[serde(default)]
            build_cache_floor_bytes: Option<u64>,
        }

        let wire = Wire::deserialize(deserializer)?;
        let memory = ByteCapacity::parse(wire.memory_total_bytes, wire.memory_available_bytes)
            .map_err(|_| de::Error::custom("Machine memory counts are inconsistent"))?;
        let docker_root =
            ByteCapacity::parse(wire.docker_root_total_bytes, wire.docker_root_free_bytes)
                .map_err(|_| de::Error::custom("Docker-root byte counts are inconsistent"))?;
        Ok(Self {
            build_cache_floor_bytes: wire.build_cache_floor_bytes,
            ..Self::new(
                wire.observed_at_unix_seconds,
                wire.managed_containers,
                wire.cpu_count,
                wire.load_average_milli,
                memory,
                docker_root,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inconsistent_endpoint_counts_cannot_deserialize() {
        assert!(
            serde_json::from_str::<BridgeEndpointCapacity>(
                r#"{"bridge_usable_endpoints":5,"bridge_attached_endpoints":2,"bridge_free_endpoints":4,"bridge_free_addresses":{"open":3,"preview":0,"signed_data":0,"free":0}}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn endpoint_counts_without_free_addresses_leave_no_room_in_any_part() {
        let capacity = serde_json::from_str::<BridgeEndpointCapacity>(
            r#"{"bridge_usable_endpoints":5,"bridge_attached_endpoints":2,"bridge_free_endpoints":3}"#,
        )
        .unwrap();
        for part in [
            AddressPart::Open,
            AddressPart::Preview,
            AddressPart::SignedData,
            AddressPart::Free,
        ] {
            assert_eq!(capacity.free_in(part), 0);
        }
    }

    #[test]
    fn a_new_container_fits_only_where_its_part_and_the_bridge_both_have_room() {
        let capacity = BridgeEndpointCapacity::new(
            253,
            124,
            FreeAddresses {
                open: 2,
                preview: 32,
                signed_data: 32,
                free: 63,
            },
        );
        assert_eq!(capacity.free_in(AddressPart::Open), 2);
        assert_eq!(capacity.free_in(AddressPart::Free), 63);
        let full = BridgeEndpointCapacity::new(10, 10, FreeAddresses::each(5));
        assert_eq!(full.free_in(AddressPart::Preview), 0);
    }

    #[test]
    fn inconsistent_machine_byte_counts_cannot_deserialize() {
        assert!(
            serde_json::from_str::<MachineTelemetry>(
                r#"{"observed_at_unix_seconds":0,"managed_containers":0,"cpu_count":1,"load_average_milli":0,"memory_total_bytes":1,"memory_available_bytes":2,"docker_root_total_bytes":1,"docker_root_free_bytes":0}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn byte_capacity_rejects_available_above_total() {
        assert_eq!(ByteCapacity::parse(1, 2), Err(ByteCapacityError));
    }
}
