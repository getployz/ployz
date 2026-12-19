//! Arming the First Key an install line or `ployz key add` carries: the key a fresh Server
//! trusts to found or join its Cluster, written beside the data directory.

use std::fs::OpenOptions;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;

use ployz_core::first_key::{Armed, FirstKey, FirstKeyError, FirstKeyFile, LineKey};
use ployz_core::{Hint, RpcErrorCode};

use crate::failure::Failure;

const TTY: &str = "/dev/tty";

/// Parse the key an install line carries.
///
/// # Errors
/// Refuses text that isn't a key line Ployz printed.
pub fn parse(line: &str) -> Result<LineKey, Failure> {
    LineKey::parse(line).map_err(|_| {
        Failure::usage("A key starts with pk1_. Copy it from the install command again.")
    })
}

/// Arm `line` as the First Key of the Server whose data directory is `data_dir`, as the
/// install line does. A disk with no First Key takes it, and one already waiting for it
/// stays as it is. A disk that already enrolled keeps its own keys, so a spent key there is
/// left alone. Replacing anything else asks at this Server's terminal.
///
/// # Errors
/// Refuses if the Server's state can't be checked, the file can't be read or
/// written, or a replacement isn't confirmed.
pub fn arm(data_dir: &Path, line: &LineKey) -> Result<(), Failure> {
    enrolled(data_dir)?;
    let file = FirstKeyFile::beside(data_dir);
    let held = match file
        .lock()
        .and_then(|held| held.arm(line))
        .map_err(failed)?
    {
        Armed::Created => {
            crate::ui::note(will_trust(line));
            return Ok(());
        }
        Armed::AlreadyWaiting => return Ok(()),
        Armed::Held(held) => held,
    };
    if matches!(held, FirstKey::Spent { .. }) && enrolled(data_dir)? {
        return Ok(());
    }
    replace(&file, data_dir, &held, line)?;
    crate::ui::note(will_trust(line));
    Ok(())
}

/// Re-arm `line` on a disk that hasn't enrolled, as `ployz key add` does there: a disk with
/// no First Key takes it, and replacing one asks at this Server's terminal. The caller
/// reports it.
///
/// # Errors
/// As [`arm`].
pub fn rearm(data_dir: &Path, line: &LineKey) -> Result<(), Failure> {
    let file = FirstKeyFile::beside(data_dir);
    match file
        .lock()
        .and_then(|held| held.arm(line))
        .map_err(failed)?
    {
        Armed::Created | Armed::AlreadyWaiting => Ok(()),
        Armed::Held(held) => replace(&file, data_dir, &held, line),
    }
}

/// What a Server whose First Key is `line` will do with it.
#[must_use]
pub fn will_trust(line: &LineKey) -> String {
    format!(
        "This Server will trust {} when it joins or founds a Cluster, with {}.",
        line.describe(),
        line.grants()
    )
}

/// Whether the disk at `data_dir` has enrolled in a Cluster.
///
/// # Errors
/// A nonempty directory requires an installed daemon that can check its record.
pub fn enrolled(data_dir: &Path) -> Result<bool, Failure> {
    let failed = |error| {
        Failure::caused(
            RpcErrorCode::Internal,
            "Could not check this Server's Machine record.",
            error,
        )
    };
    match std::fs::read_dir(data_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !data_dir.is_symlink() => {
            return Ok(false);
        }
        Err(error) => return Err(failed(error)),
        Ok(mut entries) => {
            if entries.next().is_none() {
                return Ok(false);
            }
        }
    }
    let output = std::process::Command::new(crate::provisioning::INSTALLED_DAEMON)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("check-state")
        .output()
        .map_err(failed)?;
    match (output.status.success(), output.stdout.as_slice()) {
        (true, b"true\n") => Ok(true),
        (true, b"false\n") => Ok(false),
        _ => Err(Failure::conflict(
            "This Server's daemon could not confirm a Machine record from this Ployz release line. Its First Key is unchanged.",
        )),
    }
}

/// Ask at the terminal, with the lock let go, then replace `held` with `line` only if the
/// file still holds it and the disk still hasn't enrolled.
fn replace(
    file: &FirstKeyFile,
    data_dir: &Path,
    held: &FirstKey,
    line: &LineKey,
) -> Result<(), Failure> {
    confirm(held, line)?;
    let locked = file.lock().map_err(failed)?;
    if locked.read().map_err(failed)?.as_ref() != Some(held) || enrolled(data_dir)? {
        return Err(Failure::conflict(
            "This Server's First Key changed while you were confirming. Nothing was replaced. Run the command again.",
        ));
    }
    locked.rearm(line).map_err(failed)
}

/// Show what the line would replace and ask for the new key's code at this Server's own
/// terminal. Never `--yes` or the environment: whoever wrote the line must not answer it.
/// A run that writes JSON is read by a program, so it never asks.
fn confirm(held: &FirstKey, line: &LineKey) -> Result<(), Failure> {
    let code = line.code().to_string();
    let refused = |why: &str| {
        Failure::conflict(format!("{} {why}", holds(held))).hint(Hint::Next(format!(
            "sudo ployz key add {line} at a terminal on this Server"
        )))
    };
    if crate::ui::json() {
        return Err(refused(
            "--json can't ask you to confirm the new key, so nothing changed.",
        ));
    }
    let no_terminal = || refused("No terminal here to confirm the new key, so nothing changed.");
    let Ok(tty) = OpenOptions::new().read(true).write(true).open(TTY) else {
        return Err(no_terminal());
    };
    rustix::termios::tcflush(&tty, rustix::termios::QueueSelector::IFlush)
        .map_err(|_| no_terminal())?;
    let mut out = &tty;
    write!(
        out,
        "{}\nThis Server would trust {} to join or found a Cluster instead. Trust it only if you copied this command yourself.\nType {code} to trust it: ",
        holds(held),
        line.describe(),
    )
    .map_err(|_| no_terminal())?;
    let mut typed = String::new();
    BufReader::new(&tty)
        .read_line(&mut typed)
        .map_err(|_| no_terminal())?;
    if typed.trim() == code {
        Ok(())
    } else {
        Err(
            Failure::conflict(format!("That isn't {code}, so nothing changed."))
                .hint(Hint::Next(format!("sudo ployz key add {line}"))),
        )
    }
}

fn holds(held: &FirstKey) -> String {
    match held {
        FirstKey::Waiting { key } => format!("This Server waits to trust {}.", key.describe()),
        FirstKey::Spent { .. } => "This Server already used its First Key.".to_owned(),
    }
}

fn failed(error: FirstKeyError) -> Failure {
    Failure::caused(
        RpcErrorCode::Internal,
        "Could not use this Server's First Key file.",
        error,
    )
}

#[cfg(test)]
mod tests {
    use ployz_core::DeviceKey;
    use ployz_core::first_key::LineKey;

    #[test]
    fn the_install_line_prompt_says_a_device_gets_full_access() {
        let line = LineKey::Device {
            key: DeviceKey::from_bytes([3; 32]),
        };
        let shown = super::will_trust(&line);
        assert!(shown.contains("full access"), "{shown}");
        assert!(shown.contains(&line.describe()), "{shown}");
    }
}
