//! `ployz private-access`: which Servers run the Tailscale router that gives a tailnet
//! the Cluster's private network, and `on` and `off` to run it everywhere or nowhere.

use std::io::Read;

use clap::{ArgMatches, Command};
use ployz_core::{Hint, MachineFailure, RpcError, RpcErrorCode, authority::Signer};
use tokio_util::sync::CancellationToken;

use super::{Error, leaf_matches, with_client};
use crate::cli::{base, switch};
use crate::private_access::{
    AccessChanged, AccessMachine, MachineAccess, device_approval, key_refused, observe_access,
    seal_key, shown, turn_off, turn_on,
};
use crate::ui::{self, Cell, Gaps, Table};

/// The most a Tailscale auth key holds on stdin. Theirs run about a hundred bytes.
const KEY_LIMIT: usize = 4096;

pub(crate) fn show_command(command: Command) -> Command {
    base(command, "Show which Servers run the Private Access router")
        .long_about("Show which Servers run the Private Access router.")
        .after_help(concat!(
            "Examples:\n",
            "  ployz private-access\n",
            "  ployz private-access --json"
        ))
}

pub(crate) fn on_command(command: Command) -> Command {
    base(
        command,
        "Reach the Cluster's private network from your tailnet",
    )
    .long_about(
        "Run a Tailscale router on every Server so devices on your tailnet reach Services \
         at their private addresses. The auth key is sealed to the Cluster. Approve the \
         route in the Tailscale admin console once. On Linux, run `tailscale up \
         --accept-routes` on each device.",
    )
    .after_help(concat!(
        "Examples:\n",
        "  ployz private-access on\n",
        "  ployz private-access on --auth-key-stdin < auth-key.txt"
    ))
    .arg(
        switch("auth-key-stdin", None)
            .help("Read the Tailscale auth key from stdin instead of asking for it"),
    )
}

pub(crate) fn off_command(command: Command) -> Command {
    base(
        command,
        "Remove the Private Access router and its auth key from every Server",
    )
    .long_about("Remove the Tailscale router and its auth key from every Server.")
    .after_help(concat!(
        "Examples:\n",
        "  ployz private-access off\n",
        "  ployz private-access off --json"
    ))
}

pub(crate) fn show(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    with_client(root, |client| {
        Box::pin(async move {
            let observed = observe_access(client).await?;
            let rows = shown(&observed);
            let gaps = Gaps::of(&observed.listed).named(
                observed
                    .machines
                    .iter()
                    .chain(&observed.skipped)
                    .map(|machine| (machine.id, &machine.name)),
            );
            let table = table(&rows);
            out.fanout("machines", &rows, &gaps, || {
                if rows.iter().any(|row| row.router) {
                    ui::rows(&table);
                } else if gaps.is_complete() {
                    ui::note("No Server runs the Private Access router.");
                    ui::hint(&Hint::Next("ployz private-access on".into()));
                }
            })
            .map_err(Into::into)
        })
    })
}

pub(crate) fn on(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let key = if leaf_matches(root).get_flag("auth-key-stdin") {
        read_key(std::io::stdin())?
    } else {
        ask_key()?
    };
    let config = super::config_path(root)?;
    let device_key = crate::device::key::path(&config);
    let refused_retry = crate::cli::Rerun::again(root).switch("auth-key-stdin");
    with_client(root, |client| {
        Box::pin(async move {
            let seal_to = super::device::seal_to(&config, client).await?;
            let observed = observe_access(client).await?;
            let seal_for = seal_to.key(client, observed.sealing).await?;
            let sealed = seal_key(&seal_for, &key)?;
            let approval = match crate::device::key::load(&device_key)? {
                Some(secret) => Some(device_approval(
                    &Signer::from_seed(&secret),
                    seal_for,
                    &sealed,
                )?),
                None => None,
            };
            let addressed = observed.machines.clone();
            let skipped = observed.skipped;
            let changed = turn_on(
                &*client,
                observed.machines,
                sealed,
                approval,
                &CancellationToken::new(),
            )
            .await;
            let AccessChanged { machines, failures } = changed;
            let refused = failures.iter().any(|failure| key_refused(&failure.error));
            let any_ran = machines.iter().any(|machine| machine.router);
            let gaps = gaps_of(&addressed, &skipped, failures);
            let table = table(&machines);
            let outcome = out.fanout("machines", &machines, &gaps, || {
                if machines.is_empty() && gaps.is_complete() {
                    ui::note("No Server answered.");
                    return;
                }
                ui::rows(&table);
                if any_ran {
                    ui::note(
                        "Approve the route under ployz-router in the Tailscale admin console. \
                         On Linux, run `tailscale up --accept-routes` on each device.",
                    );
                }
            });
            if refused {
                ui::hint(&refused_retry.into());
            }
            outcome.map_err(Into::into)
        })
    })
}

pub(crate) fn off(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    with_client(root, |client| {
        Box::pin(async move {
            let observed = observe_access(client).await?;
            let addressed = observed.machines.clone();
            let skipped = observed.skipped;
            let changed = turn_off(&*client, observed.machines, &CancellationToken::new()).await;
            let gaps = gaps_of(&addressed, &skipped, changed.failures);
            let table = table(&changed.machines);
            out.fanout("machines", &changed.machines, &gaps, || {
                if changed.machines.is_empty() && gaps.is_complete() {
                    ui::note("No Server answered.");
                } else {
                    ui::rows(&table);
                }
            })
            .map_err(Into::into)
        })
    })
}

fn table(rows: &[MachineAccess]) -> Table {
    let mut table = Table::new(["SERVER", "ROUTER"], "No servers answered.");
    for row in rows {
        let router = if row.router {
            Cell::status("running", ui::Tone::Good)
        } else {
            Cell::status("off", ui::Tone::Muted)
        };
        table.row([Cell::from(&row.server), router]);
    }
    table
}

/// The gaps in a change, naming every Machine: one whose answer was a failure has no
/// row and its warning still carries its name, and one the command couldn't reach is
/// named as left out, so the change never reads as complete without it.
fn gaps_of(
    addressed: &[AccessMachine],
    skipped: &[AccessMachine],
    failures: Vec<MachineFailure<RpcError>>,
) -> Gaps {
    Gaps::from_parts(failures, skipped.iter().map(|machine| machine.id).collect()).named(
        addressed
            .iter()
            .chain(skipped)
            .map(|machine| (machine.id, &machine.name)),
    )
}

fn read_key(stdin: impl Read) -> Result<String, Error> {
    let bytes = super::read_bounded(stdin, KEY_LIMIT)
        .map_err(|error| {
            Error::caused(
                RpcErrorCode::InvalidArgument,
                "Could not read the Tailscale auth key from stdin",
                error,
            )
        })?
        .ok_or_else(|| {
            Error::usage(format!(
                "The key on stdin is over {}. Auth keys run about 100 characters.",
                ployz_core::Bytes(KEY_LIMIT as u64).exact()
            ))
        })?;
    let key =
        String::from_utf8(bytes).map_err(|_| Error::usage("The auth key on stdin isn't UTF-8."))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(Error::usage(
            "stdin holds no auth key. Create one in the Tailscale admin console.",
        ));
    }
    Ok(key.to_owned())
}

fn ask_key() -> Result<String, Error> {
    let key = ui::secret(
        "Tailscale auth key",
        |why| {
            Error::secret_required(format!(
                "Ployz can't ask for the auth key, as {why}. Pipe it with --auth-key-stdin."
            ))
        },
        "Cancelled. Private Access stays as it is.",
    )?;
    let key = key.trim();
    if key.is_empty() {
        return Err(Error::usage(
            "The auth key is empty. Create one in the Tailscale admin console.",
        ));
    }
    Ok(key.to_owned())
}

#[cfg(test)]
mod tests {
    use ployz_core::{MachineId, MachineName};

    use super::*;

    #[test]
    fn a_machine_whose_off_failed_is_named_in_its_warning() {
        let id = MachineId::parse("a".repeat(32)).unwrap();
        let machines = vec![AccessMachine {
            id,
            name: MachineName::parse("machine-1").unwrap(),
            supported: true,
        }];
        let failures = vec![MachineFailure {
            machine_id: id,
            error: RpcError::internal(
                "Could not remove Private Access router abc, so this Server is not off yet."
                    .to_owned(),
            ),
        }];
        let gaps = gaps_of(&machines, &[], failures);
        assert!(!gaps.is_complete());
        assert!(
            gaps.stopped_answering(&id).starts_with("machine-1 "),
            "{}",
            gaps.stopped_answering(&id)
        );
    }

    // #5516: a Server that wasn't taking RPCs was left out of `on` and `off` with no
    // word, and the command exited 0.
    #[test]
    fn a_machine_the_change_couldnt_reach_is_named_and_the_change_is_incomplete() {
        let machine = |letter: char, name: &str| AccessMachine {
            id: MachineId::parse(letter.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            supported: true,
        };
        let addressed = [machine('a', "machine-1")];
        let skipped = [machine('b', "machine-2")];
        let gaps = gaps_of(&addressed, &skipped, Vec::new());
        assert!(gaps.outcome().is_err());
        assert_eq!(gaps.name(&skipped[0].id), "machine-2");
    }

    #[test]
    fn a_key_on_stdin_is_trimmed_and_an_empty_or_oversized_one_refused() {
        assert_eq!(
            read_key("  tskey-auth-abc\n".as_bytes()).unwrap(),
            "tskey-auth-abc"
        );
        let empty = read_key("\n".as_bytes()).unwrap_err().report();
        assert_eq!(empty.code, RpcErrorCode::InvalidArgument);
        assert!(empty.message.contains("no auth key"), "{}", empty.message);
        let long = vec![b'a'; KEY_LIMIT + 1];
        let oversized = read_key(long.as_slice()).unwrap_err().report();
        assert!(
            oversized.message.contains("over 4 KiB"),
            "{}",
            oversized.message
        );
    }
}
