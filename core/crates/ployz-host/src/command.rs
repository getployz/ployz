use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
};

use super::Error;

/// Whether `name` is an executable file on `PATH`.
#[must_use]
pub fn command_exists(name: &str) -> bool {
    on_path(name).is_some()
}

/// The first executable file named `name` on `PATH`.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| {
            candidate.is_file()
                && candidate
                    .metadata()
                    .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
        })
}

pub(crate) fn run_command(
    stage: impl Into<String>,
    command: &mut Command,
) -> Result<Output, Error> {
    let stage = stage.into();
    let output = command.output().map_err(|source| Error::Spawn { source })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(Error::Command {
            stage,
            message: failure(&output),
        })
    }
}

/// What a failed host command said: its stderr, or its exit status when it printed nothing.
pub(crate) fn failure(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.is_empty() {
        format!("exited with {}", output.status)
    } else {
        stderr
    }
}

pub(crate) fn run_host<const N: usize>(
    stage: &str,
    program: &str,
    args: [&str; N],
) -> Result<Output, Error> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(stage, &mut command)
}

pub(crate) fn systemctl<const N: usize>(stage: &str, args: [&str; N]) -> Result<Output, Error> {
    run_host(stage, "systemctl", args)
}

pub(crate) fn unreadable(stage: &str, message: impl Into<String>) -> Error {
    Error::Command {
        stage: stage.into(),
        message: message.into(),
    }
}

/// A failure to start `program` named after it, rather than run_command's shared stage.
pub(crate) fn naming_program(error: Error, stage: &'static str) -> Error {
    if let Error::Spawn { source } = error {
        return Error::Io { stage, source };
    }
    error
}

/// An error with every cause, as `ployzd` prints the installer's refusals.
pub(crate) fn error_text(error: &Error) -> String {
    ployz_core::error_chain::inline(error)
}
