//! `ployz login --agent` and `ployz logout --agent`: this computer's agent login, beside the
//! full login that makes it. See [`crate::agent_login`].

use std::collections::BTreeMap;

use clap::ArgMatches;
use ployz_core::authority::GrantKind;
use ployz_core::{Hint, MachineId, RpcErrorCode};
use serde::Serialize;

use super::super::{Error, config_path, key, leaf_matches, runtime};
use crate::agent_login::AgentLogin;
use crate::cloud;
use crate::cloud::account::{Credential, TokenKind};
use crate::cloud::login::{CredentialStore, LoginError, Secret};
use crate::ui;

const LIFETIME_DAYS: u16 = 365;

#[derive(Serialize)]
struct Report<'a> {
    organization: &'a str,
    key: String,
    token: &'a str,
    servers: &'a [key::Answer],
}

pub(super) fn login(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let config = config_path(leaf)?;
    if let Some(held) = AgentLogin::load(&config)? {
        return Err(Error::conflict(format!(
            "This computer already has an agent login, with key {}. Nothing changed.",
            held.code()?
        ))
        .hint(Hint::Next("ployz logout --agent".to_owned())));
    }
    let store = CredentialStore::beside(&config);
    let signed_in = runtime()?.block_on(cloud::login::signed_in(&store))?;
    let organization = signed_in.organization.clone();
    let person = Credential::Device(signed_in);
    let theirs: BTreeMap<MachineId, String> = super::super::cloud_read::servers(&person)?
        .servers
        .into_iter()
        .map(|server| (server.machine, server.name.to_string()))
        .collect();
    let (made, gaps) = key::make(root, GrantKind::Agent, |reached| {
        same_cluster(&organization.slug, reached, &theirs)
    })?;
    let code = made.code;
    let name = made
        .name
        .as_ref()
        .map_or_else(|| format!("agent {code}"), ToString::to_string);
    let token = runtime()?
        .block_on(cloud::account::new_token(
            &person,
            &name,
            TokenKind::Agent,
            LIFETIME_DAYS,
            None,
        ))
        .map_err(|error| {
            ui::warn(format!(
                "Every server that answered trusts agent key {code}, but nothing holds it. Run ployz key rm {code}."
            ));
            Error::from(error)
        })?;
    let Some(secret) = token
        .secret
        .clone()
        .filter(|_| token.kind == TokenKind::Agent && token.organization == organization.slug)
    else {
        undo(&person, &token.id, code);
        return Err(Error::coded(
            RpcErrorCode::Internal,
            format!(
                "Ployz Cloud made a {} token in {} where an agent login needs an agent token in {}. Nothing was saved.",
                token.kind.as_str(),
                token.organization,
                organization.slug
            ),
        ));
    };
    let login = AgentLogin {
        cloud: person.cloud().to_owned(),
        organization,
        token_id: token.id.clone(),
        token: Secret::new(secret),
        key: Secret::new(made.ployz_key.clone()),
    };
    if let Err(error) = login.create(&config) {
        undo(&person, &token.id, code);
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(Error::conflict(
                "Another ployz login --agent finished first on this computer. Nothing was saved.",
            ));
        }
        return Err(Error::from(LoginError::Store {
            path: AgentLogin::path(&config),
            source: error,
        }));
    }
    let report = Report {
        organization: &login.organization.slug,
        key: code.to_string(),
        token: &login.token_id,
        servers: &made.servers,
    };
    out.fanout("agent_login", &report, &gaps, || {
        ui::rows(&key::results(&made.servers));
        ui::stream(format_args!(
            "Logged in as an agent in {}, with key {code}.",
            login.organization.slug
        ));
        ui::note("ployz mcp, and any command run with PLOYZ_LOGIN=agent, now acts as this agent.");
    })
    .map_err(Into::into)
}

/// Refuse to grant on Servers none of which `organization` lists: the agent's token acts
/// there, so its key must be trusted on the same Cluster.
fn same_cluster(
    organization: &str,
    reached: &[(MachineId, String)],
    theirs: &BTreeMap<MachineId, String>,
) -> Result<(), Error> {
    if reached.iter().any(|(id, _)| theirs.contains_key(id)) {
        ui::note(format_args!(
            "Granting on {organization}'s Cluster: {}.",
            names(reached.iter().map(|(_, name)| name))
        ));
        return Ok(());
    }
    let ours = names(reached.iter().map(|(_, name)| name));
    let message = if theirs.is_empty() {
        format!(
            "This computer reaches the Cluster of {ours}, and {organization} has no Servers in Ployz Cloud. Nothing changed."
        )
    } else {
        format!(
            "This computer reaches the Cluster of {ours}, but {organization}'s Servers are {}. Nothing changed.",
            names(theirs.values())
        )
    };
    Err(Error::conflict(message).hint(Hint::Next("ployz ctx use CONTEXT".to_owned())))
}

fn names<'a>(names: impl Iterator<Item = &'a String>) -> String {
    names.map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// Revoke the token a login just made, and name the key it leaves trusted.
fn undo(person: &Credential, token: &str, code: ployz_core::DeviceCode) {
    let revoked =
        runtime().map(|runtime| runtime.block_on(cloud::account::remove_token(person, token)));
    if !matches!(revoked, Ok(Ok(_))) {
        ui::warn(format!(
            "Couldn't revoke the agent token {token}. Revoke it in Ployz Cloud under Organization → Tokens."
        ));
    }
    ui::warn(format!(
        "Run ployz key rm {code} to stop trusting the agent key it made."
    ));
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn id(digit: char) -> MachineId {
        MachineId::parse(digit.to_string().repeat(32)).unwrap()
    }

    #[test]
    fn a_login_whose_connection_reaches_another_cluster_is_refused_naming_both() {
        let theirs = BTreeMap::from([(id('1'), "prod-1".to_owned())]);
        let refused = same_cluster("acme", &[(id('2'), "lab-1".to_owned())], &theirs).unwrap_err();
        let message = refused.report().message;
        assert!(
            message.contains("lab-1") && message.contains("prod-1"),
            "{message}"
        );
        assert!(
            same_cluster(
                "acme",
                &[(id('1'), "prod-1".to_owned()), (id('3'), "new".to_owned())],
                &theirs
            )
            .is_ok()
        );
    }
}
