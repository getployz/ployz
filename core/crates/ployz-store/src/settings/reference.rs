use std::fmt::Write as _;

use ployz_core::ServiceName;
use serde_json::Value;

use super::{Apply, Needs, ServiceSetting};
use crate::git::GitSetting;
use crate::policy::PolicySetting;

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

    fn screenshot(self) -> &'static str {
        match self {
            Self::Source => {
                "![Settings → Source for a repository: Repository, Branch, Root directory, Auto-deploy and Wait for CI](../images/service-settings-source.png)"
            }
            Self::Networking => {
                "![Settings → Networking: a generated domain, Custom domain, and the Private address](../images/service-settings-networking.png)"
            }
            Self::Scale => {
                "![Settings → Scale: Replicas with a region and a count on each row, and Resource limits](../images/service-settings-scale.png)"
            }
            Self::Build => {
                "![Settings → Build: Build method, Build command and Preferred Builder](../images/service-settings-build.png)"
            }
            Self::Deploy => {
                "![Settings → Deploy: Start command, Pre-deploy command, Healthcheck and Restart policy](../images/service-settings-deploy.png)"
            }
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
            guide: "deploy/github.md",
        },
        ServiceSetting::Git(GitSetting::Branch) => Place {
            section: Section::Source,
            guide: "deploy/github.md#choose-the-git-branch",
        },
        ServiceSetting::Git(GitSetting::RootDir) => Place {
            section: Section::Source,
            guide: "deploy/github.md#deploy-a-monorepo",
        },
        ServiceSetting::Policy(PolicySetting::AutoDeploy) => Place {
            section: Section::Source,
            guide: "deploy/github.md#deploy-on-push",
        },
        ServiceSetting::Policy(PolicySetting::WaitForCi) => Place {
            section: Section::Source,
            guide: "deploy/github.md#wait-for-ci",
        },
        ServiceSetting::Policy(PolicySetting::WatchPaths) => Place {
            section: Section::Source,
            guide: "deploy/github.md#deploy-only-when-certain-files-change",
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
            guide: "builds/overview.md#build-once-for-several-services",
        },
        ServiceSetting::Template => Place {
            section: Section::Source,
            guide: "cli/templates.md",
        },
        ServiceSetting::PrivateDns => Place {
            section: Section::Networking,
            guide: "services/private-networking.md#change-a-services-private-name",
        },
        ServiceSetting::Replicas | ServiceSetting::CpuLimit | ServiceSetting::MemLimit => Place {
            section: Section::Scale,
            guide: "services/scaling.md#run-more-replicas",
        },
        ServiceSetting::Placement => Place {
            section: Section::Scale,
            guide: "services/scaling.md#steer-where-replicas-go",
        },
        ServiceSetting::Git(GitSetting::BuildMethod) => Place {
            section: Section::Build,
            guide: "builds/railpack-and-dockerfiles.md",
        },
        ServiceSetting::Git(GitSetting::BuildCommand) => Place {
            section: Section::Build,
            guide: "builds/railpack-and-dockerfiles.md#change-the-build-and-start-commands",
        },
        ServiceSetting::Git(GitSetting::DockerfilePath) => Place {
            section: Section::Build,
            guide: "builds/railpack-and-dockerfiles.md#build-with-a-dockerfile",
        },
        ServiceSetting::Policy(PolicySetting::PreferredBuilder) => Place {
            section: Section::Build,
            guide: "builds/where-builds-run.md#prefer-a-builder-for-one-service",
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
            guide: "troubleshooting/deployments.md#my-service-shows-crashed-or-stopped",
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
    writeln!(out, "{}. [More]({link})\n", facts.join(" · ")).unwrap();
}

fn page() -> String {
    let mut out = String::from(
        "---\ntitle: Service settings\ndescription: \"Every field in a service's Settings: what it does and its default.\"\n---\n\n\
         Open a service on the canvas, then click **Settings**. Your changes are staged until you\n\
         [deploy](../deploy/deployments.md), except the few that **take effect at once**. Each field\n\
         shows its path for `ployz set`, such as `web.replicas` for a service named `web`. Setting\n\
         names match whatever their case.\n\
         \n\
         `ployz explain web.replicas` describes one setting with an example, and\n\
         `ployz explain replicas` describes it for any service. `ployz get web` lists a service's\n\
         settings with their values and defaults: text prints in quotes, `-` means unset, a named\n\
         unset value prints like `No limit (default)`, a setting with no default says `(no default)`,\n\
         and an invisible character prints as its code, like `\\u{202e}`. `ployz get` with no service\n\
         prints only the settings you changed and says how many it left out; `--all` prints those too.\n\
         \n\
         When other changes are already staged, `ployz set` says how many, and `--json` has the count\n\
         in `others_staged`. `ployz diff` shows what you staged, and `ployz discard` undoes it.\n",
    );
    for section in Section::ALL {
        writeln!(
            out,
            "\n## {}\n\n{}\n",
            section.heading(),
            section.screenshot()
        )
        .unwrap();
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
