//! Tracing subscriber for `journalctl -u ployz`.

use std::{
    env::{self, VarError},
    io,
};

use thiserror::Error;
use tracing_subscriber::{
    EnvFilter, Layer as _,
    filter::{FilterExt as _, filter_fn},
    fmt::MakeWriter,
    layer::SubscriberExt as _,
};

/// Environment variable that raises verbosity without editing the unit file.
pub const ENV: &str = "PLOYZ_LOG";

// hickory-server logs two INFO lines per DNS query, which floods the journal.
const DEFAULT: &str = "info,hickory_server=warn";

/// Invalid `PLOYZ_LOG` / `--log-level` filter.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Parse(#[from] tracing_subscriber::filter::ParseError),
    #[error("{ENV} is not valid Unicode")]
    NotUnicode,
}

/// Which spans a process exports besides its journal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spans {
    /// The daemon's: a traced call's spans go to this Server's Collector.
    Traced,
    JournalOnly,
}

/// Install the journal subscriber. `--log-level` overrides [`ENV`]; either replaces the
/// default, `info` keeping only hickory-server's WARN and ERROR events.
///
/// # Errors
///
/// If the CLI or `PLOYZ_LOG` filter cannot be parsed.
pub fn init(cli: Option<&str>, spans: Spans) -> Result<(), Error> {
    let filter = match env::var(ENV) {
        Ok(value) => directive(cli, Some(&value))?,
        Err(VarError::NotPresent) => directive(cli, None)?,
        Err(VarError::NotUnicode(_)) => return Err(Error::NotUnicode),
    };
    let traces = (spans == Spans::Traced).then(crate::trace::layer).flatten();
    tracing::subscriber::set_global_default(subscriber(filter, io::stderr).with(traces))
        .expect("tracing subscriber already installed");
    Ok(())
}

fn directive(cli: Option<&str>, env: Option<&str>) -> Result<EnvFilter, Error> {
    Ok(EnvFilter::try_new(cli.or(env).unwrap_or(DEFAULT))?)
}

/// The journal, which leaves out the spans [`crate::trace`] exports so a traced call's
/// lines read as an untraced one's.
fn subscriber<W>(
    filter: EnvFilter,
    writer: W,
) -> impl tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span> + Send + Sync
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let journal = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .compact()
        .with_filter(filter.and(filter_fn(|metadata| !crate::trace::exported(metadata))));
    tracing_subscriber::registry().with(journal)
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::{
        io::{self, Write},
        sync::{Arc, Mutex},
    };

    use tracing::subscriber::DefaultGuard;
    use tracing_subscriber::fmt::MakeWriter;

    use super::{directive, subscriber};

    #[derive(Clone, Default)]
    pub struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("capture").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Capture {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    impl Capture {
        #[must_use]
        pub fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("capture")).into_owned()
        }
    }

    /// The journal subscriber at its default level, as this thread's default until the
    /// guard drops, writing into the returned capture.
    #[must_use]
    pub fn capture() -> (Capture, DefaultGuard) {
        let capture = Capture::default();
        let filter = directive(None, None).expect("default filter");
        let guard = tracing::subscriber::set_default(subscriber(filter, capture.clone()));
        (capture, guard)
    }
}

#[cfg(test)]
mod tests {
    use super::{directive, subscriber, test_support::Capture};

    fn emit(cli: Option<&str>, env: Option<&str>, body: impl FnOnce()) -> String {
        let capture = Capture::default();
        let subscriber = subscriber(directive(cli, env).unwrap(), capture.clone());
        tracing::subscriber::with_default(subscriber, body);
        capture.text()
    }

    #[test]
    fn default_info_emits_info_and_hides_debug() {
        let text = emit(None, None, || {
            tracing::info!("visible");
            tracing::debug!("hidden");
        });
        assert!(text.contains("visible"));
        assert!(!text.contains("hidden"));
    }

    #[test]
    fn cli_overrides_env_and_invalid_filter_is_rejected() {
        let text = emit(Some("debug"), Some("error"), || {
            tracing::debug!(socket = "/run/ployz/ployz.sock", "listening");
        });
        assert!(text.contains("listening"));
        assert!(directive(Some("foo=notalevel"), None).is_err());
    }
}
