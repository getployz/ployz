//! `ployz login` and `ployz logout`: this device's Cloud sign-in, and for `login`, this
//! computer's Device approved on the Organization's Servers by a passkey on the same page.

use clap::{ArgMatches, Command};
use serde::Serialize;

use super::key::login::{DeviceStep, page, trust_this_device};
use super::{Error, config_path, leaf_matches, runtime};
use crate::cli::switch;
use crate::cloud;
use crate::cloud::login::{Account, CredentialStore, LoginError, Organization, Pending, Start};
use crate::cloud::origin::{CloudOrigin, DEFAULT_CLOUD};

mod agent;

pub(super) fn login_command(command: Command) -> Command {
    super::key::scope_args(crate::cli::base(command, "Sign this device in to Ployz Cloud and approve it on your servers"))
        .long_about("Sign this device in to Ployz Cloud and approve it on your servers. Opens one page, where you confirm the sign-in code and approve this computer with your passkey, and waits; with --json, prints the page and code at once unless --wait is given. Run again, or with --wait, to finish.\n\nWith --agent, add an agent login beside yours: an agent token and an agent key that may deploy to each --env. ployz mcp, and any command run with PLOYZ_LOGIN=agent, act as it, and its asks wait for a person's yes.")
        .after_help(concat!(
            "Examples:\n",
            "  ployz login\n",
            "  ployz login --agent --env staging\n",
            "  PLOYZ_LOGIN=agent ployz deploy --env staging --approve link",
        ))
        .arg(
            crate::cli::cloud_url()
                .help("Cloud to sign in to [default: the pending or signed-in Cloud, else ployz.dev]"),
        )
        .arg(
            switch("wait", None)
                .help("Wait for approval, also with --json")
                .conflicts_with("agent"),
        )
        .arg(switch("agent", None).help("Add an agent login for coding agents on this computer"))
        .mut_arg("env", |arg| arg.requires("agent").required_if_eq("agent", "true"))
        .mut_arg("service", |arg| arg.requires("agent"))
        .mut_arg("volume", |arg| arg.requires("agent"))
        .mut_arg("name", |arg| arg.requires("agent"))
}

pub(super) fn logout_command(command: Command) -> Command {
    crate::cli::base(command, "End this device's Ployz Cloud sign-in").arg(
        switch("agent", None)
            .help("End this computer's agent login: revoke its token and stop trusting its key"),
    )
}

/// Signed-in result: who and where, never the bearer.
#[derive(Serialize)]
struct SignInReport<'a> {
    status: &'static str,
    cloud: &'a str,
    account: &'a Account,
    organization: &'a Organization,
    device: &'a DeviceStep,
}

#[derive(Serialize)]
struct PendingReport<'a> {
    status: &'static str,
    url: &'a str,
    code: &'a str,
    expires_in: u64,
    next: &'static str,
}

pub(super) fn login(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    own_login("login", matches.get_flag("agent"))?;
    if matches.get_flag("agent") {
        return agent::login(root);
    }
    let store = CredentialStore::beside(&config_path(matches)?);
    let stored = readable_cloud(&store, "Replacing it.")?;
    let cloud = crate::cli::cloud_url_of(matches)?
        .map(str::to_owned)
        .or(stored)
        .unwrap_or_else(|| DEFAULT_CLOUD.to_owned());
    // A Cloud named on this command line passed above; a stored one may predate the check.
    if let Err(refused) = CloudOrigin::checked(&cloud) {
        return Err(Error::usage(format!(
            "{}; name one with --cloud-url",
            refused.sentence("The stored Cloud")
        )));
    }
    let wait = matches.get_flag("wait") || !crate::ui::json();
    let key = super::device::own_key(&config_path(matches)?)?;
    runtime()?.block_on(async {
        let (signed_in, shown) = match cloud::login::start(&store, &cloud).await? {
            Start::SignedIn(signed_in) => (signed_in, false),
            Start::Pending { pending, resumed } => {
                let url = page(&pending.url, key);
                if !wait {
                    return crate::ui::emit(&PendingReport {
                        status: "pending",
                        url: &url,
                        code: &pending.code,
                        expires_in: pending.expires_in(),
                        next: "ployz login --wait",
                    });
                }
                announce(&url, &pending, resumed);
                (cloud::login::wait(&store, pending).await?, true)
            }
        };
        crate::ui::stream(format_args!(
            "Signed in to {} as {} in Organization {}.",
            signed_in.cloud, signed_in.account.email, signed_in.organization.slug
        ));
        let device = trust_this_device(matches, &signed_in, key, shown, wait).await?;
        let report = SignInReport {
            status: "signed_in",
            cloud: &signed_in.cloud,
            account: &signed_in.account,
            organization: &signed_in.organization,
            device: &device,
        };
        crate::ui::finish(&report, || device.say())?;
        device.outcome()
    })
}

fn announce(url: &str, pending: &Pending, resumed: bool) {
    crate::ui::note(format_args!(
        "Open {url} and confirm the code {}.",
        pending.code
    ));
    // Only a person at a terminal gets a browser; agents show the URL themselves.
    if !resumed && crate::ui::interactive() {
        open_browser(url);
    }
    crate::ui::note_inline(format_args!("Waiting for approval... "));
}

/// Refuse to sign in or out from the agent login, or with `PLOYZ_TOKEN` for the agent
/// login's key and token: only your own login changes either.
fn own_login(verb: &str, agent: bool) -> Result<(), Error> {
    if crate::agent_login::acting() {
        return Err(Error::usage(format!(
            "ployz {verb} runs on your own login. Unset PLOYZ_LOGIN and run it again."
        )));
    }
    if agent && cloud::account::env_token().is_some() {
        return Err(Error::usage(format!(
            "ployz {verb} --agent runs on your own login. Unset PLOYZ_TOKEN and run it again."
        )));
    }
    Ok(())
}

pub(super) fn logout(root: &ArgMatches) -> Result<(), Error> {
    own_login("logout", leaf_matches(root).get_flag("agent"))?;
    if leaf_matches(root).get_flag("agent") {
        return agent::logout(root);
    }
    let store = CredentialStore::beside(&config_path(leaf_matches(root))?);
    readable_cloud(&store, "Forgetting it.")?;
    let out = runtime()?.block_on(cloud::login::logout(&store))?;
    if let Some(error) = out.as_ref().and_then(|out| out.unrevoked.as_ref()) {
        let why = if matches!(error, LoginError::NotMember(_)) {
            format!("Cloud refused to sign this device out: {error}.")
        } else {
            error.to_string()
        };
        crate::ui::warn(format!(
            "{why} Signed out here only: Cloud may still honour this device's sign-in until you remove it with ployz token rm."
        ));
    }
    let next = out.as_ref().and_then(|out| {
        let device = out.device.as_deref()?;
        // Run from another signed-in device or with PLOYZ_TOKEN: this one is signed out.
        super::account::retry_clears(&out.servers, || {
            crate::cli::Rerun::then(root, &["token", "rm", device])
        })
    });
    let line = next.as_ref().map(crate::cli::Rerun::line);
    let report = LogoutReport {
        signed_out: out.is_some(),
        cloud: out.as_ref().map(|out| out.cloud.as_str()),
        device: out.as_ref().and_then(|out| out.device.as_deref()),
        servers: out.as_ref().map(|out| &out.servers),
        next: line.as_deref(),
    };
    crate::ui::finish(&report, || match &out {
        Some(out) => {
            crate::ui::stream(format_args!("Signed out of {}.", out.cloud));
            super::account::say_clears(&out.servers, next.as_ref());
        }
        None => crate::ui::stream(format_args!("Not signed in.")),
    })?;
    out.as_ref()
        .map_or(Ok(()), |out| super::account::unconfirmed(&out.servers))
}

/// The stored sign-in's Cloud, warning with `then` when it is unreadable and so is none.
fn readable_cloud(store: &CredentialStore, then: &str) -> Result<Option<String>, Error> {
    match store.cloud() {
        Err(error @ LoginError::Corrupt { .. }) => {
            crate::ui::warn(format!("{error} {then}"));
            Ok(None)
        }
        stored => Ok(stored?),
    }
}

#[derive(serde::Serialize)]
struct LogoutReport<'a> {
    signed_out: bool,
    cloud: Option<&'a str>,
    device: Option<&'a str>,
    servers: Option<&'a crate::cloud::account::ServerClears>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'a str>,
}

pub(super) fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // Best effort: the URL is already printed.
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
