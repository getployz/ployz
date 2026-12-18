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

const SECTIONS: [(&str, &str); 5] = [
    (
        "Source",
        "![Settings → Source for a repository: Repository, Branch, Root directory, Auto-deploy and Wait for CI](../images/service-settings-source.png)",
    ),
    (
        "Networking",
        "![Settings → Networking: a generated domain, Custom domain, and the Private address](../images/service-settings-networking.png)",
    ),
    (
        "Scale",
        "![Settings → Scale: Replicas with a region and a count on each row, and Resource limits](../images/service-settings-scale.png)",
    ),
    (
        "Build",
        "![Settings → Build: Build method, Build command and Preferred Builder](../images/service-settings-build.png)",
    ),
    (
        "Deploy",
        "![Settings → Deploy: Start command, Pre-deploy command, Healthcheck and Restart policy](../images/service-settings-deploy.png)",
    ),
];

/// The dashboard section a Setting shows in, and the page that explains it.
fn place(one: ServiceSetting) -> (&'static str, &'static str) {
    match one {
        ServiceSetting::Git(GitSetting::Repository) => ("Source", "deploy/github.md"),
        ServiceSetting::Git(GitSetting::Branch) => {
            ("Source", "deploy/github.md#choose-the-git-branch")
        }
        ServiceSetting::Git(GitSetting::RootDir) => {
            ("Source", "deploy/github.md#deploy-a-monorepo")
        }
        ServiceSetting::Policy(PolicySetting::AutoDeploy) => {
            ("Source", "deploy/github.md#deploy-on-push")
        }
        ServiceSetting::Policy(PolicySetting::WaitForCi) => {
            ("Source", "deploy/github.md#wait-for-ci")
        }
        ServiceSetting::Policy(PolicySetting::WatchPaths) => (
            "Source",
            "deploy/github.md#deploy-only-when-certain-files-change",
        ),
        ServiceSetting::Image | ServiceSetting::Update => (
            "Source",
            "deploy/docker-image.md#ship-a-new-version-of-your-image",
        ),
        ServiceSetting::RegistryCredential => {
            ("Source", "deploy/docker-image.md#use-a-private-image")
        }
        ServiceSetting::ImageFrom => (
            "Source",
            "builds/overview.md#build-once-for-several-services",
        ),
        ServiceSetting::Template => ("Source", "cli/templates.md"),
        ServiceSetting::PrivateDns => (
            "Networking",
            "services/private-networking.md#change-a-services-private-name",
        ),
        ServiceSetting::Replicas | ServiceSetting::CpuLimit | ServiceSetting::MemLimit => {
            ("Scale", "services/scaling.md#run-more-replicas")
        }
        ServiceSetting::Placement => ("Scale", "services/scaling.md#steer-where-replicas-go"),
        ServiceSetting::Git(GitSetting::BuildMethod) => {
            ("Build", "builds/railpack-and-dockerfiles.md")
        }
        ServiceSetting::Git(GitSetting::BuildCommand) => (
            "Build",
            "builds/railpack-and-dockerfiles.md#change-the-build-and-start-commands",
        ),
        ServiceSetting::Git(GitSetting::DockerfilePath) => (
            "Build",
            "builds/railpack-and-dockerfiles.md#build-with-a-dockerfile",
        ),
        ServiceSetting::Policy(PolicySetting::PreferredBuilder) => (
            "Build",
            "builds/where-builds-run.md#prefer-a-builder-for-one-service",
        ),
        ServiceSetting::StartCommand | ServiceSetting::ReplaceEntrypoint => (
            "Deploy",
            "deploy/docker-image.md#override-the-start-command",
        ),
        ServiceSetting::PreDeployCommand
        | ServiceSetting::PreDeployTimeout
        | ServiceSetting::Healthcheck
        | ServiceSetting::After => (
            "Deploy",
            "deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy",
        ),
        ServiceSetting::RestartPolicy | ServiceSetting::MaxRetries => (
            "Deploy",
            "troubleshooting/deployments.md#my-service-shows-crashed-or-stopped",
        ),
        ServiceSetting::UpdateOrder => (
            "Deploy",
            "deploy/zero-downtime.md#choose-how-a-deploy-replaces-replicas",
        ),
        ServiceSetting::StopSignal | ServiceSetting::StopGracePeriod => (
            "Deploy",
            "services/services.md#restart-stop-or-open-a-shell",
        ),
        ServiceSetting::SnapshotBeforeStart => ("Deploy", "services/volumes.md#snapshots"),
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => format!("`{text}`"),
        Value::Array(items) if items.is_empty() => "none".to_owned(),
        other => format!("`{other}`"),
    }
}

/// The values a plain scalar Setting takes: its choices, or its range.
fn values(expected: &Value) -> Option<String> {
    if let Some(options) = expected.get("anyOf").and_then(Value::as_array) {
        return options.iter().find_map(values);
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
    if let Some(values) = values(&(spec.expected)()) {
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
         shows its path for `ployz set`, such as `web.replicas` for a service named `web`;\n\
         `ployz explain web.replicas` describes one with an example. `ployz get web` lists a service's\n\
         settings with their values and defaults, `ployz diff` shows what you staged, and `ployz discard`\n\
         undoes it.\n",
    );
    for (section, image) in SECTIONS {
        writeln!(out, "\n## {section}\n\n{image}\n").unwrap();
        for one in ServiceSetting::ALL {
            let (shown_in, link) = place(one);
            if shown_in == section {
                entry(&mut out, one, &format!("../{link}"));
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
