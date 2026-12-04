//! One Image Build: the per-Service call Cloud fans out, over `prepare`'s build path.
use ployz_core::error_chain;
use std::time::Duration;

use ployz_core::RpcError;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::preparation::{self, OutsideBuildInput};
use super::prepare::{PreparationError, build_images};
use super::running::Reporter;
use crate::connect::Client;
use ployz_build::preparation::{BuildReceipt, PreparationInput};
use ployz_build::remote::SourceAuthority;

/// How one Image Build call ended, short of failure.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BuildOutcome {
    /// No Build Machine admitted the build within its start limit; it was withdrawn.
    Queued,
    /// The build finished; its receipt identifies the image. `reused`: an earlier
    /// image of the same build inputs served it, and nothing was built.
    Built {
        receipt: Box<BuildReceipt>,
        reused: bool,
    },
}

/// Build the one Service; withdraw it as `Queued` if no Build Machine admits
/// it within `start_within`. An admitted build always runs to its end.
pub(super) async fn run(
    mut client: Client,
    input: PreparationInput,
    start_within: Option<Duration>,
    token: CancellationToken,
    reporter: Reporter,
) -> Result<BuildOutcome, RpcError> {
    let source = input.source.clone();
    let commit = source
        .as_ref()
        .and_then(|source| input.source_commits.get(&source.service))
        .and_then(|commit| ployz_core::authority::CommitSha::parse(commit).ok());
    let mut captured = super::capture(input).await?;
    if let Some(source) = &source {
        captured.reusable.retain(|built| match &source.authority {
            SourceAuthority::Signed { source, .. } => built
                .source
                .as_ref()
                .is_some_and(|built| built.source == *source),
            SourceAuthority::Rule(rule) => built.rule_built.as_ref().is_some_and(|built| {
                rule.open().is_ok_and(|rule| {
                    built.claim.rule == rule.rule
                        && built.claim.generation == rule.generation
                        && Some(built.claim.commit) == commit
                })
            }),
        });
    }
    // An uploaded Service without its source has no target: its receipt alone serves it.
    let services: std::collections::BTreeSet<_> = captured
        .fingerprints
        .keys()
        .chain(captured.reused.keys())
        .collect();
    if captured.build.targets().count() > 1 || services.len() != 1 {
        return Err(RpcError::invalid_argument(
            "build input must hold exactly one Git Service with its source commit, \
             or one uploaded Service",
        ));
    }
    let admit_by = start_within.map(|limit| tokio::time::Instant::now() + limit);
    let result = build_images(
        &mut client,
        &captured.intent,
        captured.build,
        &captured.reusable,
        captured.preference,
        admit_by,
        &token,
        source.as_ref(),
        &|progress| reporter.report(progress),
    )
    .await;
    match result {
        Ok(builds) => preparation::receipts(&captured.fingerprints, &captured.reused, &builds)
            .into_iter()
            .next()
            .map(|(service, receipt)| BuildOutcome::Built {
                reused: captured.reused.get(&service).is_some_and(|candidates| {
                    candidates
                        .iter()
                        .any(|reused| reused.image == receipt.image)
                }),
                receipt: Box::new(receipt),
            })
            .ok_or_else(|| RpcError::invalid_argument("Build produced no receipt")),
        Err(PreparationError::Build(crate::build::Error::Withdrawn)) => Ok(BuildOutcome::Queued),
        Err(error) => Err(build_error(error, token.is_cancelled())),
    }
}

/// A failed Build says only why: the caller names the Service and says it failed.
/// Deploy preparation's framing, that no change was attempted, is not this call's.
pub(super) fn build_error(error: PreparationError, cancellation_requested: bool) -> RpcError {
    let PreparationError::Build(build) = &error else {
        return super::preparation_error(error, cancellation_requested);
    };
    let diagnosis = error_chain::row(build);
    let mut error = super::preparation_error(error, cancellation_requested);
    error.message = diagnosis;
    error
}

/// What a Builder outside the Cluster does for the one Git Service in a deployment.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutsideBuild {
    /// Nothing: the receipt is for this commit, runs on every Machine the Service may
    /// be placed on, and `machine_name` still holds its image. The receipt names it.
    Reuse {
        receipt: Box<BuildReceipt>,
        machine_name: String,
    },
    /// Build these platforms: the Build Platform Requirement, what the Service's
    /// possible placements run.
    Build { platforms: Vec<String> },
}

/// What [`run`] would do for the one Service in `input`, without a checkout and
/// never building: reuse the receipt's image, or build the platforms its
/// placements run.
pub(super) async fn outside(
    mut client: Client,
    input: OutsideBuildInput,
    token: CancellationToken,
) -> Result<OutsideBuild, RpcError> {
    let intent = ployz_build::preparation::frozen_intent(input.deployment.clone())?;
    let machines = super::prepare::observe_machines(&mut client, &intent, &token)
        .await
        .map_err(|error| super::preparation_error(error, token.is_cancelled()))?;
    if let Some(receipt) = input.receipt.clone()
        && let Some(reused) = reuse(&client, &intent, input, receipt, &machines, &token).await?
    {
        return Ok(reused);
    }
    let platforms = ployz_build::checkout::placement_platforms(&intent, &machines)
        .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
    Ok(OutsideBuild::Build {
        platforms: platforms.into_iter().collect(),
    })
}

async fn reuse(
    client: &Client,
    intent: &ployz_core::DeployIntent,
    input: OutsideBuildInput,
    receipt: BuildReceipt,
    machines: &[ployz_core::MachineObservation],
    token: &CancellationToken,
) -> Result<Option<OutsideBuild>, RpcError> {
    let runners = ployz_build::preparation::image_builders(&input.deployment)?;
    let mut builders = (intent.target.iter()).filter(|spec| !runners.contains_key(&spec.name));
    let (Some(spec), None) = (builders.next(), builders.next()) else {
        return Err(RpcError::invalid_argument(
            "the deployment must build exactly one Service",
        ));
    };
    let fingerprints = ployz_build::preparation::expected_fingerprints(
        input.deployment,
        std::collections::BTreeMap::from([(spec.name.clone(), input.commit)]),
    )?;
    // A Builder outside the Cluster builds only a Service that runs signed: only a Server
    // makes a Free receipt, so a free Build's receipt never serves one here.
    if !fingerprints
        .get(&spec.name)
        .is_some_and(|fingerprint| receipt.serves(fingerprint, false))
    {
        return Ok(None);
    }
    if !(intent.target.iter()).all(|spec| {
        crate::build::runs_everywhere(&receipt.image, spec, &intent.namespace, machines)
    }) {
        return Ok(None);
    }
    let placed = crate::build::place_listing(
        client,
        &receipt.image,
        receipt.machine_id,
        spec,
        &intent.namespace,
        machines,
        token,
    )
    .await
    .map_err(|crate::build::Cancelled| {
        super::preparation_error(PreparationError::Cancelled, true)
    })?;
    let Some(machine_id) = placed else {
        return Ok(None);
    };
    let machine_name = machines
        .iter()
        .find(|observed| observed.machine.id == machine_id)
        .map_or_else(
            || machine_id.to_string(),
            |observed| observed.machine.name.to_string(),
        );
    Ok(Some(OutsideBuild::Reuse {
        receipt: Box::new(BuildReceipt {
            machine_id,
            ..receipt
        }),
        machine_name,
    }))
}
