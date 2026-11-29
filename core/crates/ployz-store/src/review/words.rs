//! A changed Setting in words: what Details, Versions and `ployz diff` show for each
//! row of a review, so the dashboard and the CLI read one wording.

use ployz_core::config::{ChangeWords, EnvironmentNodeType, ServiceSettingChange};
use serde::Deserialize;
use serde_json::Value;

use super::{NodeChange, RegionChange};
use crate::settings::ServiceSetting;

/// Words each Setting row of `changes`, where a bare replica count runs in the
/// Environment's region as `homes` has it on each side.
pub(crate) fn word(changes: &mut [NodeChange], homes: &RegionChange) {
    let homes = homes.sides();
    for change in changes {
        let node = change.path();
        let kind = change.node.node_type;
        for row in &mut change.settings {
            let setting = row
                .path
                .strip_prefix(&node)
                .and_then(|path| path.strip_prefix('.'))
                .unwrap_or(&row.path)
                .to_owned();
            let [before, after] = sides(kind, &setting, row, &homes);
            row.words = Some(ChangeWords {
                label: label(kind, &setting, row),
                before,
                after,
            });
        }
    }
}

/// What a row names: the Setting's catalog title, else what the row holds.
fn label(kind: EnvironmentNodeType, setting: &str, row: &ServiceSettingChange) -> String {
    if let Some(name) = &row.config_name {
        return format!("Config mount {name}");
    }
    if setting.starts_with("configs.@") {
        return "Config mount".to_owned();
    }
    let titled = match setting {
        "name" => Some("Name"),
        "source" => Some("Source"),
        "source.branch" => Some("Branch"),
        "managedHostnames" => Some("Generated domain"),
        _ => ServiceSetting::ALL
            .into_iter()
            .find(|one| one.name() == setting)
            .map(ServiceSetting::label),
    };
    if let Some(title) = titled {
        return title.to_owned();
    }
    let keyed = |prefix: &str| setting.strip_prefix(prefix);
    if kind == EnvironmentNodeType::Config {
        return keyed("files.").unwrap_or(setting).to_owned();
    }
    if kind == EnvironmentNodeType::Volume && setting == "node" {
        "Volume".to_owned()
    } else if let Some(key) = keyed("env.") {
        format!("Environment variable {key}")
    } else if let Some(volume) = keyed("mounts.") {
        format!("Volume mount {volume}")
    } else if let Some(config) = keyed("configs.") {
        format!("Config mount {config}")
    } else if keyed("routes.").or(keyed("domains.")).is_some() {
        "Custom domain".to_owned()
    } else {
        setting.to_owned()
    }
}

/// The row's value before and after, in words.
fn sides(
    kind: EnvironmentNodeType,
    setting: &str,
    row: &ServiceSettingChange,
    homes: &[String; 2],
) -> [String; 2] {
    let (before, after) = (&row.before, &row.after);
    let each = |word: fn(&Value) -> String| [word(before), word(after)];
    if kind == EnvironmentNodeType::Config && setting.starts_with("files.") {
        return each(|file| if file.is_null() { "" } else { "File" }.to_owned());
    }
    match setting {
        "source" => source_change(before, after),
        "source.branch" => each(|branch| {
            Branch::deserialize(branch)
                .map_or_else(|_| shown(branch), |branch| branch.name().to_owned())
        }),
        "memLimit" => each(|gb| {
            gb.as_f64()
                .map_or_else(|| shown(gb), ployz_core::memory_size::memory_size)
        }),
        "cpuLimit" => each(|cpus| match cpus.as_f64() {
            Some(1.0) => "1 vCPU".to_owned(),
            Some(cpus) => format!("{cpus} vCPUs"),
            None => shown(cpus),
        }),
        "replicas" if kind == EnvironmentNodeType::Service => replicas(before, after, homes),
        _ => each(shown),
    }
}

/// The cell shapes a value takes besides text, in the order they are tried.
#[derive(Deserialize)]
#[serde(untagged)]
enum Shown {
    Path {
        path: String,
        #[serde(rename = "timeoutSeconds")]
        timeout: f64,
    },
    Command {
        command: String,
        #[serde(rename = "timeoutSeconds")]
        timeout: f64,
    },
    Text(String),
    /// A sealed value, which the Store never sends in plaintext, or one still without a value.
    Secret {
        secret: bool,
    },
    Route {
        hostname: String,
    },
    Generated(Vec<Generated>),
    Storage(Storage),
}

#[derive(Deserialize)]
struct Generated {
    prefix: String,
    #[serde(rename = "targetPort")]
    target_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Storage {
    Provisioned {
        #[serde(rename = "maximumBytes")]
        maximum_bytes: u64,
    },
    Docker,
}

/// A value as a cell shows it: text as is, a healthcheck by its path or command and
/// timeout, a sealed value as Sealed or needing a value, a route by its hostname,
/// generated domains by prefix and port, a Volume's storage by its limit; else its JSON.
fn shown(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    let Ok(shown) = Shown::deserialize(value) else {
        return value.to_string();
    };
    match shown {
        Shown::Path {
            path: text,
            timeout,
        }
        | Shown::Command {
            command: text,
            timeout,
        } => {
            format!("{text} within {timeout}s")
        }
        Shown::Text(text) => text,
        Shown::Secret { secret: true } => "Sealed".to_owned(),
        Shown::Secret { secret: false } => "Not set".to_owned(),
        Shown::Route { hostname } => hostname,
        Shown::Generated(generated) => generated
            .into_iter()
            .map(|one| match one.target_port {
                Some(port) => format!("{} → port {port}", one.prefix),
                None => one.prefix,
            })
            .collect::<Vec<_>>()
            .join(", "),
        Shown::Storage(Storage::Provisioned { maximum_bytes }) => {
            const GB: u64 = 1_000_000_000;
            let fraction = format!("{:09}", maximum_bytes % GB);
            let fraction = fraction.trim_end_matches('0');
            let whole = maximum_bytes / GB;
            if fraction.is_empty() {
                format!("{whole} GB limit")
            } else {
                format!("{whole}.{fraction} GB limit")
            }
        }
        Shown::Storage(Storage::Docker) => "Docker volume".to_owned(),
    }
}

/// How many replicas run in each region a `replicas` value names, by region: a bare
/// count runs in `home`, and an unreadable value reads as one replica there.
fn replica_rows(value: &Value, home: &str) -> Vec<(String, u64)> {
    if let Some(count) = value.as_u64() {
        return vec![(home.to_owned(), count)];
    }
    let named: Vec<(String, u64)> = value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(region, count)| Some((region.clone(), count.as_u64()?)))
        .collect();
    if named.is_empty() {
        vec![(home.to_owned(), 1)]
    } else {
        named
    }
}

/// A change of `replicas`, each side in the Environment's region as it was then:
/// `fsn 2 → fsn 2 · syd 1`. Where a bare count came to name the region it already ran
/// in, both sides would read the same, so the count stays bare: `2 → fsn 2`.
fn replicas(before: &Value, after: &Value, homes: &[String; 2]) -> [String; 2] {
    let text = |value: &Value, home: &str| {
        if value.is_null() {
            return String::new();
        }
        replica_rows(value, home)
            .into_iter()
            .map(|(region, count)| format!("{region} {count}"))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let [was, now] = [text(before, &homes[0]), text(after, &homes[1])];
    if was != now || before.is_null() || after.is_null() {
        return [was, now];
    }
    let bare = |value: &Value, text: String| value.as_u64().map_or(text, |count| count.to_string());
    [bare(before, was), bare(after, now)]
}

/// A `source.branch` cell.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Branch {
    Connected { name: String },
    Disconnected,
}

impl Branch {
    fn name(&self) -> &str {
        match self {
            Self::Connected { name } => name,
            Self::Disconnected => "no branch",
        }
    }
}

/// A `source` cell: credentials by presence, and a repository's branch only in History.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Source {
    Image {
        image: String,
        /// By presence in a change row, as a typed credential in History.
        #[serde(default)]
        credentials: Value,
    },
    Git {
        repository: String,
        #[serde(rename = "rootDir")]
        root_dir: Option<String>,
        branch: Option<Branch>,
    },
    Empty {
        #[serde(rename = "rootDir")]
        root_dir: Option<String>,
    },
}

/// What a source runs from, then the part that may move alone (an image's tag, a
/// repository's branch), then the rest.
fn source_parts(value: &Value) -> Option<[String; 3]> {
    let in_root = |root: Option<String>| match root {
        Some(root) if !root.is_empty() && root != "/" => format!(" in {root}"),
        _ => String::new(),
    };
    Some(match Source::deserialize(value).ok()? {
        Source::Image { image, credentials } => {
            let slash = image.rfind('/');
            let split = match (image.find('@'), image.rfind(':')) {
                (Some(at), _) => at,
                (None, Some(colon)) if slash.is_none_or(|slash| colon > slash) => colon + 1,
                _ => image.len(),
            };
            let configured = credentials == true
                || credentials
                    .get("type")
                    .is_some_and(|kind| kind == "configured");
            let (from, part) = image.split_at(split);
            [
                from.to_owned(),
                part.to_owned(),
                if configured { " with credentials" } else { "" }.to_owned(),
            ]
        }
        Source::Git {
            repository,
            root_dir,
            branch: None,
        } => [repository, String::new(), in_root(root_dir)],
        Source::Git {
            repository,
            root_dir,
            branch: Some(branch),
        } => [
            format!("{repository} · "),
            branch.name().to_owned(),
            in_root(root_dir),
        ],
        Source::Empty { root_dir } => ["None".to_owned(), String::new(), in_root(root_dir)],
    })
}

/// A source change, before then after: when only the tag or branch moved, after says
/// just that.
fn source_change(before: &Value, after: &Value) -> [String; 2] {
    let text = |value: &Value| {
        if value.is_null() {
            return String::new();
        }
        source_parts(value).map_or_else(|| value.to_string(), |parts| parts.concat())
    };
    let only_part = match (source_parts(before), source_parts(after)) {
        (Some([from, part, rest]), Some([now_from, now_part, now_rest])) => {
            (from == now_from && rest == now_rest && !now_part.is_empty() && part != now_part)
                .then_some(now_part)
        }
        _ => None,
    };
    [text(before), only_part.unwrap_or_else(|| text(after))]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn worded(kind: &str, path: &str, before: Value, after: Value) -> ChangeWords {
        let mut changes: Vec<NodeChange> = vec![
            serde_json::from_value(json!({
                "type": kind, "id": "n1", "name": "web", "row": "n1:node", "lifecycle": "update",
                "comparison": "head", "data": null,
                "settings": [{ "path": path, "kind": "update", "before": before, "after": after, "canRestore": true }],
            }))
            .unwrap(),
        ];
        let homes = RegionChange {
            before: Some(ployz_core::Region::parse("fsn").unwrap()),
            after: Some(ployz_core::Region::parse("syd").unwrap()),
        };
        word(&mut changes, &homes);
        changes.remove(0).settings.remove(0).words.unwrap()
    }

    fn sides(path: &str, before: Value, after: Value) -> [String; 2] {
        let words = worded("service", path, before, after);
        [words.before, words.after]
    }

    /// 4fa3b73ee: a replica change read with the Environment's current region on both sides.
    #[test]
    fn a_replica_change_names_the_region_each_side_ran_in() {
        assert_eq!(
            sides("web.replicas", json!(1), json!(2)),
            ["fsn 1", "syd 2"]
        );
        assert_eq!(
            sides(
                "web.replicas",
                json!({ "syd": 2 }),
                json!({ "fsn": 1, "syd": 2 })
            ),
            ["syd 2", "fsn 1 · syd 2"]
        );
    }

    /// 25f1d113c: a secret that arrived without a value read as Sealed.
    #[test]
    fn a_secret_reads_sealed_only_once_it_has_a_value() {
        assert_eq!(
            sides(
                "web.env.TOKEN",
                json!({ "secret": false }),
                json!({ "secret": true })
            ),
            ["Not set", "Sealed"]
        );
    }

    #[test]
    fn a_source_change_repeats_only_the_tag_when_that_is_all_that_moved() {
        let image = |image: &str| json!({ "type": "image", "image": image, "credentials": false });
        assert_eq!(
            sides(
                "web.source",
                image("ghcr.io/acme/api:1.4"),
                image("ghcr.io/acme/api:1.5")
            ),
            ["ghcr.io/acme/api:1.4", "1.5"]
        );
        assert_eq!(
            sides(
                "web.source",
                json!({ "type": "git", "repository": "acme/web", "rootDir": "/" }),
                json!({ "type": "git", "repository": "acme/web", "rootDir": "apps/web" })
            ),
            ["acme/web", "acme/web in apps/web"]
        );
    }

    #[test]
    fn limits_read_in_their_units_and_rows_by_their_titles() {
        let memory = worded(
            "service",
            "web.memLimit",
            json!(0.201_326_592),
            json!(1.073_741_824),
        );
        assert_eq!(
            [memory.label, memory.before, memory.after],
            ["Memory limit", "192 MiB", "1 GiB"]
        );
        assert_eq!(sides("web.cpuLimit", json!(null), json!(1)), ["", "1 vCPU"]);
        let file = worded(
            "config",
            "configs.@n1.files.app.conf",
            json!(null),
            json!({ "content": "x" }),
        );
        assert_eq!(
            [file.label, file.before, file.after],
            ["app.conf", "", "File"]
        );
    }
}
