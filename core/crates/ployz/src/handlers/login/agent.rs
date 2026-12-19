//! `ployz login --agent` and `ployz logout --agent`: this computer's agent login, beside the
//! full login that makes it. See [`crate::agent_login`].

use clap::ArgMatches;
use ployz_core::{Hint, RpcErrorCode};

use super::super::{Error, config_path, key, leaf_matches, runtime};
use crate::agent_login::AgentLogin;
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::{CredentialStore, LoginError};
use crate::ui;

pub(super) fn logout(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let config = config_path(leaf)?;
    let Some(login) = AgentLogin::load(&config)? else {
        return out
            .reply(&serde_json::json!({ "agent_login": null }), || {
                ui::stream(format_args!("No agent login on this computer."));
            })
            .map_err(Into::into);
    };
    let code = login.code()?;
    let store = CredentialStore::beside(&config);
    let signed_in = runtime()?.block_on(cloud::login::signed_in(&store))?;
    if signed_in.cloud != login.cloud || signed_in.organization.id != login.organization.id {
        return Err(Error::conflict(format!(
            "This computer's agent login is in {}, and you're signed in to {}. Nothing changed.",
            login.organization.slug, signed_in.organization.slug
        ))
        .hint(Hint::Next(format!(
            "ployz org use {}",
            login.organization.slug
        ))));
    }
    let person = Credential::Device(signed_in);
    match runtime()?.block_on(cloud::account::remove_token(&person, &login.token_id)) {
        Ok(_) | Err(LoginError::UnknownCredential(_)) => {}
        Err(error) => return Err(error.into()),
    }
    ui::note(format_args!("Revoked the agent token {}.", login.token_id));
    let answered = match key::remove_key(leaf, code) {
        Ok(removing) => Ok(removing.answer(code, out)?),
        Err(error) if error.report().code == RpcErrorCode::NotFound => {
            ui::warn(format!(
                "These servers don't trust agent key {code}. If another cluster does, run ployz key rm {code} there."
            ));
            Err(out)
        }
        Err(error) => return Err(error),
    };
    std::fs::remove_file(AgentLogin::path(&config)).map_err(|source| LoginError::Store {
        path: AgentLogin::path(&config),
        source,
    })?;
    ui::note("Logged the agent out.");
    match answered {
        Ok(done) => Ok(done),
        Err(out) => out
            .json_only(&serde_json::json!({ "servers": [] }))
            .map_err(Into::into),
    }
}
