//! Bounded retries for safe operations after setup has begun.

pub use ployz_connect::dns::temporary_dns;
pub use ployz_connect::setup_retry::{
    Error, Expected, Notice, Observer, STARTING, WAIT, run, run_expecting,
};
pub use ployz_connect::transport::WaitNotices;

use ployz_core::RpcErrorCode;

use crate::failure::Failure;

impl<E: Into<Failure> + std::error::Error + Send + Sync + 'static> From<Error<E>> for Failure {
    fn from(error: Error<E>) -> Self {
        match error {
            Error::Permanent(error) => error.into(),
            exhausted @ Error::Exhausted { .. } => {
                Self::caused(RpcErrorCode::Unavailable, exhausted.to_string(), exhausted)
            }
        }
    }
}

/// Reqwest categories also contain protocol and TLS failures. Retry only
/// timeouts and concrete connection/transfer failures in their source chain.
#[must_use]
pub fn transient_http(error: &reqwest::Error) -> bool {
    use std::error::Error as _;
    use std::io::ErrorKind;
    if error.is_timeout() {
        return true;
    }
    let mut source = error.source();
    while let Some(cause) = source {
        if cause.downcast_ref::<std::io::Error>().is_some_and(|error| temporary_dns(error) || matches!(error.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof
            | ErrorKind::TimedOut | ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable))
            // ponytail: Hyper hides IncompleteMessage; use its exact text until reqwest exposes an EOF classifier.
            || cause.to_string() == "connection closed before message completed"
        {
            return true;
        }
        source = cause.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::Instant;

    #[tokio::test]
    async fn http_retry_recognizes_temporary_but_not_permanent_dns_failures() {
        struct Resolver(&'static str);
        impl reqwest::dns::Resolve for Resolver {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                let message = self.0;
                Box::pin(async move { Err(std::io::Error::other(message).into()) })
            }
        }
        for (message, retry) in [
            (
                "failed to lookup address information: Temporary failure in name resolution",
                true,
            ),
            ("failed to lookup address information: Try again", true),
            (
                "failed to lookup address information: Name or service not known",
                false,
            ),
            (
                "failed to lookup address information: Non-recoverable failure in name resolution",
                false,
            ),
        ] {
            let http = ployz_core::http_client_builder()
                .no_proxy()
                .dns_resolver(std::sync::Arc::new(Resolver(message)))
                .build()
                .unwrap();
            let error = http
                .get("http://resolver.invalid")
                .send()
                .await
                .unwrap_err();
            assert_eq!(transient_http(&error), retry, "{error:?}");
        }
    }

    #[tokio::test]
    async fn http_retry_accepts_dropped_transfers_but_rejects_malformed_protocol() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        for (reply, retry) in [
            ("", true),
            ("HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nshort", true),
            ("NOT-HTTP\r\n\r\n", false),
            (
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nNOPE\r\n",
                false,
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 2048];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                socket.write_all(reply.as_bytes()).await.unwrap();
            });
            let http = ployz_core::http_client_builder()
                .no_proxy()
                .build()
                .unwrap();
            let error = match http.get(format!("http://{address}")).send().await {
                Ok(response) => response.bytes().await.unwrap_err(),
                Err(error) => error,
            };
            assert_eq!(transient_http(&error), retry, "{error:?}");
            server.await.unwrap();
        }
    }

    #[derive(Debug, thiserror::Error)]
    #[error("{0}")]
    struct Probe(&'static str);

    struct Silent;

    impl Observer for Silent {
        fn waiting(&self, _: &Notice<'_>) {}
    }

    #[derive(Default)]
    struct Recorder(std::cell::RefCell<Vec<String>>);

    impl Observer for Recorder {
        fn waiting(&self, notice: &Notice<'_>) {
            self.0.borrow_mut().push(match notice {
                Notice::Expected(Expected(text)) => format!("expected: {text}"),
                Notice::Retrying {
                    operation,
                    error,
                    seconds_left,
                } => format!("retrying: {operation}: {error}: {seconds_left}s"),
            });
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_failure_tells_the_observer_once_with_the_time_left() {
        let recorder = Recorder::default();
        let mut calls = 0;
        run(
            &mut calls,
            &recorder,
            "probe",
            WAIT,
            |_| true,
            async |calls| {
                *calls += 1;
                if *calls < 4 {
                    Err(Probe("connection refused"))
                } else {
                    Ok(())
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(
            *recorder.0.borrow(),
            ["retrying: probe: connection refused: 60s"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_anticipated_outage_says_so_in_place_of_the_connectivity_warning() {
        let recorder = Recorder::default();
        let mut calls = 0;
        run_expecting(
            &mut calls,
            &recorder,
            "probe",
            Some(Expected("Waiting for the daemon to start…")),
            WAIT,
            |_| true,
            async |calls| {
                *calls += 1;
                if *calls < 4 {
                    Err(Probe("connection refused"))
                } else {
                    Ok(())
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(
            *recorder.0.borrow(),
            ["expected: Waiting for the daemon to start…"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_permanent_error_or_a_first_success_says_nothing() {
        let recorder = Recorder::default();
        run(
            &mut (),
            &recorder,
            "probe",
            WAIT,
            |_| true,
            async |()| Ok::<_, Probe>(()),
        )
        .await
        .unwrap();
        run(
            &mut (),
            &recorder,
            "probe",
            WAIT,
            |_| false,
            async |()| Err::<(), _>(Probe("wrong identity")),
        )
        .await
        .unwrap_err();
        assert!(recorder.0.borrow().is_empty());
    }

    #[test]
    fn a_timeout_is_unavailable_and_a_refusal_keeps_its_own_code() {
        let timeout = Failure::from(Error::Exhausted {
            operation: "Probe".into(),
            wait: WAIT,
            last: Some(crate::connect::ConnectError::EntryNotReady),
            in_flight: false,
        });
        assert_eq!(timeout.report().code, RpcErrorCode::Unavailable);
        assert_eq!(timeout.to_string(), "Probe did not recover within 60s.");
        assert_eq!(
            timeout.causes(),
            [crate::connect::ConnectError::EntryNotReady.to_string()]
        );
        let refused = Failure::from(Error::Permanent(
            crate::connect::ConnectError::ClientRefused,
        ));
        assert_eq!(refused.report().code, RpcErrorCode::Unauthenticated);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_transient_failures_but_stops_on_permanent_errors_and_at_deadline() {
        let mut calls = 0;
        let result = run(
            &mut calls,
            &Silent,
            "probe",
            WAIT,
            |_| true,
            async |calls| {
                *calls += 1;
                if *calls < 3 {
                    Err(Probe("connection refused"))
                } else {
                    Ok(42)
                }
            },
        )
        .await
        .unwrap();
        assert_eq!((result, calls), (42, 3));

        calls = 0;
        let error = run(
            &mut calls,
            &Silent,
            "probe",
            WAIT,
            |_| false,
            async |calls| {
                *calls += 1;
                Err::<(), _>(Probe("wrong identity"))
            },
        )
        .await
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(error.to_string().contains("wrong identity"));

        let started = Instant::now();
        let error = run(
            &mut (),
            &Silent,
            "probe",
            WAIT,
            |_| true,
            async |_| Err::<(), _>(Probe("connection refused")),
        )
        .await
        .unwrap_err();
        assert_eq!(Instant::now() - started, WAIT);
        assert_eq!(error.to_string(), "probe did not recover within 60s.");
        assert_eq!(
            ployz_core::error_chain::causes(&error),
            ["connection refused"]
        );

        let started = Instant::now();
        let error = run(
            &mut (),
            &Silent,
            "probe",
            WAIT,
            |_| true,
            async |_| std::future::pending::<Result<(), Probe>>().await,
        )
        .await
        .unwrap_err();
        assert_eq!(Instant::now() - started, WAIT);
        assert!(ployz_core::error_chain::causes(&error).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn attempts_are_one_second_apart_and_one_more_starts_at_the_deadline() {
        let started = Instant::now();
        let mut starts = Vec::new();
        run(
            &mut starts,
            &Silent,
            "probe",
            WAIT,
            |_| true,
            async |starts| {
                starts.push(Instant::now() - started);
                Err::<(), _>(Probe("connection refused"))
            },
        )
        .await
        .unwrap_err();
        let expected: Vec<_> = (0..=60).map(Duration::from_secs).collect();
        assert_eq!(starts, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn the_deadline_says_whether_it_cut_an_attempt_in_flight() {
        for (hangs_after, cut) in [(None, false), (Some(11), true)] {
            let mut calls = 0;
            let error = run(
                &mut calls,
                &Silent,
                "probe",
                WAIT,
                |_| true,
                async |calls| {
                    *calls += 1;
                    if hangs_after.is_some_and(|after| *calls > after) {
                        std::future::pending::<()>().await;
                    }
                    Err::<(), _>(Probe("connection refused"))
                },
            )
            .await
            .unwrap_err();
            let Error::Exhausted { in_flight, .. } = &error else {
                panic!("expected exhaustion: {error:?}");
            };
            assert_eq!(*in_flight, cut);
            assert_eq!(error.to_string(), "probe did not recover within 60s.");
            assert_eq!(
                ployz_core::error_chain::causes(&error),
                ["connection refused"]
            );
        }
    }
}
