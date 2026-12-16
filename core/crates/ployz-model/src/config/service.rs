//! Shared authored service settings and their compiled environment and attachment projections.

use crate::ServiceStopSignal;
use std::collections::BTreeMap;
use std::num::NonZeroU8;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ClientSealedValue, Region, RestartPolicy, ServiceName, UpdateOrder};

/// Authored Cloud settings. Runtime specs are compiled from this configuration;
/// they cannot reconstruct repository authority, build policy, or credentials.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoredServiceConfig {
    #[ts(type = "2")]
    pub version: u8,
    pub source: ServiceSource,
    pub pre_deploy_command: Option<ServiceCommand>,
    /// Seconds the pre-deploy command may run. None is
    /// [`PRE_DEPLOY_TIMEOUT_DEFAULT`](super::PRE_DEPLOY_TIMEOUT_DEFAULT).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_deploy_timeout: Option<u16>,
    pub start_command: Option<ServiceCommand>,
    /// Whether the start command replaces the image's ENTRYPOINT instead of being its
    /// arguments. None on a document from before this choice existed, which replaced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub replace_entrypoint: Option<bool>,
    pub healthcheck: ServiceHealthcheck,
    pub restart_policy: ServiceRestartPolicy,
    #[serde(default = "default_max_retries")]
    pub max_retries: u8,
    /// None lets each deploy choose: stop-first with a Volume, else start-first.
    /// Skipped when unset, so documents without it hash the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_order: Option<ServiceUpdateOrder>,
    /// None sends SIGTERM when `start_command` replaces the image's command, else the
    /// image's own STOPSIGNAL. Skipped when unset, so documents without it hash the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stop_signal: Option<ServiceStopSignal>,
    /// Seconds a replica has to stop before it is killed. None is
    /// [`STOP_GRACE_PERIOD_DEFAULT`](super::STOP_GRACE_PERIOD_DEFAULT). Skipped when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stop_grace_period: Option<u16>,
    /// Services in this Environment whose Volumes a Deploy snapshots before this Service's
    /// first new Container starts. Skipped when empty, so documents without it hash the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub snapshot_before_start: Vec<ServiceName>,
    /// Services in this Environment, by private address, whose start a Deploy waits for
    /// before this one starts. Skipped when empty, so documents without it hash the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub after: Vec<ServiceName>,
    #[serde(default = "default_replicas")]
    pub replicas: Replicas,
    /// Where new replicas go first and which Servers they skip, within the Servers their
    /// replicas may run on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement: Option<crate::PlacementPreferences>,
    #[serde(default)]
    pub cpu_limit: Option<f64>,
    #[serde(default)]
    pub mem_limit: Option<f64>,
    pub private_dns: ServiceName,
    #[serde(default)]
    pub routes: Vec<ServiceRoute>,
    #[serde(default)]
    pub managed_hostnames: Vec<ServiceManagedHostname>,
    #[serde(default)]
    pub build: ServiceBuildConfig,
    /// The Service Template it was created from; authoring metadata only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<ServiceTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update: Option<ServiceUpdate>,
}

/// A version of a Service's source newer than the one it runs: an image Service's tag at
/// another digest (`sha256:…`), or a Git Service's branch at another commit. It moves
/// nothing once something else replaces `from`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ServiceUpdate {
    pub to: String,
    /// What the Service ran when it was picked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<String>,
}

/// Which Service Template, and which version and variant of it, a Service was created from.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ServiceTemplate {
    pub id: crate::ServiceTemplateId,
    /// Starts at 1; zero is rejected.
    #[ts(type = "number")]
    pub version: std::num::NonZeroU32,
    /// Which of the template's variants was installed; none for a template without variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub variant: Option<crate::TemplateVariantId>,
}

/// Service settings with environment and attachments derived by compilation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceConfig {
    /// The same setting schema used by the authored document.
    #[serde(flatten)]
    #[ts(flatten)]
    pub settings: AuthoredServiceConfig,
    #[serde(default)]
    pub env: BTreeMap<String, ServiceEnvValue>,
    #[serde(default)]
    pub mounts: Vec<ServiceDeployMount>,
    /// Written only when there are some, so documents from before Configs hash the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceDeployConfig>>")]
    pub configs: Vec<ServiceDeployConfig>,
}

impl From<AuthoredServiceConfig> for ServiceConfig {
    fn from(settings: AuthoredServiceConfig) -> Self {
        Self {
            settings,
            env: BTreeMap::new(),
            mounts: Vec::new(),
            configs: Vec::new(),
        }
    }
}

/// How often an on-failure restart policy restarts a replica when authored config names none.
#[must_use]
pub const fn default_max_retries() -> u8 {
    10
}
/// How many replicas a Service runs when its authored config names none.
#[must_use]
pub const fn default_replicas() -> Replicas {
    Replicas::Count(1)
}

/// How many replicas a Service runs. A count runs in the Environment's region, or on
/// any Server when it has none. Counts by region run in those regions instead, and rows
/// each on the Servers they match.
///
/// Read by the JSON type of the value, so each form refuses in its own words, a row's
/// prefixed with its index.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(untagged)]
pub enum Replicas {
    Count(u8),
    PerRegion(RegionReplicas),
    Rows(ReplicaRows),
}

impl<'de> Deserialize<'de> for Replicas {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, Error as _};

        struct Form;
        impl<'de> de::Visitor<'de> for Form {
            type Value = Replicas;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a count, a count for each region, or a list of rows")
            }

            fn visit_u64<E: de::Error>(self, count: u64) -> Result<Replicas, E> {
                u8::try_from(count)
                    .map(Replicas::Count)
                    .map_err(|_| E::invalid_value(de::Unexpected::Unsigned(count), &self))
            }

            fn visit_i64<E: de::Error>(self, count: i64) -> Result<Replicas, E> {
                u64::try_from(count)
                    .map_err(|_| E::invalid_value(de::Unexpected::Signed(count), &self))
                    .and_then(|count| self.visit_u64(count))
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Replicas, A::Error> {
                RegionReplicas::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(Replicas::PerRegion)
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Replicas, A::Error> {
                let mut rows = Vec::new();
                while let Some(row) = seq.next_element::<serde_json::Value>()? {
                    let row = ReplicaRow::deserialize(row).map_err(|error| {
                        A::Error::custom(format_args!("replicas[{}]: {error}", rows.len()))
                    })?;
                    rows.push(row);
                }
                ReplicaRows::new(rows)
                    .map(Replicas::Rows)
                    .map_err(A::Error::custom)
            }
        }

        deserializer.deserialize_any(Form)
    }
}

impl Replicas {
    /// Every replica, over all its regions.
    #[must_use]
    pub fn total(&self) -> u32 {
        match self {
            Self::Count(count) => u32::from(*count),
            Self::PerRegion(regions) => {
                regions.0.values().map(|count| u32::from(count.get())).sum()
            }
            Self::Rows(rows) => rows.0.iter().map(|row| u32::from(row.count.get())).sum(),
        }
    }

    #[must_use]
    pub fn per_region(&self) -> Option<&BTreeMap<Region, NonZeroU8>> {
        match self {
            Self::Count(_) | Self::Rows(_) => None,
            Self::PerRegion(regions) => Some(&regions.0),
        }
    }

    /// The regions its counts or rows name. Empty for one count, and a row that names
    /// none runs in the Environment's region.
    pub fn regions(&self) -> impl Iterator<Item = &Region> {
        let rows = match self {
            Self::Rows(rows) => rows.0.as_slice(),
            Self::Count(_) | Self::PerRegion(_) => &[],
        };
        self.per_region()
            .into_iter()
            .flat_map(BTreeMap::keys)
            .chain(rows.iter().filter_map(|row| row.region.as_ref()))
    }

    #[must_use]
    pub fn rows(&self) -> Option<&[ReplicaRow]> {
        match self {
            Self::Rows(rows) => Some(&rows.0),
            Self::Count(_) | Self::PerRegion(_) => None,
        }
    }

    #[must_use]
    pub fn in_first_largest_share(&self, count: NonZeroU8) -> Self {
        match self {
            Self::Count(_) => Self::Count(count.get()),
            Self::PerRegion(regions) => Self::PerRegion(RegionReplicas(
                regions
                    .0
                    .iter()
                    .max_by_key(|(region, replicas)| (**replicas, std::cmp::Reverse(*region)))
                    .map(|(region, _)| (region.clone(), count))
                    .into_iter()
                    .collect(),
            )),
            Self::Rows(rows) => Self::Rows(ReplicaRows(
                rows.0
                    .iter()
                    .rev()
                    .max_by_key(|row| row.count)
                    .map(|row| ReplicaRow {
                        count,
                        ..row.clone()
                    })
                    .into_iter()
                    .collect(),
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicaRow {
    /// The Servers' `region` label. None is the Environment's region.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<Region>,
    /// The Servers' `pool` label. None runs only on Servers in no pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pool: Option<crate::Pool>,
    /// Labels each Server carries with these values, compared without case.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, String>>")]
    pub labels: BTreeMap<crate::MachineLabelKey, crate::MachineLabelValue>,
    /// Labels no Server of the row carries.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub without: std::collections::BTreeSet<crate::MachineLabelKey>,
    #[serde(deserialize_with = "row_count")]
    #[ts(type = "number")]
    pub count: NonZeroU8,
}

impl ReplicaRow {
    fn place(
        &self,
    ) -> (
        Option<&Region>,
        Option<&crate::Pool>,
        &BTreeMap<crate::MachineLabelKey, crate::MachineLabelValue>,
        &std::collections::BTreeSet<crate::MachineLabelKey>,
    ) {
        (
            self.region.as_ref(),
            self.pool.as_ref(),
            &self.labels,
            &self.without,
        )
    }
}

fn row_count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<NonZeroU8, D::Error> {
    use serde::de::Error as _;
    let count = u64::deserialize(deserializer)
        .map_err(|_| D::Error::custom("`count` is the replicas this row runs: 1 or more"))?;
    u8::try_from(count)
        .ok()
        .and_then(NonZeroU8::new)
        .ok_or_else(|| D::Error::custom("`count` is the replicas this row runs: 1 or more"))
}

/// A Service's replicas as rows, in the order they were written. Never empty, no two rows
/// with the same where, and label values lowercase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(transparent)]
pub struct ReplicaRows(Vec<ReplicaRow>);

#[derive(Debug, thiserror::Error)]
pub enum ReplicaRowsError {
    #[error("replicas: a list of rows names at least one row, such as [{{\"count\": 2}}]")]
    Empty,
    #[error(
        "replicas[{row}]: `{key}` can't be a key of `labels` or `without`; use the `{key}` field"
    )]
    Reserved { row: usize, key: &'static str },
    #[error("replicas[{row}]: `{key}` is in both `labels` and `without`; keep it in one")]
    Both {
        row: usize,
        key: crate::MachineLabelKey,
    },
    #[error(
        "replicas[{row}]: runs on the same Servers as replicas[{first}]; add its `count` to that row"
    )]
    Repeated { row: usize, first: usize },
}

impl ReplicaRows {
    /// # Errors
    /// Refuses no rows, `region` or `pool` as a label key, one key both required and
    /// refused, and two rows with the same where.
    pub fn new(rows: impl IntoIterator<Item = ReplicaRow>) -> Result<Self, ReplicaRowsError> {
        let mut checked = Vec::<ReplicaRow>::new();
        for (index, mut row) in rows.into_iter().enumerate() {
            for key in [Region::LABEL, crate::Pool::LABEL] {
                if row.labels.contains_key(key) || row.without.contains(key) {
                    return Err(ReplicaRowsError::Reserved { row: index, key });
                }
            }
            if let Some(key) = row.labels.keys().find(|key| row.without.contains(*key)) {
                return Err(ReplicaRowsError::Both {
                    row: index,
                    key: key.clone(),
                });
            }
            row.labels = std::mem::take(&mut row.labels)
                .into_iter()
                .map(|(key, value)| {
                    let lower =
                        crate::MachineLabelValue::parse(value.as_str().to_ascii_lowercase())
                            .expect("a label value stays one in lowercase");
                    (key, lower)
                })
                .collect();
            if let Some(first) = checked
                .iter()
                .position(|other| other.place() == row.place())
            {
                return Err(ReplicaRowsError::Repeated { row: index, first });
            }
            checked.push(row);
        }
        if checked.is_empty() {
            return Err(ReplicaRowsError::Empty);
        }
        Ok(Self(checked))
    }

    #[must_use]
    pub fn as_slice(&self) -> &[ReplicaRow] {
        &self.0
    }
}

/// A replica count for each region a Service runs in. Never empty.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    try_from = "BTreeMap<String, NonZeroU8>",
    into = "BTreeMap<Region, NonZeroU8>"
)]
#[ts(type = "{ [region in string]: number }")]
pub struct RegionReplicas(BTreeMap<Region, NonZeroU8>);

/// Why counts by region were refused.
#[derive(Debug, thiserror::Error)]
pub enum RegionReplicasError {
    #[error("replicas by region name no region")]
    Empty,
    #[error("region {0} has two counts")]
    Repeated(Region),
    #[error("a region is the value of a Server's region label")]
    Region(#[source] crate::ValueError),
}

impl RegionReplicas {
    /// # Errors
    /// Refuses no regions, and two names for one region, such as `fsn` and `FSN`.
    pub fn new(
        counts: impl IntoIterator<Item = (Region, NonZeroU8)>,
    ) -> Result<Self, RegionReplicasError> {
        let mut regions = BTreeMap::new();
        for (region, count) in counts {
            if regions.insert(region.clone(), count).is_some() {
                return Err(RegionReplicasError::Repeated(region));
            }
        }
        if regions.is_empty() {
            return Err(RegionReplicasError::Empty);
        }
        Ok(Self(regions))
    }
}

impl TryFrom<BTreeMap<String, NonZeroU8>> for RegionReplicas {
    type Error = RegionReplicasError;
    fn try_from(counts: BTreeMap<String, NonZeroU8>) -> Result<Self, Self::Error> {
        Self::new(
            counts
                .into_iter()
                .map(|(region, count)| Ok((Region::parse(region)?, count)))
                .collect::<Result<Vec<_>, crate::ValueError>>()
                .map_err(RegionReplicasError::Region)?,
        )
    }
}

impl From<RegionReplicas> for BTreeMap<Region, NonZeroU8> {
    fn from(regions: RegionReplicas) -> Self {
        regions.0
    }
}

/// Source selection and the authority required to build or pull it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceSource {
    Empty {
        #[ts(type = "1")]
        version: u8,
        root_dir: String,
    },
    Git {
        #[ts(type = "2")]
        version: u8,
        repository: String,
        repository_id: u64,
        access: ServiceGitAccess,
        root_dir: String,
        branch: ServiceGitBranch,
    },
    Image {
        #[ts(type = "1")]
        version: u8,
        image: String,
        credentials: ServiceImageCredentials,
    },
    /// Runs the image another Service of the Environment builds from its repository, by
    /// that Service's lineage: built once per Deploy, and never by this Service.
    ImageFrom {
        #[ts(type = "1")]
        version: u8,
        lineage_id: String,
    },
}

impl ServiceSource {
    /// The source a Service has until it gets one: nothing, at the repository root.
    #[must_use]
    pub fn empty() -> Self {
        Self::Empty {
            version: 1,
            root_dir: "/".to_owned(),
        }
    }

    /// The image Service `service`'s build or upload will produce, before it exists:
    /// binding replaces it with verified content.
    #[must_use]
    pub fn pending(service: &ServiceName) -> Self {
        Self::Image {
            version: 1,
            image: crate::pending_image(service),
            credentials: ServiceImageCredentials::None,
        }
    }

    /// Whether this builds from the Git repository `repository_id`.
    #[must_use]
    pub fn builds_repository(&self, repository_id: u64) -> bool {
        matches!(self, Self::Git { repository_id: at, .. } if *at == repository_id)
    }

    /// The lineage of the Service whose image this runs, when it runs another's.
    #[must_use]
    pub fn image_from(&self) -> Option<&str> {
        match self {
            Self::ImageFrom { lineage_id, .. } => Some(lineage_id),
            Self::Empty { .. } | Self::Git { .. } | Self::Image { .. } => None,
        }
    }
}

/// How Cloud reads a GitHub repository; public access never borrows credentials.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceGitAccess {
    Public,
    GithubInstallation { installation_id: u64 },
}

/// An attached repository branch or evidence of a disconnected selection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceGitBranch {
    Connected { name: String },
    Disconnected { previous_name: Option<String> },
}

/// A stable credential reference. Private material is resolved by Cloud for each attempt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceImageCredentials {
    None,
    Configured { credential_id: String },
}

/// An authored HTTP or shell-command readiness check, or none, which also disables the image's own check.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceHealthcheck {
    #[default]
    None,
    Http {
        path: String,
        /// None probes the port the domains send traffic to, else PORT.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        port: Option<u16>,
        timeout_seconds: u16,
    },
    Command {
        command: ServiceCommand,
        timeout_seconds: u16,
    },
}

/// A command a person writes: a string runs as a line (in a shell, or split like a
/// start command), an array runs exactly as those arguments.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum ServiceCommand {
    Line(String),
    Args(Vec<String>),
}

impl ServiceCommand {
    /// The command as one line, arguments joined by spaces.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Line(line) => line.clone(),
            Self::Args(args) => args.join(" "),
        }
    }
}

impl From<&str> for ServiceCommand {
    fn from(line: &str) -> Self {
        Self::Line(line.to_owned())
    }
}

impl AuthoredServiceConfig {
    #[must_use]
    pub fn replaces_entrypoint(&self) -> bool {
        self.replace_entrypoint.unwrap_or(true)
    }
}

/// Cloud's retry count is authored separately; parsing reuses Docker policy admission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "'unless-stopped' | 'always' | 'on-failure' | 'no'")]
pub struct ServiceRestartPolicy(pub RestartPolicy);

impl TryFrom<String> for ServiceRestartPolicy {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.contains(':') {
            return Err("Retry count belongs in maxRetries");
        }
        RestartPolicy::parse(&value)
            .map(Self)
            .map_err(|_| "Invalid restart policy")
    }
}

impl From<ServiceRestartPolicy> for String {
    fn from(value: ServiceRestartPolicy) -> Self {
        match value.0 {
            RestartPolicy::No => "no",
            RestartPolicy::Always => "always",
            RestartPolicy::UnlessStopped => "unless-stopped",
            RestartPolicy::OnFailure { .. } => "on-failure",
        }
        .into()
    }
}

/// How a Deploy replaces a Service's containers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceUpdateOrder {
    StartFirst,
    StopFirst,
    Rolling,
}

impl From<ServiceUpdateOrder> for UpdateOrder {
    fn from(order: ServiceUpdateOrder) -> Self {
        match order {
            ServiceUpdateOrder::StartFirst => Self::StartFirst,
            ServiceUpdateOrder::StopFirst => Self::StopFirst,
            ServiceUpdateOrder::Rolling => Self::Rolling,
        }
    }
}

/// A stable public route identity and hostname. A null target follows container PORT.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceRoute {
    pub id: String,
    pub hostname: String,
    pub target_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub login: Option<ServiceRouteLogin>,
}

/// The Ployz login a domain asks for. Present with no paths, it gates every path.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceRouteLogin {
    /// Paths anyone reaches without signing in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub open: Vec<String>,
    /// The only paths that need the login.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub only: Vec<String>,
    /// The header the app reads the signed-in person's email from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user_header: Option<String>,
}

impl ServiceRouteLogin {
    /// # Errors
    /// Names the first path or header that isn't one, or both kinds of paths.
    pub fn lowered(&self) -> Result<crate::IngressLogin, crate::ValueError> {
        let paths = |list: &[String]| {
            list.iter()
                .map(|path| crate::LoginPath::parse(path.trim()))
                .collect::<Result<Vec<_>, _>>()
        };
        crate::IngressLogin::new(
            paths(&self.open)?,
            paths(&self.only)?,
            self.user_header
                .as_deref()
                .map(|header| crate::UserHeader::parse(header.trim()))
                .transpose()?,
        )
    }
}

/// A managed hostname label. A null target follows container PORT.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceManagedHostname {
    pub prefix: String,
    pub target_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub login: Option<ServiceRouteLogin>,
}

/// How a repository source's image is described for building.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum BuildMethod {
    Dockerfile,
    #[default]
    #[serde(alias = "auto")]
    Railpack,
}

/// The Dockerfile a Dockerfile Build reads when `dockerfilePath` is unset.
pub const DEFAULT_DOCKERFILE_PATH: &str = "Dockerfile";

/// Build settings for the selected Build Method.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceBuildConfig {
    pub build_method: BuildMethod,
    pub dockerfile_path: Option<String>,
    /// Override Railpack’s build command; None preserves detection. Ignored for Dockerfiles.
    pub command: Option<String>,
}

/// A compiled Volume relationship retaining its Cloud owner identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceDeployMount {
    pub volume_resource_id: String,
    pub volume_name: String,
    pub mount_path: String,
}

/// A compiled Config mount retaining its Cloud owner identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceDeployConfig {
    pub config_resource_id: String,
    pub config_name: String,
    pub mount_dir: String,
}

/// The stable producer scope referenced by a template expression.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "scope",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ValuePartOwner {
    #[serde(rename = "self")]
    Self_,
    Service {
        lineage_id: String,
    },
}

/// Literal template text or a reference to an owner-qualified variable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ValuePart {
    Text { value: String },
    Ref { owner: ValuePartOwner, key: String },
}

impl ValuePart {
    /// The Service lineage this part reads and the key it reads of it, if it is a
    /// reference to another Service: what orders a Deploy and links Services on the canvas.
    #[must_use]
    pub fn service_ref(&self) -> Option<(&str, &str)> {
        match self {
            Self::Ref {
                owner: ValuePartOwner::Service { lineage_id },
                key,
            } => Some((lineage_id.as_str(), key.as_str())),
            Self::Ref { .. } | Self::Text { .. } => None,
        }
    }

    /// The Service lineage this part reads, if it is a reference to one.
    #[must_use]
    pub fn service_lineage(&self) -> Option<&str> {
        self.service_ref().map(|(lineage, _)| lineage)
    }
}

/// Opaque encrypted material; configuration rules do not decrypt it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EncryptedSecretValue {
    #[ts(type = "1")]
    pub version: u8,
    pub iv: String,
    pub tag: String,
    pub ciphertext: String,
}

/// A secret's value sealed with the Store's own key: the envelope registry
/// credentials use.
pub type LegacyCiphertext = EncryptedSecretValue;

/// A secret's ciphertext. Untagged, so every stored value reads as it was written:
/// older Saved revisions, arrivals and held secrets included.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum SecretCiphertext {
    ClientSealed(ClientSealedValue),
    /// A value sealed with the Store's own key. Opaque: nothing on a Deploy, a
    /// claim, a Build or a pull request opens it, so a Deploy that ships its Service waits
    /// for the one-time reseal, which converts it.
    Legacy(LegacyCiphertext),
}

impl SecretCiphertext {
    /// The client-sealed value, when it is one.
    #[must_use]
    pub const fn client_sealed(&self) -> Option<&ClientSealedValue> {
        match self {
            Self::ClientSealed(value) => Some(value),
            Self::Legacy(_) => None,
        }
    }
}

/// A compiled literal or sealed environment value with optional producer evidence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServiceEnvValue {
    Literal {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        parts: Option<Vec<ValuePart>>,
    },
    Secret {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        variable_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        encrypted_value: Option<SecretCiphertext>,
        fingerprint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        interpolated: Option<bool>,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::config::{SavedVariableIntent, VariableValue};

    /// Base64 of 48 bytes: the shortest ciphertext a Sealed value takes.
    const SEALED: &str =
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+Pw==";

    fn client_sealed() -> Value {
        json!({
            "sealedFor": "00000000-0000-4000-8000-000000000002",
            "value": { "sealed": SEALED, "scope": { "service": "00000000-0000-4000-8000-000000000003" }, "key": "K" }
        })
    }

    #[test]
    fn a_replica_count_stays_a_bare_number_beside_counts_by_region() {
        assert_eq!(json!(Replicas::Count(2)).to_string(), "2");
        let by_region: Replicas = serde_json::from_str(r#"{"syd":1,"FSN":2}"#).unwrap();
        assert_eq!(json!(by_region).to_string(), r#"{"fsn":2,"syd":1}"#);
        assert_eq!(by_region.total(), 3);
        for refused in ["{}", r#"{"fsn":0}"#, r#"{"fsn":1,"FSN":1}"#] {
            assert!(
                serde_json::from_str::<Replicas>(refused).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn replicas_as_rows_round_trip_and_lower_to_rows_and_region_sums() {
        let written = r#"[{"region":"eu","pool":"boat","count":3},{"region":"eu","labels":{"disk":"NVMe"},"without":["spot"],"count":2},{"count":1}]"#;
        let rows: Replicas = serde_json::from_str(written).unwrap();
        assert_eq!(
            json!(rows).to_string(),
            r#"[{"count":3,"pool":"boat","region":"eu"},{"count":2,"labels":{"disk":"nvme"},"region":"eu","without":["spot"]},{"count":1}]"#
        );
        assert_eq!(rows.total(), 6);
        let (placement, regions, lowered) =
            crate::config::lower_placement(&rows, &Region::parse("fsn").unwrap());
        assert!(placement.constraints.is_empty());
        assert_eq!(json!(regions), json!({"eu": 5, "fsn": 1}));
        assert_eq!(
            lowered.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["eu · pool boat", "eu · disk=nvme · without spot", "fsn"]
        );
    }

    #[test]
    fn a_refused_row_names_its_index_and_the_field() {
        let refusal = |rows: Value| {
            serde_json::from_value::<Replicas>(rows)
                .unwrap_err()
                .to_string()
        };
        for (rows, says) in [
            (
                json!([{"count": 1}, {"regoin": "eu", "count": 1}]),
                "replicas[1]: unknown field `regoin`, expected one of `region`, `pool`, `labels`, `without`, `count`",
            ),
            (json!([]), "replicas: a list of rows names at least one row"),
            (
                json!([{"region": "eu", "count": 0}]),
                "replicas[0]: `count` is the replicas this row runs: 1 or more",
            ),
            (
                json!([{"region": "eu"}]),
                "replicas[0]: missing field `count`",
            ),
            (
                json!([{"labels": {"region": "eu"}, "count": 1}]),
                "replicas[0]: `region` can't be a key of `labels` or `without`; use the `region` field",
            ),
            (
                json!([{"count": 1}, {"without": ["pool"], "count": 1}]),
                "replicas[1]: `pool` can't be a key of `labels` or `without`; use the `pool` field",
            ),
            (
                json!([{"labels": {"disk": "nvme"}, "without": ["disk"], "count": 1}]),
                "replicas[0]: `disk` is in both `labels` and `without`",
            ),
            (
                json!([{"labels": {"disk": "nvme"}, "count": 1}, {"labels": {"disk": "NVME"}, "count": 2}]),
                "replicas[1]: runs on the same Servers as replicas[0]",
            ),
            (
                json!([{"labels": {"bad key": "x"}, "count": 1}]),
                "replicas[0]: invalid Machine Label key",
            ),
        ] {
            let refused = refusal(rows.clone());
            assert!(refused.starts_with(says), "{rows}: {refused}");
        }
    }

    #[test]
    fn placement_round_trips_lowercase_and_lowers_into_the_spec() {
        let setting = crate::config::parse_service_setting(json!({
            "field": "placement",
            "value": {"prefer": {"servers": ["db-1"], "labels": {"disk": "NVMe"}}, "avoid": {"services": ["db"]}},
        }))
        .unwrap();
        assert_eq!(
            setting.to_string(),
            r#"{"avoid":{"services":["db"]},"prefer":{"labels":{"disk":"nvme"},"servers":["db-1"]}}"#
        );
        let preferences: crate::PlacementPreferences = serde_json::from_value(setting).unwrap();
        assert_eq!(
            preferences.to_string(),
            "prefers db-1, disk=nvme · avoids db"
        );
    }

    #[test]
    fn a_refused_placement_names_the_field() {
        for (placement, says) in [
            (
                json!({"spread": "onePerServer"}),
                "placement: unknown field `spread`, expected `prefer` or `avoid`",
            ),
            (json!({}), "placement: name `prefer` or `avoid`"),
            (
                json!({"avoid": {}}),
                "placement.avoid: name at least one of `servers`, `services` or `labels`",
            ),
            (
                json!({"prefer": {"server": ["db-1"]}}),
                "placement.prefer: unknown field `server`, expected one of `servers`, `services`, `labels`",
            ),
            (
                json!({"avoid": {"labels": {"region": "eu"}}}),
                "placement.avoid.labels: `region` belongs to a replicas row",
            ),
            (
                json!({"prefer": {"labels": {"pool": "boat"}}}),
                "placement.prefer.labels: `pool` belongs to a replicas row",
            ),
            (
                json!({"prefer": {"labels": {"bad key": "x"}}}),
                "placement.prefer: invalid Machine Label key",
            ),
        ] {
            let refused = crate::config::parse_service_setting(
                json!({"field": "placement", "value": placement.clone()}),
            )
            .unwrap_err();
            assert_eq!(refused.path, "placement");
            assert!(
                refused.message.starts_with(says),
                "{placement}: {}",
                refused.message
            );
        }
    }

    #[test]
    fn a_refused_row_set_through_a_setting_keeps_its_own_words() {
        let refused = crate::config::parse_service_setting(
            json!({"field": "replicas", "value": [{"count": 1, "pool": "boat", "regoin": "eu"}]}),
        )
        .unwrap_err();
        assert_eq!(refused.path, "replicas");
        assert!(
            refused
                .message
                .starts_with("replicas[0]: unknown field `regoin`"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn one_replica_of_counts_by_region_runs_in_the_region_with_the_most() {
        let one = |counts: &str| {
            let counts: Replicas = serde_json::from_str(counts).unwrap();
            json!(counts.in_first_largest_share(NonZeroU8::MIN)).to_string()
        };
        assert_eq!(one(r#"{"fsn":1,"syd":3}"#), r#"{"syd":1}"#);
        assert_eq!(one(r#"{"lhr":2,"fsn":2,"syd":1}"#), r#"{"fsn":1}"#);
        assert_eq!(one("4"), "1");
        assert_eq!(
            one(r#"[{"pool":"a","count":1},{"pool":"b","count":3},{"pool":"c","count":3}]"#),
            r#"[{"count":1,"pool":"b"}]"#
        );
    }

    #[test]
    fn a_service_document_from_before_regions_round_trips_byte_identical() {
        let document = r#"{"version":2,"source":{"type":"git","version":2,"repository":"acme/api","repositoryId":42,"access":{"type":"github-installation","installationId":7},"rootDir":"/apps/api","branch":{"type":"connected","name":"main"}},"preDeployCommand":"migrate","startCommand":"serve","healthcheck":{"type":"http","path":"/up","timeoutSeconds":5},"restartPolicy":"always","maxRetries":3,"replicas":2,"cpuLimit":0.5,"memLimit":256.0,"privateDns":"api","routes":[],"managedHostnames":[],"build":{"buildMethod":"dockerfile","dockerfilePath":"Dockerfile.prod","command":"make"}}"#;
        let parsed: AuthoredServiceConfig = serde_json::from_str(document).unwrap();
        assert_eq!(parsed.replicas, Replicas::Count(2));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), document);
    }

    #[test]
    fn a_legacy_row_round_trips_byte_identical() {
        let row = r#"{"id":"v1","key":"K","description":null,"exported":false,"valueFingerprint":"v1:ab","value":{"kind":"secret","encryptedValue":{"version":1,"iv":"aXY=","tag":"dGFn","ciphertext":"Y3Q="}}}"#;
        let parsed: SavedVariableIntent = serde_json::from_str(row).unwrap();
        assert!(matches!(
            parsed.value,
            VariableValue::Sealed {
                ciphertext: Some(SecretCiphertext::Legacy(_)),
                ..
            }
        ));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), row);
        let compiled = r#"{"kind":"secret","variableId":"v1","encryptedValue":{"version":1,"iv":"aXY=","tag":"dGFn","ciphertext":"Y3Q="},"fingerprint":"v1:ab"}"#;
        let parsed: ServiceEnvValue = serde_json::from_str(compiled).unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), compiled);
    }

    #[test]
    fn a_client_sealed_value_reads_as_its_own_kind_and_round_trips() {
        let value: SecretCiphertext = serde_json::from_value(client_sealed()).unwrap();
        let sealed = value.client_sealed().unwrap();
        assert_eq!(
            sealed.sealed_for,
            Uuid::parse_str("00000000-0000-4000-8000-000000000002").unwrap()
        );
        assert_eq!(sealed.value.key, "K");
        assert_eq!(serde_json::to_value(&value).unwrap(), client_sealed());
    }

    #[test]
    fn a_client_sealed_value_with_an_unknown_field_is_refused() {
        let mut outer = client_sealed();
        outer
            .as_object_mut()
            .unwrap()
            .insert("version".into(), json!(1));
        assert!(serde_json::from_value::<SecretCiphertext>(outer).is_err());
        let mut inner = client_sealed();
        inner
            .get_mut("value")
            .and_then(Value::as_object_mut)
            .unwrap()
            .insert("extra".into(), json!(1));
        assert!(serde_json::from_value::<SecretCiphertext>(inner).is_err());
    }
}
