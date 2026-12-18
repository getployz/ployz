//! How a command ends: the error it prints and the exit code, decided here alone.

use std::{io, process::ExitCode};

use ployz_core::{Hint, RpcErrorCode};
use serde_json::json;

use super::{Json, Mode, error};

pub trait ExitError {
    fn printed_exit(&self) -> Option<u8>;
    fn is_interrupted(&self) -> bool;
    fn is_outcome(&self) -> bool;
    fn code(&self) -> RpcErrorCode;
    fn message(&self) -> String;
    fn causes(&self) -> Vec<String>;
    fn hints(&self) -> Vec<Hint>;
    fn json(&self) -> serde_json::Value;
    fn write_diagnostic(&self, writer: &mut dyn io::Write) -> io::Result<()>;
    fn stdout_write_failed(error: io::Error) -> Self;
}

pub use super::error::PARTIAL_EXIT;

const SUCCESS_EXIT: u8 = 0;

const FAILED_EXIT: u8 = 1;

const USAGE_EXIT: u8 = 2;

/// It stopped for a yes nobody gave: a question nobody was there to answer, or a link nobody approved yet.
pub const APPROVAL_EXIT: u8 = 4;

/// The caller's access refused it.
pub const DENIED_EXIT: u8 = 5;

pub const CHANGES_EXIT: u8 = 6;

pub const CANCELLED_EXIT: u8 = 130;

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
pub fn exit<E: ExitError>(result: Result<(), E>) -> ExitCode {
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
pub fn end<W: io::Write, E: ExitError>(
    result: Result<(), E>,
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
        _ => E::stdout_write_failed(broken),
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
pub fn render<W: io::Write, E: ExitError>(
    failure: &E,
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
        let message = failure.message();
        let _ = error::write(stderr, &message, causes.last().map(String::as_str), &[]);
        let _ = failure.write_diagnostic(stderr);
        for hint in failure.hints() {
            if !error::already_shown(&message, &hint) {
                let _ = error::write_hint(stderr, &hint);
            }
        }
    }
    if failure.is_interrupted() {
        CANCELLED_EXIT
    } else if emitted && !failure.is_outcome() {
        PARTIAL_EXIT
    } else {
        exit_code(&failure.code())
    }
}

/// The exit code for `failure` once a result has printed.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn after_result<E: ExitError>(failure: &E) -> u8 {
    render(
        failure,
        Mode::Plain,
        true,
        &mut Json::new(io::sink()),
        &mut io::sink(),
    )
}

/// What a person sees for `failure` in Plain mode.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn plain<E: ExitError>(failure: &E) -> String {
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
    use super::*;

    #[test]
    fn every_error_code_has_its_exit_code() {
        for (code, expected) in [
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
            assert_eq!(exit_code(&code), expected, "{code}");
        }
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
