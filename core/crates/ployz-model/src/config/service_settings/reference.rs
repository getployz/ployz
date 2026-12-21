use std::fmt::Write as _;

use serde_json::Value;

use super::{Apply, GitSetting, Needs, ServiceSetting};
use crate::ServiceName;

const PAGE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/user/reference/service-settings.md"
);

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Source,
    Networking,
    Scale,
    Build,
    Deploy,
}

impl Section {
    const ALL: [Self; 5] = [
        Self::Source,
        Self::Networking,
        Self::Scale,
        Self::Build,
        Self::Deploy,
    ];

    fn heading(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Networking => "Networking",
            Self::Scale => "Scale",
            Self::Build => "Build",
            Self::Deploy => "Deploy",
        }
    }
}

struct Place {
    section: Section,
    guide: &'static str,
}

fn place(one: ServiceSetting) -> Place {
    match one {
        ServiceSetting::Git(GitSetting::Repository) => Place {
            section: Section::Source,
            guide: "builds/overview.md",
        },
        ServiceSetting::Git(GitSetting::Branch) => Place {
            section: Section::Source,
            guide: "builds/overview.md",
        },
        ServiceSetting::Git(GitSetting::RootDir) => Place {
            section: Section::Source,
            guide: "builds/overview.md",
        },
        ServiceSetting::Image | ServiceSetting::Update => Place {
            section: Section::Source,
            guide: "deploy/docker-image.md#ship-a-new-version-of-your-image",
        },
        ServiceSetting::RegistryCredential => Place {
            section: Section::Source,
            guide: "deploy/docker-image.md#use-a-private-image",
        },
        ServiceSetting::ImageFrom => Place {
            section: Section::Source,
            guide: "builds/overview.md",
        },
        ServiceSetting::Template => Place {
            section: Section::Source,
            guide: "cli/templates.md",
        },
        ServiceSetting::PrivateDns => Place {
            section: Section::Networking,
            guide: "services/private-networking.md#connect-to-another-service",
        },
        ServiceSetting::Replicas | ServiceSetting::CpuLimit | ServiceSetting::MemLimit => Place {
            section: Section::Scale,
            guide: "services/scaling.md#run-more-replicas",
        },
        ServiceSetting::Placement => Place {
            section: Section::Scale,
            guide: "services/scaling.md#run-more-replicas",
        },
        ServiceSetting::Git(GitSetting::BuildMethod) => Place {
            section: Section::Build,
            guide: "builds/overview.md",
        },
        ServiceSetting::Git(GitSetting::BuildCommand) => Place {
            section: Section::Build,
            guide: "builds/overview.md",
        },
        ServiceSetting::Git(GitSetting::DockerfilePath) => Place {
            section: Section::Build,
            guide: "builds/overview.md",
        },
        ServiceSetting::StartCommand | ServiceSetting::ReplaceEntrypoint => Place {
            section: Section::Deploy,
            guide: "deploy/docker-image.md#override-the-start-command",
        },
        ServiceSetting::PreDeployCommand
        | ServiceSetting::PreDeployTimeout
        | ServiceSetting::Healthcheck
        | ServiceSetting::After => Place {
            section: Section::Deploy,
            guide: "deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy",
        },
        ServiceSetting::RestartPolicy | ServiceSetting::MaxRetries => Place {
            section: Section::Deploy,
            guide: "troubleshooting/deployments.md#my-service-shows-not-running",
        },
        ServiceSetting::UpdateOrder => Place {
            section: Section::Deploy,
            guide: "deploy/zero-downtime.md#choose-how-a-deploy-replaces-replicas",
        },
        ServiceSetting::StopSignal | ServiceSetting::StopGracePeriod => Place {
            section: Section::Deploy,
            guide: "services/services.md#restart-stop-or-open-a-shell",
        },
        ServiceSetting::SnapshotBeforeStart => Place {
            section: Section::Deploy,
            guide: "services/volumes.md#snapshots",
        },
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => format!("`{text}`"),
        Value::Array(items) if items.is_empty() => "none".to_owned(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            format!("`{value}`")
        }
    }
}

fn choices_or_range(expected: &Value) -> Option<String> {
    if let Some(options) = expected.get("anyOf").and_then(Value::as_array) {
        return options.iter().find_map(choices_or_range);
    }
    if let Some(choices) = expected.get("enum").and_then(Value::as_array) {
        let choices = choices.iter().map(shown).collect::<Vec<_>>();
        return Some(format!("one of {}", choices.join(", ")));
    }
    let number = |value: &Value| {
        let number = value.as_f64()?;
        Some(match number.fract() == 0.0 {
            true => format!("{number:.0}"),
            false => number.to_string(),
        })
    };
    let high = number(expected.get("maximum")?)?;
    match expected.get("minimum").and_then(number) {
        Some(low) => Some(format!("{low} to {high}")),
        None => Some(format!("up to {high}")),
    }
}

fn entry(out: &mut String, one: ServiceSetting, link: &str) {
    let spec = one.spec();
    writeln!(out, "### {}\n\n{}\n", spec.label, spec.description).unwrap();
    let mut facts = vec![format!("`web.{}`", spec.name)];
    let web = ServiceName::parse("web").unwrap();
    let default = (spec.default)(Some(&web));
    match (default.is_null(), spec.unset) {
        (false, _) => facts.push(format!("default {}", shown(&default))),
        (true, Some(unset)) => facts.push(format!("default **{unset}**")),
        (true, None) => facts.push("unset by default".to_owned()),
    }
    if let Some(values) = choices_or_range(&(spec.expected)()) {
        facts.push(values);
    }
    match spec.needs {
        Needs::Any => {}
        Needs::Image => facts.push("image services only".to_owned()),
        Needs::Built => facts.push("built services only".to_owned()),
        Needs::Git => facts.push("repository services only".to_owned()),
        Needs::Sourced => facts.push("repository and image services".to_owned()),
        Needs::ImageFrom => facts.push("services that run another's image".to_owned()),
    }
    match spec.apply {
        Apply::Staged => {}
        Apply::Immediate => facts.push("**takes effect at once**".to_owned()),
    }
    if matches!(
        one,
        ServiceSetting::UpdateOrder | ServiceSetting::SnapshotBeforeStart
    ) {
        facts
            .push("deploys with a change that starts new replicas, such as a new image".to_owned());
    }
    if !settable_now(one) {
        facts.push("**not settable in this release**".to_owned());
    }
    writeln!(out, "{}. [More]({link})\n", facts.join(" · ")).unwrap();
}

/// What the dashboard and `ployz set` change in this release; the rest keep what an earlier
/// release signed, or their default.
fn settable_now(one: ServiceSetting) -> bool {
    matches!(
        one,
        ServiceSetting::Image
            | ServiceSetting::StartCommand
            | ServiceSetting::ReplaceEntrypoint
            | ServiceSetting::Replicas
            | ServiceSetting::Healthcheck
            | ServiceSetting::CpuLimit
            | ServiceSetting::MemLimit
            | ServiceSetting::RestartPolicy
            | ServiceSetting::MaxRetries
            | ServiceSetting::StopSignal
            | ServiceSetting::StopGracePeriod
            | ServiceSetting::UpdateOrder
            | ServiceSetting::PreDeployCommand
            | ServiceSetting::PreDeployTimeout
            | ServiceSetting::SnapshotBeforeStart
    )
}

fn page() -> String {
    let mut out = String::from(
        "---\ntitle: Service settings\ndescription: \"Every field in a service's Settings: what it does and its default.\"\n---\n\n\
         Every setting a service's signed version holds, with its default. In this release, the\n\
         dashboard sets a service's **Image**, **Start command**, **Replicas**, **Variables**,\n\
         domains, config files, **Healthcheck**, CPU and memory limits, restart policy, stop signal\n\
         and grace period, update order, pre-deploy command and region. `ployz set` changes a\n\
         setting by the name under it, such as `ployz set web.cpuLimit=2` for a service named `web`,\n\
         and `ployz unset web.cpuLimit` puts it back to its default. The settings marked **not\n\
         settable in this release** keep their default, or the value an earlier release set. Your\n\
         changes are staged until you [deploy](../deploy/deployments.md).\n\
         \n\
         `ployz get web` lists a service's settings as your servers run them, with staged changes on\n\
         top. `ployz diff` shows what you staged, and `ployz discard` undoes it.\n",
    );
    for section in Section::ALL {
        writeln!(out, "\n## {}\n", section.heading()).unwrap();
        for one in ServiceSetting::ALL {
            let place = place(one);
            if place.section == section {
                entry(&mut out, one, &format!("../{}", place.guide));
            }
        }
    }
    out.trim_end().to_owned() + "\n"
}

#[test]
fn the_settings_reference_matches_the_catalog() {
    let page = page();
    if std::env::var_os("PLOYZ_BLESS").is_some() {
        std::fs::create_dir_all(std::path::Path::new(PAGE).parent().unwrap()).unwrap();
        std::fs::write(PAGE, &page).unwrap();
    }
    assert!(
        std::fs::read_to_string(PAGE).ok().as_deref() == Some(page.as_str()),
        "docs/user/reference/service-settings.md is stale; rerun with PLOYZ_BLESS=1 and commit it"
    );
}
