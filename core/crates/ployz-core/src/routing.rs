use thiserror::Error;
use tonic::metadata::{MetadataMap, MetadataValue};

use crate::MachineTarget;

pub const ONE_TARGET_HEADER: &str = "machine";
pub const ONE_TARGET_BINARY_HEADER: &str = "machine-bin";
/// The 0.x fan-out header. A 1.0 Machine refuses any call that carries it, so an older
/// client's fan-out never runs as a call to the entry Machine alone.
pub const RETIRED_MANY_TARGETS_HEADER: &str = "machines";
/// Marks a request that entered the mesh through the Ployz Cloud management tunnel.
///
/// The entry Machine sets it and forwarding keeps it, so the target Machine can apply
/// Cloud's restrictions even though it never sees the tunnel. It grants no authority.
pub const CLOUD_ROUTED_HEADER: &str = "ployz-cloud-routed";
/// Marks a request from an `Operator` Management Client. The entry Machine sets it
/// from the caller's slot and forwarding keeps it, so the target refuses what the
/// entry would. Like [`CLOUD_ROUTED_HEADER`] it only ever narrows.
pub const OPERATOR_SCOPE_HEADER: &str = "ployz-operator-scope";
/// Marks a `SetDevice` call the entry Machine took on its own local socket at Full scope,
/// as it forwards it over the mesh. A target takes it at Full scope only from a mesh peer
/// and never with [`CLOUD_ROUTED_HEADER`]; every other ingress drops it.
pub const LOCAL_RELAY_HEADER: &str = "ployz-local-relay";
const CLIENT_USER_AGENT_PREFIX: &str = "ployz/";
pub const CLIENT_USER_AGENT: &str = concat!("ployz/", env!("CARGO_PKG_VERSION"));

#[must_use]
pub fn is_ployz_client(user_agent: &str) -> bool {
    user_agent.starts_with(CLIENT_USER_AGENT_PREFIX)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoutingRequest {
    Local,
    One(MachineTarget),
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum RoutingMetadataError {
    #[error(
        "this Server no longer fans one call out to several Servers: upgrade your Ployz client"
    )]
    FanoutRetired,
    #[error("both text and binary one-target routing metadata are set")]
    ConflictingSingleTargets,
    #[error("one-target routing metadata must contain exactly one Machine selector")]
    InvalidSingleTarget,
    #[error("routing metadata contains an invalid Machine selector")]
    InvalidTarget,
}

pub fn apply_one_target(metadata: &mut MetadataMap, target: &MachineTarget) {
    if is_ascii_graphic(target.as_str()) {
        metadata.insert(
            ONE_TARGET_HEADER,
            target.as_str().parse().expect("visible ASCII metadata"),
        );
    } else {
        metadata.insert_bin(
            ONE_TARGET_BINARY_HEADER,
            MetadataValue::from_bytes(target.as_str().as_bytes()),
        );
    }
}

pub fn clear_routing_headers(headers: &mut tonic::codegen::http::HeaderMap) {
    headers.remove(ONE_TARGET_HEADER);
    headers.remove(ONE_TARGET_BINARY_HEADER);
}

fn is_ascii_graphic(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_graphic())
}

pub fn routing_from_metadata(
    metadata: &MetadataMap,
) -> Result<RoutingRequest, RoutingMetadataError> {
    if metadata.contains_key(RETIRED_MANY_TARGETS_HEADER) {
        return Err(RoutingMetadataError::FanoutRetired);
    }
    let has_text_target = metadata.get(ONE_TARGET_HEADER).is_some();
    let has_binary_target = metadata.get_bin(ONE_TARGET_BINARY_HEADER).is_some();
    if has_text_target && has_binary_target {
        return Err(RoutingMetadataError::ConflictingSingleTargets);
    }
    if has_binary_target {
        let encoded = metadata
            .get_bin(ONE_TARGET_BINARY_HEADER)
            .ok_or(RoutingMetadataError::InvalidTarget)?
            .to_bytes()
            .map_err(|_| RoutingMetadataError::InvalidTarget)?;
        let value =
            std::str::from_utf8(&encoded).map_err(|_| RoutingMetadataError::InvalidTarget)?;
        return MachineTarget::parse(value)
            .map(RoutingRequest::One)
            .map_err(|_| RoutingMetadataError::InvalidTarget);
    }
    if has_text_target {
        let mut selectors = ascii_parsed(metadata, ONE_TARGET_HEADER)?;
        if selectors.len() != 1 {
            return Err(RoutingMetadataError::InvalidSingleTarget);
        }
        return Ok(RoutingRequest::One(selectors.remove(0)));
    }
    Ok(RoutingRequest::Local)
}

fn ascii_parsed<T: std::str::FromStr>(
    metadata: &MetadataMap,
    name: &'static str,
) -> Result<Vec<T>, RoutingMetadataError> {
    metadata
        .get_all(name)
        .iter()
        .map(|value| {
            value
                .to_str()
                .map_err(|_| RoutingMetadataError::InvalidTarget)
                .and_then(|value| {
                    value
                        .parse()
                        .map_err(|_| RoutingMetadataError::InvalidTarget)
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_selectors_use_text_metadata() {
        let selector = MachineTarget::parse("edge-1").unwrap();
        let mut metadata = MetadataMap::new();
        apply_one_target(&mut metadata, &selector);

        assert!(metadata.get_bin(ONE_TARGET_BINARY_HEADER).is_none());
        assert_eq!(
            routing_from_metadata(&metadata).unwrap(),
            RoutingRequest::One(selector)
        );
    }

    #[test]
    fn unicode_selectors_round_trip_through_binary_metadata() {
        let selector = MachineTarget::parse("München edge").unwrap();
        let mut metadata = MetadataMap::new();
        apply_one_target(&mut metadata, &selector);

        assert!(metadata.get(ONE_TARGET_HEADER).is_none());
        let headers = metadata.clone().into_headers();
        assert_eq!(
            routing_from_metadata(&MetadataMap::from_headers(headers)).unwrap(),
            RoutingRequest::One(selector)
        );
    }

    #[test]
    fn text_and_binary_one_target_headers_conflict() {
        let mut metadata = MetadataMap::new();
        apply_one_target(&mut metadata, &MachineTarget::parse("edge-1").unwrap());
        metadata.insert_bin(
            ONE_TARGET_BINARY_HEADER,
            MetadataValue::from_bytes(b"other"),
        );

        assert_eq!(
            routing_from_metadata(&metadata).unwrap_err(),
            RoutingMetadataError::ConflictingSingleTargets
        );
    }

    /// What a 0.x client sends to fan one call out: the header once per selector.
    fn many_targets(selectors: &[&str]) -> MetadataMap {
        let mut metadata = MetadataMap::new();
        for selector in selectors {
            metadata.append(
                RETIRED_MANY_TARGETS_HEADER,
                selector.parse().expect("visible ASCII metadata"),
            );
        }
        metadata
    }

    #[test]
    fn old_fan_out_metadata_is_refused_never_local() {
        let mut with_one = many_targets(&["edge-2"]);
        apply_one_target(&mut with_one, &MachineTarget::parse("edge-1").unwrap());
        for metadata in [
            many_targets(&["edge-1"]),
            many_targets(&["*"]),
            many_targets(&["edge-1", "edge-2"]),
            many_targets(&[""]),
            with_one,
        ] {
            assert_eq!(
                routing_from_metadata(&metadata),
                Err(RoutingMetadataError::FanoutRetired)
            );
        }
    }

    #[test]
    fn one_target_rejects_star_and_keeps_all_as_identity() {
        let mut star = MetadataMap::new();
        star.insert(
            ONE_TARGET_HEADER,
            "*".parse().expect("visible ASCII metadata"),
        );
        assert_eq!(
            routing_from_metadata(&star).unwrap_err(),
            RoutingMetadataError::InvalidTarget
        );

        let mut named_all = MetadataMap::new();
        apply_one_target(&mut named_all, &MachineTarget::parse("all").unwrap());
        assert_eq!(
            routing_from_metadata(&named_all).unwrap(),
            RoutingRequest::One(MachineTarget::parse("all").unwrap())
        );
    }

    #[test]
    fn clear_routing_headers_drops_one_target_headers() {
        let mut metadata = MetadataMap::new();
        apply_one_target(
            &mut metadata,
            &MachineTarget::parse("München edge").unwrap(),
        );
        metadata.insert(
            ONE_TARGET_HEADER,
            "edge-1".parse().expect("visible ASCII metadata"),
        );
        let mut headers = metadata.into_headers();

        clear_routing_headers(&mut headers);

        assert_eq!(
            routing_from_metadata(&MetadataMap::from_headers(headers)).unwrap(),
            RoutingRequest::Local
        );
    }

    #[test]
    fn duplicate_text_targets_are_invalid() {
        let mut metadata = MetadataMap::new();
        metadata.append(
            ONE_TARGET_HEADER,
            "edge-1".parse().expect("visible ASCII metadata"),
        );
        metadata.append(
            ONE_TARGET_HEADER,
            "edge-2".parse().expect("visible ASCII metadata"),
        );

        assert_eq!(
            routing_from_metadata(&metadata).unwrap_err(),
            RoutingMetadataError::InvalidSingleTarget
        );
    }
}
