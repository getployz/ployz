//! Application templates: schema validation, reference sandboxing,
//! collision-free naming, and atomic `Batch` planning on the existing `store.read` path.
//!
//! A spec is read past fields this release doesn't know, so a template can gain an optional
//! field without hiding it from older readers. A field whose meaning a reader must implement
//! is named in `requires` instead, and a reader refuses a spec that requires a
//! [`TemplateFeature`] it doesn't have.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use ployz_core::config::{
    BuildMethod, FileMode, Generator, Replicas, ServiceRestartPolicy, ServiceRouteLogin,
    ServiceStopSignal, ServiceTemplate, ValuePart, ValuePartOwner, VolumeKind,
    parse_variable_template,
};
use ployz_core::{
    ConfigFileName, ConfigName, ProvisionedVolumeMaximumBytes, RpcError, ServiceName,
    ServiceTemplateId, TemplateVariantId,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;
use uuid::Uuid;

use crate::error;
use crate::id::{
    BranchName, ConfigId, Hostname, RepositoryName, ServiceLineageId, VolumeId, VolumeName,
};
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::settings::{SecretInput, SettingPath};
use crate::storage::Tx;
use crate::variables::VariableKey;
use crate::{
    Actor, AddDomain, AttachConfig, Batch, BatchCommand, Change, CreateConfig, CreateService,
    CreateVolume, Edit, Mount, PutConfigFile, ServiceStaged, Written,
};

const DNS_LABEL_MAX: usize = 63;

fn is_false(value: &bool) -> bool {
    !*value
}

macro_rules! template_features {
    ($($(#[$doc:meta])* $variant:ident = $name:literal,)*) => {
        /// A feature a template can require: one whose meaning a reader must implement to
        /// install the template correctly. A name not listed here is unknown to this release,
        /// and getployz/templates can't compile a template that requires it.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
        pub enum TemplateFeature {
            $($(#[$doc])* #[serde(rename = $name)] $variant,)*
        }

        /// Every [`TemplateFeature`]'s name, for readers outside Rust.
        pub const TEMPLATE_FEATURES: &[&str] = &[$($name),*];
    };
}

template_features! {
    /// A service builds from a GitHub repository instead of pulling an image.
    Repository = "repository",
    /// A service names its own custom domains.
    Domains = "domains",
    /// A service caps its CPU or memory.
    Limits = "limits",
    /// A public domain behind a Ployz login (`public.login`).
    Login = "login",
    /// A custom domain behind a Ployz login: its own `login`, or its Service's `public.login`.
    DomainLogin = "domain_login",
    /// A variable generated with `${{ uuid() }}`.
    Uuid = "uuid",
    /// An HTTP health check on its own `port`.
    HealthcheckPort = "healthcheck_port",
    /// A health check timeout over [`SHORT_HEALTHCHECK_MAX`] seconds.
    LongHealthcheck = "long_healthcheck",
}

/// The longest health check timeout a template may set without `long_healthcheck`.
const SHORT_HEALTHCHECK_MAX: u16 = 300;

/// The names in `requires` this release doesn't implement.
#[must_use]
pub fn unsupported_features(requires: &[String]) -> Vec<&str> {
    requires
        .iter()
        .map(String::as_str)
        .filter(|name| !TEMPLATE_FEATURES.contains(name))
        .collect()
}

/// A service's stamp, read past fields this release doesn't know like the rest of a spec.
fn lenient_stamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ServiceTemplate>, D::Error> {
    #[derive(Deserialize)]
    struct Stamp {
        id: ServiceTemplateId,
        version: NonZeroU32,
        #[serde(default)]
        variant: Option<TemplateVariantId>,
    }
    Ok(
        Option::<Stamp>::deserialize(deserializer)?.map(|stamp| ServiceTemplate {
            id: stamp.id,
            version: stamp.version,
            variant: stamp.variant,
        }),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TemplateInputKind {
    String,
    Number,
    Boolean,
    Select,
    Secret,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateInput {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hint: Option<String>,
    pub kind: TemplateInputKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_length: Option<u32>,
    /// A regular expression the whole value must match, in the syntax Rust's `regex` and
    /// JavaScript share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<TemplateInputFormat>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TemplateInputFormat {
    Email,
}

impl TemplateInput {
    fn has_rules(&self) -> bool {
        self.min_length.is_some()
            || self.max_length.is_some()
            || self.pattern.is_some()
            || self.format.is_some()
    }

    /// An optional input left empty passes.
    ///
    /// # Errors
    /// Returns `invalid_argument` naming the first rule `text` breaks, never `text` itself.
    pub fn check_text(&self, text: &str) -> Result<(), RpcError> {
        if text.is_empty() && !self.required {
            return Ok(());
        }
        let key = &self.key;
        let length = text.chars().count();
        if let Some(min) = self.min_length
            && length < min as usize
        {
            return Err(error::invalid(
                format!("Input {key} must be at least {min} characters"),
                json!({ "input": key, "minLength": min }),
            ));
        }
        if let Some(max) = self.max_length
            && length > max as usize
        {
            return Err(error::invalid(
                format!("Input {key} must be at most {max} characters"),
                json!({ "input": key, "maxLength": max }),
            ));
        }
        if self.format == Some(TemplateInputFormat::Email) && !is_email(text) {
            return Err(error::invalid(
                format!("Input {key} must be an email address"),
                json!({ "input": key, "format": "email" }),
            ));
        }
        if let Some(pattern) = &self.pattern {
            let matches = whole_match(pattern)
                .map_err(|err| {
                    error::invalid(
                        format!("Input {key} has a pattern that doesn't compile: {err}"),
                        json!({ "input": key, "pattern": pattern }),
                    )
                })?
                .is_match(text);
            if !matches {
                return Err(error::invalid(
                    format!("Input {key} must match {pattern}"),
                    json!({ "input": key, "pattern": pattern }),
                ));
            }
        }
        Ok(())
    }
}

fn whole_match(pattern: &str) -> Result<regex::Regex, regex::Error> {
    regex::Regex::new(pattern)?;
    regex::Regex::new(&format!("^(?:{pattern})$"))
}

fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && domain
            .split('.')
            .all(|label| !label.is_empty() && !label.contains('@'))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum TemplateSource {
    Image {
        image: String,
    },
    Repository {
        repository: RepositoryName,
        /// None is the repository's default branch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        branch: Option<BranchName>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        root_dir: Option<String>,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateBuild {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub method: Option<BuildMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dockerfile_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDomain {
    pub hostname: Hostname,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub port: Option<u16>,
    /// Its Ployz login: `true` or its options, `false` for none. Omitted, the Service's
    /// `public.login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub login: Option<TemplateDomainLogin>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum TemplateDomainLogin {
    Off(#[ts(type = "false")] NoLogin),
    On(TemplateLogin),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NoLogin;

impl Serialize for NoLogin {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(false)
    }
}

impl<'de> Deserialize<'de> for NoLogin {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Err(serde::de::Error::custom("not false"))
        } else {
            Ok(Self)
        }
    }
}

impl TemplateDomain {
    fn login(&self, public: Option<&TemplatePublic>) -> Option<Option<ServiceRouteLogin>> {
        match &self.login {
            Some(TemplateDomainLogin::Off(NoLogin)) => Some(None),
            Some(TemplateDomainLogin::On(login)) => Some(Some(login.login())),
            None => public
                .and_then(|public| public.login.as_ref())
                .map(|login| Some(login.login())),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateHttpHealthcheck {
    pub path: String,
    /// None probes `public.port`, else the port the domains share, else PORT.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeout_seconds: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCommandHealthcheck {
    pub command: ployz_core::config::ServiceCommand,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeout_seconds: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum TemplateHealthcheck {
    Http(TemplateHttpHealthcheck),
    Command(TemplateCommandHealthcheck),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePublic {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub login: Option<TemplateLogin>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum TemplateLogin {
    Every(#[ts(type = "true")] EveryPath),
    Options(ServiceRouteLogin),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EveryPath;

impl Serialize for EveryPath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for EveryPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(
                "login is true or its options; leave it out for none",
            ))
        }
    }
}

impl TemplateLogin {
    #[must_use]
    pub fn login(&self) -> ServiceRouteLogin {
        match self {
            Self::Every(EveryPath) => ServiceRouteLogin::default(),
            Self::Options(login) => login.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateEnvEntry {
    /// Text with `${{ service.KEY }}` references, `${{ inputs.KEY }}`, or a generated
    /// secret as the whole value: `${{ secret(32, "a-zA-Z0-9") }}` for random
    /// characters, `${{ uuid() }}` for a random version 4 UUID, or
    /// `${{ keypair("ed25519", "PUBLIC_KEY") }}` for an Ed25519 private key whose
    /// public key goes in the plain variable `PUBLIC_KEY` of this Service, which other
    /// Services can reference. A keypair's optional third argument is the encoding of
    /// both halves: `"base64url"` (the default, unpadded), `"base64"` or `"hex"`. Each
    /// is made, and sealed, where the template is installed, never in Ployz Cloud.
    pub value: String,
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub exported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateService {
    pub key: String,
    pub source: TemplateSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub build: Option<TemplateBuild>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_stamp"
    )]
    #[ts(optional)]
    pub template: Option<ServiceTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_command: Option<ployz_core::config::ServiceCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub replace_entrypoint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_deploy_command: Option<ployz_core::config::ServiceCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_deploy_timeout: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub healthcheck: Option<TemplateHealthcheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub replicas: Option<Replicas>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stop_grace_period: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stop_signal: Option<ServiceStopSignal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restart_policy: Option<ServiceRestartPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public: Option<TemplatePublic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateDomain>>")]
    pub domains: Vec<TemplateDomain>,
    /// Most vCPUs each replica may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_limit: Option<f64>,
    /// Most memory each replica may use, in GB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mem_limit: Option<f64>,
    /// Keys of the template's services this one starts after.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub after: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, TemplateEnvEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateMount {
    pub service: String,
    pub path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateVolume {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub size_gb: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub shared_writes: bool,
    #[serde(default)]
    pub mounts: Vec<TemplateMount>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateConfigFile {
    pub name: ConfigFileName,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<FileMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gid: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateConfig {
    pub key: String,
    pub files: Vec<TemplateConfigFile>,
    #[serde(default)]
    pub mounts: Vec<TemplateMount>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateGroup {
    pub name: String,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateGroup>>")]
    pub children: Vec<TemplateGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSpec {
    /// The features a reader must implement to install this template.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateFeature>>")]
    pub requires: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub version: Option<NonZeroU32>,
    /// Which of the template's variants this spec is; none for a template without variants.
    /// Its own Services' stamps name the same variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub variant: Option<TemplateVariantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_version: Option<String>,
    pub name: String,
    pub description: String,
    pub category: String,
    pub icon: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateInput>>")]
    pub inputs: Vec<TemplateInput>,
    pub services: Vec<TemplateService>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateVolume>>")]
    pub volumes: Vec<TemplateVolume>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateConfig>>")]
    pub configs: Vec<TemplateConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateGroup>>")]
    pub groups: Vec<TemplateGroup>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TemplateDomainChoice {
    Generated,
    Custom { hostname: Hostname },
    None,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplatePlanQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub spec: Box<TemplateSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Value>,
    /// Secret input keys the caller holds locally and will seal into the returned
    /// `secret_slots` before committing `batch`. Plaintext secret values are never
    /// sent to `TemplatePlanQuery`.
    #[serde(default)]
    pub secret_inputs_provided: BTreeSet<String>,
    #[serde(default)]
    pub domains: BTreeMap<String, TemplateDomainChoice>,
}

impl TemplatePlanQuery {
    /// A plan of `spec` into the default Environment, with no inputs, secrets or domain choices.
    #[must_use]
    pub fn of(spec: TemplateSpec) -> Self {
        Self {
            environment: EnvironmentRef::default(),
            spec: Box::new(spec),
            name: None,
            inputs: BTreeMap::new(),
            secret_inputs_provided: BTreeSet::new(),
            domains: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum TemplateSecretKind {
    Generated { generator: String },
    UserInput { input_key: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSecretSlot {
    pub service_id: ServiceLineageId,
    pub service_name: ServiceName,
    pub env_key: String,
    pub kind: TemplateSecretKind,
    pub exported: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MissingTemplateSecret {
    pub service_name: ServiceName,
    pub env_key: String,
    pub input_key: String,
    pub required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PlannedTemplateGroup {
    pub name: String,
    pub service_ids: Vec<ServiceLineageId>,
    pub volume_ids: Vec<VolumeId>,
    pub config_ids: Vec<ConfigId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<PlannedTemplateGroup>>")]
    pub children: Vec<PlannedTemplateGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePlanView {
    pub environment: EnvironmentSummary,
    pub batch: Batch,
    pub secret_slots: Vec<TemplateSecretSlot>,
    pub groups: Vec<PlannedTemplateGroup>,
    pub post_batch_domains: Vec<AddDomain>,
    pub missing_secrets: Vec<MissingTemplateSecret>,
    pub services: BTreeMap<String, ServiceName>,
    pub volumes: BTreeMap<String, VolumeName>,
    pub configs: BTreeMap<String, ConfigName>,
}

impl TemplatePlanView {
    /// Insert client-supplied plaintext secrets for `UserInput` slots into `batch`'s
    /// `Edit` command so `Store::seal_batch` can seal every secret client-side in one pass.
    ///
    /// # Errors
    /// Returns `invalid_argument` if a declared `UserInput` slot has no supplied value.
    pub fn apply_user_secrets(
        &mut self,
        secrets: &BTreeMap<String, String>,
    ) -> Result<(), RpcError> {
        seal_user_secrets(&mut self.batch, &self.secret_slots, secrets)
    }
}

pub(crate) fn seal_user_secrets(
    batch: &mut Batch,
    slots: &[TemplateSecretSlot],
    secrets: &BTreeMap<String, String>,
) -> Result<(), RpcError> {
    let mut by_service: BTreeMap<ServiceName, Vec<(&TemplateSecretSlot, &str)>> = BTreeMap::new();
    for slot in slots {
        let TemplateSecretKind::UserInput { input_key } = &slot.kind else {
            continue;
        };
        let Some(plaintext) = secrets.get(input_key) else {
            return Err(error::invalid(
                format!("Missing secret value for input {input_key}"),
                json!({ "input": input_key }),
            ));
        };
        by_service
            .entry(slot.service_name.clone())
            .or_default()
            .push((slot, plaintext.as_str()));
    }
    if by_service.is_empty() {
        return Ok(());
    }
    let edit = batch.commands.iter_mut().find_map(|command| {
        if let BatchCommand::Edit(edit) = command {
            Some(edit)
        } else {
            None
        }
    });
    let edit = match edit {
        Some(edit) => edit,
        None => {
            batch.commands.push(BatchCommand::Edit(Edit {
                environment: batch.environment.clone(),
                expect: None,
                changes: Vec::new(),
            }));
            let Some(BatchCommand::Edit(edit)) = batch.commands.last_mut() else {
                unreachable!("Edit was just pushed");
            };
            edit
        }
    };
    for (service_name, entries) in by_service {
        let path = SettingPath::parse(service_name.as_str())?;
        let patch = edit.changes.iter_mut().find_map(|change| match change {
            Change::Patch {
                path: existing,
                value: Value::Object(map),
            } if *existing == path => Some(map),
            Change::Set { .. }
            | Change::Unset { .. }
            | Change::Patch { .. }
            | Change::Rename { .. } => None,
        });
        let map = match patch {
            Some(map) => map,
            None => {
                edit.changes.push(Change::Patch {
                    path,
                    value: Value::Object(Map::new()),
                });
                let Some(Change::Patch {
                    value: Value::Object(map),
                    ..
                }) = edit.changes.last_mut()
                else {
                    unreachable!("Patch object was just pushed");
                };
                map
            }
        };
        let env = map
            .entry("env".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(env_map) = env.as_object_mut() else {
            return Err(error::internal("Service patch env is not an object"));
        };
        for (slot, plaintext) in entries {
            let value = SecretInput::Seal(plaintext.to_owned()).to_value();
            let entry = if slot.exported {
                json!({ "value": value, "exported": true })
            } else {
                value
            };
            env_map.insert(slot.env_key.clone(), entry);
        }
    }
    Ok(())
}

pub(crate) fn plan_query(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &TemplatePlanQuery,
) -> Result<TemplatePlanView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    plan(&query.spec, &environment, query)
}

#[derive(Clone, Debug)]
enum ResolvedEnv {
    Omit,
    Plain(String),
    Generated(Generator),
    UserSecret { input_key: String, required: bool },
}

/// Validate `spec` against `query` and `environment`, returning an atomic `Batch`,
/// client sealing `secret_slots`, `groups`, and any `post_batch_domains`.
///
/// # Errors
/// Returns `invalid_argument` for malformed specs, invalid inputs, secret values in
/// `inputs`, cross-service reference exfiltration, config-file secret references, or cycles.
pub(crate) fn plan(
    spec: &TemplateSpec,
    environment: &Environment,
    query: &TemplatePlanQuery,
) -> Result<TemplatePlanView, RpcError> {
    plan_named(spec, environment, query, Naming::Prefixed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Naming {
    Prefixed,
    InPlace,
}

pub(crate) fn plan_named(
    spec: &TemplateSpec,
    environment: &Environment,
    query: &TemplatePlanQuery,
    naming: Naming,
) -> Result<TemplatePlanView, RpcError> {
    validate(spec, naming)?;
    let input_defs: BTreeMap<&str, &TemplateInput> = spec
        .inputs
        .iter()
        .map(|input| (input.key.as_str(), input))
        .collect();
    let resolved_inputs = resolve_inputs(spec, &input_defs, query)?;

    let service_keys: BTreeSet<&str> = spec.services.iter().map(|s| s.key.as_str()).collect();
    validate_domains(spec, &service_keys, &query.domains)?;

    let (service_names, volume_names, config_names) = match naming {
        Naming::Prefixed => assign_names(spec, environment, query.name.as_deref())?,
        Naming::InPlace => declared_names(spec)?,
    };
    let allowed_live_services: BTreeSet<&str> =
        service_names.values().map(ServiceName::as_str).collect();
    let live_to_key: BTreeMap<&str, &str> = service_names
        .iter()
        .map(|(key, live)| (live.as_str(), key.as_str()))
        .collect();
    let resolve_ctx = ResolveContext {
        service_keys: &service_keys,
        service_names: &service_names,
        allowed_live_services: &allowed_live_services,
        live_to_key: &live_to_key,
        input_defs: &input_defs,
        resolved_inputs: &resolved_inputs,
    };

    let lineage_id = |existing: Option<&str>| match (naming, existing) {
        (Naming::InPlace, Some(id)) => id.to_owned(),
        _ => Uuid::new_v4().to_string(),
    };
    let working = &environment.working;
    let mut service_ids: BTreeMap<String, ServiceLineageId> = BTreeMap::new();
    for service in &spec.services {
        let existing = working.services.iter().find(|s| s.slug == service.key);
        let id = ServiceLineageId::parse(lineage_id(existing.map(|s| s.lineage_id.as_str())))?;
        service_ids.insert(service.key.clone(), id);
    }
    let mut volume_ids: BTreeMap<String, VolumeId> = BTreeMap::new();
    for volume in &spec.volumes {
        let existing = working.volumes.iter().find(|v| v.name == volume.key);
        let id = VolumeId::parse(lineage_id(existing.map(|v| v.resource_lineage_id.as_str())))?;
        volume_ids.insert(volume.key.clone(), id);
    }
    let mut config_ids: BTreeMap<String, ConfigId> = BTreeMap::new();
    for config in &spec.configs {
        let existing = working
            .configs
            .iter()
            .find(|c| c.name.as_str() == config.key);
        let id = ConfigId::parse(lineage_id(existing.map(|c| c.resource_lineage_id.as_str())))?;
        config_ids.insert(config.key.clone(), id);
    }

    // First pass: resolve inputs, detect secrets, sandbox cross-service refs, and collect
    // dependency edges for cycle & secret-taint checks.
    let mut resolved_envs: BTreeMap<String, BTreeMap<String, (ResolvedEnv, bool)>> =
        BTreeMap::new();
    let mut ref_edges: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();
    let mut direct_secrets: BTreeSet<(String, String)> = BTreeSet::new();

    for service in &spec.services {
        let mut svc_env = BTreeMap::new();
        let mut keypair_publics: Vec<String> = Vec::new();
        for (raw_key, entry) in &service.env {
            let key = VariableKey::parse(raw_key)?;
            let canonical_key = key.as_str().to_owned();
            let ResolvedEnvEntry {
                resolved,
                refs,
                is_secret,
            } = resolve_env_entry(&service.key, &canonical_key, entry, &resolve_ctx)?;
            if let ResolvedEnv::Generated(Generator::Keypair(keypair)) = &resolved {
                let public = keypair.public_variable();
                let taken = service
                    .env
                    .keys()
                    .chain(&keypair_publics)
                    .any(|other| other.eq_ignore_ascii_case(public));
                if taken {
                    return Err(error::invalid(
                        format!(
                            "{}.env.{canonical_key}: the keypair's public key variable {public} is already a variable of {}",
                            service.key, service.key
                        ),
                        json!({ "service": service.key, "variable": canonical_key, "public": public }),
                    ));
                }
                keypair_publics.push(public.to_owned());
            }
            if is_secret {
                direct_secrets.insert((service.key.clone(), canonical_key.clone()));
            }
            if !refs.is_empty() {
                ref_edges.insert((service.key.clone(), canonical_key.clone()), refs);
            }
            svc_env.insert(canonical_key, (resolved, entry.exported));
        }
        resolved_envs.insert(service.key.clone(), svc_env);
    }

    detect_cycles(&ref_edges)?;
    let tainted_secrets = propagate_secret_taint(&direct_secrets, &ref_edges);

    // Resolve and sandbox Config files (no secret refs, no out-of-template refs).
    let mut resolved_config_files: BTreeMap<String, Vec<(&TemplateConfigFile, String)>> =
        BTreeMap::new();
    for config in &spec.configs {
        let mut files = Vec::with_capacity(config.files.len());
        for file in &config.files {
            let rendered =
                resolve_config_file_content(&config.key, file, &resolve_ctx, &tainted_secrets)?;
            files.push((file, rendered));
        }
        resolved_config_files.insert(config.key.clone(), files);
    }

    // Emit BatchCommands in strict phase order:
    // 1. CreateService
    // 2. CreateVolume & CreateConfig
    // 3. PutConfigFile & AttachConfig & AddDomain (generated only)
    // 4. Edit (expect: None)
    let env_ref = query.environment.clone();
    let mut commands = Vec::new();
    let mut post_batch_domains = Vec::new();
    let mut secret_slots = Vec::new();
    let mut missing_secrets = Vec::new();

    for service in &spec.services {
        let id = service_ids
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service ID"))?
            .clone();
        let name = service_names
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service name"))?
            .clone();
        let image = resolve_service_image(&service.key, &service.source, &resolve_ctx)?;
        commands.push(BatchCommand::CreateService(CreateService {
            id,
            environment: env_ref.clone(),
            name,
            image,
            template: service.template.clone(),
        }));
    }

    for volume in &spec.volumes {
        let id = volume_ids
            .get(&volume.key)
            .ok_or_else(|| error::internal("missing volume ID"))?
            .clone();
        let name = volume_names
            .get(&volume.key)
            .ok_or_else(|| error::internal("missing volume name"))?
            .clone();
        let storage = match volume.size_gb {
            Some(gb) => {
                let bytes = u64::from(gb).saturating_mul(1_000_000_000);
                let maximum_bytes =
                    ProvisionedVolumeMaximumBytes::try_from(bytes).map_err(|_| {
                        error::invalid(
                            format!("Volume {} sizeGb must be a positive number", volume.key),
                            json!({ "volume": volume.key, "sizeGb": gb }),
                        )
                    })?;
                VolumeKind::Provisioned { maximum_bytes }
            }
            None => VolumeKind::provisioned_default(),
        };
        let mounts = volume
            .mounts
            .iter()
            .map(|mount| {
                let service = service_names
                    .get(&mount.service)
                    .ok_or_else(|| error::internal("missing mounted service"))?
                    .clone();
                Ok(Mount {
                    service,
                    path: mount.path.clone(),
                })
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        commands.push(BatchCommand::CreateVolume(CreateVolume {
            id,
            environment: env_ref.clone(),
            name,
            storage,
            mounts,
            shared_writes: volume.shared_writes,
            storage_locked: false,
            restored_from: None,
        }));
    }

    for config in &spec.configs {
        let id = config_ids
            .get(&config.key)
            .ok_or_else(|| error::internal("missing config ID"))?
            .clone();
        let name = config_names
            .get(&config.key)
            .ok_or_else(|| error::internal("missing config name"))?
            .clone();
        commands.push(BatchCommand::CreateConfig(CreateConfig {
            id,
            environment: env_ref.clone(),
            name,
            mounts: Vec::new(),
        }));
    }

    for config in &spec.configs {
        let name = config_names
            .get(&config.key)
            .ok_or_else(|| error::internal("missing config name"))?
            .clone();
        if let Some(files) = resolved_config_files.get(&config.key) {
            for (file, content) in files {
                commands.push(BatchCommand::PutConfigFile(PutConfigFile {
                    environment: env_ref.clone(),
                    config: name.clone(),
                    file: file.name.clone(),
                    content: content.clone(),
                    mode: file.mode,
                    uid: file.uid,
                    gid: file.gid,
                }));
            }
        }
        for mount in &config.mounts {
            let service = service_names
                .get(&mount.service)
                .ok_or_else(|| error::internal("missing config mounted service"))?
                .clone();
            commands.push(BatchCommand::AttachConfig(AttachConfig {
                environment: env_ref.clone(),
                service,
                config: name.clone(),
                dir: mount.path.clone(),
            }));
        }
    }

    for service in &spec.services {
        let Some(public) = &service.public else {
            continue;
        };
        let service_name = service_names
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service name"))?
            .clone();
        let choice = query
            .domains
            .get(&service.key)
            .unwrap_or(&TemplateDomainChoice::Generated);
        match choice {
            TemplateDomainChoice::Generated => {
                commands.push(BatchCommand::AddDomain(AddDomain {
                    environment: env_ref.clone(),
                    service: service_name,
                    hostname: None,
                    prefix: None,
                    port: public.port.map(Some),
                    login: public.login.as_ref().map(|login| Some(login.login())),
                    only_add: false,
                }));
            }
            TemplateDomainChoice::Custom { hostname } => {
                post_batch_domains.push(AddDomain {
                    environment: env_ref.clone(),
                    service: service_name,
                    hostname: Some(hostname.clone()),
                    prefix: None,
                    port: public.port.map(Some),
                    login: public.login.as_ref().map(|login| Some(login.login())),
                    only_add: false,
                });
            }
            TemplateDomainChoice::None => {}
        }
    }

    for service in &spec.services {
        let service_name = service_names
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service name"))?;
        for domain in &service.domains {
            post_batch_domains.push(AddDomain {
                environment: env_ref.clone(),
                service: service_name.clone(),
                hostname: Some(domain.hostname.clone()),
                prefix: None,
                port: domain.port.map(Some),
                login: domain.login(service.public.as_ref()),
                only_add: false,
            });
        }
    }

    let install = spec
        .services
        .first()
        .and_then(|service| service_ids.get(&service.key))
        .map_or_else(String::new, ToString::to_string);
    let mut edit_changes = Vec::new();
    for service in &spec.services {
        let service_id = service_ids
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service ID"))?
            .clone();
        let service_name = service_names
            .get(&service.key)
            .ok_or_else(|| error::internal("missing service name"))?
            .clone();
        let mut settings = Map::new();
        if let TemplateSource::Repository {
            repository,
            branch,
            root_dir,
        } = &service.source
        {
            settings.insert("repository".to_owned(), json!(repository));
            if let Some(branch) = branch {
                settings.insert("branch".to_owned(), json!(branch));
            }
            if let Some(root_dir) = root_dir {
                settings.insert("rootDir".to_owned(), json!(root_dir));
            }
        }
        if let Some(build) = &service.build {
            if let Some(method) = build.method {
                settings.insert("buildMethod".to_owned(), json!(method));
            }
            if let Some(path) = &build.dockerfile_path {
                settings.insert("dockerfilePath".to_owned(), json!(path));
            }
            if let Some(command) = &build.command {
                settings.insert("buildCommand".to_owned(), json!(command));
            }
        }
        if let Some(cpu_limit) = service.cpu_limit {
            settings.insert("cpuLimit".to_owned(), json!(cpu_limit));
        }
        if let Some(mem_limit) = service.mem_limit {
            settings.insert("memLimit".to_owned(), json!(mem_limit));
        }
        if let Some(replace_entrypoint) = service.replace_entrypoint {
            settings.insert("replaceEntrypoint".to_owned(), json!(replace_entrypoint));
        }
        if let Some(start_command) = &service.start_command {
            settings.insert("startCommand".to_owned(), json!(start_command));
        }
        if !service.after.is_empty() {
            let after = service
                .after
                .iter()
                .map(|key| {
                    service_names.get(key).cloned().ok_or_else(|| {
                        error::invalid(
                            format!("after: no service with key {key}"),
                            json!({ "after": key }),
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            settings.insert("after".to_owned(), json!(after));
        }
        if let Some(pre_deploy_command) = &service.pre_deploy_command {
            settings.insert("preDeployCommand".to_owned(), json!(pre_deploy_command));
        }
        if let Some(pre_deploy_timeout) = service.pre_deploy_timeout {
            settings.insert("preDeployTimeout".to_owned(), json!(pre_deploy_timeout));
        }
        if let Some(healthcheck) = &service.healthcheck {
            let healthcheck = match healthcheck {
                TemplateHealthcheck::Http(http) => {
                    TemplateHealthcheck::Http(TemplateHttpHealthcheck {
                        port: http
                            .port
                            .or_else(|| service.public.as_ref().and_then(|public| public.port)),
                        ..http.clone()
                    })
                }
                TemplateHealthcheck::Command(_) => healthcheck.clone(),
            };
            settings.insert(
                "healthcheck".to_owned(),
                serde_json::to_value(healthcheck)
                    .map_err(|_| error::internal("healthcheck serializes"))?,
            );
        }
        if let Some(replicas) = &service.replicas {
            settings.insert(
                "replicas".to_owned(),
                serde_json::to_value(replicas)
                    .map_err(|_| error::internal("replicas serializes"))?,
            );
        }
        if let Some(stop_grace_period) = service.stop_grace_period {
            settings.insert("stopGracePeriod".to_owned(), json!(stop_grace_period));
        }
        if let Some(stop_signal) = service.stop_signal {
            settings.insert(
                "stopSignal".to_owned(),
                serde_json::to_value(stop_signal)
                    .map_err(|_| error::internal("stopSignal serializes"))?,
            );
        }
        if let Some(restart_policy) = service.restart_policy {
            settings.insert(
                "restartPolicy".to_owned(),
                serde_json::to_value(restart_policy)
                    .map_err(|_| error::internal("restartPolicy serializes"))?,
            );
        }

        let mut env_map = Map::new();
        if let Some(entries) = resolved_envs.get(&service.key) {
            for (env_key, (resolved, exported)) in entries {
                match resolved {
                    ResolvedEnv::Omit => {}
                    ResolvedEnv::Plain(text) => {
                        let val = if *exported {
                            json!({ "value": text, "exported": true })
                        } else {
                            json!(text)
                        };
                        env_map.insert(env_key.clone(), val);
                    }
                    ResolvedEnv::Generated(generator) => {
                        let secret_val = SecretInput::Generate(Some(generator.clone())).to_value();
                        let val = if *exported {
                            json!({ "value": secret_val, "exported": true })
                        } else {
                            secret_val
                        };
                        env_map.insert(env_key.clone(), val);
                        secret_slots.push(TemplateSecretSlot {
                            service_id: service_id.clone(),
                            service_name: service_name.clone(),
                            env_key: env_key.clone(),
                            kind: TemplateSecretKind::Generated {
                                generator: generator.to_string(),
                            },
                            exported: *exported,
                        });
                    }
                    ResolvedEnv::UserSecret {
                        input_key,
                        required,
                    } => {
                        if query.secret_inputs_provided.contains(input_key) {
                            secret_slots.push(TemplateSecretSlot {
                                service_id: service_id.clone(),
                                service_name: service_name.clone(),
                                env_key: env_key.clone(),
                                kind: TemplateSecretKind::UserInput {
                                    input_key: input_key.clone(),
                                },
                                exported: *exported,
                            });
                        } else {
                            if *required {
                                let awaiting =
                                    SecretInput::AwaitInput(format!("{install}:{input_key}"))
                                        .to_value();
                                env_map.insert(
                                    env_key.clone(),
                                    if *exported {
                                        json!({ "value": awaiting, "exported": true })
                                    } else {
                                        awaiting
                                    },
                                );
                            }
                            missing_secrets.push(MissingTemplateSecret {
                                service_name: service_name.clone(),
                                env_key: env_key.clone(),
                                input_key: input_key.clone(),
                                required: *required,
                            });
                        }
                    }
                }
            }
        }
        if !env_map.is_empty() {
            settings.insert("env".to_owned(), Value::Object(env_map));
        }
        if !settings.is_empty() {
            let path = SettingPath::parse(service_name.as_str())?;
            edit_changes.push(Change::Patch {
                path,
                value: Value::Object(settings),
            });
        }
    }

    if !edit_changes.is_empty() {
        commands.push(BatchCommand::Edit(Edit {
            environment: env_ref.clone(),
            expect: None,
            changes: edit_changes,
        }));
    }

    let groups = spec
        .groups
        .iter()
        .map(|group| plan_group(group, &service_ids, &volume_ids, &config_ids))
        .collect::<Result<Vec<_>, RpcError>>()?;

    Ok(TemplatePlanView {
        environment: environment.summary.clone(),
        batch: Batch {
            environment: env_ref,
            commands,
            expect: None,
        },
        secret_slots,
        groups,
        post_batch_domains,
        missing_secrets,
        services: service_names,
        volumes: volume_names,
        configs: config_names,
    })
}

/// Validate a [`TemplateSpec`] structurally before planning or sending it to Cloud.
///
/// # Errors
/// Returns `invalid_argument` if the template requires a feature this release doesn't have,
/// or its inputs, service/volume/config keys, mounts, or groups are invalid.
pub fn validate_template_spec(spec: &TemplateSpec) -> Result<(), RpcError> {
    validate(spec, Naming::Prefixed)
}

fn validate(spec: &TemplateSpec, naming: Naming) -> Result<(), RpcError> {
    let unsupported = unsupported_features(&spec.requires);
    if !unsupported.is_empty() {
        return Err(error::invalid(
            format!(
                "This template needs {}, which this version of Ployz doesn't have. Update Ployz to install it.",
                unsupported.join(", ")
            ),
            json!({ "unsupported": unsupported }),
        ));
    }
    if naming == Naming::Prefixed && spec.services.is_empty() {
        return Err(error::invalid(
            "A template must declare at least one service",
            json!({}),
        ));
    }
    let mut input_defs = BTreeMap::new();
    for input in &spec.inputs {
        if input.key.is_empty()
            || !input
                .key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(error::invalid(
                format!("Invalid template input key {}", input.key),
                json!({ "input": input.key }),
            ));
        }
        if input_defs.insert(input.key.as_str(), input).is_some() {
            return Err(error::invalid(
                format!("Duplicate template input key {}", input.key),
                json!({ "input": input.key }),
            ));
        }
        if input.kind == TemplateInputKind::Secret && input.default.is_some() {
            return Err(error::invalid(
                format!("Secret input {} cannot declare a default value", input.key),
                json!({ "input": input.key }),
            ));
        }
        if input.kind == TemplateInputKind::Select && input.options.is_empty() {
            return Err(error::invalid(
                format!(
                    "Select input {} must declare at least one option",
                    input.key
                ),
                json!({ "input": input.key }),
            ));
        }
        validate_input_rules(input)?;
    }

    let mut service_keys = BTreeSet::new();
    for service in &spec.services {
        if service.key == "inputs" {
            return Err(error::invalid(
                "Service key `inputs` is reserved for template inputs",
                json!({ "service": service.key }),
            ));
        }
        ServiceName::parse(service.key.clone()).map_err(|_| {
            error::invalid(
                format!("Invalid service key {}", service.key),
                json!({ "service": service.key }),
            )
        })?;
        if !service_keys.insert(service.key.as_str()) {
            return Err(error::invalid(
                format!("Duplicate service key {}", service.key),
                json!({ "service": service.key }),
            ));
        }
        validate_service_requires_and_source(spec, service, &input_defs)?;
        validate_service_stamp(spec, service)?;
        let own = service
            .domains
            .iter()
            .filter_map(|domain| match &domain.login {
                Some(TemplateDomainLogin::On(login)) => Some(login),
                Some(TemplateDomainLogin::Off(NoLogin)) | None => None,
            });
        for login in service
            .public
            .as_ref()
            .and_then(|public| public.login.as_ref())
            .into_iter()
            .chain(own)
        {
            if !spec.requires.iter().any(|name| name == "login") {
                return Err(error::invalid(
                    format!(
                        "Service {} asks for a Ployz login; add \"login\" to requires so an older Ployz refuses the template instead of installing it public",
                        service.key
                    ),
                    json!({ "service": service.key }),
                ));
            }
            login.login().lowered().map_err(|refused| {
                error::invalid(
                    format!("Service {} has an {refused}", service.key),
                    json!({ "service": service.key }),
                )
            })?;
        }
    }

    let mut volume_keys = BTreeSet::new();
    for volume in &spec.volumes {
        VolumeName::parse(volume.key.clone()).map_err(|_| {
            error::invalid(
                format!("Invalid volume key {}", volume.key),
                json!({ "volume": volume.key }),
            )
        })?;
        if !volume_keys.insert(volume.key.as_str()) {
            return Err(error::invalid(
                format!("Duplicate volume key {}", volume.key),
                json!({ "volume": volume.key }),
            ));
        }
        for mount in &volume.mounts {
            if !service_keys.contains(mount.service.as_str()) {
                return Err(error::invalid(
                    format!(
                        "Volume {} mounts onto undeclared service {}",
                        volume.key, mount.service
                    ),
                    json!({ "volume": volume.key, "service": mount.service }),
                ));
            }
        }
    }

    let mut config_keys = BTreeSet::new();
    for config in &spec.configs {
        ConfigName::parse(config.key.clone()).map_err(|_| {
            error::invalid(
                format!("Invalid config key {}", config.key),
                json!({ "config": config.key }),
            )
        })?;
        if !config_keys.insert(config.key.as_str()) {
            return Err(error::invalid(
                format!("Duplicate config key {}", config.key),
                json!({ "config": config.key }),
            ));
        }
        for mount in &config.mounts {
            if !service_keys.contains(mount.service.as_str()) {
                return Err(error::invalid(
                    format!(
                        "Config {} mounts onto undeclared service {}",
                        config.key, mount.service
                    ),
                    json!({ "config": config.key, "service": mount.service }),
                ));
            }
        }
    }

    for group in &spec.groups {
        validate_group(group, &service_keys, &volume_keys, &config_keys)?;
    }
    Ok(())
}

fn validate_group(
    group: &TemplateGroup,
    services: &BTreeSet<&str>,
    volumes: &BTreeSet<&str>,
    configs: &BTreeSet<&str>,
) -> Result<(), RpcError> {
    for member in &group.members {
        let matches = usize::from(services.contains(member.as_str()))
            + usize::from(volumes.contains(member.as_str()))
            + usize::from(configs.contains(member.as_str()));
        if matches == 0 {
            return Err(error::invalid(
                format!("Group {} names undeclared member {}", group.name, member),
                json!({ "group": group.name, "member": member }),
            ));
        }
        if matches > 1 {
            return Err(error::invalid(
                format!(
                    "Group {} member {} is ambiguous across service, volume, and config keys",
                    group.name, member
                ),
                json!({ "group": group.name, "member": member }),
            ));
        }
    }
    for child in &group.children {
        validate_group(child, services, volumes, configs)?;
    }
    Ok(())
}

fn validate_input_rules(input: &TemplateInput) -> Result<(), RpcError> {
    if !input.has_rules() {
        return Ok(());
    }
    let key = &input.key;
    let invalid = |message: String| Err(error::invalid(message, json!({ "input": key })));
    if !matches!(
        input.kind,
        TemplateInputKind::String | TemplateInputKind::Secret
    ) {
        return invalid(format!(
            "Input {key}: minLength, maxLength, pattern and format apply only to string and secret inputs"
        ));
    }
    if let (Some(min), Some(max)) = (input.min_length, input.max_length)
        && min > max
    {
        return invalid(format!(
            "Input {key}: minLength {min} is more than maxLength {max}"
        ));
    }
    if let Some(pattern) = &input.pattern
        && let Err(err) = whole_match(pattern)
    {
        return invalid(format!("Input {key}: pattern doesn't compile: {err}"));
    }
    if let Some(default) = &input.default {
        validate_input_value(input, default).map_err(|err| {
            error::invalid(
                format!("Input {key}'s default breaks its rules: {}", err.message),
                err.details,
            )
        })?;
    }
    Ok(())
}

fn resolve_inputs(
    spec: &TemplateSpec,
    defs: &BTreeMap<&str, &TemplateInput>,
    query: &TemplatePlanQuery,
) -> Result<BTreeMap<String, Option<String>>, RpcError> {
    for key in query.inputs.keys() {
        let Some(def) = defs.get(key.as_str()) else {
            return Err(error::invalid(
                format!("Unknown template input {key}"),
                json!({ "input": key }),
            ));
        };
        if def.kind == TemplateInputKind::Secret {
            return Err(error::invalid(
                format!(
                    "Secret input {key} cannot be sent in TemplatePlanQuery.inputs; pass its key in secretInputsProvided and seal client-side"
                ),
                json!({ "input": key }),
            ));
        }
    }
    for key in &query.secret_inputs_provided {
        let Some(def) = defs.get(key.as_str()) else {
            return Err(error::invalid(
                format!("Unknown secret input {key}"),
                json!({ "input": key }),
            ));
        };
        if def.kind != TemplateInputKind::Secret {
            return Err(error::invalid(
                format!("Input {key} is not a secret input"),
                json!({ "input": key }),
            ));
        }
    }

    let mut resolved = BTreeMap::new();
    for def in &spec.inputs {
        if def.kind == TemplateInputKind::Secret {
            continue;
        }
        let raw = query.inputs.get(&def.key).or(def.default.as_ref());
        let Some(value) = raw else {
            if def.required {
                return Err(error::invalid(
                    format!("Missing required template input {}", def.key),
                    json!({ "input": def.key }),
                ));
            }
            resolved.insert(def.key.clone(), None);
            continue;
        };
        let rendered = validate_input_value(def, value)?;
        resolved.insert(def.key.clone(), Some(rendered));
    }
    Ok(resolved)
}

fn validate_input_value(def: &TemplateInput, value: &Value) -> Result<String, RpcError> {
    match def.kind {
        TemplateInputKind::String => {
            let text = value.as_str().ok_or_else(|| {
                error::invalid(
                    format!("Input {} must be a string", def.key),
                    json!({ "input": def.key }),
                )
            })?;
            if def.required && text.is_empty() {
                return Err(error::invalid(
                    format!("Required input {} cannot be empty", def.key),
                    json!({ "input": def.key }),
                ));
            }
            def.check_text(text)?;
            Ok(text.to_owned())
        }
        TemplateInputKind::Number => {
            let num = value.as_f64().ok_or_else(|| {
                error::invalid(
                    format!("Input {} must be a number", def.key),
                    json!({ "input": def.key }),
                )
            })?;
            if let Some(min) = def.min
                && num < min
            {
                return Err(error::invalid(
                    format!("Input {} must be at least {min}", def.key),
                    json!({ "input": def.key, "min": min }),
                ));
            }
            if let Some(max) = def.max
                && num > max
            {
                return Err(error::invalid(
                    format!("Input {} must be at most {max}", def.key),
                    json!({ "input": def.key, "max": max }),
                ));
            }
            if let Some(int) = value.as_i64() {
                Ok(int.to_string())
            } else if let Some(uint) = value.as_u64() {
                Ok(uint.to_string())
            } else {
                Ok(num.to_string())
            }
        }
        TemplateInputKind::Boolean => {
            let flag = value.as_bool().ok_or_else(|| {
                error::invalid(
                    format!("Input {} must be a boolean", def.key),
                    json!({ "input": def.key }),
                )
            })?;
            Ok(flag.to_string())
        }
        TemplateInputKind::Select => {
            let chosen = value.as_str().ok_or_else(|| {
                error::invalid(
                    format!("Input {} must be one of the allowed options", def.key),
                    json!({ "input": def.key, "options": def.options }),
                )
            })?;
            if !def.options.iter().any(|opt| opt == chosen) {
                return Err(error::invalid(
                    format!(
                        "Input {} must be one of: {}",
                        def.key,
                        def.options.join(", ")
                    ),
                    json!({ "input": def.key, "options": def.options }),
                ));
            }
            Ok(chosen.to_owned())
        }
        TemplateInputKind::Secret => Err(error::invalid(
            format!("Secret input {} cannot be resolved as plaintext", def.key),
            json!({ "input": def.key }),
        )),
    }
}

fn services_requiring_public_domain(
    spec: &TemplateSpec,
    service_keys: &BTreeSet<&str>,
) -> BTreeSet<String> {
    let mut required = BTreeSet::new();
    for service in &spec.services {
        for entry in service.env.values() {
            let parsed = parse_variable_template(&entry.value, |owner, _| {
                service_keys.contains(owner).then(|| owner.to_owned())
            });
            for part in &parsed.parts {
                match part {
                    ValuePart::Ref {
                        owner: ValuePartOwner::Self_,
                        key,
                    } if key == "PLOYZ_PUBLIC_DOMAIN" => {
                        required.insert(service.key.clone());
                    }
                    ValuePart::Ref {
                        owner: ValuePartOwner::Service { lineage_id },
                        key,
                    } if key == "PLOYZ_PUBLIC_DOMAIN" => {
                        required.insert(lineage_id.clone());
                    }
                    ValuePart::Text { .. } | ValuePart::Ref { .. } => {}
                }
            }
        }
    }
    for config in &spec.configs {
        for file in &config.files {
            let parsed = parse_variable_template(&file.content, |owner, _| {
                service_keys.contains(owner).then(|| owner.to_owned())
            });
            for part in &parsed.parts {
                if let ValuePart::Ref {
                    owner: ValuePartOwner::Service { lineage_id },
                    key,
                } = part
                    && key == "PLOYZ_PUBLIC_DOMAIN"
                {
                    required.insert(lineage_id.clone());
                }
            }
        }
    }
    required
}

fn validate_domains(
    spec: &TemplateSpec,
    service_keys: &BTreeSet<&str>,
    domains: &BTreeMap<String, TemplateDomainChoice>,
) -> Result<(), RpcError> {
    let public_keys: BTreeSet<&str> = spec
        .services
        .iter()
        .filter(|s| s.public.is_some())
        .map(|s| s.key.as_str())
        .collect();
    let requires_public_domain = services_requiring_public_domain(spec, service_keys);
    for (key, choice) in domains {
        if !service_keys.contains(key.as_str()) {
            return Err(error::invalid(
                format!("Domain override names undeclared service {key}"),
                json!({ "service": key }),
            ));
        }
        if !public_keys.contains(key.as_str()) {
            return Err(error::invalid(
                format!("Service {key} in this template does not declare a public route"),
                json!({ "service": key }),
            ));
        }
        if *choice == TemplateDomainChoice::None && requires_public_domain.contains(key.as_str()) {
            return Err(error::invalid(
                format!(
                    "Service {key} requires a public domain because this template references PLOYZ_PUBLIC_DOMAIN; use generated or a custom hostname instead of none"
                ),
                json!({ "service": key }),
            ));
        }
    }
    Ok(())
}

type AssignedNames = (
    BTreeMap<String, ServiceName>,
    BTreeMap<String, VolumeName>,
    BTreeMap<String, ConfigName>,
);

fn declared_names(spec: &TemplateSpec) -> Result<AssignedNames, RpcError> {
    let services = spec
        .services
        .iter()
        .map(|s| {
            let name = ServiceName::parse(s.key.clone())
                .map_err(|err| error::invalid(err.to_string(), json!({ "service": s.key })))?;
            Ok((s.key.clone(), name))
        })
        .collect::<Result<_, RpcError>>()?;
    let volumes = spec
        .volumes
        .iter()
        .map(|v| Ok((v.key.clone(), VolumeName::parse(v.key.clone())?)))
        .collect::<Result<_, RpcError>>()?;
    let configs = spec
        .configs
        .iter()
        .map(|c| {
            let name = ConfigName::parse(c.key.clone())
                .map_err(|err| error::invalid(err.to_string(), json!({ "config": c.key })))?;
            Ok((c.key.clone(), name))
        })
        .collect::<Result<_, RpcError>>()?;
    Ok((services, volumes, configs))
}

fn assign_names(
    spec: &TemplateSpec,
    environment: &Environment,
    requested_prefix: Option<&str>,
) -> Result<AssignedNames, RpcError> {
    let mut taken_services: BTreeSet<String> = environment
        .working
        .services
        .iter()
        .flat_map(|s| [s.slug.clone(), s.config.private_dns.as_str().to_owned()])
        .collect();
    taken_services.insert("volumes".to_owned());
    taken_services.insert("configs".to_owned());

    let mut taken_volumes: BTreeSet<String> = environment
        .working
        .volumes
        .iter()
        .map(|v| v.name.clone())
        .collect();

    let mut taken_configs: BTreeSet<String> = environment
        .working
        .configs
        .iter()
        .map(|c| c.name.as_str().to_owned())
        .collect();

    let default_prefix = requested_prefix
        .or(spec.id.as_deref())
        .or_else(|| spec.services.first().map(|s| s.key.as_str()))
        .ok_or_else(|| error::internal("template has no services"))?;
    let base_prefix = ServiceName::parse(default_prefix.to_owned())
        .map_err(|_| {
            error::invalid(
                format!("Invalid template name prefix {default_prefix}"),
                json!({ "name": default_prefix }),
            )
        })?
        .as_str()
        .to_owned();

    let is_single = spec.services.len() == 1;
    let primary_key = spec
        .id
        .as_deref()
        .filter(|id| spec.services.iter().any(|s| s.key == *id))
        .or_else(|| spec.services.first().map(|s| s.key.as_str()))
        .unwrap_or_default();

    // Pick a cohesive prefix for the stack: if any member's base name is already taken,
    // bump the stack prefix (`n8n` -> `n8n-2`) so sibling members stay grouped cleanly.
    let stack_prefix = if is_single {
        pick_free_label(&base_prefix, &taken_services)
    } else {
        let mut attempt: u32 = 1;
        loop {
            let candidate = numbered_label(&base_prefix, attempt);
            let all_free = spec.services.iter().all(|svc| {
                let name = if svc.key == primary_key {
                    candidate.clone()
                } else {
                    join_label(&candidate, &svc.key)
                };
                !taken_services.contains(&name)
            });
            if all_free {
                break candidate;
            }
            attempt = attempt.saturating_add(1);
        }
    };

    let mut service_names = BTreeMap::new();
    for service in &spec.services {
        let desired = if is_single || service.key == primary_key {
            stack_prefix.clone()
        } else {
            join_label(&stack_prefix, &service.key)
        };
        let free = pick_free_label(&desired, &taken_services);
        taken_services.insert(free.clone());
        service_names.insert(
            service.key.clone(),
            ServiceName::parse(free).map_err(|err| {
                error::invalid(err.to_string(), json!({ "service": service.key }))
            })?,
        );
    }

    let mut volume_names = BTreeMap::new();
    for volume in &spec.volumes {
        let desired = if is_single {
            if let Some(svc) = spec.services.first()
                && volume.key == format!("{}-data", svc.key)
            {
                join_label(&stack_prefix, "data")
            } else {
                join_label(&stack_prefix, &volume.key)
            }
        } else if let Some(suffix) = volume.key.strip_prefix(&format!("{primary_key}-")) {
            join_label(&stack_prefix, suffix)
        } else {
            join_label(&stack_prefix, &volume.key)
        };
        let free = pick_free_label(&desired, &taken_volumes);
        taken_volumes.insert(free.clone());
        volume_names.insert(volume.key.clone(), VolumeName::parse(free)?);
    }

    let mut config_names = BTreeMap::new();
    for config in &spec.configs {
        let desired = if is_single {
            join_label(&stack_prefix, &config.key)
        } else if let Some(suffix) = config.key.strip_prefix(&format!("{primary_key}-")) {
            join_label(&stack_prefix, suffix)
        } else {
            join_label(&stack_prefix, &config.key)
        };
        let free = pick_free_label(&desired, &taken_configs);
        taken_configs.insert(free.clone());
        config_names.insert(
            config.key.clone(),
            ConfigName::parse(free)
                .map_err(|err| error::invalid(err.to_string(), json!({ "config": config.key })))?,
        );
    }

    Ok((service_names, volume_names, config_names))
}

fn numbered_label(base: &str, attempt: u32) -> String {
    if attempt <= 1 {
        return truncate_label(base, DNS_LABEL_MAX);
    }
    let suffix = format!("-{attempt}");
    let head = truncate_label(base, DNS_LABEL_MAX.saturating_sub(suffix.len()));
    format!("{head}{suffix}")
}

fn join_label(prefix: &str, suffix: &str) -> String {
    let combined = format!("{prefix}-{suffix}");
    truncate_label(&combined, DNS_LABEL_MAX)
}

fn truncate_label(label: &str, max_len: usize) -> String {
    let cut = label.len().min(max_len);
    label
        .get(..cut)
        .unwrap_or_default()
        .trim_end_matches('-')
        .to_owned()
}

fn pick_free_label(base: &str, taken: &BTreeSet<String>) -> String {
    let mut attempt: u32 = 1;
    loop {
        let candidate = numbered_label(base, attempt);
        if !taken.contains(&candidate) {
            return candidate;
        }
        attempt = attempt.saturating_add(1);
    }
}

struct ResolvedEnvEntry {
    resolved: ResolvedEnv,
    refs: Vec<(String, String)>,
    is_secret: bool,
}

fn flush_literal(literal: &mut String, out: &mut String) {
    if !literal.is_empty() {
        out.push_str(&literal.replace("${{", "$${{"));
        literal.clear();
    }
}

fn verify_rendered_template(
    rendered: &str,
    allowed_live_services: &BTreeSet<&str>,
    allow_self_refs: bool,
    live_to_key: &BTreeMap<&str, &str>,
    tainted_secrets: Option<&BTreeSet<(String, String)>>,
    context: &str,
) -> Result<(), RpcError> {
    let reparsed = parse_variable_template(rendered, |owner, _| {
        allowed_live_services
            .contains(owner)
            .then(|| owner.to_owned())
    });
    if reparsed.unterminated {
        return Err(error::internal(format!(
            "{context}: rendered value contains unterminated template expression"
        )));
    }
    if let Some(foreign) = reparsed.unresolved.first() {
        return Err(error::internal(format!(
            "{context}: rendered value unexpectedly references `{foreign}`"
        )));
    }
    for part in &reparsed.parts {
        match part {
            ValuePart::Text { .. } => {}
            ValuePart::Ref {
                owner: ValuePartOwner::Self_,
                ..
            } => {
                if !allow_self_refs {
                    return Err(error::internal(format!(
                        "{context}: rendered value unexpectedly contains bare reference"
                    )));
                }
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Service { lineage_id },
                key,
            } => {
                if let Some(tainted) = tainted_secrets
                    && let Some(&member_key) = live_to_key.get(lineage_id.as_str())
                    && tainted.contains(&(member_key.to_owned(), key.to_ascii_uppercase()))
                {
                    return Err(error::internal(format!(
                        "{context}: rendered value unexpectedly references secret `{member_key}.{key}`"
                    )));
                }
            }
        }
    }
    Ok(())
}

struct ResolveContext<'a> {
    service_keys: &'a BTreeSet<&'a str>,
    service_names: &'a BTreeMap<String, ServiceName>,
    allowed_live_services: &'a BTreeSet<&'a str>,
    live_to_key: &'a BTreeMap<&'a str, &'a str>,
    input_defs: &'a BTreeMap<&'a str, &'a TemplateInput>,
    resolved_inputs: &'a BTreeMap<String, Option<String>>,
}

fn resolve_env_entry(
    service_key: &str,
    env_key: &str,
    entry: &TemplateEnvEntry,
    ctx: &ResolveContext<'_>,
) -> Result<ResolvedEnvEntry, RpcError> {
    let trimmed = entry.value.trim();
    if let Some(generator) = Generator::parse(trimmed).map_err(|err| {
        error::invalid(
            format!("{service_key}.env.{env_key}: invalid generated secret: {err}"),
            json!({ "service": service_key, "variable": env_key }),
        )
    })? {
        return Ok(ResolvedEnvEntry {
            resolved: ResolvedEnv::Generated(generator),
            refs: Vec::new(),
            is_secret: true,
        });
    }

    let parsed = parse_variable_template(&entry.value, |owner, _| {
        if owner == "inputs" || ctx.service_keys.contains(owner) {
            Some(owner.to_owned())
        } else {
            None
        }
    });
    if parsed.unterminated {
        return Err(error::invalid(
            format!("{service_key}.env.{env_key}: unterminated `${{{{` expression"),
            json!({ "service": service_key, "variable": env_key }),
        ));
    }
    if let Some(foreign) = parsed.unresolved.first() {
        return Err(error::invalid(
            format!(
                "{service_key}.env.{env_key}: reference to `{foreign}` is outside this template"
            ),
            json!({ "service": service_key, "variable": env_key, "target": foreign }),
        ));
    }

    // Check sole `${{ inputs.KEY }}` for omit-if-empty optional inputs and secret inputs.
    if let [
        ValuePart::Ref {
            owner: ValuePartOwner::Service { lineage_id },
            key: input_key,
        },
    ] = parsed.parts.as_slice()
        && lineage_id == "inputs"
    {
        let Some(def) = ctx.input_defs.get(input_key.as_str()) else {
            return Err(error::invalid(
                format!("{service_key}.env.{env_key}: undeclared input `{input_key}`"),
                json!({ "service": service_key, "variable": env_key, "input": input_key }),
            ));
        };
        if def.kind == TemplateInputKind::Secret {
            return Ok(ResolvedEnvEntry {
                resolved: ResolvedEnv::UserSecret {
                    input_key: input_key.clone(),
                    required: def.required,
                },
                refs: Vec::new(),
                is_secret: true,
            });
        }
        match ctx
            .resolved_inputs
            .get(input_key)
            .and_then(Option::as_deref)
        {
            None | Some("") if !def.required => {
                return Ok(ResolvedEnvEntry {
                    resolved: ResolvedEnv::Omit,
                    refs: Vec::new(),
                    is_secret: false,
                });
            }
            Some(val) => {
                let escaped = val.replace("${{", "$${{");
                let context = format!("{service_key}.env.{env_key}");
                verify_rendered_template(
                    &escaped,
                    ctx.allowed_live_services,
                    true,
                    ctx.live_to_key,
                    None,
                    &context,
                )?;
                return Ok(ResolvedEnvEntry {
                    resolved: ResolvedEnv::Plain(escaped),
                    refs: Vec::new(),
                    is_secret: entry.secret,
                });
            }
            None => {
                return Ok(ResolvedEnvEntry {
                    resolved: ResolvedEnv::Omit,
                    refs: Vec::new(),
                    is_secret: false,
                });
            }
        }
    }

    let mut out = String::new();
    let mut literal = String::new();
    let mut refs = Vec::new();
    for part in &parsed.parts {
        match part {
            ValuePart::Text { value } => literal.push_str(value),
            ValuePart::Ref {
                owner: ValuePartOwner::Self_,
                key,
            } => {
                flush_literal(&mut literal, &mut out);
                if !is_builtin_var(key) {
                    refs.push((service_key.to_owned(), key.to_ascii_uppercase()));
                }
                out.push_str(&format!("${{{{ {key} }}}}"));
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Service { lineage_id },
                key,
            } => {
                if lineage_id == "inputs" {
                    let Some(def) = ctx.input_defs.get(key.as_str()) else {
                        return Err(error::invalid(
                            format!("{service_key}.env.{env_key}: undeclared input `{key}`"),
                            json!({ "service": service_key, "variable": env_key, "input": key }),
                        ));
                    };
                    if def.kind == TemplateInputKind::Secret {
                        return Err(error::invalid(
                            format!(
                                "{service_key}.env.{env_key}: secret input `{key}` must be the entire variable value, not interpolated"
                            ),
                            json!({ "service": service_key, "variable": env_key, "input": key }),
                        ));
                    }
                    if let Some(val) = ctx.resolved_inputs.get(key).and_then(Option::as_deref) {
                        literal.push_str(val);
                    }
                } else {
                    flush_literal(&mut literal, &mut out);
                    let live = ctx
                        .service_names
                        .get(lineage_id)
                        .ok_or_else(|| error::internal("missing service name"))?;
                    if !is_builtin_var(key) {
                        refs.push((lineage_id.clone(), key.to_ascii_uppercase()));
                    }
                    out.push_str(&format!("${{{{ {live}.{key} }}}}"));
                }
            }
        }
    }
    flush_literal(&mut literal, &mut out);
    let context = format!("{service_key}.env.{env_key}");
    verify_rendered_template(
        &out,
        ctx.allowed_live_services,
        true,
        ctx.live_to_key,
        None,
        &context,
    )?;
    Ok(ResolvedEnvEntry {
        resolved: ResolvedEnv::Plain(out),
        refs,
        is_secret: entry.secret,
    })
}

fn resolve_config_file_content(
    config_key: &str,
    file: &TemplateConfigFile,
    ctx: &ResolveContext<'_>,
    tainted_secrets: &BTreeSet<(String, String)>,
) -> Result<String, RpcError> {
    if ["secret(", "keypair(", "uuid("]
        .iter()
        .any(|call| file.content.contains(call))
        && file.content.contains("${{")
    {
        let trimmed = file.content.trim();
        if Generator::parse(trimmed).ok().flatten().is_some() {
            return Err(error::invalid(
                format!(
                    "Config {config_key} file {} cannot contain a generated secret",
                    file.name
                ),
                json!({ "config": config_key, "file": file.name }),
            ));
        }
    }

    let parsed = parse_variable_template(&file.content, |owner, _| {
        if owner == "inputs" || ctx.service_keys.contains(owner) {
            Some(owner.to_owned())
        } else {
            None
        }
    });
    if parsed.unterminated {
        return Err(error::invalid(
            format!(
                "Config {config_key} file {} has an unterminated `${{{{` expression",
                file.name
            ),
            json!({ "config": config_key, "file": file.name }),
        ));
    }
    if let Some(foreign) = parsed.unresolved.first() {
        return Err(error::invalid(
            format!(
                "Config {config_key} file {} references `{foreign}` outside this template",
                file.name
            ),
            json!({ "config": config_key, "file": file.name, "target": foreign }),
        ));
    }

    let mut out = String::new();
    let mut literal = String::new();
    for part in &parsed.parts {
        match part {
            ValuePart::Text { value } => literal.push_str(value),
            ValuePart::Ref {
                owner: ValuePartOwner::Self_,
                key,
            } => {
                return Err(error::invalid(
                    format!(
                        "Config {config_key} file {} cannot use bare variable reference `{key}`; name a service",
                        file.name
                    ),
                    json!({ "config": config_key, "file": file.name, "variable": key }),
                ));
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Service { lineage_id },
                key,
            } => {
                if lineage_id == "inputs" {
                    let Some(def) = ctx.input_defs.get(key.as_str()) else {
                        return Err(error::invalid(
                            format!(
                                "Config {config_key} file {} references undeclared input `{key}`",
                                file.name
                            ),
                            json!({ "config": config_key, "file": file.name, "input": key }),
                        ));
                    };
                    if def.kind == TemplateInputKind::Secret {
                        return Err(error::invalid(
                            format!(
                                "Config {config_key} file {} cannot reference secret input `{key}`",
                                file.name
                            ),
                            json!({ "config": config_key, "file": file.name, "input": key }),
                        ));
                    }
                    if let Some(val) = ctx.resolved_inputs.get(key).and_then(Option::as_deref) {
                        literal.push_str(val);
                    }
                } else {
                    flush_literal(&mut literal, &mut out);
                    if tainted_secrets.contains(&(lineage_id.clone(), key.to_ascii_uppercase())) {
                        return Err(error::invalid(
                            format!(
                                "Config {config_key} file {} cannot reference secret variable `{lineage_id}.{key}`",
                                file.name
                            ),
                            json!({ "config": config_key, "file": file.name, "service": lineage_id, "variable": key }),
                        ));
                    }
                    let live = ctx
                        .service_names
                        .get(lineage_id)
                        .ok_or_else(|| error::internal("missing service name"))?;
                    out.push_str(&format!("${{{{ {live}.{key} }}}}"));
                }
            }
        }
    }
    flush_literal(&mut literal, &mut out);
    let context = format!("Config {config_key} file {}", file.name);
    verify_rendered_template(
        &out,
        ctx.allowed_live_services,
        false,
        ctx.live_to_key,
        Some(tainted_secrets),
        &context,
    )?;
    Ok(out)
}

fn is_builtin_var(key: &str) -> bool {
    matches!(
        key,
        "PLOYZ_PRIVATE_DOMAIN"
            | "PLOYZ_PUBLIC_DOMAIN"
            | "PLOYZ_SERVICE_NAME"
            | "PLOYZ_SERVICE_ID"
            | "PLOYZ_ENVIRONMENT_NAME"
            | "PLOYZ_ENVIRONMENT_ID"
    )
}

fn detect_cycles(
    edges: &BTreeMap<(String, String), Vec<(String, String)>>,
) -> Result<(), RpcError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn dfs(
        node: &(String, String),
        edges: &BTreeMap<(String, String), Vec<(String, String)>>,
        marks: &mut BTreeMap<(String, String), Mark>,
        stack: &mut Vec<String>,
    ) -> Result<(), RpcError> {
        if let Some(&mark) = marks.get(node) {
            if mark == Mark::Visiting {
                stack.push(format!("{}.{}", node.0, node.1));
                return Err(error::invalid(
                    format!(
                        "Circular variable reference in template: {}",
                        stack.join(" -> ")
                    ),
                    json!({ "cycle": stack }),
                ));
            }
            return Ok(());
        }
        marks.insert(node.clone(), Mark::Visiting);
        stack.push(format!("{}.{}", node.0, node.1));
        if let Some(neighbors) = edges.get(node) {
            for next in neighbors {
                dfs(next, edges, marks, stack)?;
            }
        }
        stack.pop();
        marks.insert(node.clone(), Mark::Done);
        Ok(())
    }

    let mut marks = BTreeMap::new();
    let mut stack = Vec::new();
    for node in edges.keys() {
        dfs(node, edges, &mut marks, &mut stack)?;
    }
    Ok(())
}

fn propagate_secret_taint(
    direct: &BTreeSet<(String, String)>,
    edges: &BTreeMap<(String, String), Vec<(String, String)>>,
) -> BTreeSet<(String, String)> {
    let mut tainted = direct.clone();
    loop {
        let mut changed = false;
        for (node, neighbors) in edges {
            if !tainted.contains(node) && neighbors.iter().any(|next| tainted.contains(next)) {
                tainted.insert(node.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    tainted
}

/// A Service stamped with the spec's own template names the spec's variant, so the install
/// records which variant it is.
fn validate_service_stamp(spec: &TemplateSpec, service: &TemplateService) -> Result<(), RpcError> {
    let Some(stamp) = &service.template else {
        return Ok(());
    };
    if spec.id.as_deref() != Some(stamp.id.as_str()) || stamp.variant == spec.variant {
        return Ok(());
    }
    let named = |variant: Option<&TemplateVariantId>| {
        variant.map_or_else(|| "no variant".to_owned(), |v| format!("variant {v}"))
    };
    Err(error::invalid(
        format!(
            "Service {} is stamped with {} of {}, but the spec is {}",
            service.key,
            named(stamp.variant.as_ref()),
            stamp.id,
            named(spec.variant.as_ref()),
        ),
        json!({ "service": service.key }),
    ))
}

fn validate_service_requires_and_source(
    spec: &TemplateSpec,
    service: &TemplateService,
    input_defs: &BTreeMap<&str, &TemplateInput>,
) -> Result<(), RpcError> {
    let key = service.key.as_str();
    let needs = |feature: &str, what: &str| {
        if spec.requires.iter().any(|name| name == feature) {
            Ok(())
        } else {
            Err(error::invalid(
                format!("{key} {what}, so the template must list \"{feature}\" in requires"),
                json!({ "service": key, "feature": feature }),
            ))
        }
    };
    if !service.domains.is_empty() {
        needs("domains", "names custom domains")?;
    }
    let public_login = service
        .public
        .as_ref()
        .is_some_and(|public| public.login.is_some());
    if service.domains.iter().any(|domain| match domain.login {
        Some(TemplateDomainLogin::On(_)) => true,
        Some(TemplateDomainLogin::Off(NoLogin)) => false,
        None => public_login,
    }) {
        needs("domain_login", "puts a custom domain behind a Ployz login")?;
    }
    if service.cpu_limit.is_some() || service.mem_limit.is_some() {
        needs("limits", "sets a CPU or memory limit")?;
    }
    if service.env.values().any(|entry| {
        matches!(
            Generator::parse(entry.value.trim()),
            Ok(Some(Generator::Uuid(_)))
        )
    }) {
        needs("uuid", "generates a UUID")?;
    }
    let (health_port, health_timeout) = match &service.healthcheck {
        Some(TemplateHealthcheck::Http(http)) => (http.port, http.timeout_seconds),
        Some(TemplateHealthcheck::Command(command)) => (None, command.timeout_seconds),
        None => (None, None),
    };
    if health_port.is_some() {
        needs(
            "healthcheck_port",
            "probes its health check on its own port",
        )?;
    }
    if health_timeout.is_some_and(|seconds| seconds > SHORT_HEALTHCHECK_MAX) {
        needs(
            "long_healthcheck",
            &format!("waits more than {SHORT_HEALTHCHECK_MAX} seconds for its health check"),
        )?;
    }
    match &service.source {
        TemplateSource::Image { image } => {
            if service.build.is_some() {
                return Err(error::invalid(
                    format!(
                        "{key}.build: an image service isn't built; build needs a repository source"
                    ),
                    json!({ "service": key }),
                ));
            }
            validate_service_image(key, image, input_defs)
        }
        TemplateSource::Repository { .. } => needs("repository", "builds from a repository"),
    }
}

fn validate_service_image(
    service_key: &str,
    image: &str,
    input_defs: &BTreeMap<&str, &TemplateInput>,
) -> Result<(), RpcError> {
    if image.trim().is_empty() {
        return Err(error::invalid(
            format!("{service_key}.source.image cannot be empty"),
            json!({ "service": service_key }),
        ));
    }
    let parsed = parse_variable_template(image, |owner, _| {
        (owner == "inputs").then(|| owner.to_owned())
    });
    if parsed.unterminated {
        return Err(error::invalid(
            format!("{service_key}.source.image: unterminated `${{{{` expression"),
            json!({ "service": service_key }),
        ));
    }
    if let Some(foreign) = parsed.unresolved.first() {
        return Err(error::invalid(
            format!(
                "{service_key}.source.image: only `${{{{ inputs.<key> }}}}` select inputs are allowed (found `{foreign}`)"
            ),
            json!({ "service": service_key, "target": foreign }),
        ));
    }
    for part in &parsed.parts {
        match part {
            ValuePart::Text { value } => {
                if value.chars().any(char::is_whitespace) {
                    return Err(error::invalid(
                        format!("{service_key}.source.image cannot contain whitespace"),
                        json!({ "service": service_key }),
                    ));
                }
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Self_,
                key,
            } => {
                return Err(error::invalid(
                    format!(
                        "{service_key}.source.image: only `${{{{ inputs.<key> }}}}` select inputs are allowed (found `{key}`)"
                    ),
                    json!({ "service": service_key, "target": key }),
                ));
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Service { .. },
                key,
            } => {
                let Some(def) = input_defs.get(key.as_str()) else {
                    return Err(error::invalid(
                        format!("{service_key}.source.image: undeclared input `{key}`"),
                        json!({ "service": service_key, "input": key }),
                    ));
                };
                if def.kind != TemplateInputKind::Select {
                    return Err(error::invalid(
                        format!(
                            "{service_key}.source.image: input `{key}` must be a `select` input"
                        ),
                        json!({ "service": service_key, "input": key }),
                    ));
                }
                if !def.required && def.default.is_none() {
                    return Err(error::invalid(
                        format!(
                            "{service_key}.source.image: select input `{key}` must be required or declare a default"
                        ),
                        json!({ "service": service_key, "input": key }),
                    ));
                }
                if def
                    .options
                    .iter()
                    .any(|opt| opt.is_empty() || opt.chars().any(char::is_whitespace))
                {
                    return Err(error::invalid(
                        format!(
                            "{service_key}.source.image: select input `{key}` options cannot be empty or contain whitespace"
                        ),
                        json!({ "service": service_key, "input": key }),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn resolve_service_image(
    service_key: &str,
    source: &TemplateSource,
    ctx: &ResolveContext<'_>,
) -> Result<Option<String>, RpcError> {
    let TemplateSource::Image { image } = source else {
        return Ok(None);
    };
    let parsed = parse_variable_template(image, |owner, _| {
        (owner == "inputs").then(|| owner.to_owned())
    });
    let mut out = String::with_capacity(image.len());
    for part in &parsed.parts {
        match part {
            ValuePart::Text { value } => out.push_str(value),
            ValuePart::Ref {
                owner: ValuePartOwner::Service { .. },
                key,
            } => {
                let Some(val) = ctx.resolved_inputs.get(key).and_then(Option::as_deref) else {
                    return Err(error::invalid(
                        format!("{service_key}.source.image: missing value for input `{key}`"),
                        json!({ "service": service_key, "input": key }),
                    ));
                };
                out.push_str(val);
            }
            ValuePart::Ref {
                owner: ValuePartOwner::Self_,
                key,
            } => {
                return Err(error::invalid(
                    format!(
                        "{service_key}.source.image: only `${{{{ inputs.<key> }}}}` select inputs are allowed (found `{key}`)"
                    ),
                    json!({ "service": service_key, "target": key }),
                ));
            }
        }
    }
    if out.is_empty() || out.chars().any(char::is_whitespace) || out.contains("${{") {
        return Err(error::invalid(
            format!("{service_key}.source.image resolved to an invalid image reference"),
            json!({ "service": service_key }),
        ));
    }
    Ok(Some(out))
}

fn plan_group(
    group: &TemplateGroup,
    service_ids: &BTreeMap<String, ServiceLineageId>,
    volume_ids: &BTreeMap<String, VolumeId>,
    config_ids: &BTreeMap<String, ConfigId>,
) -> Result<PlannedTemplateGroup, RpcError> {
    let mut services = Vec::new();
    let mut volumes = Vec::new();
    let mut configs = Vec::new();
    for member in &group.members {
        if let Some(id) = service_ids.get(member) {
            services.push(id.clone());
        } else if let Some(id) = volume_ids.get(member) {
            volumes.push(id.clone());
        } else if let Some(id) = config_ids.get(member) {
            configs.push(id.clone());
        }
    }
    let children = group
        .children
        .iter()
        .map(|child| plan_group(child, service_ids, volume_ids, config_ids))
        .collect::<Result<Vec<_>, RpcError>>()?;
    Ok(PlannedTemplateGroup {
        name: group.name.clone(),
        service_ids: services,
        volume_ids: volumes,
        config_ids: configs,
        children,
    })
}

/// The Service a single-Service template's Batch staged, with every path the Batch staged.
#[must_use]
pub fn created(results: Vec<Written>) -> Option<ServiceStaged> {
    let mut created: Option<ServiceStaged> = None;
    let mut staged = Vec::new();
    let mut environment = None;
    for written in results {
        let (summary, paths) = if let Written::Service(service) = written {
            let paths = service.staged.clone();
            let summary = service.environment.clone();
            created = Some(service);
            (summary, paths)
        } else if let Written::Volume(volume) = written {
            (volume.environment, volume.staged)
        } else if let Written::Edited(edited) = written {
            (edited.environment, edited.staged)
        } else {
            continue;
        };
        for path in paths {
            if !staged.contains(&path) {
                staged.push(path);
            }
        }
        environment = Some(summary);
    }
    let mut created = created?;
    created.staged = staged;
    created.environment = environment?;
    Some(created)
}
