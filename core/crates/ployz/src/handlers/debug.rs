//! `ployz debug`: verification-only verbs.

use crate::cluster::{Call, Deadline};
use clap::{ArgMatches, Command};
use ployz_core::{
    MachineTarget, RowKind, RpcErrorCode, RpcRequest, RpcRequestBody, RpcResponseBody,
    RuntimeChange, RuntimeChangesRequest, RuntimeRows, RuntimeView,
};
use serde_json::json;

use crate::{
    cli::{base, positional, switch},
    connect::TARGET_RPC_TIMEOUT,
    handlers::{Error, leaf_matches, with_client},
    ui,
};

pub(super) fn group(command: Command) -> Command {
    base(command, "Verification-only commands").hide(true)
}

pub(super) fn volume_rpc_command(command: Command) -> Command {
    base(command, "Send one unary Machine RPC as JSON and print its response")
        .long_about("Send one unary Machine RPC to a Server and print the response body. REQUEST is the JSON request body, for example {\"command\":\"inspect_volume_copy\",\"payload\":{\"name\":\"data\"}}. An error response fails the command with the error's code and details.")
        .arg(positional("server", true).help("Server name or ID"))
        .arg(positional("request", true).value_name("REQUEST").help("The JSON request body"))
}

pub(super) fn local_rpc_command(command: Command) -> Command {
    base(command, "Send one unary Machine RPC to the dialed daemon, unrouted")
        .long_about("Send one unary Machine RPC to the daemon this CLI dials, with no routing, and print the response body. It reaches a Machine outside any cluster, which volume-rpc cannot route to. REQUEST is the JSON request body, as for volume-rpc.")
        .arg(positional("request", true).value_name("REQUEST").help("The JSON request body"))
}

pub(super) fn runtime_rows_command(command: Command) -> Command {
    base(command, "Print the entry's runtime rows as the changes route folds them")
        .long_about("Open ployz.runtime.changes.v1 on the entry, fold it until its snapshot is ready, and print every row and incomplete key, for parity checks against the entry's replicated tables. With --follow, keep the stream open and print the folded rows again, one object per line, after each change.")
        .arg(switch("follow", None).help("Keep folding and print the rows after each change"))
}

pub(super) fn runtime_rows(root: &ArgMatches, out: ui::Lines) -> Result<ui::Done, Error> {
    let follow = leaf_matches(root).get_flag("follow");
    with_client(root, |client| {
        Box::pin(async move {
            if !follow {
                return out
                    .one_object()
                    .show(&rows_json(
                        &client
                            .runtime_view(RuntimeChangesRequest::default(), None)
                            .await?,
                    ))
                    .map_err(Into::into);
            }
            let mut stream = client
                .runtime_changes(RuntimeChangesRequest::default(), None)
                .await?;
            let mut rows = RuntimeRows::new();
            loop {
                let Some(payload) = stream.message().await.map_err(|status| {
                    Error::from(ployz_core::RpcError::unavailable(
                        status.message().to_owned(),
                    ))
                })?
                else {
                    return Err(Error::from(ployz_core::RpcError::unavailable(
                        "Runtime changes ended",
                    )));
                };
                let change: RuntimeChange = payload.decode_json().map_err(|error| {
                    Error::caused(
                        RpcErrorCode::Internal,
                        "runtime change does not decode",
                        error,
                    )
                })?;
                rows.apply(change).map_err(|error| {
                    Error::caused(
                        RpcErrorCode::Internal,
                        "runtime changes broke their order",
                        error,
                    )
                })?;
                if rows.ready() {
                    out.put(&Rows(rows_json(rows.view())))?;
                }
            }
        })
    })
}

struct Rows(serde_json::Value);

impl ui::Item for Rows {
    fn value(&self) -> Option<serde_json::Value> {
        Some(self.0.clone())
    }

    fn text(&self) -> Option<(Vec<u8>, ui::Std)> {
        None
    }
}

fn rows_json(view: &RuntimeView) -> serde_json::Value {
    let incomplete = |kind| view.incomplete(kind).collect::<Vec<_>>();
    json!({
        "runtime_rows": {
            "entry": view.entry(),
            "at": view.at(),
            "machines": view.machines().map(|row| {
                let mut row = json!(row);
                crate::enrollment::output::omit_published_pool_usage(
                    row.pointer_mut("/machine/runtime/storage/storage"),
                );
                row
            }).collect::<Vec<_>>(),
            "containers": view.containers().collect::<Vec<_>>(),
            "volumes": view.volumes().collect::<Vec<_>>(),
            "certificates": view.certificates().collect::<Vec<_>>(),
            "incomplete": {
                "machines": incomplete(RowKind::Machine),
                "containers": incomplete(RowKind::Container),
                "volumes": incomplete(RowKind::Volume),
                "certificates": incomplete(RowKind::Certificate),
            },
        }
    })
}

pub(super) fn volume_rpc(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let selector = MachineTarget::parse(
        leaf_matches(root)
            .get_one::<String>("server")
            .ok_or_else(|| Error::usage("server is required"))?,
    )?;
    send(root, Some(selector), out)
}

pub(super) fn local_rpc(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    send(root, None, out)
}

fn send(
    root: &ArgMatches,
    target: Option<MachineTarget>,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let body: RpcRequestBody = serde_json::from_str(
        leaf_matches(root)
            .get_one::<String>("request")
            .ok_or_else(|| Error::usage("request is required"))?,
    )
    .map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            "request is not an RPC request body",
            error,
        )
    })?;
    let path = body
        .answered_once_path()
        .ok_or_else(|| Error::usage("request names a streaming RPC; debug sends unary RPCs"))?;
    let request = RpcRequest::from(body);
    with_client(root, |client| {
        Box::pin(async move {
            let target = match target {
                Some(target) => Some(MachineTarget::from(
                    &crate::cluster::exact_machine(client, &target).await?,
                )),
                None => None,
            };
            let response = client
                .call_raw(
                    &request,
                    path,
                    Call::once()
                        .toward(target.as_ref())
                        .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(ployz_core::RpcError::from)?;
            if let RpcResponseBody::Error(error) = response.body {
                return Err(Error::from(error));
            }
            out.show(&json!({ "response": response }))
                .map_err(Into::into)
        })
    })
}
