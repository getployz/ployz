use std::collections::BTreeMap;

use super::preparation_failure::{Preparation, PreparationFailure};
use super::prepare::BuildPreference;
use crate::build::BuiltService;
use ployz_build::{
    checkout::CapturedBuild,
    preparation::{BuildReceipt, BuildVariables, CaptureError, PreparationInput, prepare},
};
use ployz_core::{DeployIntent, RpcError, ServiceName};
use serde::Deserialize;
use serde_json::Value;

/// The one Git Service's frozen deployment, the commit a build would build, and
/// its latest receipt, if any: what a Builder outside the Cluster must do.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutsideBuildInput {
    pub deployment: Value,
    pub commit: String,
    #[serde(default)]
    pub receipt: Option<BuildReceipt>,
}

pub(crate) struct CapturedPreparation {
    pub intent: DeployIntent,
    pub build: CapturedBuild,
    /// Each Service to build: its fingerprint and the variables it reads.
    pub fingerprints: BTreeMap<ServiceName, (String, BuildVariables)>,
    /// Every image that may serve a Service, in the order to try them.
    pub reusable: Vec<BuiltService>,
    /// The receipts behind `reusable`: a reused image keeps its own fingerprint.
    pub reused: BTreeMap<ServiceName, Vec<BuildReceipt>>,
    pub preference: BuildPreference,
}

/// A receipt for each of `builds`: a reused image keeps the receipt it came with.
pub(crate) fn receipts(
    fingerprints: &BTreeMap<ServiceName, (String, BuildVariables)>,
    reused: &BTreeMap<ServiceName, Vec<BuildReceipt>>,
    builds: &[BuiltService],
) -> BTreeMap<ServiceName, BuildReceipt> {
    builds
        .iter()
        .filter_map(|build| {
            // Preparation may still rebuild a reused image that misses a platform.
            let reused = reused.get(&build.name).and_then(|candidates| {
                candidates.iter().find(|reused| reused.image == build.built)
            });
            let receipt = match reused {
                Some(reused) => BuildReceipt {
                    machine_id: build.machine_id,
                    ..reused.clone()
                },
                None => {
                    let (fingerprint, variables) = fingerprints.get(&build.name)?;
                    BuildReceipt {
                        fingerprint: fingerprint.clone(),
                        variables: variables.clone(),
                        image: build.built.clone(),
                        machine_id: build.machine_id,
                        free: build.free.clone().map(Box::new),
                        source: build.source.clone().map(Box::new),
                        rule_built: build.rule_built.clone().map(Box::new),
                    }
                }
            };
            Some((build.name.clone(), receipt))
        })
        .collect()
}

/// Capture authorized checkouts as Builds.
pub(crate) fn capture(input: PreparationInput) -> Result<CapturedPreparation, RpcError> {
    capture_opened(input, None)
}

/// [`capture`] for a runner that already holds the Build's Sealed values `opened`.
pub(crate) fn capture_opened(
    input: PreparationInput,
    opened: Option<ployz_core::OpenedSealed>,
) -> Result<CapturedPreparation, RpcError> {
    let (build_index, preferred) = (input.build_index, input.preferred_machine);
    let captured = prepare(input)?.capture(opened).map_err(refused)?;
    let reusable = captured
        .intent
        .target
        .iter()
        .flat_map(|service| {
            captured
                .reused
                .get(&service.name)
                .into_iter()
                .flatten()
                .map(|receipt| BuiltService {
                    name: service.name.clone(),
                    machine_id: receipt.machine_id,
                    image: service.container.image.clone(),
                    placement: service.placement.clone(),
                    built: receipt.image.clone(),
                    free: receipt.free.as_deref().cloned(),
                    source: receipt.source.as_deref().cloned(),
                    rule_built: receipt.rule_built.as_deref().cloned(),
                    _retention: None,
                })
        })
        .collect::<Vec<BuiltService>>();
    Ok(CapturedPreparation {
        intent: captured.intent,
        build: captured.build,
        fingerprints: captured.fingerprints,
        reusable,
        reused: captured.reused,
        preference: BuildPreference {
            cache_holder: captured.cache_holder,
            build_index,
            preferred,
        },
    })
}

pub(crate) fn refused(error: CaptureError) -> RpcError {
    match error {
        CaptureError::Refused(error) => error,
        CaptureError::UploadNeeded(services) => upload_needed(&services),
    }
}

/// No source and no usable image for these uploaded Services: only a new upload builds them.
pub(crate) fn upload_needed(services: &[ServiceName]) -> RpcError {
    let names = services
        .iter()
        .map(ServiceName::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    RpcError::not_found(format!(
        "No upload or usable image for {names}: its image is gone, or its build inputs \
             changed. Upload its source again"
    ))
    .with_evidence(&PreparationFailure::of(Preparation::UploadNeeded {
        services: services.to_vec(),
    }))
}

/// The uploaded Services `error` says need a new upload, if that's what it says.
pub(crate) fn needs_upload(error: &RpcError) -> Option<Vec<ServiceName>> {
    error.evidence::<PreparationFailure>()?.needs_upload()
}

#[cfg(test)]
#[path = "preparation_tests.rs"]
mod flow_tests;
