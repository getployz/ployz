//! `ployz key add pk1_…`: trust the key from an install command on this Server, the
//! recovery when no device or passkey this Server trusts can approve another.

use std::path::Path;

use clap::ArgMatches;
use ployz_core::first_key::{FirstKeyFile, LineKey};
use ployz_core::{
    DeviceSet, InspectRequest, MachineLayout, MachineTarget, RpcError, RpcErrorCode, SetKeyRequest,
    op,
};
use serde::Serialize;

use super::{Error, runtime};
use crate::cluster::{Call, fan_out_entry_last};
use crate::first_key_line;

/// `key add` with a `line`: re-arm the First Key before this Server enrolls, or trust the
/// key over the local socket after. It acts on the Server it runs on, so it refuses
/// `--connect` and any host that isn't a Server, naming the command that does it there.
pub(super) fn add(leaf: &ArgMatches, line: &str) -> Result<(), Error> {
    let line = first_key_line::parse(line)?;
    let layout = MachineLayout::production();
    refuse_elsewhere(leaf, layout.data_dir(), &line)?;
    if !first_key_line::enrolled(layout.data_dir())? {
        if !crate::provisioning::process_is_root() {
            return Err(Error::coded(
                RpcErrorCode::Unauthenticated,
                "Run it as root: sudo ployz key add …",
            ));
        }
        first_key_line::rearm(layout.data_dir(), &line)?;
        return crate::ui::finish(
            &Armed {
                waiting: line.hint(),
            },
            || {
                crate::ui::stream(first_key_line::will_trust(&line));
            },
        );
    }
    runtime()?.block_on(add_here(&layout.socket(), line))
}

/// Refuse a `key add` aimed at another host, or run on a host Ployz hasn't set up as a
/// Server: one with neither a data directory nor a First Key beside it.
fn refuse_elsewhere(leaf: &ArgMatches, data_dir: &Path, line: &LineKey) -> Result<(), Error> {
    let server = data_dir.exists() || FirstKeyFile::beside(data_dir).path().exists();
    if crate::cli::connection(leaf).is_none() && server {
        return Ok(());
    }
    let why = if server {
        "ployz key add trusts a key on the Server it runs on, so it takes no --connect."
    } else {
        "ployz key add trusts a key on the Server it runs on, and this computer isn't a Server."
    };
    let elsewhere = match line {
        LineKey::Passkey { passkey } => format!(
            "To trust it on every Server, run this on a computer they trust:\n  {}\nOr run this on each Server:\n  sudo ployz key add {line}",
            crate::handlers::device::passkey::approve_command(passkey.public_key.check_code())
        ),
        LineKey::Device { .. } => format!("Run this on each Server:\n  sudo ployz key add {line}"),
    };
    Err(Error::usage(format!("{why} Nothing changed. {elsewhere}")))
}

/// A key this Server, not yet in a Cluster, will trust to join or found one.
#[derive(Serialize)]
struct Armed {
    waiting: ployz_core::first_key::FirstKeyHint,
}

#[derive(Serialize)]
struct Added {
    #[serde(flatten)]
    set: DeviceSet,
    /// Members that don't trust it yet, or didn't say.
    still_without: Vec<String>,
}

/// Trust `line` on the Server behind the local socket, then name the Members still
/// without it, so none is left out silently.
async fn add_here(socket: &Path, line: LineKey) -> Result<(), Error> {
    let mut client = crate::connect::connect(
        Path::new(&crate::context::default_config_path()),
        Some(&format!("unix://{}", socket.display())),
        None,
    )
    .await?;
    let set = client
        .call::<op::SetKey>(SetKeyRequest { key: line.clone() }, Call::keyed())
        .await?;
    let here = client.entry_machine();
    let others: Vec<_> = client
        .machines()
        .await?
        .into_iter()
        .filter(|observed| Some(observed.machine.id) != here)
        .collect();
    let code = line.code();
    let checked = fan_out_entry_last(
        others
            .iter()
            .filter(|observed| observed.invites_rpc())
            .map(|observed| observed.machine.id),
        None,
        |machine_id| {
            let client = client.clone();
            async move {
                let details = client
                    .call_shared::<op::Inspect>(
                        InspectRequest::default(),
                        Call::once().to(&MachineTarget::from(&machine_id)),
                    )
                    .await
                    .map_err(crate::connect::rpc_error)?;
                Ok::<_, RpcError>(Some(
                    details.devices.iter().any(|key| key.code() == code)
                        || details
                            .passkeys
                            .iter()
                            .any(|trusted| trusted.passkey.code() == code),
                ))
            }
        },
    )
    .await;
    let still_without: Vec<String> = others
        .iter()
        .filter(|observed| {
            !checked
                .successes
                .iter()
                .any(|success| success.machine_id == observed.machine.id && success.value)
        })
        .map(|observed| observed.machine.name.to_string())
        .collect();
    let added = Added { set, still_without };
    crate::ui::finish(&added, || {
        crate::ui::stream(match added.set {
            DeviceSet::AlreadyApproved { .. } => {
                format!("This Server already trusts {}.", line.describe())
            }
            DeviceSet::Approved { .. }
            | DeviceSet::Removed { .. }
            | DeviceSet::NotPresent { .. } => {
                format!("This Server now trusts {}.", line.describe())
            }
        });
        if !added.still_without.is_empty() {
            crate::ui::note(format!(
                "It changes this Server only. Run this on each Server that should trust it, starting with {}:\n  sudo ployz key add {line}",
                added.still_without.join(", ")
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use ployz_core::authority::trusted_key::{PasskeyAlgorithm, RelyingParty};
    use ployz_core::authority::{Passkey, PasskeyAccount, PasskeyPublicKey};
    use ployz_core::first_key::LineKey;

    use super::refuse_elsewhere;

    fn passkey_line() -> LineKey {
        LineKey::Passkey {
            passkey: Passkey {
                credential_id: serde_json::from_value(serde_json::json!("AQID")).unwrap(),
                public_key: PasskeyPublicKey::parse(PasskeyAlgorithm::Eddsa, &[3; 32]).unwrap(),
                account: PasskeyAccount::parse("nick@example.com").unwrap(),
                relying_party: RelyingParty::of(&"https://cloud.example.com".parse().unwrap())
                    .unwrap(),
            },
        }
    }

    fn key_add(line: &LineKey, connect: Option<&str>) -> clap::ArgMatches {
        let line = line.to_string();
        let mut argv = vec!["ployz", "key", "add", line.as_str()];
        argv.extend(
            connect
                .map(|connect| ["--connect", connect])
                .into_iter()
                .flatten(),
        );
        let root = crate::cli::command().try_get_matches_from(argv).unwrap();
        crate::cli::leaf_matches(&root).clone()
    }

    #[test]
    fn a_laptop_is_pointed_at_the_approve_command_instead_of_asked_for_root() {
        let dir = tempfile::tempdir().unwrap();
        let line = passkey_line();
        let LineKey::Passkey { passkey } = &line else {
            unreachable!()
        };
        let refused = refuse_elsewhere(&key_add(&line, None), &dir.path().join("ployz"), &line)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("isn't a Server"), "{refused}");
        assert!(
            refused.contains(&format!(
                "ployz device approve {}",
                passkey.public_key.check_code()
            )),
            "{refused}"
        );
        assert!(!refused.contains("Run it as root"), "{refused}");
    }

    #[test]
    fn a_connection_to_another_host_is_refused_even_on_a_server() {
        let dir = tempfile::tempdir().unwrap();
        let line = passkey_line();
        let matches = key_add(&line, Some("ssh://root@web-1"));
        let refused = refuse_elsewhere(&matches, dir.path(), &line)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("takes no --connect"), "{refused}");
    }

    #[test]
    fn a_server_takes_the_key_itself() {
        let dir = tempfile::tempdir().unwrap();
        let line = passkey_line();
        assert!(refuse_elsewhere(&key_add(&line, None), dir.path(), &line).is_ok());
    }
}
