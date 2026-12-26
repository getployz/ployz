//! Staging Services: add a new one, or remove one. Nothing reaches a Server until
//! `ployz deploy`.

use clap::{ArgMatches, Command};
use ployz_client::lost::{Held, Lost};
use ployz_core::{
    DockerVolumeName, Hint, ProvisionedVolumeMaximumBytes, RequestedServiceSpec, RpcError,
    ServiceName, VolumeBirth,
};
use serde_json::{Value, json};

use super::super::authoring::{Authoring, Named};
use super::super::setting::{Setting, To};
use super::super::{Error, leaf_matches, place, runtime};
use crate::cli::{base, positional, value};
use crate::ui::{Answer, Done};

pub(crate) fn add_command(command: Command) -> Command {
    place::scoped(base(command, "Stage a new Service; ployz deploy starts it"))
        .arg(positional("name", true).help("Service name, also its Private DNS name"))
        .arg(
            value("image", None)
                .value_name("REF")
                .help("Container image to run, such as nginx:1.29-alpine"),
        )
        .arg(
            value("replicas", None)
                .value_name("COUNT")
                .help("How many copies run, or global for one on every Server [default: 1]"),
        )
        .arg(
            value("command", None)
                .value_name("COMMAND")
                .help("Start command, split as a shell would [default: the image's]"),
        )
        .arg(
            crate::cli::repeated("var")
                .value_name("NAME=VALUE")
                .help("Set a variable; repeatable"),
        )
        .arg(
            crate::cli::repeated("volume")
                .value_name("VOLUME:/PATH")
                .help("Mount a new Managed Volume; ployz volume add then makes it on a Server. Repeatable"),
        )
        .arg(super::super::unavailable::unbuilt_value("repo", "OWNER/REPO[@BRANCH]"))
        .arg(super::super::unavailable::unbuilt_value("template", "DATABASE"))
}

pub(crate) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List Services and what the next Deploy does to them"))
}

pub(crate) fn inspect_command(command: Command) -> Command {
    place::scoped(command.about("Show a Service, its Settings and staged changes"))
        .arg(positional("service", true).help("Service name"))
}

pub(crate) fn rename_command(command: Command) -> Command {
    place::scoped(
        command.about("Rename a Service; its Private DNS name and references stay the same"),
    )
    .arg(positional("service", true).help("Service name"))
    .arg(positional("name", true).help("The new name"))
}

pub(crate) fn remove_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Stage removing a Service; it keeps running until ployz deploy removes it",
    ))
    .arg(
        positional("service", true)
            .help("Service name, or its Service ID when more than one Service has the name"),
    )
}

/// Stage a draft Service from its flags.
pub(crate) fn add(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::super::unavailable::refuse_unbuilt(root, &["repo", "template"])?;
    let matches = leaf_matches(root);
    let typed = matches
        .get_one::<String>("name")
        .cloned()
        .unwrap_or_default();
    let name = ServiceName::parse(&typed)?;
    let image = matches
        .get_one::<String>("image")
        .cloned()
        .unwrap_or_default();
    let mut spec = draft(&name);
    let mut edits = vec![(Setting::Image, image)];
    if let Some(replicas) = matches.get_one::<String>("replicas") {
        edits.push((Setting::Replicas, replicas.clone()));
    }
    if let Some(command) = matches.get_one::<String>("command") {
        edits.push((Setting::Command, command.clone()));
    }
    for var in matches.get_many::<String>("var").into_iter().flatten() {
        let (key, value) = var.split_once('=').ok_or_else(|| {
            Error::usage(format!("--var {var} needs a value, as in {var}=VALUE."))
        })?;
        edits.push((Setting::Var(key.to_owned()), value.to_owned()));
    }
    apply(&mut spec, edits)?;
    let size = ProvisionedVolumeMaximumBytes::parse_gb("5GB").expect("a valid size");
    let mounts = matches
        .get_many::<String>("volume")
        .into_iter()
        .flatten()
        .map(|given| {
            let (volume, path) = given
                .split_once(':')
                .filter(|(_, path)| path.starts_with('/'))
                .ok_or_else(|| Error::usage(format!("--volume {given} needs VOLUME:/PATH.")))?;
            Ok((DockerVolumeName::parse(volume)?, path.to_owned(), size))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        mount(&authoring, &mut spec, &mounts).await?;
        let base = authoring.base();
        if base.services().any(|(_, running, _)| *running == name) {
            return Err(Error::conflict(format!(
                "A Service named {name} already runs in {}.",
                authoring.namespace
            ))
            .hint(Hint::Next(format!("ployz set {name}.image=IMAGE"))));
        }
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                patch.put_new(spec.clone());
                Ok::<_, Error>(())
            })
            .await?;
        let namespace = &authoring.namespace;
        Ok(out.done(
            &json!({ "namespace": namespace, "service": name, "staged": "new", "proposed": authoring.staging.proposes() }),
            authoring.said_staged(name.as_str()),
        )?)
    })
}

/// A new Service's spec with nothing set but its name; the Servers fill in the defaults.
pub(in crate::handlers) fn draft(name: &ServiceName) -> RequestedServiceSpec {
    super::super::setting::draft(name, "")
}

/// Set each Setting in `edits` on the draft `spec`, as `ployz set` would.
pub(in crate::handlers) fn apply(
    spec: &mut RequestedServiceSpec,
    edits: Vec<(Setting, String)>,
) -> Result<(), Error> {
    for (setting, value) in edits {
        setting.write(spec, To::Text(value))?;
    }
    Ok(())
}

/// Mount a new Managed Volume of the given size at each of `mounts` in `spec`, each with a
/// new birth that `volume add` places on a Server. A Volume that already holds data in the
/// Environment is refused: its birth is the one that made it.
pub(in crate::handlers) async fn mount(
    authoring: &Authoring,
    spec: &mut RequestedServiceSpec,
    mounts: &[(DockerVolumeName, String, ProvisionedVolumeMaximumBytes)],
) -> Result<(), Error> {
    if mounts.is_empty() {
        return Ok(());
    }
    let listed = authoring
        .client
        .list_volumes(&authoring.live.machines)
        .await;
    let mut graph = json!({ "volumes": [], "mounts": [] });
    for (name, path, size) in mounts {
        let physical = authoring.namespace.volume_name(name);
        let held = (listed.successes.iter())
            .flat_map(|listed| listed.value.volumes.iter())
            .any(|volume| volume.id.name == physical);
        if held {
            return Err(Error::conflict(format!(
                "Volume {name} already holds data in {}. Add {} with a new Volume, deploy it, then switch it to {name}.",
                authoring.namespace, spec.name
            ))
            .hint(Hint::Next(format!(
                "ployz volume mount {name} --service {}",
                spec.name
            ))));
        }
        let birth = VolumeBirth {
            namespace: authoring.namespace.clone(),
            name: name.to_string(),
            made_at: ployz_core::authority::Timestamp::now(),
            nonce: ployz_core::BirthNonce::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
            adopts: None,
            first_on: None,
            restored: false,
        };
        let one = ployz_client::patch::volume_mount(name, *size, &birth, path);
        for key in ["volumes", "mounts"] {
            let more = one.get(key).and_then(Value::as_array);
            if let (Some(all), Some(more)) =
                (graph.get_mut(key).and_then(Value::as_array_mut), more)
            {
                all.extend(more.iter().cloned());
            }
        }
    }
    let mut with = serde_json::to_value(&*spec).expect("a spec is JSON");
    if let (Some(with), serde_json::Value::Object(graph)) = (with.as_object_mut(), graph) {
        with.extend(graph);
    }
    *spec = serde_json::from_value(with).map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::InvalidArgument,
            "These mounts don't fit together.",
            error,
        )
    })?;
    Ok(())
}

/// Stage removing a running Service, or drop a draft.
pub(crate) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let typed = leaf_matches(root)
        .get_one::<String>("service")
        .cloned()
        .unwrap_or_default();
    runtime()?.block_on(async {
        let authoring = Authoring::open_with_lost(root).await?;
        let base = authoring.base();
        if let Some(lost) = authoring.lost_named(&typed).cloned() {
            return let_go(&authoring, &lost, out).await;
        }
        let mut removed = None;
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                match authoring.named(&base, patch, &typed)? {
                    Named::Running { id, name, .. } => {
                        patch.remove(id, name.clone());
                        removed = Some((name, Some(id)));
                    }
                    Named::Draft(spec) => {
                        patch.drop_new(&spec.name);
                        removed = Some((spec.name, None));
                    }
                }
                Ok::<_, Error>(())
            })
            .await?;
        let (name, id) = removed.expect("staged above");
        let namespace = &authoring.namespace;
        let sentence = match id {
            Some(_) => authoring.said_staged(&format!("removing {name}")),
            None => format!("Dropped {name} from {namespace}."),
        };
        Ok(out.done(
            &json!({ "namespace": namespace, "service": name, "service_id": id, "staged": "remove" }),
            sentence,
        )?)
    })
}

/// Remove a Service only a Server that is gone ran, by dropping the copies the others keep of
/// it. It happens now, not with the next deploy: no Server that answers has a copy to stop. The
/// Server that ran it has the Service itself, not a copy.
async fn let_go(authoring: &Authoring, lost: &Lost, out: Answer) -> Result<Done, Error> {
    let Lost {
        namespace,
        service,
        server,
        ..
    } = lost;
    crate::ui::warn(format!(
        "{} Removing it deletes the settings and secrets your other Servers keep of it, for good.",
        super::super::deploy::lost::only_ran(&[lost]).join(" ")
    ));
    if let Some(Held::Data { volumes }) = &lost.held
        && volumes.iter().any(|volume| !volume.starts_with('/'))
    {
        crate::ui::warn(format!(
            "Any backups of its data stay, but no longer show they came from {service}."
        ));
    }
    crate::ui::confirm(
        &format!("Remove {service} from {namespace}?"),
        |unasked| {
            Error::from(RpcError::approval_required(format!(
                "Removing {service} needs a person's yes ({unasked}). Nothing was removed."
            )))
            .hint(Hint::Next(format!(
                "ployz service rm {service} at a terminal"
            )))
        },
        "Nothing was removed.",
    )?;
    let mut kept = ployz_client::lost::drop_copies(
        &authoring.client,
        &authoring.live,
        namespace,
        lost.service_id,
    )
    .await;
    kept.remove(&lost.server_id);
    if (authoring.staged().await?.services()).contains_key(&lost.service_id) {
        (authoring.staging)
            .update(namespace, |patch| {
                patch.unstage(&lost.service_id);
                Ok::<_, Error>(())
            })
            .await?;
    }
    let kept: Vec<_> = kept.into_values().collect();
    let answer = json!({
        "namespace": namespace, "service": service, "service_id": lost.service_id,
        "removed": true, "kept_on": kept,
    });
    if !lost.server_left {
        crate::ui::note(format!(
            "If {server} comes back, it still runs {service}: remove it again then."
        ));
    }
    let said = format!("Removed {service} from {namespace}.");
    if kept.is_empty() {
        return Ok(out.done(&answer, said)?);
    }
    crate::ui::stream(said);
    crate::ui::warn(format!(
        "{} may still keep a copy of {service}. If ployz deploy lists it again, remove it again.",
        super::super::joined(&kept)
    ));
    Err(out.failed_after(answer, Error::partial()))
}
