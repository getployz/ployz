//! How a command ends: the error it prints and the exit code, decided here alone.

use std::{io, process::ExitCode};

use ployz_core::RpcErrorCode;
use serde_json::json;

use super::{Json, Mode, error};
use crate::failure::Failure;

/// A result printed, but some Servers failed or did not answer, so part of it is missing.
pub const PARTIAL_EXIT: u8 = 3;

const SUCCESS_EXIT: u8 = 0;

const FAILED_EXIT: u8 = 1;

const USAGE_EXIT: u8 = 2;

/// It stopped for a yes nobody gave: a question nobody was there to answer, or a link nobody approved yet.
pub(crate) const APPROVAL_EXIT: u8 = 4;

/// `plan --detailed-exit-code` found changes to make.
pub(crate) const CHANGES_EXIT: u8 = 2;

/// The caller's access refused it.
pub(crate) const DENIED_EXIT: u8 = 5;

pub(crate) const CANCELLED_EXIT: u8 = 130;

/// The exit code for an error code: 2 when the command line is wrong, 4 when it waits on
/// a yes, 5 when access refused it, else 1.
#[must_use]
pub fn exit_code(code: &RpcErrorCode) -> u8 {
    match code {
        RpcErrorCode::InvalidArgument | RpcErrorCode::Ambiguous => USAGE_EXIT,
        RpcErrorCode::ConfirmationRequired => APPROVAL_EXIT,
        RpcErrorCode::Unknown(code) if code == ployz_core::APPROVAL_REQUIRED_CODE => APPROVAL_EXIT,
        RpcErrorCode::Unknown(code)
            if code == super::prompt::CHOICE_REQUIRED
                || code == super::prompt::SECRET_REQUIRED
                || code == super::prompt::ALLOWED_NEEDS_CONFIRM =>
        {
            APPROVAL_EXIT
        }
        RpcErrorCode::Unknown(code) if code == ployz_core::FORBIDDEN_CODE => DENIED_EXIT,
        RpcErrorCode::Unsupported
        | RpcErrorCode::NotFound
        | RpcErrorCode::Conflict
        | RpcErrorCode::Unauthenticated
        | RpcErrorCode::Unavailable
        | RpcErrorCode::Internal
        | RpcErrorCode::Unknown(_) => FAILED_EXIT,
    }
}

/// End the process: print the failure, if any, and return its exit code.
#[must_use]
pub fn exit(result: Result<(), Failure>) -> ExitCode {
    super::stream::flush_stdout();
    let code = end(
        result,
        super::stream::take_broken(),
        super::mode(),
        super::emitted(),
        &mut Json::stdout(),
        &mut super::stderr(),
    );
    ExitCode::from(code)
}

/// Print how the command ended and return its exit code. A result that could
/// not be written to stdout fails with that write error, on stderr.
fn end<W: io::Write>(
    result: Result<(), Failure>,
    broken: Option<io::Error>,
    mode: Mode,
    emitted: bool,
    stdout: &mut Json<W>,
    stderr: &mut dyn io::Write,
) -> u8 {
    let Some(broken) = broken else {
        return result.err().map_or(SUCCESS_EXIT, |failure| {
            render(&failure, mode, emitted, stdout, stderr)
        });
    };
    let failure = match result {
        Err(failure) if failure.is_interrupted() => failure,
        _ => Failure::from(broken).context("Could not write the result to stdout."),
    };
    render(
        &failure,
        Mode::Plain,
        false,
        &mut Json::new(io::sink()),
        stderr,
    )
}

/// Print `failure` for `mode` and return its exit code. Once a result is
/// printed, stdout keeps that one object and the failure turns it partial,
/// unless the failure is that result's own outcome.
fn render<W: io::Write>(
    failure: &Failure,
    mode: Mode,
    emitted: bool,
    stdout: &mut Json<W>,
    stderr: &mut dyn io::Write,
) -> u8 {
    if let Some(code) = failure.printed_exit() {
        return if failure.is_interrupted() {
            CANCELLED_EXIT
        } else {
            code
        };
    }
    let report = failure.report();
    // Nothing is left to report a failed write to.
    if mode == Mode::Json && !emitted {
        let mut error = serde_json::Map::from_iter([("error".to_owned(), failure.json())]);
        let (notes, warnings) = super::result::kept();
        for (key, said) in [("notes", notes), ("warnings", warnings)] {
            if !said.is_empty() {
                error.insert(key.to_owned(), json!(said));
            }
        }
        let _ = stdout.write(&error, false);
    } else {
        let causes = failure.causes();
        let _ = error::write(
            stderr,
            &report.message,
            causes.last().map(String::as_str),
            &[],
        );
        if let Some(diagnostic) = failure.diagnostic() {
            let _ = diagnostic.write(stderr);
        }
        for hint in failure.hints() {
            let _ = error::write_hint(stderr, &hint);
        }
    }
    if failure.is_interrupted() {
        CANCELLED_EXIT
    } else if emitted && !failure.is_outcome() {
        PARTIAL_EXIT
    } else {
        exit_code(&report.code)
    }
}

/// The exit code for `failure` once a result has printed.
#[cfg(test)]
pub(crate) fn after_result(failure: &Failure) -> u8 {
    render(
        failure,
        Mode::Plain,
        true,
        &mut Json::new(io::sink()),
        &mut io::sink(),
    )
}

/// What a person sees for `failure` in Plain mode.
#[cfg(test)]
pub(crate) fn plain(failure: &Failure) -> String {
    let mut stderr = anstream::StripStream::new(Vec::new());
    render(
        failure,
        Mode::Plain,
        false,
        &mut Json::new(Vec::new()),
        &mut stderr,
    );
    String::from_utf8(stderr.into_inner()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use ployz_core::RpcError;
    use serde_json::Value;

    use super::*;
    use crate::ui::Table;
    use ployz_core::Hint;

    #[test]
    fn cancellation_survives_context_hints_and_committed_json() {
        let failure = Failure::cancelled()
            .context("Server initialized; ingress deployment incomplete.")
            .hint(crate::cli::retry_hint(
                "ployz server set alpha --accepts-ingress=true",
            ));
        let mut stdout = Json::new(Vec::new());
        let mut stderr = anstream::StripStream::new(Vec::new());
        assert_eq!(
            render(&failure, Mode::Json, true, &mut stdout, &mut stderr),
            130
        );
        assert!(stdout.written().is_empty());
        let text = String::from_utf8(stderr.into_inner()).unwrap();
        assert!(text.contains("Server initialized; ingress deployment incomplete."));
        assert!(text.contains("retry: ployz server set alpha --accepts-ingress=true"));
        assert_eq!(
            failure.report().cause.last().map(String::as_str),
            Some("Cancelled.")
        );
        assert_eq!(
            render(&failure, Mode::Json, false, &mut stdout, &mut Vec::new()),
            130
        );
        let value: Value = serde_json::from_slice(stdout.written()).unwrap();
        assert_eq!(
            value.pointer("/error/message").unwrap(),
            "Server initialized; ingress deployment incomplete."
        );
    }

    struct Ended {
        code: u8,
        stdout: String,
        stderr: String,
    }

    fn end(failure: &Failure, mode: Mode, emitted: bool) -> Ended {
        let mut stdout = Json::new(Vec::new());
        let mut stderr = anstream::StripStream::new(Vec::new());
        let code = render(failure, mode, emitted, &mut stdout, &mut stderr);
        Ended {
            code,
            stdout: String::from_utf8(stdout.written().clone()).unwrap(),
            stderr: String::from_utf8(stderr.into_inner()).unwrap(),
        }
    }

    #[derive(Debug)]
    struct Os;

    impl fmt::Display for Os {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("connection refused (os error 111)")
        }
    }

    impl std::error::Error for Os {}

    #[derive(Debug)]
    struct Tcp(Os);

    impl fmt::Display for Tcp {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("tcp connect error")
        }
    }

    impl std::error::Error for Tcp {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn every_error_code_has_its_exit_code() {
        for (code, exit) in [
            (RpcErrorCode::InvalidArgument, 2),
            (RpcErrorCode::ConfirmationRequired, 4),
            (RpcErrorCode::from("approval_required"), 4),
            (RpcErrorCode::from("choice_required"), 4),
            (RpcErrorCode::from("secret_required"), 4),
            (RpcErrorCode::from("allowed_needs_confirm"), 4),
            (RpcErrorCode::from("forbidden"), 5),
            (RpcErrorCode::Ambiguous, 2),
            (RpcErrorCode::Unsupported, 1),
            (RpcErrorCode::NotFound, 1),
            (RpcErrorCode::Conflict, 1),
            (RpcErrorCode::Unauthenticated, 1),
            (RpcErrorCode::Unavailable, 1),
            (RpcErrorCode::Internal, 1),
            (RpcErrorCode::Unknown("teapot".into()), 1),
        ] {
            let ended = end(&Failure::coded(code.clone(), "Nope."), Mode::Plain, false);
            assert_eq!(ended.code, exit, "{code}");
            assert_eq!(ended.stderr, "error: Nope.\n", "{code}");
            assert_eq!(ended.stdout, "", "{code}");
        }
    }

    #[test]
    fn human_output_prints_the_deepest_cause_and_json_keeps_every_one() {
        let failure = Failure::caused(
            RpcErrorCode::Unavailable,
            "Could not reach Cloud at http://127.0.0.1:9.",
            Tcp(Os),
        )
        .hint(Hint::Next("ployz cloud status".into()));
        let ended = end(&failure, Mode::Interactive, false);
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.stderr,
            "error: Could not reach Cloud at http://127.0.0.1:9.\n  cause: connection refused (os error 111)\nnext: ployz cloud status\n"
        );

        let failure = Failure::caused(
            RpcErrorCode::Unavailable,
            "Could not save the context.",
            Tcp(Os),
        )
        .context("Server removed; local context cleanup failed.");
        assert_eq!(
            end(&failure, Mode::Plain, false).stderr,
            "error: Server removed; local context cleanup failed.\n  cause: connection refused (os error 111)\n"
        );
        let object: Value = serde_json::from_str(&end(&failure, Mode::Json, false).stdout).unwrap();
        assert_eq!(
            object.pointer("/error/cause").unwrap(),
            &json!([
                "Could not save the context.",
                "tcp connect error",
                "connection refused (os error 111)"
            ])
        );
    }

    #[test]
    fn json_prints_one_error_object_on_stdout_and_nothing_on_stderr() {
        let failure = Failure::caused(RpcErrorCode::Unavailable, "Could not reach Cloud.", Os)
            .hint(Hint::Inspect("ployz cloud status".into()));
        let ended = end(&failure, Mode::Json, false);
        assert_eq!(ended.code, 1);
        assert_eq!(ended.stderr, "");
        let object: Value = serde_json::from_str(&ended.stdout).unwrap();
        assert_eq!(
            object,
            json!({ "error": {
                "code": "unavailable",
                "message": "Could not reach Cloud.",
                "cause": ["connection refused (os error 111)"],
                "details": { "inspect": ["ployz cloud status"] },
            }})
        );
    }

    #[test]
    fn json_text_of_a_refusal_carries_every_hint_key_beside_the_other_details() {
        let near_miss = Failure::from(
            RpcError::not_found("No Service wbe in production.").with_details(json!({
                "did_you_mean": "web",
                "valid_children": ["web", "db"],
                "project": "blog",
            })),
        )
        .hint(Hint::Next("ployz ps".into()))
        .hint(Hint::Inspect("ployz service ls".into()))
        .hint(Hint::Inspect("ployz ps -a".into()));
        assert_eq!(
            end(&near_miss, Mode::Json, false).stdout,
            "{\"error\":{\"cause\":[],\"code\":\"not_found\",\"details\":{\"did_you_mean\":\"web\",\
             \"inspect\":[\"ployz service ls\",\"ployz ps -a\"],\"next\":\"ployz ps\",\
             \"project\":\"blog\",\"valid_children\":[\"web\",\"db\"]},\
             \"message\":\"No Service wbe in production.\"}}\n"
        );

        let not_running = Failure::from(crate::operator::OperatorError::NotRunning {
            name: "nope".into(),
            running_in_scope: vec!["web".into()],
        })
        .hint(crate::cli::retry_hint("ployz exec web -- ls"))
        .hint(Hint::Undo("ployz stop web".into()));
        assert_eq!(
            end(&not_running, Mode::Json, false).stdout,
            "{\"error\":{\"cause\":[],\"code\":\"not_found\",\"details\":{\"retry\":\"ployz exec web -- ls\",\
             \"undo\":\"ployz stop web\",\"valid_children\":[\"web\"]},\
             \"message\":\"No running Service \\\"nope\\\"\"}}\n"
        );
    }

    #[test]
    fn hints_from_the_wire_print_after_our_own() {
        let failure = Failure::from(
            RpcError::not_found("No Service nope in production.")
                .with_details(json!({ "valid_children": ["web", "db"] })),
        );
        let ended = end(&failure, Mode::Plain, false);
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.stderr,
            "error: No Service nope in production.\nvalid: web, db\n"
        );
    }

    #[test]
    fn a_carriage_return_shows_as_its_code_and_json_keeps_it_raw() {
        let failure = Failure::from(
            RpcError::conflict("Config app has no file a.txt\r\nIt was removed.")
                .with_details(json!({}))
                .with_causes(vec!["refused a.txt\r\n".into()]),
        );
        let object: Value = serde_json::from_str(&end(&failure, Mode::Json, false).stdout).unwrap();
        assert_eq!(
            object.pointer("/error/message").unwrap(),
            "Config app has no file a.txt\r\nIt was removed."
        );
        assert_eq!(
            object.pointer("/error/cause").unwrap(),
            &json!(["refused a.txt\r\n"])
        );
        assert_eq!(
            end(&failure, Mode::Plain, false).stderr,
            "error: Config app has no file a.txt\\u{d}\nIt was removed.\n  \
             cause: refused a.txt\\u{d}\n"
        );
    }

    #[test]
    fn a_wrapper_that_repeats_its_source_prints_once() {
        let inner = Failure::caused(RpcErrorCode::Internal, "Could not save the context.", Os);
        let failure = inner.context("Server removed; local context cleanup failed.");
        assert_eq!(
            failure.causes(),
            [
                "Could not save the context.",
                "connection refused (os error 111)"
            ]
        );
    }

    #[test]
    fn a_failure_after_a_printed_result_is_partial_and_keeps_stdout() {
        let ended = end(&Failure::usage("Nope."), Mode::Json, true);
        assert_eq!(ended.code, PARTIAL_EXIT);
        assert_eq!(ended.stdout, "");
        assert_eq!(ended.stderr, "error: Nope.\n");
    }

    /// stdout on a full disk.
    struct Full;

    impl io::Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(28))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_result_stdout_could_not_take_fails_once_on_stderr() {
        let mut table = Table::new(["NAME"], "No Services yet.");
        table.row(["web"]);
        assert!(
            table
                .write(&mut super::super::stream::Stdout(Full), false)
                .is_err()
        );
        let mut stdout = Json::new(Vec::new());
        let mut stderr = anstream::StripStream::new(Vec::new());
        let code = super::end(
            Ok(()),
            super::super::stream::take_broken(),
            Mode::Plain,
            true,
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, 1);
        assert!(stdout.written().is_empty());
        assert_eq!(
            String::from_utf8(stderr.into_inner()).unwrap(),
            "error: Could not write the result to stdout.\n  cause: No space left on device (os error 28)\n"
        );
        assert!(super::super::stream::take_broken().is_none());
    }

    #[test]
    fn a_failed_outcome_after_a_printed_result_exits_by_its_code() {
        let failure = Failure::coded(RpcErrorCode::Internal, "Deployment #3 failed.").outcome();
        for mode in [Mode::Json, Mode::Plain] {
            let ended = end(&failure, mode, true);
            assert_eq!(ended.code, 1);
            assert_eq!(ended.stdout, "");
            assert_eq!(ended.stderr, "error: Deployment #3 failed.\n");
        }
        let ended = end(&failure.context("Ship failed."), Mode::Json, true);
        assert_eq!(ended.code, 1);
    }

    #[test]
    fn printed_exits_print_nothing() {
        for (failure, code) in [(Failure::partial(), 3), (Failure::exit(7), 7)] {
            let ended = end(&failure, Mode::Plain, false);
            assert_eq!(ended.code, code);
            assert_eq!(ended.stdout, "");
            assert_eq!(ended.stderr, "");
        }
        assert_eq!(exit(Ok(())), ExitCode::SUCCESS);
    }

    #[test]
    fn color_is_painted_and_stripped_by_the_stream() {
        let mut colored = Vec::new();
        error::write(&mut colored, "Nope.", Some("boom"), &[]).unwrap();
        let colored = String::from_utf8(colored).unwrap();
        assert!(colored.contains("\u{1b}["), "{colored:?}");
        let mut plain = anstream::StripStream::new(Vec::new());
        error::write(&mut plain, "Nope.", Some("boom"), &[]).unwrap();
        assert_eq!(
            String::from_utf8(plain.into_inner()).unwrap(),
            "error: Nope.\n  cause: boom\n"
        );
    }
}
