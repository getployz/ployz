use std::collections::BTreeSet;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use ployz_agent_tools as tools;
use ployz_agent_tools::{Answer, CloudQuery};
use ployz_core::patch::Patch;
use ployz_core::{ContainerId, MachineId, Namespace, ServiceName};

use crate::Client;
use crate::boundary::{from_js, invalid_argument, rpc_to_napi, to_json, whole_numbers};

/// What a model and its host are told: `{ title, description, instructions, tools }`,
/// `published` listed after the compiled tools.
///
/// # Errors
/// Returns an error when the catalog fails to encode.
#[napi(
    ts_return_type = "{ title: string; description: string; instructions: string; tools: ToolDef[] }"
)]
pub fn agent_tools(
    #[napi(ts_arg_type = "readonly PublishedCommand[]")] published: serde_json::Value,
) -> Result<serde_json::Value> {
    let published: Vec<tools::PublishedCommand> = from_js(published).map_err(invalid_argument)?;
    to_json(&serde_json::json!({
        "title": tools::TITLE,
        "description": tools::DESCRIPTION,
        "instructions": tools::INSTRUCTIONS,
        "tools": tools::catalog(&published),
    }))
}

/// Start `tool`, compiled or one of `published`, on `input`: `{ step, state }`. `call_key` is the
/// transport's ID for this call, stable across its retries.
///
/// # Errors
/// Returns `invalid_argument` when `published` is malformed. A bad tool or input is a
/// refusal in the step, not an error.
#[napi(ts_return_type = "AgentTurn")]
pub fn agent_start(
    tool: String,
    #[napi(ts_arg_type = "unknown")] input: serde_json::Value,
    call_key: String,
    #[napi(ts_arg_type = "readonly PublishedCommand[]")] published: serde_json::Value,
) -> Result<serde_json::Value> {
    let published: Vec<tools::PublishedCommand> = from_js(published).map_err(invalid_argument)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "whole numbers first, as `from_js`"
    )]
    let (step, state) = tools::start(&tool, whole_numbers(input), &call_key, &published);
    turn(&step, &state)
}

/// Resume a call with the answers to its last step, in order: `{ step, state }`.
///
/// # Errors
/// Returns `invalid_argument` when `state` or `answers` is malformed.
#[napi(ts_return_type = "AgentTurn")]
pub fn agent_resume(
    #[napi(ts_arg_type = "AgentState")] state: serde_json::Value,
    #[napi(ts_arg_type = "Answer[]")] answers: serde_json::Value,
) -> Result<serde_json::Value> {
    let state: tools::State = from_js(state).map_err(invalid_argument)?;
    let answers: Vec<Answer> = from_js(answers).map_err(invalid_argument)?;
    let (step, state) = tools::resume(state, answers.into_iter().map(Into::into).collect());
    turn(&step, &state)
}

/// Decode `{ ask: CloudQuery }` in full.
///
/// # Errors
/// Returns `invalid_argument` naming what is malformed.
#[napi(ts_return_type = "{ ask: CloudQuery }")]
pub fn agent_cloud_call(
    #[napi(ts_arg_type = "unknown")] call: serde_json::Value,
) -> Result<serde_json::Value> {
    let call: ployz_client::sdk::agent::CloudCall = from_js(call).map_err(invalid_argument)?;
    to_json(&call)
}

fn turn(step: &tools::Step, state: &tools::State) -> Result<serde_json::Value> {
    to_json(&serde_json::json!({ "step": step, "state": state }))
}

#[napi]
impl Client {
    /// Answer a `CloudQuery` from this session's Servers. Servers that do not answer
    /// are named in `seen.unanswered`. `readable` names the only Namespaces whose
    /// Services the answer may describe; null or absent admits every Namespace. `sealed`
    /// names the variables whose values a logs answer is scrubbed of, as the Store's
    /// `sealed_names` query reports them for the Service's Environment; null scrubs
    /// every env value.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed query or Namespace, `unsupported`
    /// for one only Cloud answers, or the session's error.
    #[napi(ts_return_type = "Promise<ServersAnswer | ContainersAnswer | LogsAnswer>")]
    pub async fn agent_ask(
        &self,
        #[napi(ts_arg_type = "CloudQuery")] query: serde_json::Value,
        #[napi(ts_arg_type = "readonly string[] | null")] readable: Option<Vec<String>>,
        #[napi(ts_arg_type = "readonly string[] | null")] sealed: Option<Vec<String>>,
    ) -> Result<serde_json::Value> {
        let query: CloudQuery = from_js(query).map_err(invalid_argument)?;
        let readable = match readable {
            None => ployz_client::sdk::agent::Readable::All,
            Some(names) => ployz_client::sdk::agent::Readable::Only(
                names
                    .into_iter()
                    .map(|name| Namespace::parse(&name))
                    .collect::<std::result::Result<_, _>>()
                    .map_err(invalid_argument)?,
            ),
        };
        let sealed = sealed.map(|names| names.into_iter().collect::<BTreeSet<String>>());
        ployz_client::sdk::agent::ask(&self.inner, query, &readable, sealed.as_ref())
            .await
            .map_err(rpc_to_napi)
    }

    /// Every Container of `service` in `namespace`: `{ copies, unanswered }`.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed name, or the session's error.
    #[napi(
        ts_return_type = "Promise<{ copies: { server: string; machine: string; container: string; state: ContainerState; hook: boolean; routed: boolean }[]; unanswered: ServerRef[] }>"
    )]
    pub async fn observe_service(
        &self,
        namespace: String,
        service: String,
    ) -> Result<serde_json::Value> {
        let namespace = Namespace::parse(&namespace).map_err(invalid_argument)?;
        let service = ServiceName::parse(&service).map_err(invalid_argument)?;
        let copies = ployz_client::sdk::agent::observe_service(&self.inner, &namespace, &service)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&copies)
    }

    /// The mounts of the Containers of `namespace` that each Server lists itself:
    /// `{ containers, answered, unanswered }`.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed name, or the session's error.
    #[napi(
        ts_return_type = "Promise<{ containers: HeldContainer[]; answered: string[]; unanswered: ServerRef[] }>"
    )]
    pub async fn observe_namespace(&self, namespace: String) -> Result<serde_json::Value> {
        let namespace = Namespace::parse(&namespace).map_err(invalid_argument)?;
        let listed = ployz_client::sdk::agent::observe_namespace(&self.inner, &namespace)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&listed)
    }

    /// The specs `namespace`'s copies run, Sealed values as their ciphertext, whether every
    /// Server answered, and what one that didn't last ran: what a Patch lands on.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Namespace, or the session's error.
    #[napi(
        ts_return_type = "Promise<{ specs: ResolvedServiceSpec[]; complete: boolean; last_ran: PatchLastRan | null }>"
    )]
    pub async fn installed_specs(&self, namespace: String) -> Result<serde_json::Value> {
        let namespace = Namespace::parse(&namespace).map_err(invalid_argument)?;
        let installed = ployz_client::sdk::agent::installed(&self.inner, &namespace)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&installed)
    }

    /// The part of `staged` the Servers already run, whoever deployed it, which can leave
    /// staging. Empty while a Deploy runs in its Namespace or a Server doesn't answer.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Patch, or the session's error.
    #[napi(ts_return_type = "Promise<Patch>")]
    pub async fn already_runs(
        &self,
        #[napi(ts_arg_type = "Patch")] staged: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let staged = Patch::from_json(&staged.to_string()).map_err(invalid_argument)?;
        let done = ployz_client::sdk::agent::already_runs(&self.inner, &staged)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&done)
    }

    /// Stop Container `container` on `machine`.
    ///
    /// # Errors
    /// Returns the Machine's refusal, or the transport's error when it did not answer.
    #[napi]
    pub async fn stop_container(&self, machine: String, container: String) -> Result<()> {
        let (machine, container) = ids(&machine, &container)?;
        ployz_client::sdk::agent::stop_one(&self.inner, machine, container)
            .await
            .map_err(rpc_to_napi)
    }

    /// Remove Container `container` from `machine`, keeping its anonymous and named
    /// Volumes. A Container the Machine no longer has answers Ok.
    ///
    /// # Errors
    /// Returns the Machine's refusal, or the transport's error when it did not answer. A
    /// Container Docker has while the Machine holds no Resolved Service Spec under its ID
    /// stays, and answers `conflict` with `details.reason` `no_resolved_spec`.
    #[napi]
    pub async fn remove_container(&self, machine: String, container: String) -> Result<()> {
        let (machine, container) = ids(&machine, &container)?;
        ployz_client::sdk::agent::remove_one(&self.inner, machine, container)
            .await
            .map_err(rpc_to_napi)
    }

    /// Start Container `container` on `machine` and wait for its healthcheck the way a
    /// Deploy does. Answers `serving` when it passed or there is none, `unconfirmed` when
    /// its health could not be read, or `unhealthy` when it failed its healthcheck or did
    /// not pass it in time.
    ///
    /// # Errors
    /// Returns the Machine's refusal, or the transport's error when it did not answer.
    #[napi(ts_return_type = "Promise<'serving' | 'unconfirmed' | 'unhealthy'>")]
    pub async fn start_container(&self, machine: String, container: String) -> Result<String> {
        let (machine, container) = ids(&machine, &container)?;
        ployz_client::sdk::agent::start_one(&self.inner, machine, container)
            .await
            .map(|started| started.as_str().to_owned())
            .map_err(rpc_to_napi)
    }

    /// Restart Container `container` on `machine`, then wait until every proxy routes to it
    /// again. Answers as `startContainer` does, and `unconfirmed` also when a proxy didn't
    /// confirm in time.
    ///
    /// # Errors
    /// Returns the Machine's refusal, or the transport's error when it did not answer.
    #[napi(ts_return_type = "Promise<'serving' | 'unconfirmed' | 'unhealthy'>")]
    pub async fn restart_container(&self, machine: String, container: String) -> Result<String> {
        let (machine, container) = ids(&machine, &container)?;
        ployz_client::sdk::agent::restart_one(&self.inner, machine, container)
            .await
            .map(|started| started.as_str().to_owned())
            .map_err(rpc_to_napi)
    }
}

fn ids(machine: &str, container: &str) -> Result<(MachineId, ContainerId)> {
    Ok((
        MachineId::parse(machine).map_err(invalid_argument)?,
        ContainerId::parse(container).map_err(invalid_argument)?,
    ))
}
