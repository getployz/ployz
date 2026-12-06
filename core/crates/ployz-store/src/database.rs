//! Database Templates: a common database set up as Railway sets it up (image, data
//! path, start command, variables), created as an ordinary image Service with a
//! Volume at its data path and a healthcheck that passes once the database answers.
//! Variables reference each other as Railway's do, with `PLOYZ_PRIVATE_DOMAIN` for
//! `RAILWAY_PRIVATE_DOMAIN`, and all are exported so other Services can reference them.
//! The dashboard reads the same presets from the SDK, so every surface creates the same
//! Service.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use ployz_core::config::{ServiceTemplate, VolumeKind};
use ployz_core::{RpcError, ServiceName, ServiceTemplateId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::id::{ServiceLineageId, VolumeId, VolumeName};
use crate::scope::EnvironmentRef;
use crate::settings::{SecretInput, SettingPath};
use crate::{BatchCommand, Change, CreateService, CreateVolume, Edit, Mount, error};

/// What the password variable is made from: 32 random letters, as Railway's.
pub const DATABASE_PASSWORD: &str = r#"${{ secret(32, "a-zA-Z") }}"#;

const HOST: &str = "${{ PLOYZ_PRIVATE_DOMAIN }}";

/// A database a Service can be created from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseTemplate {
    Postgres,
    Redis,
    Mongodb,
    Mysql,
}

/// A Database Template's Service: what it runs and the variables it starts with.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DatabasePreset {
    pub id: DatabaseTemplate,
    pub label: String,
    /// The template's version, as the Service records it.
    #[ts(type = "number")]
    pub version: NonZeroU32,
    pub image: String,
    /// Where its Volume is mounted.
    pub data_path: String,
    /// Run without a shell; none runs the image's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_command: Option<String>,
    /// A command run in the container, where the variables are set.
    pub healthcheck: String,
    /// Every variable, exported. The password's value is [`DATABASE_PASSWORD`].
    pub env: BTreeMap<String, String>,
    /// The variable holding the generated password.
    pub password: String,
}

/// Where a new database goes, and the IDs and names it is created with.
#[derive(Clone, Debug)]
pub struct NewDatabase {
    pub service: ServiceLineageId,
    pub volume: VolumeId,
    pub environment: EnvironmentRef,
    pub name: ServiceName,
    pub volume_name: VolumeName,
}

impl DatabaseTemplate {
    pub const ALL: [Self; 4] = [Self::Postgres, Self::Redis, Self::Mongodb, Self::Mysql];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Redis => "redis",
            Self::Mongodb => "mongodb",
            Self::Mysql => "mysql",
        }
    }

    #[must_use]
    pub fn preset(self) -> DatabasePreset {
        let env = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let (label, image, data_path, start_command, healthcheck, password, env) = match self {
            Self::Postgres => (
                "PostgreSQL",
                "ghcr.io/railwayapp-templates/postgres-ssl:18",
                "/var/lib/postgresql/data",
                None,
                "pg_isready -h 127.0.0.1 -p 5432",
                "POSTGRES_PASSWORD",
                env(&[
                    ("POSTGRES_USER", "postgres"),
                    ("POSTGRES_PASSWORD", DATABASE_PASSWORD),
                    ("POSTGRES_DB", "ployz"),
                    ("PGDATA", "/var/lib/postgresql/data/pgdata"),
                    ("SSL_CERT_DAYS", "820"),
                    ("PGUSER", "${{ POSTGRES_USER }}"),
                    ("PGPASSWORD", "${{ POSTGRES_PASSWORD }}"),
                    ("PGDATABASE", "${{ POSTGRES_DB }}"),
                    ("PGHOST", HOST),
                    ("PGPORT", "5432"),
                    (
                        "DATABASE_URL",
                        &format!(
                            "postgresql://${{{{ PGUSER }}}}:${{{{ POSTGRES_PASSWORD }}}}@{HOST}:5432/${{{{ PGDATABASE }}}}"
                        ),
                    ),
                ]),
            ),
            Self::Redis => (
                "Redis",
                "redis:8.2",
                "/data",
                Some(
                    "sh -c 'exec docker-entrypoint.sh redis-server --requirepass \"$REDIS_PASSWORD\" --save 60 1 --dir /data'",
                ),
                "redis-cli -h 127.0.0.1 -a \"$REDIS_PASSWORD\" --no-auth-warning ping | grep -q PONG",
                "REDIS_PASSWORD",
                env(&[
                    ("REDIS_PASSWORD", DATABASE_PASSWORD),
                    ("REDISUSER", "default"),
                    ("REDISPASSWORD", "${{ REDIS_PASSWORD }}"),
                    ("REDISHOST", HOST),
                    ("REDISPORT", "6379"),
                    (
                        "REDIS_URL",
                        "redis://${{ REDISUSER }}:${{ REDIS_PASSWORD }}@${{ REDISHOST }}:${{ REDISPORT }}",
                    ),
                ]),
            ),
            Self::Mongodb => (
                "MongoDB",
                "mongo:8.0",
                "/data/db",
                Some(
                    "docker-entrypoint.sh mongod --ipv6 --bind_ip ::,0.0.0.0 --setParameter diagnosticDataCollectionEnabled=false",
                ),
                "mongosh --quiet --host 127.0.0.1 --eval \"db.adminCommand('ping').ok\" | grep -q 1",
                "MONGO_INITDB_ROOT_PASSWORD",
                env(&[
                    ("MONGO_INITDB_ROOT_USERNAME", "mongo"),
                    ("MONGO_INITDB_ROOT_PASSWORD", DATABASE_PASSWORD),
                    ("MONGOUSER", "${{ MONGO_INITDB_ROOT_USERNAME }}"),
                    ("MONGOPASSWORD", "${{ MONGO_INITDB_ROOT_PASSWORD }}"),
                    ("MONGOHOST", HOST),
                    ("MONGOPORT", "27017"),
                    (
                        "MONGO_URL",
                        &format!(
                            "mongodb://${{{{ MONGO_INITDB_ROOT_USERNAME }}}}:${{{{ MONGO_INITDB_ROOT_PASSWORD }}}}@{HOST}:27017"
                        ),
                    ),
                ]),
            ),
            Self::Mysql => (
                "MySQL",
                "mysql:9.4",
                "/var/lib/mysql",
                Some(
                    "docker-entrypoint.sh mysqld --innodb-use-native-aio=0 --disable-log-bin --performance_schema=0",
                ),
                "mysqladmin ping -h 127.0.0.1 -uroot -p\"$MYSQL_ROOT_PASSWORD\" --silent",
                "MYSQL_ROOT_PASSWORD",
                env(&[
                    ("MYSQL_ROOT_PASSWORD", DATABASE_PASSWORD),
                    ("MYSQL_DATABASE", "ployz"),
                    ("MYSQLUSER", "root"),
                    ("MYSQLPASSWORD", "${{ MYSQL_ROOT_PASSWORD }}"),
                    ("MYSQLDATABASE", "${{ MYSQL_DATABASE }}"),
                    ("MYSQLHOST", HOST),
                    ("MYSQLPORT", "3306"),
                    (
                        "MYSQL_URL",
                        &format!(
                            "mysql://${{{{ MYSQLUSER }}}}:${{{{ MYSQL_ROOT_PASSWORD }}}}@{HOST}:3306/${{{{ MYSQL_DATABASE }}}}"
                        ),
                    ),
                ]),
            ),
        };
        DatabasePreset {
            id: self,
            label: label.to_owned(),
            version: NonZeroU32::MIN,
            image: image.to_owned(),
            data_path: data_path.to_owned(),
            start_command: start_command.map(str::to_owned),
            healthcheck: healthcheck.to_owned(),
            env,
            password: password.to_owned(),
        }
    }
}

impl fmt::Display for DatabaseTemplate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for DatabaseTemplate {
    type Err = RpcError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|template| template.as_str() == text)
            .ok_or_else(|| {
                let names = Self::ALL.map(Self::as_str).join(", ");
                error::invalid(
                    format!("There is no {text} template: pick one of {names}"),
                    json!({ "template": text }),
                )
            })
    }
}

impl DatabasePreset {
    /// One Batch's commands: create the Service and its Volume (managed, at the
    /// default limit, like any new Volume) mounted at the data path, then set its start
    /// command, healthcheck and variables. The Store makes and seals the password, so
    /// no caller sees it.
    ///
    /// # Errors
    /// `internal` when a preset's own name or template ID doesn't parse.
    pub fn commands(&self, new: NewDatabase) -> Result<Vec<BatchCommand>, RpcError> {
        let NewDatabase {
            service,
            volume,
            environment,
            name,
            volume_name,
        } = new;
        let env: Map<String, Value> = self
            .env
            .iter()
            .map(|(key, value)| {
                let value = match *key == self.password {
                    true => SecretInput::Generate.to_value(),
                    false => json!(value),
                };
                (key.clone(), json!({ "value": value, "exported": true }))
            })
            .collect();
        let mut settings = Map::new();
        if let Some(start_command) = &self.start_command {
            settings.insert("startCommand".into(), json!(start_command));
        }
        settings.insert("healthcheck".into(), json!({ "command": self.healthcheck }));
        settings.insert("env".into(), Value::Object(env));
        let template = ServiceTemplateId::parse(self.id.as_str())
            .map_err(|_| error::internal("a Database Template's ID is a Service Template ID"))?;
        let path = SettingPath::parse(name.as_str())?;
        Ok(vec![
            BatchCommand::CreateService(CreateService {
                id: service,
                environment: environment.clone(),
                name: name.clone(),
                image: Some(self.image.clone()),
                template: Some(ServiceTemplate {
                    id: template,
                    version: self.version,
                }),
            }),
            BatchCommand::CreateVolume(CreateVolume {
                id: volume,
                environment: environment.clone(),
                name: volume_name,
                storage: VolumeKind::provisioned_default(),
                mounts: vec![Mount {
                    service: name,
                    path: self.data_path.clone(),
                }],
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
            }),
            BatchCommand::Edit(Edit {
                environment,
                expect: None,
                changes: vec![Change::Patch {
                    path,
                    value: Value::Object(settings),
                }],
            }),
        ])
    }
}

/// The first of `SERVICE-data`, `SERVICE-data-2`… that is none of `taken`, the
/// Service name trimmed so the whole fits one DNS label.
#[must_use]
pub fn data_volume_name<'a>(
    service: &ServiceName,
    taken: impl IntoIterator<Item = &'a str>,
) -> VolumeName {
    const LABEL: usize = 63;
    let taken: Vec<&str> = taken.into_iter().collect();
    let mut attempt = 1;
    loop {
        let end = match attempt {
            1 => "-data".to_owned(),
            n => format!("-data-{n}"),
        };
        let stem = service.as_str();
        let stem = stem
            .get(..LABEL.saturating_sub(end.len()).min(stem.len()))
            .unwrap_or_default()
            .trim_end_matches('-');
        let name = format!("{stem}{end}");
        if !taken.contains(&name.as_str()) {
            return VolumeName::parse(name)
                .expect("a Service name's stem and a numbered -data end are a Volume name");
        }
        attempt += 1;
    }
}
