//! What the Server commands print about a Server: its JSON, the command that takes out one
//! that never joined, and a committed step whose Ingress Proxy did not follow.

use ployz_core::{Hint, Machine, MachineId};
use serde_json::{Value, json};

use crate::failure::Failure as Error;

/// The command that takes out a Server that never joined. By ID, since a rerun of its add
/// can list a second Server under the same name.
pub(crate) fn forget_unarrived(id: MachineId) -> String {
    shell_words::join(["ployz", "server", "forget", id.as_str()])
}

pub(crate) fn machine_json(machine: &Machine) -> Value {
    let mut value = serde_json::to_value(machine).expect("a Machine serializes");
    if let Value::Object(fields) = &mut value {
        fields.insert("public_key".into(), json!(machine.public_key.to_string()));
        if let Some(Value::Object(runtime)) = fields.get_mut("runtime") {
            runtime.remove("sealing");
        }
    }
    omit_published_pool_usage(value.pointer_mut("/runtime/storage/storage"));
    value
}

pub(crate) fn omit_published_pool_usage(storage: Option<&mut Value>) {
    if let Some(Value::Object(storage)) = storage {
        storage.remove("used_bytes");
        storage.remove("free_bytes");
    }
}

pub(crate) fn machine_json_without_capabilities(machine: &Machine) -> Value {
    let mut value = machine_json(machine);
    if let Some(Value::Object(runtime)) = value.get_mut("runtime") {
        runtime.remove("capabilities");
    }
    value
}

pub(crate) fn server_json(machine: &Machine) -> Value {
    json!({ "machine": machine_json_without_capabilities(machine) })
}

/// The headline for a committed step whose Ingress Proxy deploy failed. A failed deploy's
/// own sentence names what its Container did, so it stays on the headline; the one
/// `cause:` line is then the Container's last line.
pub(crate) fn ingress_headline(stem: &str, error: &Error) -> String {
    match error.diagnostic() {
        Some(_) => format!("{stem}: {error}"),
        None => format!("{stem}."),
    }
}

/// Direct ingress diagnostics acquire their command scope before committed output is serialized.
/// Each Server is selected by Machine ID, since a Machine Name may be ambiguous.
pub(crate) fn ingress_hints(error: Error, command: impl Fn(&[&str]) -> crate::cli::Rerun) -> Error {
    let retry = error
        .diagnostic()
        .and_then(|diagnostic| diagnostic.failed_machine)
        .map(|machine| {
            Hint::from(command(&[
                "server",
                "set",
                &machine.to_string(),
                "--accepts-ingress=true",
            ]))
        });
    ingress_log_hints(error, command, ToString::to_string).hint(retry)
}

/// [`ingress_hints`] without the retry, for a failure that has the reader do something else
/// first. `server` selects each Server in the hints.
pub(crate) fn ingress_log_hints(
    mut error: Error,
    command: impl Fn(&[&str]) -> crate::cli::Rerun,
    server: impl Fn(&MachineId) -> String,
) -> Error {
    let Some(diagnostic) = error.diagnostic() else {
        return error;
    };
    let hints = diagnostic
        .logs
        .iter()
        .map(|tail| {
            Hint::Inspect(
                command(&[
                    "logs",
                    &tail.service.to_string(),
                    "--machine",
                    &server(&tail.machine),
                ])
                .line(),
            )
        })
        .collect::<Vec<_>>();
    for hint in hints {
        error = error.hint(hint);
    }
    error
}

/// A committed Server change whose Ingress Proxy follow-up failed: name it, and `then`, the step
/// that finishes it.
pub(crate) fn ingress_incomplete(committed: &str, error: Error, then: Hint) -> Error {
    let headline = ingress_headline(
        &format!("{committed}; the Ingress Proxy did not follow"),
        &error,
    );
    error.context(headline).hint(then)
}

/// The one step left for a person: approve this Server in Ployz Cloud, set apart and last.
pub(crate) fn ask_approval(page: Option<&str>, code: &str) {
    use crate::ui::{self, Tone};
    if ui::json() {
        ui::note(match page {
            Some(page) => format!("Approve this Server at {page}. Its join code is {code}."),
            None => format!("Approve this Server in Ployz Cloud. Its join code is {code}."),
        });
        return;
    }
    let rule = Tone::Muted.paint("─".repeat(42));
    ui::note("");
    ui::note(&rule);
    ui::note(Tone::Name.paint("Next: approve this Server"));
    match page {
        Some(page) => ui::note(format_args!("  {}", Tone::Link.paint(page))),
        None => ui::note("  In Ployz Cloud, under Waiting for approval on the Servers page"),
    }
    ui::note(format_args!("  Join code {code}"));
    ui::note(&rule);
}

/// The wait for that approval: a spinner at a terminal, one line that finishes elsewhere.
pub(crate) struct ApprovalWait {
    spinner: Option<indicatif::ProgressBar>,
    open_line: bool,
}

impl ApprovalWait {
    pub(crate) fn start() -> Self {
        use crate::ui::{self, Mode};
        match ui::mode() {
            Mode::Interactive => {
                let spinner = indicatif::ProgressBar::with_draw_target(
                    None,
                    indicatif::ProgressDrawTarget::stderr(),
                );
                spinner.set_style(
                    indicatif::ProgressStyle::with_template("{spinner} {msg}")
                        .expect("fixed spinner template"),
                );
                spinner.set_message("Waiting for approval…");
                spinner.enable_steady_tick(std::time::Duration::from_millis(100));
                Self {
                    spinner: Some(spinner),
                    open_line: false,
                }
            }
            Mode::Plain => {
                ui::note_inline("Waiting for approval in Ployz Cloud… ");
                Self {
                    spinner: None,
                    open_line: true,
                }
            }
            Mode::Json => Self {
                spinner: None,
                open_line: false,
            },
        }
    }

    pub(crate) fn approved(mut self) {
        use crate::ui::{self, Tone};
        if let Some(spinner) = self.spinner.take() {
            spinner.finish_and_clear();
            ui::note(format_args!(
                "{} Approved. Joining your Cluster…",
                Tone::Good.paint("✔")
            ));
        } else if std::mem::take(&mut self.open_line) {
            ui::note("approved.");
        } else {
            ui::note("Approved. Joining your Cluster.");
        }
    }
}

impl Drop for ApprovalWait {
    fn drop(&mut self) {
        if let Some(spinner) = self.spinner.take() {
            spinner.finish_and_clear();
        }
        if self.open_line {
            crate::ui::note("");
        }
    }
}
