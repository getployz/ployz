//! The SDK's WASM ABI for Node and the browser: config rules, the `${{ }}` reference grammar, the preview rule and turning
//! an automatic deploy rule off, a commit approved for one preview, Private Access approval, join and versions a passkey answers, the key an install line
//! carries, values sealed to a Cluster, the code a person reads for a key, and staging and
//! landing a Patch.
//! All policy lives in ployz-core.
use ployz_core::OperationId;
use ployz_core::authority::{
    AutoDeployRule, CommitApproval, CopyStep, CopyTerms, JoinApproval, KeyMember, KeyRef, KeyStep,
    LoginApproval, LoginTerms, MirrorStopStep, MirrorStopTerms, Passkey, PasskeyPublicKey,
    PreviewBasis, PrivateAccessApproval, PrivateAccessTerms, Recover, RecoveryDeclaration,
    RemovalApproval, RemovalTerms, RuleBasis, RuleTerms, SignerKey, Timestamp, TrashApproval,
    TrashIntoApproval, TrashIntoTerms, TrashTerms, version_draft, version_draft::VersionsAsked,
};
use ployz_core::config::{
    ConfigError, Generator, TemplateToken, parse_env_file, parse_service_setting, template_tokens,
};
use ployz_core::first_key::LineKey;
use ployz_core::patch::{Base, Edit, LastRan, Patch, PatchError, overlay, refuse_dropped};
use ployz_core::{
    DeviceCode, DeviceKey, EnvironmentName, JoinedServer, MachineId, MachineSubnet, Namespace,
    PlatformPurpose, ProjectName, Region, RegistryAuth, RequestedServiceSpec, ResolvedServiceSpec,
    RuntimeChange, RuntimeRows, SealedIdentity, SealingPublicKey, ServiceId, ServiceName,
};
use wasm_bindgen::prelude::*;

#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum ConfigRequest {
    ParseSetting {
        value: serde_json::Value,
    },
    ParseEnvFile {
        text: String,
    },
    ParseRegion {
        value: String,
    },
    ParseRegionName {
        value: String,
    },
    FirstServerRegion {
        servers: Vec<ServerRegion>,
    },
    ParseGenerator {
        value: String,
    },
    MakeKeypair {
        value: String,
        seed: [u8; 32],
    },
    TemplateTokens {
        text: String,
    },
    NamespaceForPlace {
        project: String,
        environment: String,
    },
    PlaceOf {
        namespace: String,
    },
    EnvironmentId {
        namespace: String,
    },
}

/// A Server's Machine Subnet, when its join was approved and its `region` label value, as a
/// caller sees them.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerRegion {
    subnet: Option<MachineSubnet>,
    #[serde(default)]
    joined: Option<Timestamp>,
    region: Option<String>,
}

/// Decode a JSON request and invoke the pure configuration API in ployz-core; it validates
/// before policy.
///
/// # Errors
/// Rejects malformed requests, invalid configuration, and unserializable results. Messages
/// identify the rejected setting without echoing its value.
#[wasm_bindgen]
pub fn config_request(input: &str) -> Result<String, JsError> {
    let input: serde_json::Value =
        serde_json::from_str(input).map_err(|_| JsError::new("Invalid configuration request"))?;
    answer(input)
        .and_then(|output| {
            serde_json::to_string(&output)
                .map_err(|_| refused("result", "Invalid configuration result"))
        })
        .map_err(|error| JsError::new(&error.to_string()))
}

fn answer(input: serde_json::Value) -> Result<serde_json::Value, ConfigError> {
    let input = serde_json::from_value(input)
        .map_err(|_| refused("request", "Invalid configuration request"))?;
    match input {
        ConfigRequest::ParseSetting { value } => parse_service_setting(value),
        ConfigRequest::ParseEnvFile { text } => {
            Ok(serde_json::to_value(parse_env_file(&text)?).expect("env entries are JSON"))
        }
        ConfigRequest::ParseRegion { value } => Region::parse(value)
            .map(|region| serde_json::Value::String(region.into()))
            .map_err(|_| {
                refused(
                    "region",
                    "A region is up to 63 letters, digits, hyphens, underscores and dots.",
                )
            }),
        ConfigRequest::ParseRegionName { value } => Region::display_name(&value)
            .map(|name| serde_json::Value::String(name.to_owned()))
            .ok_or_else(|| refused("name", Region::NAME_RULE)),
        ConfigRequest::FirstServerRegion { servers } => Ok(serde_json::to_value(
            Region::of_first_server(servers.iter().map(|server| match server.subnet {
                Some(subnet) => JoinedServer::Read {
                    subnet,
                    joined: server.joined,
                    label: server.region.as_deref(),
                },
                None => JoinedServer::Unread,
            })),
        )
        .expect("a region is JSON")),
        ConfigRequest::ParseGenerator { value } => match Generator::parse(&value) {
            Ok(Some(Generator::Characters(characters))) => Ok(serde_json::json!({
                "length": characters.length(),
                "alphabet": String::from_utf8_lossy(&characters.alphabet()),
            })),
            Ok(Some(Generator::Keypair(keypair))) => {
                Ok(serde_json::json!({ "public": keypair.public_variable() }))
            }
            Ok(Some(Generator::Uuid(_))) => Ok(serde_json::json!({ "uuid": "v4" })),
            Ok(None) => Err(refused(
                "generated",
                "Expected a secret(…), keypair(…) or uuid() call.",
            )),
            Err(error) => Err(refused("generated", &error.to_string())),
        },
        ConfigRequest::MakeKeypair { value, seed } => match Generator::parse(&value) {
            Ok(Some(Generator::Keypair(keypair))) => {
                let (secret, public) = keypair.made_from(&seed);
                Ok(serde_json::json!({ "secret": secret.as_str(), "public": public }))
            }
            Ok(Some(Generator::Characters(_) | Generator::Uuid(_)) | None) => {
                Err(refused("generated", "Expected a keypair(…) call."))
            }
            Err(error) => Err(refused("generated", &error.to_string())),
        },
        ConfigRequest::TemplateTokens { text } => Ok(references(&text)),
        ConfigRequest::NamespaceForPlace {
            project,
            environment,
        } => {
            let project = ProjectName::parse(project)
                .map_err(|error| refused("project", &error.to_string()))?;
            let environment = EnvironmentName::parse(environment)
                .map_err(|error| refused("environment", &error.to_string()))?;
            Namespace::for_place(&project, &environment)
                .map(|namespace| serde_json::Value::String(namespace.into()))
                .map_err(|_| {
                    refused(
                        "environment",
                        "A Project and Environment name together are at most 61 characters.",
                    )
                })
        }
        ConfigRequest::PlaceOf { namespace } => {
            Ok(serde_json::to_value(parse_namespace(namespace)?.place()).expect("a place is JSON"))
        }
        ConfigRequest::EnvironmentId { namespace } => Ok(serde_json::Value::String(
            parse_namespace(namespace)?.environment_id().to_string(),
        )),
    }
}

/// The escapes and references in `text` at UTF-16 offsets, as a browser string counts them.
fn references(text: &str) -> serde_json::Value {
    let utf16 = |byte: usize| {
        text.get(..byte)
            .map_or(0, |head| head.encode_utf16().count())
    };
    template_tokens(text)
        .into_iter()
        .filter_map(|(span, token)| {
            let (from, to) = (utf16(span.start), utf16(span.end));
            match token {
                TemplateToken::Escape => {
                    Some(serde_json::json!({ "from": from, "to": to, "kind": "escape" }))
                }
                TemplateToken::Ref { owner, key } => Some(serde_json::json!({
                    "from": from, "to": to, "kind": "ref", "service": owner, "key": key,
                })),
                TemplateToken::Stray { .. } => None,
            }
        })
        .collect()
}

fn parse_namespace(namespace: String) -> Result<Namespace, ConfigError> {
    Namespace::parse(namespace).map_err(|error| refused("namespace", &error.to_string()))
}

fn refused(path: &str, message: &str) -> ConfigError {
    ConfigError {
        path: path.into(),
        message: message.into(),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EndInput {
    view: RuleBasis,
    rule: ployz_core::authority::RuleId,
    issued_at: Timestamp,
    signer: SignerKey,
}

/// The generation that turns the rule `rule` kept in `view` off, as
/// [`AutoDeployRule::ending`] builds it.
///
/// # Errors
/// Rejects malformed input, and a view whose rule is missing or already off.
#[wasm_bindgen]
pub fn auto_deploy_rule_end_body(input: &str) -> Result<String, JsError> {
    let input: EndInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = AutoDeployRule::ending(&input.view, input.rule, input.issued_at, input.signer)
        .map_err(|error| JsError::new(&error.to_string()))?
        .drafted(&input.view)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewInput {
    view: PreviewBasis,
    terms: RuleTerms,
}

/// The preview rule a passkey answers for the Store's preview rule `view`, as
/// [`AutoDeployRule::draft_preview`] drafts it: its canonical body and what the person reads.
///
/// # Errors
/// Rejects malformed input, and a view with a Service no preview rule can cover.
#[wasm_bindgen]
pub fn preview_rule_body(input: &str) -> Result<String, JsError> {
    let input: PreviewInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = AutoDeployRule::draft_preview(&input.view, input.terms)
        .map_err(|error| JsError::new(&error.to_string()))?
        .drafted_preview(&input.view)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

/// The approval of one commit for one preview a passkey answers, in canonical form, as
/// every Server reads it.
///
/// # Errors
/// Rejects malformed input, such as a commit or Namespace that isn't one.
#[wasm_bindgen]
pub fn commit_approval_body(input: &str) -> Result<String, JsError> {
    let approval: CommitApproval =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&approval).map_err(|error| JsError::new(&error.to_string()))
}

/// The Private Access approval a passkey answers for `terms`, in canonical form, with the
/// digest of the sealed key taken here, by the ployz-core code the Servers run.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn private_access_approval_body(input: &str) -> Result<String, JsError> {
    let terms: PrivateAccessTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&PrivateAccessApproval::drafted(&terms))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The Trash approval a passkey answers for `terms`, in canonical form, its entries sorted
/// and each once, by the ployz-core code the Servers run.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn trash_approval_body(input: &str) -> Result<String, JsError> {
    let terms: TrashTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&TrashApproval::drafted(&terms))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The approval of a restore of one Trash entry into a new Volume a passkey answers for
/// `terms`, in canonical form, by the ployz-core code the Servers run.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn trash_into_approval_body(input: &str) -> Result<String, JsError> {
    let terms: TrashIntoTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&TrashIntoApproval::drafted(&terms))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The approval of one Server's removal a passkey answers for `terms`, in canonical form,
/// by the ployz-core code the Servers run.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn removal_approval_body(input: &str) -> Result<String, JsError> {
    let terms: RemovalTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&RemovalApproval::drafted(&terms))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// A sign-in to one domain behind a Ployz login a passkey answers for `terms`, in
/// canonical form, by the ployz-core code the Servers run.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn login_approval_body(input: &str) -> Result<String, JsError> {
    let terms: LoginTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&LoginApproval::drafted(&terms))
        .map_err(|error| JsError::new(&error.to_string()))
}

fn signer_key(signer: &str) -> Result<SignerKey, JsError> {
    serde_json::from_str(signer).map_err(|error| JsError::new(&error.to_string()))
}

/// The removal of one Mirror as step 0 of a bundle a passkey answers, as
/// [`MirrorStopStep::step`] builds it: the step body and the bundle, each canonical.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn mirror_stop_step(input: &str, signer: &str) -> Result<String, JsError> {
    let terms: MirrorStopTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = MirrorStopStep::step(&terms, signer_key(signer)?)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

/// A restore of one point into a new Volume as step 0 of a bundle a passkey answers, as
/// [`CopyStep::step`] builds it: the step body and the bundle, each canonical.
///
/// # Errors
/// Rejects malformed terms.
#[wasm_bindgen]
pub fn copy_step(input: &str, signer: &str) -> Result<String, JsError> {
    let terms: CopyTerms =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = CopyStep::step(&terms, signer_key(signer)?)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[wasm_bindgen]
pub fn recovery_declaration_body(declaration: &str) -> Result<String, JsError> {
    canonical_body::<RecoveryDeclaration>(declaration)
}

#[wasm_bindgen]
pub fn recover_body(recover: &str) -> Result<String, JsError> {
    canonical_body::<Recover>(recover)
}

#[wasm_bindgen]
pub fn bucket_record_body(record: &str) -> Result<String, JsError> {
    canonical_body::<ployz_core::authority::BucketRecord>(record)
}

fn canonical_body<T: serde::Serialize + serde::de::DeserializeOwned>(
    input: &str,
) -> Result<String, JsError> {
    let statement: T =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::canonical::to_canonical(&statement)
        .map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinInput {
    join: JoinApproval,
    operation: OperationId,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

/// The waiting `join` as step 0 of a bundle a passkey answers, as
/// [`JoinApproval::passkey_step`] builds it: the step body and the bundle, each canonical.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn passkey_join_step(input: &str) -> Result<String, JsError> {
    let input: JoinInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = input
        .join
        .passkey_step(input.operation, input.issued_at, input.expires_at)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceInput {
    cluster: SealingPublicKey,
    key: DeviceKey,
    members: Vec<KeyMember>,
    operation: OperationId,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

/// Trusting the Device `key` on each of `members` as step 0 of a bundle a passkey answers,
/// as [`KeyStep::passkey_device`] builds it: the step body, the bundle and the Device's
/// full code.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn passkey_device_step(input: &str) -> Result<String, JsError> {
    let input: DeviceInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = KeyStep::passkey_device(
        input.cluster,
        input.key,
        input.members,
        input.operation,
        (input.issued_at, input.expires_at),
    )
    .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PasskeyInput {
    cluster: SealingPublicKey,
    passkey: Passkey,
    members: Vec<KeyMember>,
    operation: OperationId,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

/// Trusting another person's `passkey` on each of `members` as step 0 of a bundle a passkey
/// answers, as [`KeyStep::passkey_passkey`] builds it: the step body, the bundle and the
/// passkey's full code.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn passkey_passkey_step(input: &str) -> Result<String, JsError> {
    let input: PasskeyInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = KeyStep::passkey_passkey(
        input.cluster,
        input.passkey,
        input.members,
        input.operation,
        (input.issued_at, input.expires_at),
    )
    .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovalsInput {
    cluster: SealingPublicKey,
    keys: Vec<KeyRef>,
    operation: OperationId,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

/// Removing each of `keys` from every Server for good, as the steps of one bundle a passkey
/// answers, as [`KeyStep::passkey_removals`] builds it: each step body and the bundle.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn passkey_removal_steps(input: &str) -> Result<String, JsError> {
    let input: RemovalsInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = KeyStep::passkey_removals(
        input.cluster,
        input.keys,
        input.operation,
        (input.issued_at, input.expires_at),
    )
    .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

/// One version of each Service `input` asks for, and the Source step it asks for, as steps
/// of one bundle a passkey answers, as [`VersionsAsked::draft`] builds it: the bundle, each
/// step body with what the Store records beside it, and the lines the person reads. `null`
/// when only a Source step was asked for and the kept rule needs none.
///
/// # Errors
/// Rejects malformed input and whatever `draft` refuses, before any bundle.
#[wasm_bindgen]
pub fn version_steps(input: &str) -> Result<String, JsError> {
    let input: VersionsAsked =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = input
        .draft()
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

/// What a Save of the Store's staged rule `view` needs for its Source step, as
/// [`version_draft::source_need`] reads it from the view alone: `"none"`, `"servers"` when
/// only the Servers the kept rule names may be out of date, or `"rule"`.
///
/// # Errors
/// Rejects a malformed view.
#[wasm_bindgen]
pub fn source_need(view: &str) -> Result<String, JsError> {
    let view: RuleBasis =
        serde_json::from_str(view).map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&version_draft::source_need(&view))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// [`version_draft::reopens`] for the Store's rule `view` and the Service names in
/// `building`: the branch, or `null`.
///
/// # Errors
/// Rejects a malformed view or name.
#[wasm_bindgen]
pub fn reopens(view: &str, building: &str) -> Result<String, JsError> {
    let view: RuleBasis =
        serde_json::from_str(view).map_err(|error| JsError::new(&error.to_string()))?;
    let building: Vec<ployz_core::ServiceName> =
        serde_json::from_str(building).map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&version_draft::reopens(&view, &building))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The key an install line carries for `passkey`, as `ployz key add` and the installer read
/// it: the passkey a fresh Server trusts to found or join its Cluster.
///
/// # Errors
/// Rejects a malformed passkey.
#[wasm_bindgen]
pub fn install_key(passkey: &str) -> Result<String, JsError> {
    let passkey: Passkey =
        serde_json::from_str(passkey).map_err(|error| JsError::new(&error.to_string()))?;
    Ok(LineKey::Passkey { passkey }.to_string())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SealValueInput {
    recipient: SealingPublicKey,
    identity: SealedIdentity,
    key: String,
    plaintext: String,
}

/// Why `value` can't be sealed as variable `key`, as [`ployz_core::sealed_value_problem`]
/// says it, or `None`.
#[wasm_bindgen]
#[must_use]
pub fn sealed_value_problem(key: &str, value: &str) -> Option<String> {
    ployz_core::sealed_value_problem(key, value).map(str::to_owned)
}

/// A variable's value sealed to its Cluster's Sealing Key, as [`ployz_core::seal_value`]
/// seals it: the `ClientSealedValue` the Store takes.
///
/// # Errors
/// Rejects malformed input, a value [`sealed_value_problem`] refuses, and a key HPKE refuses.
#[wasm_bindgen]
pub fn seal_value(input: &str) -> Result<String, JsError> {
    let input: SealValueInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    if let Some(problem) = ployz_core::sealed_value_problem(&input.key, &input.plaintext) {
        return Err(JsError::new(problem));
    }
    let sealed = ployz_core::seal_value(
        &input.recipient,
        &input.identity,
        &input.key,
        &input.plaintext,
    )
    .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&sealed).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SealPlatformInput {
    cluster: SealingPublicKey,
    purpose: PlatformPurpose,
    plaintext: String,
}

/// `plaintext` sealed for `purpose` to `cluster`, as [`ployz_core::seal_platform`] seals it.
///
/// # Errors
/// Rejects malformed input and a key HPKE refuses.
#[wasm_bindgen]
pub fn seal_platform(input: &str) -> Result<String, JsError> {
    let input: SealPlatformInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    ployz_core::seal_platform(&input.cluster, input.purpose, input.plaintext.as_bytes())
        .map(String::from)
        .map_err(|error| JsError::new(&error.to_string()))
}

/// `{ host, hosted }`: the host a login for the registry a person typed is kept under, and
/// whether that registry is known not to run on Ployz.
///
/// # Errors
/// Rejects what names no registry, and a host of Ployz's own.
#[wasm_bindgen]
pub fn registry_host(typed: &str) -> Result<String, JsError> {
    let host =
        ployz_core::registry_host(typed).map_err(|error| JsError::new(&error.to_string()))?;
    let hosted = ployz_core::is_hosted_registry(&host);
    Ok(serde_json::json!({ "host": host, "hosted": hosted }).to_string())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SealLoginInput {
    cluster: SealingPublicKey,
    host: String,
    login: RegistryAuth,
}

/// A registry login sealed to `cluster` for pulls from `host`, as [`ployz_core::seal_login`]
/// seals it.
///
/// # Errors
/// Rejects malformed input and a key HPKE refuses.
#[wasm_bindgen]
pub fn seal_login(input: &str) -> Result<String, JsError> {
    let input: SealLoginInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let sealed = ployz_core::seal_login(&input.cluster, &input.host, &input.login)
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&sealed).map_err(|error| JsError::new(&error.to_string()))
}

/// The code a person reads for Device key `key`, as [`DeviceCode::of`] computes it.
///
/// # Errors
/// Rejects a key that isn't 64 lowercase hex digits.
#[wasm_bindgen]
pub fn device_code(key: &str) -> Result<String, JsError> {
    let key = DeviceKey::parse(key).map_err(|error| JsError::new(&error.to_string()))?;
    Ok(DeviceCode::of(&key).to_string())
}

/// The code a person reads for a passkey's public key, as [`PasskeyPublicKey::code`]
/// computes it.
///
/// # Errors
/// Rejects a malformed key.
#[wasm_bindgen]
pub fn passkey_code(key: &str) -> Result<String, JsError> {
    let key: PasskeyPublicKey =
        serde_json::from_str(key).map_err(|error| JsError::new(&error.to_string()))?;
    Ok(key.code().to_string())
}

/// The full code a person compares for a passkey's public key, as
/// [`PasskeyPublicKey::check_code`] computes it.
///
/// # Errors
/// Rejects a malformed key.
#[wasm_bindgen]
pub fn passkey_check_code(key: &str) -> Result<String, JsError> {
    let key: PasskeyPublicKey =
        serde_json::from_str(key).map_err(|error| JsError::new(&error.to_string()))?;
    Ok(key.check_code().to_string())
}

/// Land a Patch on the specs of every copy the Servers that answered run in its Namespace,
/// as `ployz deploy` does. `complete` says every Server answered, and `copies` are the copies
/// those specs came from, stopped ones too: a target is settled only once enough of them serve.
/// `last_ran` is what a Server that didn't answer last ran, from [`last_ran`], or `null`.
///
/// # Errors
/// Rejects a Patch this release can't read in full, specs that aren't specs, and copies that
/// aren't copies.
#[wasm_bindgen]
pub fn overlay_patch(
    patch: &str,
    installed: &str,
    complete: bool,
    copies: &str,
    last_ran: &str,
) -> Result<String, JsError> {
    let (patch, base) = observed(patch, installed, complete, copies)?;
    let last_ran: Option<LastRan> =
        serde_json::from_str(last_ran).map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&overlay(&patch, &base.last_ran(last_ran)))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The part of the Patch in `patch` the Servers already run, as [`already_runs`] judges it.
///
/// # Errors
/// Rejects malformed input.
///
/// [`already_runs`]: ployz_core::patch::already_runs
#[wasm_bindgen]
pub fn already_runs(
    patch: &str,
    installed: &str,
    complete: bool,
    copies: &str,
) -> Result<String, JsError> {
    let (patch, base) = observed(patch, installed, complete, copies)?;
    Ok(ployz_core::patch::already_runs(&patch, &base).to_json())
}

fn observed(
    patch: &str,
    installed: &str,
    complete: bool,
    copies: &str,
) -> Result<(Patch, Base), JsError> {
    let patch = Patch::from_json(patch).map_err(|error| JsError::new(&error.to_string()))?;
    let installed: Vec<ResolvedServiceSpec> =
        serde_json::from_str(installed).map_err(|error| JsError::new(&error.to_string()))?;
    let copies: Vec<ployz_core::ContainerObservation> =
        serde_json::from_str(copies).map_err(|error| JsError::new(&error.to_string()))?;
    let base = Base::of(&installed, complete).observing(&copies);
    Ok((patch, base))
}

/// What the Servers `silent` last ran, by the `runtime_changes` messages of one that answered,
/// up to its `ready`: `null` when it can't tell.
///
/// # Errors
/// Rejects messages that aren't a snapshot, Server IDs that aren't IDs and a malformed Namespace.
#[wasm_bindgen]
pub fn last_ran(changes: &str, silent: &str, namespace: &str) -> Result<String, JsError> {
    let changes: Vec<RuntimeChange> =
        serde_json::from_str(changes).map_err(|error| JsError::new(&error.to_string()))?;
    let silent: std::collections::BTreeSet<MachineId> =
        serde_json::from_str(silent).map_err(|error| JsError::new(&error.to_string()))?;
    let namespace =
        Namespace::parse(namespace).map_err(|error| JsError::new(&error.to_string()))?;
    let mut rows = RuntimeRows::new();
    for change in changes {
        rows.apply(change)
            .map_err(|error| JsError::new(&error.to_string()))?;
    }
    let last_ran = LastRan::read(rows.view(), &silent, &namespace);
    serde_json::to_string(&last_ran).map_err(|error| JsError::new(&error.to_string()))
}

/// One change a person makes to a staged Patch.
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum PatchAction {
    Stage {
        service_id: ServiceId,
        name: ServiceName,
        edit: Box<Edit>,
    },
    Remove {
        service_id: ServiceId,
        name: ServiceName,
    },
    Unstage {
        service_id: ServiceId,
    },
    PutNew {
        spec: Box<RequestedServiceSpec>,
    },
    DropNew {
        name: ServiceName,
    },
    /// Take out what the page saw already running, before what a person stages next: an edit
    /// back to the old value would otherwise cancel one that already ran.
    Ran {
        patch: serde_json::Value,
    },
}

/// The Patch with one change staged.
///
/// # Errors
/// Rejects a Patch or a change this release can't read in full.
#[wasm_bindgen]
pub fn stage_patch(patch: &str, action: &str) -> Result<String, JsError> {
    let refused = |error: PatchError| JsError::new(&error.to_string());
    let mut patch = Patch::from_json(patch).map_err(refused)?;
    let raw: serde_json::Value =
        serde_json::from_str(action).map_err(|error| JsError::new(&error.to_string()))?;
    let action: PatchAction =
        serde_json::from_str(action).map_err(|error| JsError::new(&error.to_string()))?;
    let null = serde_json::Value::Null;
    match &action {
        PatchAction::Stage { edit, .. } => {
            refuse_dropped(raw.pointer("/stage/edit").unwrap_or(&null), edit).map_err(refused)?;
        }
        PatchAction::PutNew { spec } => {
            refuse_dropped(raw.pointer("/put_new/spec").unwrap_or(&null), spec).map_err(refused)?;
        }
        PatchAction::Remove { .. }
        | PatchAction::Unstage { .. }
        | PatchAction::DropNew { .. }
        | PatchAction::Ran { .. } => {}
    }
    match action {
        PatchAction::Stage {
            service_id,
            name,
            edit,
        } => patch.stage(service_id, name, *edit),
        PatchAction::Remove { service_id, name } => patch.remove(service_id, name),
        PatchAction::Unstage { service_id } => patch.unstage(&service_id),
        PatchAction::PutNew { spec } => patch.put_new(*spec),
        PatchAction::DropNew { name } => patch.drop_new(&name),
        PatchAction::Ran { patch: ran } => {
            let ran = Patch::from_json(&ran.to_string()).map_err(refused)?;
            ployz_core::patch::drop_shipped(&mut patch, &ran, &ran);
        }
    }
    Ok(patch.to_json())
}

/// A Patch as a link's fragment.
///
/// # Errors
/// Rejects input that isn't a Patch.
#[wasm_bindgen]
pub fn patch_fragment(patch: &str) -> Result<String, JsError> {
    Patch::from_json(patch)
        .map(|patch| patch.to_fragment())
        .map_err(|error| JsError::new(&error.to_string()))
}

/// The Patch a link's fragment carries.
///
/// # Errors
/// Says the link is damaged, or isn't a Patch.
#[wasm_bindgen]
pub fn patch_from_fragment(fragment: &str) -> Result<String, JsError> {
    Patch::from_fragment(fragment)
        .map(|patch| patch.to_json())
        .map_err(|error| JsError::new(&error.to_string()))
}

#[cfg(test)]
mod tests {
    /// The SDK's contract test lands the same Patch on the same specs through this crate's
    /// WASM build and expects these bytes, so the dashboard and the CLI agree.
    const PARITY: &str = include_str!("../../ployz-sdk/tests/patch-parity.json");

    #[test]
    fn a_patch_lands_the_same_natively_as_in_wasm() {
        let parity: serde_json::Value = serde_json::from_str(PARITY).unwrap();
        for case in parity.as_array().unwrap() {
            let input = &case["input"];
            let text = |at: &str| input.pointer(at).unwrap().to_string();
            let output = match case["call"].as_str().unwrap() {
                "overlay_patch" => super::overlay_patch(
                    &text("/patch"),
                    &text("/installed"),
                    input.pointer("/complete").unwrap().as_bool().unwrap(),
                    "[]",
                    &input.get("last_ran").unwrap_or_default().to_string(),
                ),
                "last_ran" => super::last_ran(
                    &text("/changes"),
                    &text("/silent"),
                    input.pointer("/namespace").unwrap().as_str().unwrap(),
                ),
                "stage_patch" => super::stage_patch(&text("/patch"), &text("/action")),
                "patch_fragment" => super::patch_fragment(&input.to_string()),
                call => panic!("no call {call}"),
            };
            let output: serde_json::Value = match output {
                Ok(output) if case["call"] == "patch_fragment" => output.into(),
                Ok(output) => serde_json::from_str(&output).unwrap(),
                Err(_) => panic!("{} refused", case["name"]),
            };
            assert_eq!(output, case["expected"], "{}", case["name"]);
        }
    }
}

/// What a person reads before their passkey signs `patch` landed on `installed`, as
/// `ployz deploy` words it: [`ployz_core::patch::confirm::signed_lines`]. `sealed_here` holds
/// the digest of each Sealed value this browser sealed, and `stopped` the specs of copies that
/// stopped while another copy of their Service runs, and `replaced` those of older copies
/// that still run beside the newest version.
///
/// # Errors
/// Rejects a Patch this release can't read in full, and specs that aren't specs.
#[wasm_bindgen]
pub fn signed_lines(
    patch: &str,
    installed: &str,
    complete: bool,
    sealed_here: &str,
    stopped: &str,
    replaced: &str,
) -> Result<String, JsError> {
    let patch = Patch::from_json(patch).map_err(|error| JsError::new(&error.to_string()))?;
    let installed: Vec<ResolvedServiceSpec> =
        serde_json::from_str(installed).map_err(|error| JsError::new(&error.to_string()))?;
    let stopped: Vec<ResolvedServiceSpec> =
        serde_json::from_str(stopped).map_err(|error| JsError::new(&error.to_string()))?;
    let replaced: Vec<ResolvedServiceSpec> =
        serde_json::from_str(replaced).map_err(|error| JsError::new(&error.to_string()))?;
    let sealed_here: std::collections::BTreeSet<String> =
        serde_json::from_str(sealed_here).map_err(|error| JsError::new(&error.to_string()))?;
    let lines = ployz_core::patch::confirm::signed_lines(
        &patch,
        &Base::of(&installed, complete)
            .beside(&stopped)
            .running_beside(&replaced),
        &sealed_here,
    );
    serde_json::to_string(&lines).map_err(|error| JsError::new(&error.to_string()))
}

/// Every config file `patch` writes, whole and escaped, by the name its Servers run each
/// Service under: [`ployz_core::patch::confirm::staged_files`], which `ployz deploy` prints.
///
/// # Errors
/// Rejects a Patch this release can't read in full, and specs that aren't specs.
#[wasm_bindgen]
pub fn staged_files(patch: &str, installed: &str, complete: bool) -> Result<String, JsError> {
    let patch = Patch::from_json(patch).map_err(|error| JsError::new(&error.to_string()))?;
    let installed: Vec<ResolvedServiceSpec> =
        serde_json::from_str(installed).map_err(|error| JsError::new(&error.to_string()))?;
    let files = ployz_core::patch::confirm::staged_files(&patch, &Base::of(&installed, complete));
    serde_json::to_string(&files).map_err(|error| JsError::new(&error.to_string()))
}

/// The digest `signed_lines` knows a Sealed value this browser sealed by.
///
/// # Errors
/// Rejects a value that isn't a variable's value.
#[wasm_bindgen]
pub fn sealed_digest(value: &str) -> Result<String, JsError> {
    let value: ployz_core::EnvValue =
        serde_json::from_str(value).map_err(|error| JsError::new(&error.to_string()))?;
    Ok(ployz_core::patch::confirm::sealed_digest(&value))
}

/// `patch`, staging as it stands now, less each change `staged` held that `shipped` deployed.
///
/// # Errors
/// Rejects a Patch this release can't read in full.
#[wasm_bindgen]
pub fn drop_shipped(patch: &str, staged: &str, shipped: &str) -> Result<String, JsError> {
    let read =
        |text: &str| Patch::from_json(text).map_err(|error| JsError::new(&error.to_string()));
    let mut patch = read(patch)?;
    ployz_core::patch::drop_shipped(&mut patch, &read(staged)?, &read(shipped)?);
    Ok(patch.to_json())
}

/// One version of each of `input.specs` as a step of one bundle a passkey answers, as
/// [`PatchVersionsAsked::draft`] builds it.
///
/// # Errors
/// Rejects malformed input and whatever `draft` refuses, before any bundle.
#[wasm_bindgen]
pub fn patch_versions(input: &str) -> Result<String, JsError> {
    let input: ployz_core::authority::patch_versions::PatchVersionsAsked =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = input
        .draft()
        .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

/// The key a browser connects with, from the 32 random bytes it keeps for one visit.
///
/// # Errors
/// Rejects a secret that isn't 32 bytes.
#[wasm_bindgen]
pub fn browser_key(secret: &[u8]) -> Result<String, JsError> {
    let seed: [u8; 32] = secret
        .try_into()
        .map_err(|_| JsError::new("A browser key's secret is 32 bytes."))?;
    let public = ployz_core::authority::keys::Signer::from_seed(&seed).public();
    serde_json::to_string(&ployz_core::ClientKey::from_bytes(*public.as_bytes()))
        .map_err(|error| JsError::new(&error.to_string()))
}

/// A fresh `nonce` sealed to `cluster` for the browser connecting with `secret`'s key, which
/// a Server opens and echoes over that connection only if it holds the Cluster's Sealing Key,
/// as [`ployz_core::ClusterProof::seal`] seals it.
///
/// # Errors
/// Rejects a secret or nonce that isn't 32 bytes, a malformed key, and a key HPKE refuses.
#[wasm_bindgen]
pub fn seal_cluster_proof(cluster: &str, secret: &[u8], nonce: &[u8]) -> Result<String, JsError> {
    let cluster = SealingPublicKey::try_from(cluster.to_owned())
        .map_err(|error| JsError::new(&error.to_string()))?;
    let seed: [u8; 32] = secret
        .try_into()
        .map_err(|_| JsError::new("A browser key's secret is 32 bytes."))?;
    let nonce: [u8; 32] = nonce
        .try_into()
        .map_err(|_| JsError::new("A proof nonce is 32 bytes."))?;
    let client = ployz_core::ClientKey::from_bytes(
        *ployz_core::authority::keys::Signer::from_seed(&seed)
            .public()
            .as_bytes(),
    );
    ployz_core::ClusterProof::seal(
        &cluster,
        &client,
        &ployz_core::ProofNonce::from_bytes(nonce),
    )
    .map(|proof| proof.to_string())
    .map_err(|error| JsError::new(&error.to_string()))
}

/// The capability this browser connects to the Server `identity` (its hex Management
/// Identity) with, from the browser's visit secret.
///
/// # Errors
/// Rejects an identity that isn't 64 hex digits or a secret that isn't 32 bytes.
#[wasm_bindgen]
pub fn management_capability(identity: &str, secret: &[u8]) -> Result<String, JsError> {
    let seed: [u8; 32] = secret
        .try_into()
        .map_err(|_| JsError::new("A browser key's secret is 32 bytes."))?;
    let machine = ployz_core::ManagementIdentity::parse_hex(identity)
        .map_err(|error| JsError::new(&error.to_string()))?;
    Ok(ployz_core::ManagementCapability::new(machine, seed).to_secret_string())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientInput {
    cluster: SealingPublicKey,
    key: ployz_core::ClientKey,
    scope: ployz_core::authority::ClientScope,
    key_expires_at: Timestamp,
    members: Vec<KeyMember>,
    operation: OperationId,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

/// Trusting this browser's `key` at `scope` on each of `members` until `key_expires_at`, as
/// step 0 of a bundle a passkey answers, as [`KeyStep::passkey_client`] builds it.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn passkey_browser_step(input: &str) -> Result<String, JsError> {
    let input: ClientInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let draft = KeyStep::passkey_client(
        input.cluster,
        (
            input.key,
            ployz_core::authority::ClientAccess::Browser { scope: input.scope },
            input.key_expires_at,
        ),
        input.members,
        input.operation,
        (input.issued_at, input.expires_at),
    )
    .map_err(|error| JsError::new(&error.to_string()))?;
    serde_json::to_string(&draft).map_err(|error| JsError::new(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BirthInput {
    namespace: Namespace,
    name: String,
    first_on: ployz_core::MachineId,
    made_at: Timestamp,
    seed: [u8; 16],
}

/// A new Managed Volume's birth, which a Service spec signs: first written on `first_on`,
/// its nonce this browser's random `seed`, as `ployz service add --volume` mints one.
///
/// # Errors
/// Rejects malformed input.
#[wasm_bindgen]
pub fn volume_birth(input: &str) -> Result<String, JsError> {
    let input: BirthInput =
        serde_json::from_str(input).map_err(|error| JsError::new(&error.to_string()))?;
    let birth = ployz_core::VolumeBirth {
        namespace: input.namespace,
        name: input.name,
        made_at: input.made_at,
        nonce: ployz_core::BirthNonce::from_bytes(input.seed),
        adopts: None,
        first_on: Some(input.first_on),
        restored: false,
    };
    serde_json::to_string(&birth).map_err(|error| JsError::new(&error.to_string()))
}

/// The Patch edits that make the spec a Service runs, `running`, into `kept`, a spec its
/// Servers kept: a rollback staged as an ordinary change, as [`ployz_core::patch::edits_to`]
/// makes them.
///
/// # Errors
/// Rejects specs that aren't specs, and a `kept` that differs in a way no edit carries.
#[wasm_bindgen]
pub fn edits_to(running: &str, kept: &str) -> Result<String, JsError> {
    let running: ResolvedServiceSpec =
        serde_json::from_str(running).map_err(|error| JsError::new(&error.to_string()))?;
    let kept: ResolvedServiceSpec =
        serde_json::from_str(kept).map_err(|error| JsError::new(&error.to_string()))?;
    let edits = ployz_core::patch::edits_to(&running, &kept.to_requested()).map_err(|_| {
        JsError::new("That version differs in a setting a rollback here can't change. Roll it back with ployz.")
    })?;
    serde_json::to_string(&edits).map_err(|error| JsError::new(&error.to_string()))
}
