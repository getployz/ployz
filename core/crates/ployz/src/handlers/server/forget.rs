//! `server forget`: Forget one Server, as `server rm` does, or with no Server named, every
//! Server of the Organization when they were deleted.

use crate::cloud;
use crate::ui::Next;
use clap::{ArgMatches, Command};
use ployz_core::{Machine, RpcError, RpcErrorCode};
use serde_json::json;

use super::super::{Error, config_path, leaf_matches, runtime};
use crate::cli::{Rerun, base, positional, value, volume_acceptance};
use crate::cloud::account::{Credential, ForgetCheck, ObservedServer, ServersForgotten};
use crate::cloud::login::CredentialStore;
use crate::connect::Client;
use crate::sealing_pin::Pins;
use ployz_core::Hint;

pub(crate) fn command(command: Command) -> Command {
    base(command, "Forget a Server, or every Server when they were deleted",
    )
    .long_about(
        "Forget a Server: take it out of the Cluster and revoke its keys, as ployz server \
         rm does. Type the Server's name with --confirm, or dead for a Server that does not \
         answer within ten seconds, and name each Volume only that Server holds with \
         --accept-volume-loss. When Cloud manages the Server, Cloud forgets it even with \
         --context or --connect.\n\n\
         Without a Server, forget every Server of the Organization when they were \
         deleted. Cloud tries each Server first, waiting up to ten seconds for it, and \
         refuses while any answers. Projects, settings and Deployment history stay; \
         Volume data on these Servers can't be recovered, and the Organization's \
         enrollment tokens are deleted. The next ployz server add \
         starts over, and Environments with a saved or deployed revision deploy to it. Type the Organization's \
         slug with --confirm.\n\n\
         Without --confirm outside a terminal, either form fails with \
         confirmation_required, naming what goes and the exact command to retry.",
    )
    .arg(positional("server", false).help("Server name or ID; omit to forget every Server"))
    .arg(value("confirm", None).value_name("NAME").help(
        "With a Server: its name, or dead for one that does not answer. Without: the \
         Organization's slug",
    ))
    .arg(crate::cli::approval())
    .arg(volume_acceptance().help(
        "With a Server: accept losing a Volume only it holds, once per exact volume name",
    ))
}

/// Forget the named Server, or without one, every Server of the Organization.
pub(crate) fn forget(root: &ArgMatches) -> Result<(), Error> {
    if leaf_matches(root).contains_id("server") {
        super::remove::forget(root)
    } else {
        forget_all(root)
    }
}

/// Forget the Organization's Servers. Without `--confirm`, Cloud's check names what
/// goes and nothing changes; Cloud checks again before it forgets.
fn forget_all(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let store = CredentialStore::beside(&config_path(matches)?);
    let runtime = runtime()?;
    let (credential, typed) = runtime.block_on(async {
        let credential = cloud::account::from_env(&store).await?;
        let Some(typed) = matches.get_one::<String>("confirm") else {
            let check = check(&credential).await?;
            let retry = Rerun::again(root).set("confirm", &check.organization);
            return Err(unconfirmed(&check, retry));
        };
        Ok::<_, Error>((credential, typed))
    })?;
    forget_through_cloud(
        &runtime,
        &credential,
        typed,
        &Pins::beside(&config_path(matches)?),
    )
}

/// `server forget <server>` when no Server answers, so no Cluster can take it out: Cloud
/// forgets it as it forgets every Server when they were deleted, once it is the last
/// Server.
pub(super) fn forget_unanswered(
    runtime: &tokio::runtime::Runtime,
    root: &ArgMatches,
    credential: &Credential,
    selector: &str,
) -> Result<(), Error> {
    let dead = Rerun::again(root).set("confirm", "dead");
    let organization = runtime.block_on(unanswered(root, credential, selector, &dead))?;
    let pins = Pins::beside(&config_path(leaf_matches(root))?);
    forget_through_cloud(runtime, credential, &organization, &pins)
}

/// Cloud's forget, which tries every Server again before it forgets them. The Cluster
/// goes with them, so this computer drops its pin of the Cluster's key from `pins`.
fn forget_through_cloud(
    runtime: &tokio::runtime::Runtime,
    credential: &Credential,
    organization: &str,
    pins: &Pins,
) -> Result<(), Error> {
    if !crate::ui::json() {
        crate::ui::note("Asking Cloud to forget the Servers…");
    }
    let (forgotten, acting) = runtime.block_on(async {
        let acting = cloud::account::acting_in(credential).await?;
        let forgotten = cloud::account::forget_servers(credential, organization).await?;
        Ok::<_, Error>((forgotten, acting))
    })?;
    if let Err(error) = pins.remove(&acting.id) {
        crate::ui::warn(format!(
            "This computer still pins the forgotten Cluster's Sealing Key: {error}. The next \
             Cluster you found over SSH replaces it."
        ));
    }
    finished(&forgotten)
}

async fn unanswered(
    root: &ArgMatches,
    credential: &Credential,
    selector: &str,
    dead: &Rerun,
) -> Result<String, Error> {
    let check = check(credential).await?;
    let named =
        |server: &ObservedServer| server.name == selector || server.id.to_string() == selector;
    let server = match check.servers.as_slice() {
        [server] if named(server) => server,
        servers if servers.iter().any(named) => {
            return Err(Error::conflict(format!(
                "No Server answers, so the Cluster can't forget Server {selector} alone. When \
                 every Server is gone, forget them all. No changes made."
            ))
            .hint(Hint::Next("ployz server forget".into())));
        }
        _ => return Err(Error::not_found(format!("Server {selector} not found"))),
    };
    if leaf_matches(root)
        .get_one::<String>("confirm")
        .map(String::as_str)
        != Some("dead")
    {
        return Err(Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "Server {} did not answer and is the last Server: forgetting it lets go of the \
                 Cluster and deletes the Organization's enrollment tokens, and the data of its \
                 Volumes ({}) can't be recovered. It needs dead typed. No changes made.",
                server.name,
                volumes(&check),
            ),
            serde_json::json!({
                "server": { "id": server.id, "name": server.name },
                "volumes": check.volumes,
                "answered": false,
            }),
        )
        .hint(dead.clone()));
    }
    Ok(check.organization)
}

/// Cloud has no row left for the Server: another forget may have just finished.
pub(super) fn no_cloud_row(refused: &RpcError) -> bool {
    refused.code == RpcErrorCode::NotFound
}

/// Cloud refused to forget `selected` as no Server of its own. The entry that listed it
/// says whether it is gone: another forget finished, or Cloud and the Cluster disagree.
pub(super) async fn cloud_forgot(
    client: &mut Client,
    selected: &Machine,
    refused: RpcError,
) -> Result<(), Error> {
    let listed = client
        .machines()
        .await?
        .iter()
        .any(|observed| observed.machine.id == selected.id);
    if listed {
        return Err(Error::caused(
            RpcErrorCode::NotFound,
            format!(
                "Cloud has no Server {} to forget, but the Cluster still lists it. If another \
                 forget of it just finished, the Cluster may not have caught up yet. No changes \
                 made.",
                selected.name
            ),
            refused,
        )
        .hint(Hint::Inspect("ployz server ls".into())));
    }
    already_forgotten(selected)
}

/// The result of a forget of a Server another forget already took out.
pub(super) fn already_forgotten(selected: &Machine) -> Result<(), Error> {
    crate::ui::stream(format_args!(
        "Server {} was already forgotten. Nothing to do.",
        selected.name
    ));
    crate::ui::emit(&json!({
        "server": crate::enrollment::output::server_json(selected),
        "already_forgotten": true,
    }))?;
    Ok(())
}

/// Cloud's check, which waits on every Server before it answers.
async fn check(credential: &Credential) -> Result<ForgetCheck, Error> {
    if !crate::ui::json() {
        crate::ui::note("Asking Cloud which Servers to forget…");
    }
    Ok(cloud::account::check_forget_servers(credential).await?)
}

fn finished(forgotten: &ServersForgotten) -> Result<(), Error> {
    let next = "ployz server add".to_owned();
    crate::ui::finish(&Next::new(forgotten, Some(next)), || {
        let check = &forgotten.check;
        crate::ui::stream(format_args!(
            "Forgot the Servers of Organization {}: {}. Cloud reached none of them.",
            check.organization,
            server_names(check)
        ));
        crate::ui::stream(format_args!(
            "Volume data they held can't be recovered: {}.",
            volumes(check)
        ));
        crate::ui::stream(format_args!(
            "Cloud deleted the Organization's enrollment tokens with them, so make a new one \
             for each Server you add: ployz server add --command."
        ));
        if !forgotten.cancelled.is_empty() {
            crate::ui::stream(format_args!(
                "Cancelled {} Deployment(s) that might still have run.",
                forgotten.cancelled.len()
            ));
        }
        crate::ui::hint(&Hint::Next("ployz server add".into()));
    })
}

/// Without `--confirm` nothing changes: the error names what would go and the
/// command that confirms it.
fn unconfirmed(check: &ForgetCheck, retry: Rerun) -> Error {
    let slug = &check.organization;
    Error::detailed(
        RpcErrorCode::ConfirmationRequired,
        format!(
            "Forgetting the Servers of Organization {slug} ({}) loses the data of its Volumes \
             ({}) and deletes its enrollment tokens; this can't be undone. No changes made.",
            server_names(check),
            volumes(check),
        ),
        serde_json::json!({
            "organization": slug,
            "servers": check.servers,
            "volumes": check.volumes,
        }),
    )
    .hint(retry)
}

fn server_names(check: &ForgetCheck) -> String {
    listed(check.servers.iter().map(|server| server.name.clone()))
}

fn volumes(check: &ForgetCheck) -> String {
    listed(
        check
            .volumes
            .iter()
            .map(|lost| format!("{}/{}/{}", lost.project, lost.environment, lost.volume)),
    )
}

fn listed(names: impl Iterator<Item = String>) -> String {
    let names: Vec<_> = names.collect();
    match names.is_empty() {
        true => "none".to_owned(),
        false => names.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::account::{ObservedServer, Reach};

    fn cloud_with(servers: &[&str]) -> (Credential, std::sync::mpsc::Receiver<String>) {
        let check = serde_json::json!({
            "organization": "acme",
            "servers": servers.iter().enumerate().map(|(at, name)| serde_json::json!({
                "id": format!("{at}").repeat(32), "name": name, "reach": "didnt_answer",
            })).collect::<Vec<_>>(),
            "volumes": [],
        });
        let (forgets, forgot) = std::sync::mpsc::channel();
        let cloud = crate::cloud::account::testing::fake_cloud(move |route, body| match route {
            "GET /api/cli/forget-servers" => (200, check.clone()),
            "POST /api/cli/forget-servers" => {
                forgets.send(body.to_owned()).unwrap();
                let mut forgotten = check.clone();
                if let Some(fields) = forgotten.as_object_mut() {
                    fields.insert("cancelled".into(), serde_json::json!([]));
                }
                (200, forgotten)
            }
            other => panic!("unexpected {other}"),
        });
        let credential = Credential::Token {
            cloud,
            token: crate::cloud::login::Secret::new("ployz_secret".to_owned()),
            from: crate::cloud::account::TokenFrom::Env,
        };
        (credential, forgot)
    }

    fn forget_args(args: &[&str]) -> clap::ArgMatches {
        crate::cli::command()
            .try_get_matches_from(["ployz", "server", "forget"].iter().chain(args))
            .unwrap()
    }

    #[tokio::test]
    async fn a_lone_server_that_does_not_answer_is_forgotten_by_name_through_cloud() {
        let (credential, forgot) = cloud_with(&["web-1"]);
        let unconfirmed = forget_args(&["web-1"]);
        let dead = Rerun::again(&unconfirmed).set("confirm", "dead");
        let error = unanswered(&unconfirmed, &credential, "web-1", &dead)
            .await
            .unwrap_err()
            .report();
        assert_eq!(error.code, RpcErrorCode::ConfirmationRequired);
        assert_eq!(
            error.details.get("retry"),
            Some(&serde_json::json!(
                "ployz server forget web-1 --confirm dead"
            ))
        );
        assert!(forgot.try_recv().is_err(), "forgot without dead typed");

        let confirmed = forget_args(&["web-1", "--confirm", "dead"]);
        let organization = unanswered(&confirmed, &credential, "web-1", &dead)
            .await
            .unwrap();
        assert_eq!(organization, "acme");
        let forgotten = cloud::account::forget_servers(&credential, &organization)
            .await
            .unwrap();
        assert_eq!(
            forgotten
                .check
                .servers
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            ["web-1"]
        );
        let body: serde_json::Value = serde_json::from_str(&forgot.recv().unwrap()).unwrap();
        assert_eq!(body, serde_json::json!({ "organization": "acme" }));
    }

    #[tokio::test]
    async fn one_of_several_servers_that_do_not_answer_points_at_forgetting_them_all() {
        let (credential, forgot) = cloud_with(&["web-1", "web-2"]);
        let confirmed = forget_args(&["web-1", "--confirm", "dead"]);
        let dead = Rerun::again(&confirmed);
        let error = unanswered(&confirmed, &credential, "web-1", &dead)
            .await
            .unwrap_err()
            .report();
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert_eq!(
            error.details.get("next"),
            Some(&serde_json::json!("ployz server forget"))
        );
        let missing = unanswered(&confirmed, &credential, "db-1", &dead)
            .await
            .unwrap_err()
            .report();
        assert_eq!(missing.code, RpcErrorCode::NotFound);
        assert!(forgot.try_recv().is_err());
    }

    #[test]
    fn a_named_server_is_forgotten_alone_and_either_form_takes_an_approval() {
        let parse = |args: &[&str]| {
            crate::cli::command()
                .try_get_matches_from(["ployz", "server", "forget"].iter().chain(args))
        };
        let all = parse(&["--confirm", "acme"]).unwrap();
        assert!(!leaf_matches(&all).contains_id("server"));
        let one = parse(&["web-1", "--confirm", "dead", "--approval", "apr_1"]).unwrap();
        assert_eq!(
            leaf_matches(&one).get_one::<String>("server").unwrap(),
            "web-1"
        );
        let approved = parse(&["--confirm", "acme", "--approval", "apr_1"]).unwrap();
        assert!(!leaf_matches(&approved).contains_id("server"));
    }

    #[test]
    fn without_confirm_it_names_what_goes_and_the_confirming_command() {
        let check = ForgetCheck {
            organization: "acme".into(),
            servers: vec![ObservedServer {
                id: ployz_core::MachineId::parse("a".repeat(32)).unwrap(),
                name: "web-1".into(),
                reach: Reach::DidntAnswer,
            }],
            volumes: vec![ployz_store::AppliedVolume {
                project: ployz_store::ProjectName::parse("shop").unwrap(),
                environment: ployz_store::EnvironmentName::parse("production").unwrap(),
                volume: ployz_store::VolumeName::parse("data").unwrap(),
            }],
        };
        let root = forget_args(&[]);
        let error = unconfirmed(&check, Rerun::again(&root).set("confirm", "acme")).report();
        assert_eq!(error.code, RpcErrorCode::ConfirmationRequired);
        assert_eq!(
            error.details.get("retry"),
            Some(&serde_json::json!("ployz server forget --confirm acme"))
        );
        assert!(error.message.contains("web-1") && error.message.contains("shop/production/data"));
    }

    /// An entry that lists `machines` and answers nothing else.
    async fn listing(
        machines: Vec<ployz_core::Machine>,
    ) -> (
        crate::connect::Client,
        tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
    ) {
        crate::connect::test_support::rpc_client(
            move |rpc: tonic::Request<ployz_core::OpaquePayload>| {
                let machines = machines.clone();
                async move {
                    let body = rpc.into_inner().decode_request().unwrap().body;
                    assert!(
                        matches!(body, ployz_core::RpcRequestBody::ListMachines(_)),
                        "{body:?}"
                    );
                    let list = ployz_core::MachineList {
                        enrollment: None,
                        machines: machines
                            .into_iter()
                            .map(|machine| {
                                ployz_core::MachineObservation::new(
                                    machine,
                                    ployz_core::MembershipObservation::Up,
                                )
                            })
                            .collect(),
                    };
                    Ok(tonic::Response::new(
                        ployz_core::RpcResponse::from(list).encode().unwrap(),
                    ))
                }
            },
        )
        .await
    }

    /// A forget racing another forget's Cloud step, #3646: Cloud no longer has the Server,
    /// and the entry no longer lists it, so it was already forgotten.
    #[tokio::test]
    async fn a_server_cloud_and_the_entry_both_dropped_was_already_forgotten() {
        let selected = crate::global_fixtures::machine('b', "machine-2");
        let (mut client, server) =
            listing(vec![crate::global_fixtures::machine('a', "machine-1")]).await;

        let forgot = cloud_forgot(
            &mut client,
            &selected,
            RpcError::not_found("No such Server."),
        )
        .await;

        assert!(forgot.is_ok(), "{forgot:?}");
        server.abort();
    }

    /// Cloud has no such Server, but the entry still lists it: not proof it is gone.
    #[tokio::test]
    async fn a_server_the_entry_still_lists_is_not_called_forgotten() {
        let selected = crate::global_fixtures::machine('b', "machine-2");
        let (mut client, server) = listing(vec![
            crate::global_fixtures::machine('a', "machine-1"),
            selected.clone(),
        ])
        .await;

        let report = cloud_forgot(
            &mut client,
            &selected,
            RpcError::not_found("No such Server."),
        )
        .await
        .unwrap_err()
        .report();

        assert_eq!(report.code, RpcErrorCode::NotFound);
        assert!(
            report.message.contains("Server machine-2"),
            "{}",
            report.message
        );
        server.abort();
    }
}
