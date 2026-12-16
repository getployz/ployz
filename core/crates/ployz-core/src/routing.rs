use thiserror::Error;
use tonic::metadata::{MetadataMap, MetadataValue};

use crate::MachineTarget;

const RETIRED_TARGET_HEADERS: [&str; 2] = ["machines", "machines-bin"];

pub const ONE_TARGET_HEADER: &str = "machine";
pub const ONE_TARGET_BINARY_HEADER: &str = "machine-bin";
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
pub const CLIENT_USER_AGENT: &str = concat!("ployz/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoutingRequest {
    Local,
    One(MachineTarget),
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum RoutingMetadataError {
    #[error("multi-target routing is unsupported")]
    MultipleTargets,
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
    if RETIRED_TARGET_HEADERS
        .into_iter()
        .any(|name| metadata.contains_key(name))
    {
        return Err(RoutingMetadataError::MultipleTargets);
    }
    let mut text = metadata.get_all(ONE_TARGET_HEADER).iter();
    let mut binary = metadata.get_all_bin(ONE_TARGET_BINARY_HEADER).iter();
    let target = match (text.next(), binary.next()) {
        (Some(_), Some(_)) => return Err(RoutingMetadataError::ConflictingSingleTargets),
        (None, None) => return Ok(RoutingRequest::Local),
        (Some(value), None) => MachineTarget::parse(
            value
                .to_str()
                .map_err(|_| RoutingMetadataError::InvalidTarget)?,
        ),
        (None, Some(value)) => {
            let bytes = value
                .to_bytes()
                .map_err(|_| RoutingMetadataError::InvalidTarget)?;
            MachineTarget::parse(
                std::str::from_utf8(&bytes).map_err(|_| RoutingMetadataError::InvalidTarget)?,
            )
        }
    };
    if text.next().is_some() || binary.next().is_some() {
        return Err(RoutingMetadataError::InvalidSingleTarget);
    }
    target
        .map(RoutingRequest::One)
        .map_err(|_| RoutingMetadataError::InvalidTarget)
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
    fn clear_routing_headers_drops_text_and_binary_targets() {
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
    fn duplicate_targets_are_invalid() {
        let mut binary = MetadataMap::new();
        for name in [b"one", b"two"] {
            binary.append_bin(ONE_TARGET_BINARY_HEADER, MetadataValue::from_bytes(name));
        }
        assert_eq!(
            routing_from_metadata(&binary),
            Err(RoutingMetadataError::InvalidSingleTarget)
        );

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
