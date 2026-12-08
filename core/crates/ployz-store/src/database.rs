use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use ployz_core::config::{Generator, ServiceTemplate, VolumeKind};
use ployz_core::{RpcError, ServiceName, ServiceTemplateId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::id::{ServiceLineageId, VolumeId, VolumeName};
use crate::scope::EnvironmentRef;
use crate::settings::{SecretInput, SettingPath};
use crate::{
    BatchCommand, Change, CreateService, CreateVolume, Edit, Mount, ServiceStaged, Written, error,
};

pub const DATABASE_PASSWORD: &str = r#"${{ secret(32, "a-zA-Z") }}"#;

#[must_use]
pub fn password_generator() -> Generator {
    Generator::parse(DATABASE_PASSWORD)
        .ok()
        .flatten()
        .expect("DATABASE_PASSWORD is a secret() call")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseTemplate {
    Postgres,
    Redis,
    Mongodb,
    Mysql,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DatabasePreset {
    pub id: DatabaseTemplate,
    pub label: String,
    #[ts(type = "number")]
    pub version: NonZeroU32,
    pub image: String,
    pub data_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_command: Option<String>,
    pub healthcheck: String,
    pub env: BTreeMap<String, String>,
    pub password_key: String,
}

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
        let spec = crate::template::find_template(self.as_str())
            .expect("every DatabaseTemplate exists in the embedded template catalog");
        let service = spec
            .services
            .first()
            .expect("database template declares one service");
        let crate::template::TemplateSource::Image { image } = &service.source;
        let data_path = spec
            .volumes
            .first()
            .and_then(|volume| volume.mounts.first())
            .map(|mount| mount.path.clone())
            .expect("database template declares a data volume mount");
        let healthcheck = match &service.healthcheck {
            Some(crate::template::TemplateHealthcheck::Command(cmd)) => cmd.command.clone(),
            _ => panic!("database template declares a command healthcheck"),
        };
        let env: BTreeMap<String, String> = service
            .env
            .iter()
            .map(|(key, entry)| (key.clone(), entry.value.clone()))
            .collect();
        let password_key = service
            .env
            .iter()
            .find(|(_, entry)| entry.value == DATABASE_PASSWORD)
            .map(|(key, _)| key.clone())
            .expect("database template declares a generated password");
        DatabasePreset {
            id: self,
            label: spec.name.clone(),
            version: spec.version.unwrap_or(NonZeroU32::MIN),
            image: image.clone(),
            data_path,
            start_command: service.start_command.clone(),
            healthcheck,
            env,
            password_key,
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
                let value = match *key == self.password_key {
                    true => SecretInput::Generate(None).to_value(),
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
        let template =
            ServiceTemplateId::parse(self.id.as_str()).expect("a template ID is one DNS label");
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
