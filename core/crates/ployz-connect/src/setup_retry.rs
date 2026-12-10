//! Bounded retries for safe operations after setup has begun.

use std::time::Duration;

use tokio::time::{Instant, sleep, timeout_at};

pub const WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum Error<E> {
    #[error(transparent)]
    Permanent(E),
    #[error("{operation} did not recover within {}s.", wait.as_secs())]
    Exhausted {
        operation: String,
        wait: Duration,
        #[source]
        last: Option<E>,
        /// The deadline ended an attempt still running, which may have taken effect.
        in_flight: bool,
    },
}

/// What to print on the first failure when the caller anticipates the outage.
#[derive(Clone, Copy, Debug)]
pub struct Expected(pub &'static str);

/// The daemon restarts after it enrolls, so a first failed attempt is the expected path,
/// not a reachability problem: this setup reached the same connection moments before (#3371).
pub const STARTING: Expected = Expected("Waiting for the Server's daemon to start…");

/// What a wait says on its first failure, for whoever supplies the [`Observer`] to show.
#[derive(Clone, Copy, Debug)]
pub enum Notice<'a> {
    /// The caller anticipated the outage, such as a daemon restart.
    Expected(Expected),
    /// The outage was not anticipated: the connectivity warning.
    Retrying {
        operation: &'a str,
        error: &'a (dyn std::error::Error + 'static),
        seconds_left: u64,
    },
}

/// Where a wait's notice goes. The wait loop owns when to speak; the observer owns how.
pub trait Observer {
    fn waiting(&self, notice: &Notice<'_>);
}

pub struct WaitNotices;

impl Observer for WaitNotices {
    fn waiting(&self, notice: &Notice<'_>) {
        #[cfg(feature = "ui")]
        match *notice {
            Notice::Expected(Expected(text)) => {
                ployz_ui::note(text);
            }
            Notice::Retrying {
                operation,
                error,
                seconds_left,
            } => ployz_ui::note(retrying_line(operation, error, seconds_left)),
        }
        #[cfg(not(feature = "ui"))]
        let _ = notice;
    }
}

#[cfg(feature = "ui")]
fn retrying_line(
    operation: &str,
    error: &(dyn std::error::Error + 'static),
    seconds: u64,
) -> String {
    if (error.downcast_ref::<crate::transport::ConnectError>())
        .is_some_and(crate::transport::ConnectError::target_unreached)
    {
        return format!(
            "{operation}: its ployzd isn't answering; retrying for up to {seconds}s. If ployzd stopped, start it there with {}.",
            ployz_core::START_PLOYZD
        );
    }
    format!(
        "{operation}: {}; retrying for up to {seconds}s. Check outbound firewall access if this connection is blocked.",
        ployz_core::error_chain::row(error)
    )
}

/// Only pass reads or operations known to be safe to repeat. The deadline also
/// bounds any retries inside the operation; it must not wrap a whole setup flow.
pub async fn run<C, T, E: std::error::Error + 'static>(
    context: &mut C,
    observer: &dyn Observer,
    operation: &str,
    wait: Duration,
    retryable: impl Fn(&E) -> bool,
    attempt: impl AsyncFnMut(&mut C) -> Result<T, E>,
) -> Result<T, Error<E>> {
    run_expecting(context, observer, operation, None, wait, retryable, attempt).await
}

/// [`run`], announcing an anticipated outage, such as a daemon restart, in
/// place of the connectivity warning.
pub async fn run_expecting<C, T, E: std::error::Error + 'static>(
    context: &mut C,
    observer: &dyn Observer,
    operation: &str,
    expected: Option<Expected>,
    wait: Duration,
    retryable: impl Fn(&E) -> bool,
    mut attempt: impl AsyncFnMut(&mut C) -> Result<T, E>,
) -> Result<T, Error<E>> {
    let deadline = Instant::now() + wait;
    let mut last = None;
    let in_flight = loop {
        match timeout_at(deadline, attempt(context)).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) if !retryable(&error) => {
                return Err(Error::Permanent(error));
            }
            Ok(Err(error)) => {
                if last.is_none() {
                    observer.waiting(&match expected {
                        Some(expected) => Notice::Expected(expected),
                        None => Notice::Retrying {
                            operation,
                            error: &error,
                            seconds_left: deadline
                                .saturating_duration_since(Instant::now())
                                .as_secs(),
                        },
                    });
                }
                last = Some(error);
            }
            Err(_) => break true,
        }
        if timeout_at(deadline, sleep(Duration::from_secs(1)))
            .await
            .is_err()
        {
            break false;
        }
    };
    Err(Error::Exhausted {
        operation: operation.to_owned(),
        wait,
        last,
        in_flight,
    })
}
