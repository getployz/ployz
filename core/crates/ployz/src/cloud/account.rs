//! Acting in Cloud from the CLI: Organizations, Organization Tokens and signed-in
//! devices, through Cloud's `/api/cli` surface; and the Config Store's `read` and
//! `write`, through `/api/config`.
//!
//! Every call carries one credential: `PLOYZ_KEY`'s token when set, else this device's
//! approved sign-in. Either acts in exactly one Organization.
//!
//! One request pipeline serves every call: [`super::http`] builds and sends the request
//! and reads the reply whole, `reply` turns a status and body into the caller's answer or
//! the error that names the fix, and the rest are the calls themselves.

mod calls;
mod credential;
mod org;
mod reply;
mod servers;
mod store;
mod token;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod transcript_tests;

pub use calls::CloudCall;
pub(crate) use calls::{
    Settled, agent_call, call, cli_answer, follow_operation, follow_operation_for, follow_run,
    keyed_answer, read_answer, refusable, refusable_operation, refusable_within, start_run,
};
pub(crate) use credential::{
    Credential, TokenFrom, acting_in, acts_with_token, agent, credential, env_token, from_env,
    named_cloud, only_retired_token_set,
};
pub(crate) use org::{
    OrganizationEntry, Target, heard_as_agent, new_organization, organizations,
    remove_organization, use_organization,
};
pub(crate) use reply::{SIGN_IN_PAST_TOKEN, StoreCallError, refusal, refusal_of};
pub(crate) use servers::{
    BehindServer, DeviceApproval, ForgetCheck, ObservedServer, Release, ServerAccess,
    ServersForgotten, check_forget_servers, drop_departed_row, entry_access, follow_removal,
    forget_servers, server_access, start_forget, start_removal, upgrade_behind,
};
pub(crate) use store::{LOCAL_ORGANIZATION, StoreClient, local_mode, sealing, upload};
#[cfg(test)]
use store::{Operation, config_store, config_store_if_routed};
pub(crate) use token::{CiToken, ServerClears, TokenKind, credentials, new_token, remove_token};
