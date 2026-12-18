use std::{
    io::{IsTerminal, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use std::collections::HashMap;
use std::ffi::OsString;

use chrono::{DateTime, Local, SecondsFormat, Utc};
use clap::{Arg, ArgAction, Command};
use clap::{ArgMatches, parser::ValueSource};
use crossterm::terminal;
use ployz_core::{
    ContainerId, ContainerSelector, EnvironmentValues, ExecRequestFrame, ExecResponseFrame,
    FanoutSelector, Hint, LogBody, LogEntry, LogLevel, LogOrigin, LogsOptions, Namespace,
    RpcErrorCode, ServiceSelector, at_levels, log_level, select_service,
};
use ployz_store::{DeploymentId, NamespaceQuery};
use tokio::io::copy_bidirectional;

use crate::{
    cli::{base, log_flags, many, positional, switch, trailing, value},
    cloud::account::StoreCallError,
    cloud::login::LoginError,
    context::Transport,
    operator::{
        OperatorError, asked_machines, exec_container_stopped, exec_options,
        history::{self, StoredLine, StoredStream},
        input::{
            ExecMode, ProxyPorts, ServiceArg, parse_log_time, parse_proxy_ports,
            parse_service_args, parse_tail,
        },
        merge_logs, observe_service_logs, open_exec, open_machine_logs, open_service_logs,
        select_proxy_container,
    },
};

use super::{
    Error, cancellation_on_ctrl_c, leaf_matches, store::scoped, string_values, with_client,
    with_full_client, with_reader,
};

pub(super) fn exec_command(command: Command) -> Command {
    scoped(base(command, "Run a command in a Service's container"))
        .arg(value("container", None).value_name("CONTAINER").help(
            "Which of the Service's Containers, by name or ID prefix [default: a running one]",
        ))
        .arg(switch("detach", Some('d')).help("Start the command and return without waiting"))
        .arg(switch("no-tty", Some('T')).help("Don't give the command a terminal"))
        .arg(positional("service", true).help("Service name"))
        .arg(
            trailing("command")
                .help("The command and its arguments [default: bash, or sh without it]"),
        )
}

pub(super) fn logs_command(command: Command) -> Command {
    scoped(log_flags(base(
        command,
        "Show Service logs; every Service of the Environment when none is named",
    )))
    .arg(
        Arg::new("service-or-container")
            .value_name("SERVICE[:CONTAINER]")
            .num_args(0..)
            .action(ArgAction::Append)
            .help("A Service, or one of its Containers by name or ID prefix"),
    )
    .arg(
        value("deployment", None).value_name("ID").help(
            "Only the containers this Deployment created, in its Environment, running or not",
        ),
    )
    .arg(
        switch("history", None)
            .conflicts_with_all(["follow", "deployment"])
            .help(
                "Read the lines Ployz Cloud stored, up to 30 days, instead of asking the Servers",
            ),
    )
    .arg(
        value("grep", None)
            .value_name("TEXT")
            .requires("history")
            .help(
                "With --history, only lines holding TEXT, ignoring case; Ployz Cloud searches them",
            ),
    )
    .arg(
        many("level", None)
            .value_name("LEVEL")
            .value_parser(crate::cli::choice(LEVELS))
            .help("Only lines at these levels: error, warn, info or debug"),
    )
    .arg(
        switch("build", None)
            .requires("deployment")
            .conflicts_with("level")
            .help("The Deployment's build logs instead: its Git Services' builds, or those named"),
    )
    .after_help(
        "Read from your Servers, each line goes to stdout or stderr, as the container wrote \
         it. Many images log to stderr; add 2>&1 to pipe every line:\n  ployz logs web 2>&1 | \
         grep error\nLogs read through Ployz Cloud, and --build, print every line on stdout.",
    )
}

pub(super) fn ps_command(command: Command) -> Command {
    scoped(base(
        command,
        "List the Environment's containers across Servers",
    ))
    .arg(
        value("sort", None)
            .default_value("service")
            .value_parser(crate::cli::choice(super::service::ProcessOrder::WORDS))
            .help("Order the rows by Service, Server or health"),
    )
}

/// Flags other tools take for a container ID column. `ps` shows one only where two rows
/// would read the same, so an ask for it names where every ID is instead.
const CONTAINER_COLUMN_ASKS: [&str; 11] = [
    "--container",
    "--containers",
    "--wide",
    "-w",
    "--output",
    "-o",
    "--format",
    "--columns",
    "--no-trunc",
    "--quiet",
    "-q",
];

/// `error` for `ployz ps` asked for a CONTAINER column, rewritten to say where the IDs are.
/// clap's partial parse of `args` names the command that rejected the flag, and keeps
/// clap's error when the flag stood where an option's value was due (`--sort --wide`).
pub(super) fn container_column_asked(error: clap::Error, args: &[OsString]) -> clap::Error {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    if error.kind() != ErrorKind::UnknownArgument {
        return error;
    }
    let Some(ContextValue::String(invalid)) = error.get(ContextKind::InvalidArg) else {
        return error;
    };
    let flag = invalid.split('=').next().unwrap_or_default();
    if !CONTAINER_COLUMN_ASKS.contains(&flag) {
        return error;
    }
    let argv = |words: &mut dyn Iterator<Item = &OsString>| {
        std::iter::once(OsString::from("ployz"))
            .chain(words.cloned())
            .collect::<Vec<_>>()
    };
    let Ok(parsed) = crate::cli::compiled()
        .ignore_errors(true)
        .try_get_matches_from(argv(&mut args.iter()))
    else {
        return error;
    };
    let Some(("ps", ps)) = parsed.subcommand() else {
        return error;
    };
    // After `--` the flag is a positional word. Nothing before `ps` takes a hyphen value,
    // so the first bare `--` is ps's own: keep clap's error unless clap still rejects the
    // flag in the words before it.
    if args.iter().any(|arg| arg == "--") {
        let before = crate::cli::compiled()
            .try_get_matches_from(argv(&mut args.iter().take_while(|arg| *arg != "--")));
        let rejected_before = before.err().is_some_and(|before| {
            before.kind() == ErrorKind::UnknownArgument
                && before.get(ContextKind::InvalidArg) == error.get(ContextKind::InvalidArg)
        });
        if !rejected_before {
            return error;
        }
    }
    let value_missing = ps.ids().any(|id| {
        ps.value_source(id.as_str()) == Some(ValueSource::CommandLine)
            && ps
                .get_raw(id.as_str())
                .is_some_and(|values| values.len() == 0)
    });
    if value_missing {
        return error;
    }
    clap::Error::raw(
        ErrorKind::UnknownArgument,
        format!(
            "ployz ps has no '{flag}': it shows a CONTAINER column only where two rows would read the same\n\n  tip: with server access, 'ployz ps --json' lists each container's container_id, which 'ployz exec --container' takes\n"
        ),
    )
}

/// The Namespace the addressed Project and Environment run in, so a bare Service name
/// means that Environment's Service. `None` keeps the whole Cluster in view: nothing
/// was asked for, and no Config Store is reachable, it has no Project yet, or
/// `--connect`/`--context` name a Cluster directly.
pub(super) fn scope(root: &ArgMatches) -> Result<Option<Scoped>, Error> {
    let leaf = leaf_matches(root);
    let environment = super::store::environment(leaf)?;
    let asked = environment.project.is_some() || environment.environment.is_some();
    let direct = crate::cli::connection(leaf).is_some()
        || matches!(leaf.try_get_one::<String>("context"), Ok(Some(_)));
    if !asked && direct && !super::store::local_mode() {
        return Ok(None);
    }
    let Some(store) = super::store::reachable(root)? else {
        return if asked {
            Err(LoginError::SignedOut.into())
        } else {
            Ok(None)
        };
    };
    match store.try_read(&NamespaceQuery { environment }) {
        Ok(view) => Ok(Some(view.into())),
        Err(StoreCallError::Refused(error)) if !asked && error.code == RpcErrorCode::NotFound => {
            Ok(None)
        }
        Err(error) => Err(store.fail(error)),
    }
}

/// The Namespace a live command acts in, and its Services' runtime names by the
/// names they have now.
#[derive(Clone)]
pub(super) struct Scoped {
    pub(super) project: ployz_store::ProjectName,
    /// The Environment's name, for a refusal that names it.
    pub(super) environment: ployz_store::EnvironmentName,
    pub(super) namespace: Namespace,
    pub(super) services:
        std::collections::BTreeMap<ployz_core::ServiceName, ployz_core::ServiceName>,
    /// Every Service in Working State, deployed or not; `None` when the Store did
    /// not say, so no name is known to be wrong.
    pub(super) authored: Option<std::collections::BTreeSet<ployz_core::ServiceName>>,
}

impl From<ployz_store::NamespaceView> for Scoped {
    fn from(view: ployz_store::NamespaceView) -> Self {
        Self {
            project: view.environment.project,
            environment: view.environment.name,
            namespace: view.namespace,
            services: view.services,
            authored: view.authored,
        }
    }
}

impl Scoped {
    /// The name a Service has now, for the runtime name its Containers carry.
    pub(super) fn service_name<'a>(
        &'a self,
        runtime: &'a ployz_core::ServiceName,
    ) -> &'a ployz_core::ServiceName {
        self.services
            .iter()
            .find_map(|(name, other)| (other == runtime).then_some(name))
            .unwrap_or(runtime)
    }

    /// The bare Service Name in `selector` this Environment has neither deployed nor
    /// authored. A removed Service is one, and may still have retained logs.
    pub(super) fn unknown(&self, selector: &ServiceSelector) -> Option<ployz_core::ServiceName> {
        let authored = self.authored.as_ref()?;
        if ployz_core::ServiceId::parse(selector.as_str()).is_ok() {
            return None;
        }
        let name = match ployz_core::QualifiedService::parse(selector.as_str()) {
            Ok(qualified) if qualified.namespace == self.namespace => qualified.name,
            Ok(_) => return None,
            Err(_) => ployz_core::ServiceName::parse(selector.as_str()).ok()?,
        };
        let deployed = self.services.contains_key(&name)
            || self.services.values().any(|runtime| *runtime == name);
        (!deployed && !authored.contains(&name)).then_some(name)
    }

    pub(super) fn not_kept(&self, name: &ployz_core::ServiceName) -> Error {
        Error::not_found(format!(
            "{name} is not in Environment {}, and its logs are not kept. Ployz Cloud keeps the logs of removed Services; sign in to read them.",
            self.environment
        ))
        .hint(self.valid_hint())
    }

    pub(super) fn no_service(&self, name: &ployz_core::ServiceName) -> Error {
        Error::not_found(format!(
            "No Service named {name} in Environment {}",
            self.environment
        ))
        .hint(self.valid_hint())
    }

    fn valid_hint(&self) -> Option<Hint> {
        let valid = self
            .services
            .keys()
            .chain(self.authored.iter().flatten())
            .map(ToString::to_string)
            .collect::<std::collections::BTreeSet<_>>();
        (!valid.is_empty()).then(|| Hint::valid(valid))
    }
}

/// `selector` in `scoped`: a bare Service Name becomes that Namespace's Service, by
/// its runtime name, so a renamed Service is still found.
pub(super) fn in_scope(
    selector: ServiceSelector,
    scoped: Option<&Scoped>,
) -> Result<ServiceSelector, Error> {
    let Some(scoped) = scoped else {
        return Ok(selector);
    };
    let runtime = ployz_core::ServiceName::parse(selector.as_str())
        .ok()
        .and_then(|name| scoped.services.get(&name))
        .map(|runtime| ServiceSelector::parse(runtime.to_string()))
        .transpose()?;
    Ok(runtime
        .unwrap_or(selector)
        .with_namespace(&scoped.namespace)?)
}

/// [`in_scope`] for a command that acts on what runs now, which a Service the
/// Environment does not have cannot be.
pub(super) fn current(
    selector: ServiceSelector,
    scoped: Option<&Scoped>,
) -> Result<ServiceSelector, Error> {
    if let Some(scoped) = scoped
        && let Some(name) = scoped.unknown(&selector)
    {
        return Err(scoped.no_service(&name));
    }
    in_scope(selector, scoped)
}

pub fn exec(root: &ArgMatches, out: crate::ui::Raw) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let typed = leaf
        .get_one::<String>("service")
        .cloned()
        .ok_or_else(|| Error::usage("Service selector is required"))?;
    let service = current(
        ServiceSelector::parse(typed.clone())?,
        scope(root)?.as_ref(),
    )?;
    let container = leaf
        .get_one::<String>("container")
        .filter(|selector| !selector.is_empty())
        .map(|selector| ContainerSelector::parse(selector.as_str()))
        .transpose()?;
    let command: Vec<String> = leaf
        .get_many::<String>("command")
        .map(|values| values.cloned().collect())
        .unwrap_or_default();
    // Another Container runs when this one stopped: the retry lets exec pick it.
    let again = crate::cli::Rerun::again(root).without("container");
    let options = exec_options(
        command,
        ExecMode::resolve(
            leaf.get_flag("detach"),
            leaf.get_flag("no-tty"),
            crate::ui::stdout_is_terminal(),
            std::io::stdin().is_terminal(),
        )?,
    );
    with_full_client(root, |client| {
        Box::pin(async move {
            let tty = options.tty;
            let detach = options.detach;
            let mut session = match open_exec(client, &service, container.as_ref(), options).await {
                Ok(session) => session,
                Err(error) => {
                    if let OperatorError::NotRunningOnAnswered {
                        service,
                        gaps,
                        names,
                    } = &error
                    {
                        let gaps = crate::ui::Gaps::of(gaps).named(names.iter());
                        crate::ui::note(format_args!(
                            "No running container of {service:?} on the Servers that answered."
                        ));
                        crate::ui::printed();
                        gaps.warn();
                        return gaps.outcome().map(|()| out.end()).map_err(Into::into);
                    }
                    return Err(error.into());
                }
            };
            let _raw = tty.then(RawTerminal::enable).transpose()?;
            if tty {
                send_terminal_size(&session.input).await?;
            }
            let _stdin =
                (!detach && stdin_is_readable()).then(|| spawn_stdin(session.input.clone()));
            let resize_task = tty.then(|| spawn_resize(session.input.clone()));
            drop(session.input);
            let ended = forward_exec(&mut session.output, detach, out).await;
            if let Some(task) = resize_task {
                task.abort();
            }
            if detach {
                return ended.map(|_| out.end());
            }
            if !matches!(ended, Ok(0))
                && let Ok(Ok(Some(stopped))) = tokio::time::timeout(
                    EXEC_STOPPED_CHECK,
                    exec_container_stopped(client, &session.target),
                )
                .await
            {
                let hint = if stopped.another_runs {
                    Hint::from(again)
                } else {
                    Hint::Inspect("ployz ps".into())
                };
                return Err(
                    Error::from(OperatorError::ExecContainerStopped { service: typed }).hint(hint),
                );
            }
            match ended? {
                0 => Ok(out.end()),
                exit => Err(Error::exit(u8::try_from(exit).unwrap_or(1))),
            }
        })
    })
}

/// How long a failed exec waits to learn whether its container stopped before it
/// reports the command's own ending instead.
const EXEC_STOPPED_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// Print an exec's output until it ends, and return its exit code; 0 once a
/// detached command is confirmed started.
async fn forward_exec(
    output: &mut crate::operator::ExecOutput,
    detach: bool,
    out: crate::ui::Raw,
) -> Result<i32, Error> {
    let mut written = ExecWriter::default();
    let (mut stdout, mut stderr) = (out.stdout(), out.stderr());
    while let Some(payload) = output.next().await {
        let frame = match payload.map(|payload| ExecResponseFrame::decode(&payload)) {
            Ok(Ok(frame)) => frame,
            Ok(Err(error)) => {
                written.end(None, &mut stdout, &mut stderr)?;
                return Err(error.into());
            }
            Err(error) => {
                written.end(None, &mut stdout, &mut stderr)?;
                return Err(error.into());
            }
        };
        match frame {
            ExecResponseFrame::ExecId(_) if detach => return Ok(0),
            ExecResponseFrame::ExecId(_) => {}
            ExecResponseFrame::Stdout(bytes) => {
                written.output(Stream::Stdout, &bytes, &mut stdout, &mut stderr)?;
            }
            ExecResponseFrame::Stderr(bytes) => {
                written.output(Stream::Stderr, &bytes, &mut stdout, &mut stderr)?;
            }
            ExecResponseFrame::Exit(code) => {
                written.end(Some(code), &mut stdout, &mut stderr)?;
                return Ok(code);
            }
            ExecResponseFrame::Error(error) => {
                written.end(None, &mut stdout, &mut stderr)?;
                return Err(error.into());
            }
        }
    }
    written.end(None, &mut stdout, &mut stderr)?;
    Err(Error::coded(
        RpcErrorCode::Unavailable,
        if detach {
            "Exec stream ended before command start was confirmed"
        } else {
            "Exec stream ended without an exit status"
        },
    ))
}

/// Which of an exec's output streams a frame came on.
#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

/// Writes an exec's output where it belongs. Docker writes why it couldn't start the
/// command, such as a missing binary, into the stdout stream, then ends the exec with 126
/// or 127. So a first stdout frame that reads like that waits for the next frame: the exit
/// it expects sends it to stderr, and anything else to stdout, as the command's own output.
#[derive(Default)]
enum ExecWriter {
    /// No output yet.
    #[default]
    Fresh,
    /// The first frame, which read like Docker's own failure, waiting for what follows.
    Holding(Vec<u8>),
    /// Every later frame goes straight where it came from.
    Streaming,
}

impl ExecWriter {
    fn output(
        &mut self,
        stream: Stream,
        bytes: &[u8],
        stdout: &mut dyn Write,
        stderr: &mut dyn Write,
    ) -> std::io::Result<()> {
        match std::mem::replace(self, Self::Streaming) {
            Self::Fresh
                if matches!(stream, Stream::Stdout)
                    && bytes.starts_with(b"OCI runtime exec failed: ") =>
            {
                *self = Self::Holding(bytes.to_vec());
                return Ok(());
            }
            Self::Holding(held) => write_stdout_frame(stdout, &held)?,
            Self::Fresh | Self::Streaming => {}
        }
        match stream {
            Stream::Stdout => write_stdout_frame(stdout, bytes),
            Stream::Stderr => stderr.write_all(bytes),
        }
    }

    /// Release a held frame once the exec ends, with its exit code when it sent one.
    fn end(
        self,
        code: Option<i32>,
        stdout: &mut dyn Write,
        stderr: &mut dyn Write,
    ) -> std::io::Result<()> {
        match self {
            Self::Holding(held) if matches!(code, Some(126 | 127)) => stderr.write_all(&held),
            Self::Holding(held) => write_stdout_frame(stdout, &held),
            Self::Fresh | Self::Streaming => Ok(()),
        }
    }
}

const LEVELS: &[(&str, LogLevel)] = &[
    ("error", LogLevel::Error),
    ("warn", LogLevel::Warn),
    ("info", LogLevel::Info),
    ("debug", LogLevel::Debug),
];

fn levels(leaf: &ArgMatches) -> Vec<LogLevel> {
    leaf.get_many::<LogLevel>("level")
        .map(|levels| levels.copied().collect())
        .unwrap_or_default()
}

/// Stream Service logs; every Service of the Environment when none is named.
pub fn logs(root: &ArgMatches, out: crate::ui::Lines) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let named = string_values(leaf, "service-or-container");
    let options = log_options(leaf)?;
    if leaf.get_flag("history") {
        return history_logs(root, &named, &options, out).map(|()| out.end());
    }
    let store = leaf
        .get_one::<String>("deployment")
        .is_some()
        .then(|| super::store::store(root))
        .transpose()?;
    let deployment = store
        .as_ref()
        .map(|store| super::deploy::deployment_id(leaf, store, "deployment"))
        .transpose()?;
    if let Some(id) = deployment.as_ref().filter(|_| leaf.get_flag("build")) {
        return build_logs(root, id, &named, out.one_object());
    }
    // A Deployment names its Environment, whatever the scope says.
    let namespace = match (&deployment, &store) {
        (Some(id), Some(store)) => {
            let view = store.read(&ployz_store::DeploymentQuery { id: id.clone() })?;
            Some(Scoped {
                project: view.environment.project,
                environment: view.environment.name,
                namespace: view.namespace,
                services: view.runtime_names,
                authored: None,
            })
        }
        _ => scope(root)?,
    };
    let args = parse_service_args(&named)?;
    // Only Cloud keeps a removed Service's lines, and a stream of them would never end.
    let removed = namespace.as_ref().map_or_else(Vec::new, |scoped| {
        args.iter()
            .filter_map(|arg| scoped.unknown(&arg.service))
            .collect::<Vec<_>>()
    });
    if let (Some(scoped), Some(name)) = (&namespace, removed.first())
        && options.follow
    {
        return Err(scoped.no_service(name));
    }
    let args = args
        .into_iter()
        .filter(|arg| {
            namespace
                .as_ref()
                .is_none_or(|scoped| scoped.unknown(&arg.service).is_none())
        })
        .map(|arg| {
            Ok(ServiceArg {
                service: in_scope(arg.service, namespace.as_ref())?,
                ..arg
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let machines = parse_fanout_selectors(string_values(leaf, "machine"))?;
    let utc = leaf.get_flag("utc");
    let read = LogsOptions {
        tail: docker_tail(leaf, &options),
        ..options
    };
    let fallback = super::cloud_read::LogsAsked {
        scoped: namespace.clone(),
        named: &named,
        deployment: deployment.clone(),
        tail: options.tail,
        since_nanos: options.since_nanos,
        levels: levels(leaf),
        unservable: options.follow
            || options.until_unix_seconds.is_some()
            || !machines.is_empty()
            || args.iter().any(|arg| !arg.containers.is_empty()),
    };
    if args.is_empty() && !removed.is_empty() {
        return removed_logs(
            root,
            namespace.as_ref(),
            &removed,
            &read,
            &machines,
            utc,
            out,
        )
        .map(|()| out.end());
    }
    let (reading_read, reading_machines) = (read.clone(), machines.clone());
    let reading_levels = levels(leaf);
    let asked_services = args
        .iter()
        .filter_map(|arg| ployz_core::QualifiedService::parse(arg.service.as_str()).ok())
        .collect::<Vec<_>>();
    let nothing_running = std::rc::Rc::new(std::cell::Cell::new(false));
    let reading_nothing = nothing_running.clone();
    let credential = with_reader(root, |client| {
        Box::pin(async move {
            let cancellation = cancellation_on_ctrl_c();
            let _parent = cancellation.clone().drop_guard();
            let deployment = deployment.as_ref().map(DeploymentId::as_str);
            let namespace = namespace.as_ref().map(|scoped| &scoped.namespace);
            let reading = Reading {
                machines: &reading_machines,
                args: &args,
                namespace,
                deployment,
                utc,
                levels: &reading_levels,
                nothing_running: &reading_nothing,
                out,
            };
            reading.run(client, reading_read, cancellation).await
        })
    });
    let credential = match credential {
        Err(error)
            if nothing_running.get() && !fallback.unservable && !asked_services.is_empty() =>
        {
            // A Service the Environment has whose containers are gone, as a failed deploy
            // leaves it: Cloud may still hold what it printed. Cloud reads one Environment,
            // so a name in another Namespace keeps the error.
            return match fallback.scoped.as_ref().and_then(|scoped| {
                let names = asked_services
                    .iter()
                    .map(|asked| (asked.namespace == scoped.namespace).then(|| asked.name.clone()))
                    .collect::<Option<Vec<_>>>()?;
                Some(kept_in_cloud(root, scoped, &names, &read, utc, out))
            }) {
                Some(Ok(Some(outcome))) => outcome.map(|()| out.end()),
                Some(Ok(None) | Err(_)) | None => Err(error),
            };
        }
        credential => credential?,
    };
    if let Some(credential) = credential {
        return super::cloud_read::logs(&credential, fallback, out.one_object());
    }
    if removed.is_empty() {
        return Ok(out.end());
    }
    removed_logs(
        root,
        fallback.scoped.as_ref(),
        &removed,
        &read,
        &machines,
        utc,
        out,
    )
    .map(|()| out.end())
}

/// `--history`: what Ployz Cloud stored of the Environment's logs, searched with `--grep`,
/// without asking a Server.
fn history_logs(
    root: &ArgMatches,
    named: &[String],
    options: &LogsOptions,
    out: crate::ui::Lines,
) -> Result<(), Error> {
    let leaf = leaf_matches(root);
    let runtime = super::runtime()?;
    let Some(credential) = super::route::signed_in(&runtime, leaf)? else {
        return Err(Error::usage(
            "--history reads the logs Ployz Cloud stored; sign in with ployz login",
        ));
    };
    let scoped = scope(root)?
        .ok_or_else(|| Error::usage("Name the Environment with --project and --env"))?;
    let services = named
        .iter()
        .map(|named| {
            if named.contains(':') {
                return Err(Error::usage(
                    "Ployz Cloud stores logs by Service, not by container; drop the container",
                ));
            }
            let name = ployz_core::ServiceName::parse(named.as_str())
                .map_err(|refused| Error::usage(refused.to_string()))?;
            Ok(scoped.services.get(&name).cloned().unwrap_or(name))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let wanted = string_values(leaf, "machine");
    // A Server's ID needs no lookup, so it still reads while every Server is down.
    let servers = if wanted
        .iter()
        .any(|wanted| ployz_core::MachineId::parse(wanted.as_str()).is_err())
    {
        super::cloud_read::servers(&credential)?.servers
    } else {
        Vec::new()
    };
    let machines = wanted
        .iter()
        .map(|wanted| {
            if let Ok(id) = ployz_core::MachineId::parse(wanted.as_str()) {
                return Ok(id);
            }
            let named = servers
                .iter()
                .filter(|server| server.name.as_str() == wanted.as_str())
                .collect();
            match ployz_core::NameMatches::from_matches(named) {
                ployz_core::NameMatches::One(server) => Ok(server.machine),
                ployz_core::NameMatches::None => {
                    let known = servers
                        .iter()
                        .map(|server| server.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    Err(Error::usage(format!(
                        "No Server named {wanted}; valid: {known}"
                    )))
                }
                several @ ployz_core::NameMatches::Ambiguous { .. } => {
                    Err(crate::volume::mirror::ambiguous(
                        wanted,
                        several.iter().map(|server| server.machine),
                    ))
                }
            }
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let stored = super::cloud_read::stored_logs(
        &credential,
        &scoped,
        &super::cloud_read::StoredAsked {
            services: &services,
            machines: &machines,
            search: leaf.get_one::<String>("grep").map(String::as_str),
            want: usize::try_from(docker_tail(leaf, options)).unwrap_or(history::READ_ALL),
            since: options.since_nanos,
            until: options
                .until_unix_seconds
                .map(|until| until.saturating_mul(NANOS)),
            levels: &levels(leaf),
        },
    )?;
    if stored.lines.is_empty() {
        crate::ui::note("Ployz Cloud stored no line that matches");
    }
    let utc = leaf.get_flag("utc");
    for line in &stored.lines {
        out.put(&Stored { line, utc })?;
    }
    Ok(())
}

fn removed_logs(
    root: &ArgMatches,
    scoped: Option<&Scoped>,
    removed: &[ployz_core::ServiceName],
    options: &LogsOptions,
    machines: &[FanoutSelector],
    utc: bool,
    out: crate::ui::Lines,
) -> Result<(), Error> {
    let scoped =
        scoped.ok_or_else(|| Error::usage("Name the Environment with --project and --env"))?;
    let runtime = super::runtime()?;
    let Some(credential) = super::route::cloud_runs(&runtime, leaf_matches(root))? else {
        return Err(removed.first().map_or_else(
            || Error::usage("Name a Service"),
            |name| scoped.not_kept(name),
        ));
    };
    if !machines.is_empty() {
        return Err(Error::usage(
            "Ployz Cloud keeps the logs of a removed Service for the whole Environment; drop --machine",
        ));
    }
    let want = usize::try_from(options.tail).map_or(history::READ_ALL, |lines| lines);
    let until = options
        .until_unix_seconds
        .map(|until| until.saturating_mul(NANOS));
    let stored = super::cloud_read::stored_logs(
        &credential,
        scoped,
        &super::cloud_read::StoredAsked {
            services: removed,
            machines: &[],
            search: None,
            want,
            since: options.since_nanos,
            until,
            levels: &levels(leaf_matches(root)),
        },
    )?;
    let Some(first) = stored.missing.first() else {
        for line in &stored.lines {
            out.put(&Stored { line, utc })?;
        }
        return Ok(());
    };
    if stored.lines.is_empty() {
        return Err(scoped.no_service(first));
    }
    for line in &stored.lines {
        out.put(&Stored { line, utc })?;
    }
    for name in &stored.missing {
        crate::ui::warn(format!(
            "No Service named {name} in Environment {}",
            scoped.environment
        ));
    }
    Err(crate::failure::Failure::partial())
}

/// Print what Ployz Cloud kept of `names`, when it holds a line. `None` when this CLI has no
/// Cloud or Cloud holds nothing, so the caller's own error stands.
fn kept_in_cloud(
    root: &ArgMatches,
    scoped: &Scoped,
    names: &[ployz_core::ServiceName],
    options: &LogsOptions,
    utc: bool,
    out: crate::ui::Lines,
) -> Result<Option<Result<(), Error>>, Error> {
    let runtime = super::runtime()?;
    let Some(credential) = super::route::cloud_runs(&runtime, leaf_matches(root))? else {
        return Ok(None);
    };
    let want = usize::try_from(options.tail).map_or(history::READ_ALL, |lines| lines);
    let stored = super::cloud_read::stored_logs(
        &credential,
        scoped,
        &super::cloud_read::StoredAsked {
            services: names,
            machines: &[],
            search: None,
            want,
            since: options.since_nanos,
            until: None,
            levels: &levels(leaf_matches(root)),
        },
    )?;
    if stored.lines.is_empty() {
        return Ok(None);
    }
    for line in &stored.lines {
        out.put(&Stored { line, utc })?;
    }
    Ok(Some(if stored.missing.is_empty() {
        Ok(())
    } else {
        Err(crate::failure::Failure::partial())
    }))
}

/// What one `ployz logs` reads from Docker, across the Servers it asks.
struct Reading<'a> {
    machines: &'a [FanoutSelector],
    args: &'a [ServiceArg],
    namespace: Option<&'a Namespace>,
    deployment: Option<&'a str>,
    utc: bool,
    levels: &'a [LogLevel],
    /// Set when the first look found no container to read, so the caller may ask Cloud.
    nothing_running: &'a std::cell::Cell<bool>,
    out: crate::ui::Lines,
}

const FOLLOW_LOOK: std::time::Duration = std::time::Duration::from_secs(2);

impl Reading<'_> {
    /// Print the lines, and with `--follow` carry on onto the containers that replace the
    /// ones being read, until interrupted.
    async fn run(
        &self,
        client: &mut crate::connect::Client,
        mut options: LogsOptions,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(), Error> {
        let printed = std::cell::RefCell::new(Printed::default());
        let mut gaps = crate::ui::Gaps::default();
        let mut first = true;
        loop {
            let seen_at = Utc::now().timestamp_nanos_opt().unwrap_or(i64::MAX);
            let mut scope = observe_service_logs(client, self.machines).await?;
            scope.resume_from(printed.borrow().last.clone());
            if first {
                gaps = crate::ui::Gaps::default().observed(&scope.unanswered.machines);
            }
            gaps.extend(&scope.unanswered.failures, &scope.unanswered.omissions);
            if first {
                // Before reading, so a missing Service or Container still names the Server that did not answer.
                gaps.warn();
            }
            let running = scope.running();
            let round = cancellation.child_token();
            let _round = round.clone().drop_guard();
            let opened = open_service_logs(
                client,
                &scope,
                self.args,
                self.namespace,
                options.clone(),
                round.clone(),
                self.deployment,
            )
            .await;
            let inputs = match opened {
                Ok(inputs) => inputs,
                Err(
                    OperatorError::NoServices
                    | OperatorError::NoDeploymentContainers
                    | OperatorError::NoContainersOnMachines { .. }
                    | OperatorError::NotRunning { .. },
                ) if !first => {
                    // Nothing answers any more: the Servers that stopped are named, and that is the end.
                    if !gaps.is_complete() {
                        return gaps.outcome().map_err(Into::into);
                    }
                    Vec::new()
                }
                Err(error) => {
                    self.nothing_running.set(
                        first
                            && matches!(
                                error,
                                OperatorError::NotRunning { .. }
                                    | OperatorError::Selector(_)
                                    | OperatorError::NoServices
                                    | OperatorError::NoContainersOnMachines { .. }
                            ),
                    );
                    return Err(error.into());
                }
            };
            let deployments = scope.deployments();
            printed.borrow_mut().begin_round();
            let print = print_logs(
                self.out,
                merge_logs(inputs, round.clone()),
                self.utc,
                &deployments,
                &mut gaps,
                |entry| {
                    printed.borrow_mut().skip(entry)
                        || printable_log_bytes(&entry.body)
                            .is_some_and(|(line, _)| !at_levels(self.levels, line))
                },
                usize::try_from(options.tail)
                    .ok()
                    .filter(|_| !options.follow),
            );
            if !options.follow {
                print.await?;
                return gaps.outcome().map_err(Into::into);
            }
            let until_in = options.until_unix_seconds.map(|until| {
                std::time::Duration::from_secs(
                    u64::try_from(until.saturating_sub(Utc::now().timestamp())).unwrap_or(0),
                )
                .saturating_add(std::time::Duration::from_secs(1))
            });
            let mut fault = None;
            {
                tokio::pin!(print);
                let changed = self.changed(client, &running, &cancellation);
                tokio::pin!(changed);
                let until_reached = async {
                    match until_in {
                        Some(wait) => tokio::time::sleep(wait).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::pin!(until_reached);
                let mut printing = true;
                loop {
                    tokio::select! {
                        result = &mut print, if printing => match result {
                            Ok(()) => printing = false,
                            Err(error) => {
                                fault = Some(error);
                                break;
                            }
                        },
                        () = &mut changed => break,
                        () = &mut until_reached => break,
                    }
                }
            }
            if cancellation.is_cancelled()
                || options
                    .until_unix_seconds
                    .is_some_and(|until| Utc::now().timestamp() >= until)
            {
                return gaps.outcome().map_err(Into::into);
            }
            // A container removed under the stream reads as an error; a replacement that
            // shows up in the next few looks makes it the end of that container's lines.
            if let Some(error) = fault
                && !self.replaced(client, &running, &cancellation).await
            {
                if cancellation.is_cancelled() {
                    return gaps.outcome().map_err(Into::into);
                }
                return Err(error);
            }
            // What replaced a container was made after this look, so reading from it, or
            // from where a running container left off, misses nothing; lines already
            // printed are skipped.
            options = LogsOptions {
                tail: -1,
                since_nanos: Some(seen_at),
                ..options
            };
            first = false;
        }
    }

    /// Whether the containers that run differ from `running` within a few looks.
    async fn replaced(
        &self,
        client: &mut crate::connect::Client,
        running: &std::collections::BTreeSet<ContainerId>,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> bool {
        for _ in 0..12 {
            tokio::select! {
                () = cancellation.cancelled() => return false,
                () = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
            }
            if observe_service_logs(client, self.machines)
                .await
                .is_ok_and(|scope| scope.running() != *running)
            {
                return true;
            }
        }
        false
    }

    /// Resolves once the containers that run differ from `running`, or on interrupt.
    async fn changed(
        &self,
        client: &mut crate::connect::Client,
        running: &std::collections::BTreeSet<ContainerId>,
        cancellation: &tokio_util::sync::CancellationToken,
    ) {
        loop {
            tokio::select! {
                () = cancellation.cancelled() => return,
                () = tokio::time::sleep(FOLLOW_LOOK) => {}
            }
            if observe_service_logs(client, self.machines)
                .await
                .is_ok_and(|scope| scope.running() != *running)
            {
                return;
            }
        }
    }
}

/// Print Deployment `id`'s build logs: each Service in `named`, or every build.
fn build_logs(
    root: &ArgMatches,
    id: &DeploymentId,
    named: &[String],
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let store = super::store::store(root)?;
    let services = if named.is_empty() {
        store
            .read(&ployz_store::DeploymentQuery { id: id.clone() })?
            .builds
            .into_iter()
            .map(|build| build.service)
            .collect()
    } else {
        super::store::service_names(leaf_matches(root), "service-or-container")?
    };
    let builds = services
        .into_iter()
        .map(|service| {
            store.read(&ployz_store::BuildLogQuery {
                deployment: id.clone(),
                service,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    out.reply(&serde_json::json!({ "builds": builds }), || {
        if builds.is_empty() {
            crate::ui::note("That Deployment built nothing.");
        }
        for build in &builds {
            crate::ui::stream(format_args!(
                "== {} from {}: {}",
                build.build.service,
                build
                    .build
                    .commit
                    .as_ref()
                    .map_or("the upload", ployz_store::CommitSha::as_str),
                if build.build.is_interrupted() {
                    "interrupted".to_owned()
                } else {
                    super::store::word(&build.build.status)
                }
            ));
            crate::ui::stream(format_args!("{}", build.log));
        }
    })
    .map_err(Into::into)
}

pub fn machine_logs(root: &ArgMatches, out: crate::ui::Lines) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let services = leaf
        .get_many::<String>("service")
        .map(|values| values.cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let machines = parse_fanout_selectors(string_values(leaf, "machine"))?;
    let options = log_options(leaf)?;
    let utc = leaf.get_flag("utc");
    with_client(root, |client| {
        Box::pin(async move {
            let cancellation = cancellation_on_ctrl_c();
            let _parent = cancellation.clone().drop_guard();
            // A Server that can't take RPC is skipped, so it is named, not silently missing.
            let observed = client.machines().await?;
            let asked = asked_machines(&observed, &machines)?;
            let skipped = observed
                .iter()
                .filter(|machine| asked.contains(&machine.machine.id) && !machine.invites_rpc())
                .map(|machine| machine.machine.id)
                .collect::<Vec<_>>();
            let mut gaps = crate::ui::Gaps::default().observed(&observed);
            gaps.extend(&[], &skipped);
            gaps.warn();
            let inputs =
                open_machine_logs(client, &services, &machines, options, cancellation.clone())
                    .await?;
            print_logs(
                out,
                merge_logs(inputs, cancellation),
                utc,
                &HashMap::new(),
                &mut gaps,
                |_| false,
                None,
            )
            .await?;
            gaps.outcome().map(|()| out.end()).map_err(Into::into)
        })
    })
}

/// Forward a loopback port to a container of the Service that may serve, until interrupted.
pub fn port_forward(root: &ArgMatches, out: crate::ui::Lines) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let service = ServiceSelector::parse(
        leaf.get_one::<String>("service")
            .cloned()
            .ok_or_else(|| Error::usage("Service selector is required"))?,
    )?;
    let service = current(service, scope(root)?.as_ref())?;
    let ports = parse_proxy_ports(
        leaf.get_one::<String>("port")
            .ok_or_else(|| Error::usage("port is required"))?,
    )?;
    with_full_client(root, |client| {
        Box::pin(async move { run_port_forward(client, &service, ports, out).await })
    })
}

async fn run_port_forward(
    client: &mut crate::connect::Client,
    service_selector: &ServiceSelector,
    ports: ProxyPorts,
    out: crate::ui::Lines,
) -> Result<crate::ui::Done, Error> {
    if matches!(client.connection().transport(), Transport::Tcp(_)) {
        return Err(Error::coded(
            ployz_core::RpcErrorCode::Unsupported,
            format!("port-forward is unsupported over {}", client.connection()),
        ));
    }
    let live = client.live_services(EnvironmentValues::Redacted).await?;
    let services = live.services();
    let service = select_service(&services, service_selector)?;
    let container = select_proxy_container(service)?.as_observation();
    let address = container.address.ok_or_else(|| {
        Error::usage(format!(
            "Container {} has no address on the ployz Docker network",
            container.display_name
        ))
    })?;
    let remote = SocketAddr::new(IpAddr::V4(address.0), ports.remote);
    // The address is on the owner's Docker network: only the owner's connection reaches it.
    let owner = container.machine_id;
    let listener = listen(ports.local).await?;
    let local = listener.local_addr()?;
    if crate::ui::json() {
        out.put(&Forwarding(serde_json::json!({
            "local": local,
            "remote": remote,
            "service": service_selector.to_string(),
            "container": container.container_id,
        })))?;
    } else {
        crate::ui::stream(format_args!(
            "Forwarding {local} to {service_selector} ({}) port {}.",
            container.display_name, ports.remote
        ));
        crate::ui::note("Ctrl-C stops it.");
    }
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept() => {
                let (mut local, _) = result?;
                let client = client.clone();
                let remote = remote.to_string();
                connections.spawn(async move {
                    match client.dial_proxy(&owner, "tcp", &remote).await {
                        Ok(mut upstream) => {
                            if let Err(error) = copy_bidirectional(&mut local, &mut upstream).await {
                                crate::ui::warn_cause(format_args!("port-forward connection to {remote} failed"), &error);
                            }
                        }
                        Err(error) => {
                            crate::ui::warn_cause(format_args!("port-forward connection to {remote} failed"), &error);
                            if matches!(error, crate::connect::ConnectError::TunnelNeedsFull) {
                                crate::ui::hint(&super::device::request_hint());
                            }
                        }
                    }
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            result = tokio::signal::ctrl_c() => {
                result?;
                // Dropping the set aborts every open connection and its tunnel.
                return Ok(out.end());
            }
        }
    }
}

struct Forwarding(serde_json::Value);

impl crate::ui::Item for Forwarding {
    fn value(&self) -> Option<serde_json::Value> {
        Some(self.0.clone())
    }

    fn text(&self) -> Option<(Vec<u8>, crate::ui::Std)> {
        None
    }
}

async fn listen(port: u16) -> Result<tokio::net::TcpListener, Error> {
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                Error::conflict(format!("{address} is in use; pick another local port"))
            } else {
                error.into()
            }
        })
}

fn parse_fanout_selectors(values: Vec<String>) -> Result<Vec<FanoutSelector>, Error> {
    Ok(values
        .iter()
        .map(|selector| FanoutSelector::parse(selector.as_str()))
        .collect::<Result<Vec<_>, _>>()?)
}

fn log_options(matches: &ArgMatches) -> Result<LogsOptions, Error> {
    let now = Utc::now().timestamp();
    let options = log_window(matches, now)?;
    // A window with no time in it would print nothing and look like an empty log.
    let since = options.since_nanos.map(|since| since.div_euclid(NANOS));
    match (since, options.until_unix_seconds) {
        (Some(since), Some(until)) if until < since => Err(Error::usage(
            "--until is before --since, so no line fits; swap them",
        )),
        (Some(since), _) if !options.follow && since > now => Err(Error::usage(
            "--since is in the future, so no line fits yet; add --follow to wait for them",
        )),
        _ => Ok(options),
    }
}

const NANOS: i64 = 1_000_000_000;

fn log_window(matches: &ArgMatches, now: i64) -> Result<LogsOptions, Error> {
    let time = |name: &'static str| {
        parse_log_time(
            name,
            matches
                .get_one::<String>(name)
                .map(String::as_str)
                .unwrap_or(""),
            now,
        )
    };
    Ok(LogsOptions {
        follow: matches.get_flag("follow"),
        tail: parse_tail(
            matches
                .get_one::<String>("tail")
                .ok_or_else(|| Error::usage("log tail is required"))?,
        )?,
        since_nanos: time("since")?.map(|since| since.saturating_mul(NANOS)),
        until_unix_seconds: time("until")?,
    })
}

fn docker_tail(matches: &ArgMatches, options: &LogsOptions) -> i32 {
    let explicit = matches.value_source("tail") == Some(ValueSource::CommandLine);
    if explicit || options.since_nanos.is_none() {
        options.tail
    } else {
        -1
    }
}

struct Stored<'a> {
    line: &'a StoredLine,
    utc: bool,
}

impl Stored<'_> {
    fn stderr(&self) -> bool {
        self.line.stream == StoredStream::Stderr
    }

    fn message(&self) -> &str {
        let message = self.line.message.as_str();
        message
            .strip_suffix('\n')
            .map_or(message, |text| text.strip_suffix('\r').unwrap_or(text))
    }

    fn with<R>(&self, read: impl FnOnce(&LogLine<'_>) -> R) -> R {
        let container = self.line.container();
        read(&LogLine {
            time_ns: self.line.timestamp,
            machine: self.line.machine_name.as_str(),
            label: self.line.service.as_str(),
            service: Some(self.line.service.as_str()),
            container: container.as_ref(),
            deployment: None,
            hook: None,
        })
    }
}

impl crate::ui::Item for Stored<'_> {
    fn value(&self) -> Option<serde_json::Value> {
        let text = self.message();
        Some(self.with(|view| {
            view.json(serde_json::json!({
                "stream": if self.stderr() { "stderr" } else { "stdout" },
                "level": log_level(text.as_bytes()),
                "line": text,
                "message": format!("{text}\n"),
            }))
        }))
    }

    fn text(&self) -> Option<(Vec<u8>, crate::ui::Std)> {
        let prefix = self.with(|view| view.prefix(self.utc));
        Some((
            format!("{prefix}{}\n", self.message()).into_bytes(),
            if self.stderr() {
                crate::ui::Std::Err
            } else {
                crate::ui::Std::Out
            },
        ))
    }
}

/// What `-f` printed, so a read that starts again after a redeploy neither repeats nor
/// skips a line.
#[derive(Debug, Default)]
struct Printed {
    last: HashMap<ContainerId, i64>,
    /// `last` as this read began: what it must not print again.
    covered: HashMap<ContainerId, i64>,
}

impl Printed {
    fn begin_round(&mut self) {
        self.covered.clone_from(&self.last);
    }

    /// Whether an earlier read printed `entry`; if not, it is printed now.
    fn skip(&mut self, entry: &LogEntry) -> bool {
        let LogOrigin::Service { container_id, .. } = &entry.metadata.origin else {
            return false;
        };
        let ts = entry.timestamp_unix_nanos;
        if self
            .covered
            .get(container_id)
            .is_some_and(|covered| ts <= *covered)
        {
            return true;
        }
        let last = self.last.entry(*container_id).or_insert(ts);
        *last = (*last).max(ts);
        false
    }
}

/// Print `entries` as they arrive, or, with `keep`, only the newest `keep` once they end.
async fn print_logs(
    out: crate::ui::Lines,
    mut entries: tokio::sync::mpsc::Receiver<Result<LogEntry, crate::operator::LogFault>>,
    utc: bool,
    deployments: &HashMap<ContainerId, String>,
    gaps: &mut crate::ui::Gaps,
    printed: impl Fn(&LogEntry) -> bool,
    keep: Option<usize>,
) -> Result<(), Error> {
    let mut newest = std::collections::VecDeque::new();
    while let Some(entry) = entries.recv().await {
        let entry = match entry {
            Ok(entry) => entry,
            Err(crate::operator::LogFault::Error(error)) => return Err(Error::unavailable(error)),
            Err(crate::operator::LogFault::Stalled(machine_id)) => {
                gaps.stopped(machine_id);
                out.stopped(gaps)?;
                continue;
            }
        };
        if printed(&entry) {
            continue;
        }
        let Some(keep) = keep else {
            out.put(&Live {
                entry: &entry,
                utc,
                deployments,
            })?;
            continue;
        };
        if printable_log_bytes(&entry.body).is_none() {
            continue;
        }
        newest.push_back(entry);
        if newest.len() > keep {
            newest.pop_front();
        }
    }
    newest
        .iter()
        .try_for_each(|entry| {
            out.put(&Live {
                entry,
                utc,
                deployments,
            })
        })
        .map_err(Into::into)
}

struct Live<'a> {
    entry: &'a LogEntry,
    utc: bool,
    deployments: &'a HashMap<ContainerId, String>,
}

impl crate::ui::Item for Live<'_> {
    fn value(&self) -> Option<serde_json::Value> {
        log_line(self.entry, self.deployments)
    }

    fn text(&self) -> Option<(Vec<u8>, crate::ui::Std)> {
        let (message, stderr) = printable_log_bytes(&self.entry.body)?;
        let mut text = LogLine::from_live(self.entry, self.deployments)
            .prefix(self.utc)
            .into_bytes();
        text.extend_from_slice(message);
        let onto = if stderr {
            crate::ui::Std::Err
        } else {
            crate::ui::Std::Out
        };
        Some((text, onto))
    }
}

/// One `--json` log line; heartbeats and stream errors carry no log text.
fn log_line(
    entry: &LogEntry,
    deployments: &HashMap<ContainerId, String>,
) -> Option<serde_json::Value> {
    let (message, stderr) = printable_log_bytes(&entry.body)?;
    let line = message.strip_suffix(b"\n").unwrap_or(message);
    let service_id = match &entry.metadata.origin {
        LogOrigin::Service { service_id, .. } => Some(service_id),
        LogOrigin::Machine { .. } => None,
    };
    Some(
        LogLine::from_live(entry, deployments).json(serde_json::json!({
            "service_id": service_id,
            "stream": if stderr { "stderr" } else { "stdout" },
            "level": log_level(line),
            "line": String::from_utf8_lossy(line),
            "message": String::from_utf8_lossy(message),
        })),
    )
}

/// What a live log entry and a stored line both say about a line: when, from
/// where, and under which hook. The prefix and the `--json` fields they share are
/// built here once.
struct LogLine<'a> {
    time_ns: i64,
    machine: &'a str,
    /// What the prefix calls the source.
    label: &'a str,
    service: Option<&'a str>,
    container: Option<&'a ContainerId>,
    deployment: Option<&'a str>,
    hook: Option<&'a str>,
}

impl<'a> LogLine<'a> {
    fn from_live(entry: &'a LogEntry, deployments: &'a HashMap<ContainerId, String>) -> Self {
        let (service, container, hook) = match &entry.metadata.origin {
            LogOrigin::Service {
                service_name,
                container_id,
                hook,
                ..
            } => (service_name.as_str(), Some(container_id), hook.as_deref()),
            LogOrigin::Machine { service } => (service.as_str(), None, None),
        };
        Self {
            time_ns: entry.timestamp_unix_nanos,
            machine: entry.metadata.machine_name.as_str(),
            label: service,
            service: Some(service),
            container,
            deployment: container
                .and_then(|id| deployments.get(id))
                .map(String::as_str),
            hook,
        }
    }

    /// The header of a printed line: the Service and a `ps`-length container ID;
    /// --json carries the full IDs.
    fn prefix(&self, utc: bool) -> String {
        let container = self.container.map_or_else(String::new, |id| {
            format!("/{}", id.as_str().get(..12).unwrap_or(id.as_str()))
        });
        let hook = self
            .hook
            .map_or_else(String::new, |hook| format!(" ({hook})"));
        format!(
            "{} {} {}{container}{hook} | ",
            format_time(self.time_ns, utc),
            self.machine,
            self.label,
        )
    }

    /// The `--json` fields every line has, with the fields `own` adds.
    fn json(&self, own: serde_json::Value) -> serde_json::Value {
        let mut line = serde_json::json!({
            "timestamp": format_time(self.time_ns, true),
            "ts": json_time(self.time_ns),
            "machine": self.machine,
            "service": self.service,
            "container": self.container,
            "container_id": self.container,
            "deployment": self.deployment,
            "hook": self.hook,
        });
        if let (Some(line), serde_json::Value::Object(own)) = (line.as_object_mut(), own) {
            line.extend(own);
        }
        line
    }
}

fn printable_log_bytes(body: &LogBody) -> Option<(&[u8], bool)> {
    match body {
        LogBody::Stdout(bytes) => Some((bytes, false)),
        LogBody::Stderr(bytes) => Some((bytes, true)),
        LogBody::Heartbeat | LogBody::Error(_) => None,
    }
}

fn format_time(nanos: i64, utc: bool) -> String {
    let Some(time) = utc_time(nanos) else {
        return "0000-00-00T00:00:00Z".into();
    };
    if utc {
        time.to_rfc3339()
    } else {
        time.with_timezone(&Local).to_rfc3339()
    }
}

/// `--json` time: RFC 3339 in UTC with all nine fraction digits, so it sorts as text.
fn json_time(nanos: i64) -> Option<String> {
    utc_time(nanos).map(|time| time.to_rfc3339_opts(SecondsFormat::Nanos, true))
}

fn utc_time(nanos: i64) -> Option<DateTime<Utc>> {
    let seconds = nanos.div_euclid(NANOS);
    let fraction = u32::try_from(nanos.rem_euclid(NANOS)).ok()?;
    DateTime::<Utc>::from_timestamp(seconds, fraction)
}

pub(super) struct RawTerminal;

fn write_stdout_frame(output: &mut dyn Write, bytes: &[u8]) -> std::io::Result<()> {
    output.write_all(bytes)?;
    output.flush()
}

impl RawTerminal {
    pub(super) fn enable() -> Result<Self, Error> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

async fn send_terminal_size(
    sender: &tokio::sync::mpsc::Sender<ployz_core::OpaquePayload>,
) -> Result<(), Error> {
    let (width, height) = terminal::size()?;
    sender
        .send(ExecRequestFrame::Resize { width, height }.encode()?)
        .await
        .map_err(|_| Error::usage("exec request stream closed"))
}

/// Reading terminal stdin from a background process group raises SIGTTIN and
/// stops the whole CLI, so a finished remote command could never terminate the
/// session — `timeout(1)` and most CI harnesses run the CLI in a background
/// group. Skip the reader there; exec then behaves as if stdin were closed.
// ponytail: checked once at exec start; a later Ctrl-Z/bg still stops a
// foreground-started reader, which is ordinary job control.
fn stdin_is_readable() -> bool {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return true;
    }
    rustix::termios::tcgetpgrp(&stdin).is_ok_and(|owner| owner == rustix::process::getpgrp())
}

#[must_use]
struct StdinReader {
    forward: tokio::task::JoinHandle<()>,
}

impl Drop for StdinReader {
    fn drop(&mut self) {
        self.forward.abort();
    }
}

fn spawn_stdin(sender: tokio::sync::mpsc::Sender<ployz_core::OpaquePayload>) -> StdinReader {
    spawn_stdin_reader(std::io::stdin(), sender)
}

fn spawn_stdin_reader(
    mut stdin: impl std::io::Read + Send + 'static,
    sender: tokio::sync::mpsc::Sender<ployz_core::OpaquePayload>,
) -> StdinReader {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let forward = tokio::spawn(async move {
        while let Some(payload) = rx.recv().await {
            if sender.send(payload).await.is_err() {
                return;
            }
        }
    });
    // ponytail: a stalled reader can linger until CLI exit; add cancellable OS I/O if exec becomes reusable.
    drop(std::thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        while let Ok(read) = stdin.read(&mut buffer) {
            if read == 0 {
                return;
            }
            let frame = ExecRequestFrame::Stdin(buffer.split_at(read).0.to_vec());
            let Ok(payload) = frame.encode() else {
                return;
            };
            if tx.blocking_send(payload).is_err() {
                return;
            }
        }
    }));
    StdinReader { forward }
}

#[cfg(unix)]
fn spawn_resize(
    sender: tokio::sync::mpsc::Sender<ployz_core::OpaquePayload>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut resize) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
        else {
            return;
        };
        while resize.recv().await.is_some() {
            let Ok((width, height)) = terminal::size() else {
                return;
            };
            let Ok(payload) = (ExecRequestFrame::Resize { width, height }).encode() else {
                return;
            };
            if sender.send(payload).await.is_err() {
                return;
            }
        }
    })
}

#[cfg(not(unix))]
fn spawn_resize(
    _sender: tokio::sync::mpsc::Sender<ployz_core::OpaquePayload>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async {})
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufWriter, Read},
        sync::mpsc,
        time::Duration,
    };

    use super::*;

    #[test]
    fn a_command_docker_could_not_start_reports_on_stderr() {
        let missing: &[u8] = b"OCI runtime exec failed: exec failed: unable to start container \
            process: exec: \"nope\": executable file not found in $PATH\r\n";
        let written = |frames: &[(Stream, &[u8])], exit: Option<i32>| {
            let (mut writer, mut stdout, mut stderr) =
                (ExecWriter::default(), Vec::new(), Vec::new());
            for (stream, bytes) in frames {
                writer
                    .output(*stream, bytes, &mut stdout, &mut stderr)
                    .unwrap();
            }
            writer.end(exit, &mut stdout, &mut stderr).unwrap();
            (
                String::from_utf8(stdout).unwrap(),
                String::from_utf8(stderr).unwrap(),
            )
        };
        let text = String::from_utf8(missing.to_vec()).unwrap();
        assert_eq!(
            written(&[(Stream::Stdout, missing)], Some(127)),
            (String::new(), text.clone())
        );
        assert_eq!(
            written(&[(Stream::Stdout, missing)], Some(0)),
            (text.clone(), String::new()),
            "a command that prints those words itself keeps them on stdout"
        );
        assert_eq!(
            written(
                &[(Stream::Stdout, missing), (Stream::Stdout, b"more\n")],
                Some(127)
            ),
            (format!("{text}more\n"), String::new()),
            "Docker ends the exec right after its own message"
        );
        assert_eq!(
            written(
                &[(Stream::Stdout, b"hi\n"), (Stream::Stdout, missing)],
                Some(127)
            ),
            (format!("hi\n{text}"), String::new()),
            "only output ahead of any other can be Docker's"
        );
        assert_eq!(
            written(
                &[(Stream::Stderr, b"oops\n"), (Stream::Stdout, b"hi\n")],
                Some(0)
            ),
            ("hi\n".to_owned(), "oops\n".to_owned())
        );
    }

    #[tokio::test]
    async fn a_local_port_in_use_is_named_in_the_refusal() {
        let taken = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = taken.local_addr().unwrap().port();
        let refused = listen(port).await.unwrap_err().report();
        assert_eq!(refused.code, RpcErrorCode::Conflict);
        assert_eq!(
            refused.message,
            format!("127.0.0.1:{port} is in use; pick another local port")
        );
    }

    #[tokio::test]
    async fn redirected_regular_file_stdin_is_framed() {
        let input = include_bytes!("../../Cargo.toml");
        let file = std::fs::File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);

        let _reader = spawn_stdin_reader(file, sender);
        let mut actual = Vec::new();
        while let Some(payload) = receiver.recv().await {
            let ExecRequestFrame::Stdin(bytes) = ExecRequestFrame::decode(&payload).unwrap() else {
                panic!("unexpected stdin frame")
            };
            actual.extend(bytes);
        }
        assert_eq!(actual, input.to_vec());
    }

    #[tokio::test]
    async fn dropping_stdin_reader_closes_the_request_channel_while_read_is_stalled() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let reader = spawn_stdin_reader(
            StalledRead {
                started: started_tx,
                release: release_rx,
            },
            sender,
        );
        tokio::task::spawn_blocking(move || started_rx.recv_timeout(Duration::from_secs(1)))
            .await
            .unwrap()
            .unwrap();
        drop(reader);
        let closed = tokio::time::timeout(Duration::from_secs(1), receiver.recv()).await;
        release_tx.send(()).unwrap();
        assert!(
            matches!(closed, Ok(None)),
            "request stream stayed open after the stdin reader was dropped"
        );
    }

    #[test]
    fn streamed_stdout_frame_is_flushed() {
        let mut output = BufWriter::new(Vec::new());

        write_stdout_frame(&mut output, b"ready").unwrap();

        assert!(output.buffer().is_empty());
        assert_eq!(output.get_ref(), b"ready");
    }

    #[test]
    fn print_logs_never_writes_heartbeat_or_error_as_stdout() {
        assert_eq!(
            printable_log_bytes(&LogBody::Stdout(b"out".to_vec())),
            Some((b"out".as_slice(), false))
        );
        assert_eq!(
            printable_log_bytes(&LogBody::Stderr(b"err".to_vec())),
            Some((b"err".as_slice(), true))
        );
        assert_eq!(printable_log_bytes(&LogBody::Heartbeat), None);
        assert_eq!(printable_log_bytes(&LogBody::Error("nope".into())), None);
    }

    struct StalledRead {
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Read for StalledRead {
        fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
            self.started.send(()).unwrap();
            self.release.recv().unwrap();
            Ok(0)
        }
    }

    #[test]
    fn stalled_stdin_reader_does_not_block_runtime_shutdown() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            runtime.block_on(async {
                let (sender, _receiver) = tokio::sync::mpsc::channel(1);
                let _reader = spawn_stdin_reader(
                    StalledRead {
                        started: started_tx,
                        release: release_rx,
                    },
                    sender,
                );
            });
            drop(runtime);
            finished_tx.send(()).unwrap();
        });

        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let shutdown = finished_rx.recv_timeout(Duration::from_secs(1));
        release_tx.send(()).unwrap();
        worker.join().unwrap();

        assert!(
            shutdown.is_ok(),
            "runtime waited for the stalled stdin read"
        );
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use ployz_core::error_chain;

    #[test]
    fn a_log_window_with_no_time_in_it_is_refused() {
        let options = |args: &[&str]| {
            let root = crate::cli::command().try_get_matches_from(args).unwrap();
            log_options(leaf_matches(&root)).is_ok()
        };
        assert!(!options(&[
            "ployz", "logs", "web", "--since", "1m", "--until", "5m"
        ]));
        assert!(!options(&["ployz", "logs", "web", "--since", "2999-01-01"]));
        assert!(options(&[
            "ployz",
            "logs",
            "web",
            "--since",
            "2999-01-01",
            "-f"
        ]));
        assert!(options(&[
            "ployz", "logs", "web", "--since", "5m", "--until", "1m"
        ]));
    }

    #[test]
    fn since_reads_the_whole_window_and_tail_reads_its_end() {
        let tail = |args: &[&str]| {
            let root = crate::cli::command().try_get_matches_from(args).unwrap();
            let leaf = leaf_matches(&root);
            docker_tail(leaf, &log_options(leaf).unwrap())
        };
        assert_eq!(tail(&["ployz", "logs", "web"]), 100);
        assert_eq!(tail(&["ployz", "logs", "web", "--since", "2h"]), -1);
        assert_eq!(
            tail(&["ployz", "logs", "web", "--since", "2h", "-n", "5"]),
            5
        );
        assert_eq!(tail(&["ployz", "logs", "web", "-n", "all"]), -1);
    }

    #[test]
    fn a_server_that_failed_makes_the_command_partial() {
        let mut gaps = crate::ui::Gaps::default();
        assert!(gaps.outcome().is_ok());
        let failure = ployz_core::MachineFailure {
            machine_id: ployz_core::MachineId::parse("1".repeat(32)).unwrap(),
            error: error_chain::rpc_error(
                RpcErrorCode::Unavailable,
                &std::io::Error::other("ployz-observe is down"),
            ),
        };
        gaps.extend(&[failure.clone(), failure], &[]);
        assert_eq!(gaps.failures.len(), 1);
        let partial = gaps.outcome().unwrap_err();
        assert_eq!(partial.printed_exit(), Some(crate::ui::PARTIAL_EXIT));
    }

    #[tokio::test(start_paused = true)]
    async fn a_followed_server_that_stops_answering_is_named_and_makes_the_follow_partial() {
        let machine = ployz_core::MachineId::parse("1".repeat(32)).unwrap();
        let name = ployz_core::MachineName::parse("web-1").unwrap();
        let mut gaps = crate::ui::Gaps::default().named([(machine, &name)]);
        let silent = crate::operator::LogInput {
            identity: format!("dtest-production/web/web-{}", "06d0".repeat(3)),
            machine,
            stream: Box::pin(futures_util::stream::pending()),
        };
        let entries = merge_logs(vec![silent], tokio_util::sync::CancellationToken::new());
        print_logs(
            crate::ui::Lines::granted(),
            entries,
            true,
            &HashMap::new(),
            &mut gaps,
            |_| false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(gaps.omitted, [machine]);
        assert_eq!(
            gaps.stopped_answering(&machine),
            "web-1 stopped answering; its lines are missing from here on."
        );
        assert_eq!(
            gaps.outcome().unwrap_err().printed_exit(),
            Some(crate::ui::PARTIAL_EXIT)
        );
    }

    #[test]
    fn follow_resumes_each_container_after_its_own_last_printed_line() {
        let container = |c: char| ContainerId::parse(c.to_string().repeat(64)).unwrap();
        let line = |id: char, ts: i64| LogEntry {
            metadata: ployz_core::LogMetadata {
                origin: LogOrigin::Service {
                    service_id: ployz_core::ServiceId::parse("1".repeat(32)).unwrap(),
                    service_name: ployz_core::ServiceName::parse("web").unwrap(),
                    container_id: container(id),
                    hook: None,
                },
                machine_id: ployz_core::MachineId::parse("2".repeat(32)).unwrap(),
                machine_name: ployz_core::MachineName::parse("machine-1").unwrap(),
            },
            timestamp_unix_nanos: ts,
            body: LogBody::Stdout(Vec::new()),
        };
        let mut printed = Printed::default();
        printed.begin_round();
        for (id, ts) in [('a', 100), ('a', 100), ('b', 50)] {
            assert!(!printed.skip(&line(id, ts)));
        }
        printed.begin_round();
        assert!(printed.skip(&line('b', 50)));
        assert!(printed.skip(&line('a', 99)));
        assert!(!printed.skip(&line('a', 101)));
        assert!(!printed.skip(&line('c', 50)));
    }

    /// The Namespace view a Store answers, as JSON, so an older Store's reply can
    /// leave out `authored`.
    fn scoped(authored: Option<&[&str]>) -> Scoped {
        let mut view = serde_json::json!({
            "environment": {
                "id": "00000000-0000-4000-8000-000000000002",
                "project": "shop",
                "name": "production",
                "revision": 1,
            },
            "namespace": "shop-production",
            "services": { "api2": "api" },
        });
        if let (Some(authored), Some(fields)) = (authored, view.as_object_mut()) {
            fields.insert("authored".into(), serde_json::json!(authored));
        }
        serde_json::from_value::<ployz_store::NamespaceView>(view)
            .unwrap()
            .into()
    }

    fn resolve(scoped: &Scoped, selector: &str) -> Result<String, Error> {
        current(ServiceSelector::parse(selector).unwrap(), Some(scoped))
            .map(|selector| selector.to_string())
    }

    #[test]
    fn a_service_is_found_by_its_runtime_name_and_a_typo_is_refused() {
        let scoped = scoped(Some(&["api2", "worker"]));
        assert_eq!(resolve(&scoped, "api2").unwrap(), "shop-production/api");
        assert_eq!(
            resolve(&scoped, "worker").unwrap(),
            "shop-production/worker"
        );
        assert_eq!(resolve(&scoped, "other-ns/api2").unwrap(), "other-ns/api2");
        // Qualified by this Environment's Namespace, a removed Service is as unknown as its bare name.
        assert_eq!(
            resolve(&scoped, "shop-production/web")
                .unwrap_err()
                .to_string(),
            "No Service named web in Environment production"
        );
        assert_eq!(
            resolve(&scoped, "shop-production/api").unwrap(),
            "shop-production/api"
        );
        let id = "a".repeat(32);
        assert_eq!(resolve(&scoped, &id).unwrap(), id);
        let typo = resolve(&scoped, "web").unwrap_err();
        assert_eq!(
            typo.to_string(),
            "No Service named web in Environment production"
        );
        assert_eq!(typo.hints(), [Hint::valid(["api2", "worker"])]);
        // A removed Service's retained logs still read under its bare name.
        assert_eq!(
            in_scope(ServiceSelector::parse("web").unwrap(), Some(&scoped))
                .unwrap()
                .to_string(),
            "shop-production/web"
        );
    }

    #[test]
    fn an_older_store_that_does_not_list_authored_services_refuses_no_name() {
        let scoped = scoped(None);
        assert_eq!(resolve(&scoped, "web").unwrap(), "shop-production/web");
        assert_eq!(resolve(&scoped, "api2").unwrap(), "shop-production/api");
    }

    fn live_of(hook: Option<&str>, body: LogBody) -> LogEntry {
        LogEntry {
            metadata: ployz_core::LogMetadata {
                origin: LogOrigin::Service {
                    service_id: ployz_core::ServiceId::parse("1".repeat(32)).unwrap(),
                    service_name: ployz_core::ServiceName::parse("web").unwrap(),
                    container_id: ContainerId::parse("c".repeat(64)).unwrap(),
                    hook: hook.map(str::to_owned),
                },
                machine_id: ployz_core::MachineId::parse("2".repeat(32)).unwrap(),
                machine_name: ployz_core::MachineName::parse("machine-1").unwrap(),
            },
            timestamp_unix_nanos: 1_700_000_000_123_456_789,
            body,
        }
    }

    const TIME: i64 = 1_700_000_000_123_456_789;

    #[test]
    fn a_stored_line_and_a_live_line_name_the_same_json_fields() {
        let id = ContainerId::parse("c".repeat(64)).unwrap();
        let stored = LogLine {
            time_ns: TIME,
            machine: "machine-1",
            label: "web",
            service: Some("web"),
            container: Some(&id),
            deployment: None,
            hook: None,
        }
        .json(serde_json::Value::Null);
        let live = log_line(
            &live_of(None, LogBody::Stdout(b"hi\n".to_vec())),
            &HashMap::new(),
        )
        .unwrap();
        let shared = |line: &serde_json::Value| {
            ["timestamp", "ts", "machine", "service", "container_id"]
                .map(|field| line[field].clone())
        };
        assert_eq!(shared(&stored), shared(&live));
    }

    #[test]
    fn a_log_line_prefix_names_time_machine_service_container_and_hook() {
        let live = live_of(Some("pre-deploy"), LogBody::Stdout(Vec::new()));
        assert_eq!(
            LogLine::from_live(&live, &HashMap::new()).prefix(true),
            "2023-11-14T22:13:20.123456789+00:00 machine-1 web/cccccccccccc (pre-deploy) | "
        );
        let machine = LogEntry {
            metadata: ployz_core::LogMetadata {
                origin: LogOrigin::Machine {
                    service: ployz_core::MachineLogService::Docker,
                },
                ..live.metadata.clone()
            },
            ..live
        };
        assert_eq!(
            LogLine::from_live(&machine, &HashMap::new()).prefix(true),
            "2023-11-14T22:13:20.123456789+00:00 machine-1 docker | "
        );
    }
}
