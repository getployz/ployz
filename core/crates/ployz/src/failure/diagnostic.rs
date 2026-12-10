//! What a failed run found on its Servers, which a Failure carries and prints after the
//! outer command adds its context.

use std::io;

use ployz_agent_tools::{LogText, Withheld};
use ployz_core::{MachineId, QualifiedService, ServiceName};

/// Additional execution evidence printed only after the outer command adds context.
#[derive(Debug, Default)]
pub(crate) struct Diagnostic {
    pub failed_machine: Option<MachineId>,
    /// How a new Container that replaced none failed to start on `failed_machine`. `None`
    /// when the outcome there is unknown, as after a lost connection or a listing that
    /// failed, or when an old Container was brought back in its place.
    pub start_failure: Option<StartFailure>,
    pub failures: Vec<Detail>,
    pub logs: Vec<LogTail>,
    pub compensation: Vec<Detail>,
}

/// How a Deploy's new Container failed to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartFailure {
    /// Docker refused it a port something else holds, so it never ran.
    PortTaken,
    /// Its health check saw it stop, or never turn healthy. It may still run, or run again
    /// under Docker's restart policy, until it's gone from its Server.
    Unhealthy,
}

/// One distinct failed task or observed compensation action.
#[derive(Debug)]
pub(crate) struct Detail {
    pub message: String,
    pub causes: Vec<String>,
}

/// Scrubbed log evidence. `None` means no Container was involved, so there is no log
/// to show or withhold.
#[derive(Debug)]
pub(crate) struct LogTail {
    /// The runtime identity, which a rename keeps; JSON reports it.
    pub service: QualifiedService,
    /// The Service's name now, which the human header shows.
    pub name: ServiceName,
    pub machine: MachineId,
    pub server: String,
    pub log: Option<LogText>,
}

impl Diagnostic {
    pub(crate) fn json(&self) -> serde_json::Value {
        let detail =
            |value: &Detail| serde_json::json!({"message": value.message, "cause": value.causes});
        serde_json::json!({
            "failed_machine": self.failed_machine,
            "failures": self.failures.iter().map(detail).collect::<Vec<_>>(),
            "logs": self.logs.iter().map(|tail| serde_json::json!({"service": tail.service, "machine_id": tail.machine, "server": tail.server, "log": tail.log})).collect::<Vec<_>>(),
            "compensation": self.compensation.iter().map(detail).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn write(&self, writer: &mut dyn io::Write) -> io::Result<()> {
        for failure in &self.failures {
            crate::ui::error::write(
                writer,
                &failure.message,
                failure.causes.last().map(String::as_str),
                &[],
            )?;
        }
        for tail in &self.logs {
            let (service, server) = (&tail.name, &tail.server);
            match &tail.log {
                None => {}
                Some(LogText::Shown(excerpt)) if excerpt.lines().is_empty() => {}
                Some(LogText::Shown(excerpt)) => {
                    let count = excerpt.lines().len();
                    writeln!(writer, "Last {count} log lines from {service} on {server}:")?;
                    for line in excerpt.lines() {
                        writeln!(writer, "  {line}")?;
                    }
                }
                Some(LogText::Withheld {
                    why: why @ Withheld::NoSecretContext,
                }) => writeln!(
                    writer,
                    "Logs from {service} on {server} withheld: {}.",
                    why.reason()
                )?,
                Some(LogText::Withheld {
                    why: Withheld::Unanswered,
                }) => writeln!(writer, "Logs from {service} on {server} unavailable.")?,
                Some(
                    LogText::Unrecognized
                    | LogText::Withheld {
                        why: Withheld::Unrecognized,
                    },
                ) => writeln!(
                    writer,
                    "Logs from {service} on {server} withheld: {}.",
                    Withheld::Unrecognized.reason()
                )?,
            }
        }
        for fact in &self.compensation {
            writeln!(writer, "  {}", fact.message)?;
            if let Some(cause) = fact.causes.last() {
                writeln!(writer, "  cause: {cause}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deploy_report_says_why_logs_were_withheld_in_words() {
        let tail = |log| LogTail {
            service: QualifiedService::parse("shop/web").unwrap(),
            name: ServiceName::parse("web").unwrap(),
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            server: "web-1".to_owned(),
            log: Some(log),
        };
        let diagnostic = Diagnostic {
            failed_machine: None,
            start_failure: None,
            failures: Vec::new(),
            logs: vec![
                tail(LogText::Withheld {
                    why: Withheld::NoSecretContext,
                }),
                tail(LogText::Withheld {
                    why: Withheld::Unanswered,
                }),
            ],
            compensation: Vec::new(),
        };
        let mut written = Vec::new();
        diagnostic.write(&mut written).unwrap();
        assert_eq!(
            String::from_utf8(written).unwrap(),
            "Logs from web on web-1 withheld: Ployz couldn't check the variables for secret values, so it can't hide them.\nLogs from web on web-1 unavailable.\n"
        );
    }
}
