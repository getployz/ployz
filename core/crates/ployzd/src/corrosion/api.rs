use std::{io, net::SocketAddr, pin::Pin, sync::Arc, time::Duration};

use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt};
use reqwest::{Client, Url, header};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::Value;
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    io::StreamReader,
};
use tracing::Instrument as _;

use super::Error;

/// Requests this client keeps in flight at once on each of Corrosion's query and
/// transaction routes. Corrosion sheds every request past 128 in flight on a
/// route with an immediate 503, and a Deploy's rotation guards can fan out far
/// more reads than that. Each route gets its own gate, so writes never queue
/// behind a burst of reads.
const MAX_IN_FLIGHT: usize = 32;

/// Every caller shares one HTTP/2 connection, and a timed-out request leaves it
/// pooled. Pinging it lets hyper close a connection that has gone silent, failing
/// its streams so the next request dials a fresh one within about 20s.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Statement {
    query: String,
    params: Vec<Value>,
}

impl Statement {
    pub(crate) fn new(query: impl Into<String>, params: impl IntoIterator<Item = Value>) -> Self {
        Self {
            query: query.into(),
            params: params.into_iter().collect(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ApiClient {
    base_url: Url,
    client: Client,
    queries: Arc<tokio::sync::Semaphore>,
    transactions: Arc<tokio::sync::Semaphore>,
}

impl ApiClient {
    pub(crate) fn new(address: SocketAddr, token: &str) -> Result<Self, Error> {
        Self::from_builder(address, token, |builder| builder.http2_prior_knowledge())
    }

    #[cfg(test)]
    pub(crate) fn http1(address: SocketAddr, token: &str) -> Result<Self, Error> {
        Self::from_builder(address, token, |builder| builder)
    }

    fn from_builder(
        address: SocketAddr,
        token: &str,
        configure: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> Result<Self, Error> {
        let base_url = Url::parse(&format!("http://{address}"))
            .map_err(|error| Error::Protocol(ployz_core::error_chain::inline(&error)))?;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|error| Error::Protocol(ployz_core::error_chain::inline(&error)))?,
        );
        let retry = reqwest::retry::for_host(address.ip().to_string())
            .max_retries_per_request(2)
            .classify_fn(|request| {
                if request.error().is_some() {
                    request.retryable()
                } else {
                    request.success()
                }
            });
        let client = configure(ployz_core::http_client_builder())
            .connect_timeout(Duration::from_secs(3))
            .http2_keep_alive_interval(KEEP_ALIVE_INTERVAL)
            .http2_keep_alive_timeout(KEEP_ALIVE_TIMEOUT)
            .http2_keep_alive_while_idle(true)
            .default_headers(headers)
            .retry(retry)
            .build()?;
        Ok(Self {
            base_url,
            client,
            queries: Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT)),
            transactions: Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT)),
        })
    }

    /// Run one request under the I/O timeout, counting the wait for an in-flight
    /// slot against it. A wait that runs out names this daemon's own queue, not
    /// Corrosion.
    async fn bounded<T>(
        gate: &tokio::sync::Semaphore,
        request: impl std::future::Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let deadline = tokio::time::Instant::now() + super::IO_TIMEOUT;
        let permit = tokio::time::timeout_at(deadline, gate.acquire()).await;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let (Ok(permit), false) = (permit, remaining.is_zero()) else {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for a free Corrosion request slot",
            )));
        };
        let _permit = permit.expect("the semaphore is never closed");
        tokio::time::timeout(remaining, request)
            .await
            .unwrap_or_else(|_| {
                Err(Error::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Corrosion I/O timed out",
                )))
            })
    }

    pub(crate) async fn execute(
        &self,
        statements: impl IntoIterator<Item = Statement>,
    ) -> Result<(), Error> {
        self.execute_counted(statements).await.map(drop)
    }

    /// Run `statements` as one transaction, answering how many rows each one changed.
    pub(crate) async fn execute_counted(
        &self,
        statements: impl IntoIterator<Item = Statement>,
    ) -> Result<Vec<usize>, Error> {
        let statements = statements.into_iter().collect::<Vec<_>>();
        let span = tracing::info_span!(
            target: crate::trace::TARGET,
            "store.write",
            store.statements = statements.len(),
            store.commit_ms = tracing::field::Empty,
        );
        Box::pin(self.execute_in(statements).instrument(span.clone()))
            .await
            .inspect(|(_, commit)| {
                span.record("store.commit_ms", commit * 1000.0);
            })
            .map(|(counts, _)| counts)
    }

    /// [`Self::execute_counted`], with Corrosion's own time for the transaction in seconds,
    /// its commit and fsync included.
    async fn execute_in(&self, statements: Vec<Statement>) -> Result<(Vec<usize>, f64), Error> {
        // ponytail: finite query responses are buffered; stream events if store size makes this measurable.
        let (status, body) = Self::bounded(&self.transactions, async {
            crate::faults::slow(crate::faults::Slow::Fsync).await;
            let response = self
                .client
                .post(self.base_url.join("v1/transactions").expect("static path"))
                .json(&statements)
                .send()
                .await?;
            let status = response.status();
            let body = response.bytes().await?;
            Ok::<_, Error>((status, body))
        })
        .await?;
        let decoded = serde_json::from_slice::<ExecResponse>(&body);
        if !status.is_success() {
            return Err(decoded
                .ok()
                .and_then(|response| {
                    response
                        .results
                        .into_iter()
                        .find_map(|result| match result {
                            ExecResult::Error { error } => Some(error),
                            ExecResult::Executed { .. } => None,
                        })
                })
                .map_or_else(
                    || Error::Api(format!("HTTP {status}: {}", String::from_utf8_lossy(&body))),
                    Error::Api,
                ));
        }
        let decoded = decoded?;
        let mut counts = Vec::new();
        let mut errors = Vec::new();
        for result in decoded.results {
            match result {
                ExecResult::Executed { rows_affected, .. } => counts.push(rows_affected),
                ExecResult::Error { error } => errors.push(error),
            }
        }
        if errors.is_empty() {
            Ok((counts, decoded.time))
        } else {
            Err(Error::Api(errors.join("; ")))
        }
    }

    pub(crate) async fn query(&self, statement: Statement) -> Result<QueryResult, Error> {
        let (status, body) = Self::bounded(&self.queries, async {
            let response = self
                .client
                .post(self.base_url.join("v1/queries").expect("static path"))
                .json(&statement)
                .send()
                .await?;
            let status = response.status();
            let body = response.bytes().await?;
            Ok::<_, Error>((status, body))
        })
        .await?;
        if !status.is_success() {
            return Err(Error::Api(format!(
                "HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            )));
        }

        let mut columns = None;
        let mut rows = Vec::new();
        let mut ended = false;
        for event in serde_json::Deserializer::from_slice(&body).into_iter::<QueryEvent>() {
            if ended {
                return Err(Error::Protocol("query event followed end-of-query".into()));
            }
            let event = event?;
            match event {
                QueryEvent::Columns(names) if columns.is_none() && rows.is_empty() => {
                    columns = Some(names);
                }
                QueryEvent::Row(_row_id, values) if columns.is_some() => rows.push(values),
                QueryEvent::EndOfQuery { .. } if columns.is_some() => ended = true,
                QueryEvent::Error(error) => return Err(Error::Api(error)),
                QueryEvent::Columns(_)
                | QueryEvent::Row(_, _)
                | QueryEvent::EndOfQuery { .. }
                | QueryEvent::Change(..) => {
                    return Err(Error::Protocol("query events arrived out of order".into()));
                }
            }
        }
        if !ended {
            return Err(Error::Protocol("missing end-of-query event".into()));
        }
        let columns = columns.ok_or_else(|| Error::Protocol("missing columns event".into()))?;
        if rows.iter().any(|row| row.len() != columns.len()) {
            return Err(Error::Protocol("row length does not match columns".into()));
        }
        Ok(QueryResult { columns, rows })
    }

    /// Open a subscription and drain its initial snapshot.
    ///
    /// Only the opening is bounded. A quiet table sends nothing after its
    /// snapshot, so a caller that must notice a stream gone silent re-reads
    /// on its own interval.
    ///
    /// # Errors
    ///
    /// Returns a timed-out I/O error when Corrosion does not finish the
    /// snapshot within the I/O timeout, and otherwise any request or protocol
    /// failure.
    pub(crate) async fn subscribe(&self, statement: Statement) -> Result<Subscription, Error> {
        super::within_io_timeout(async {
            let response = self
                .client
                .post(self.base_url.join("v1/subscriptions").expect("static path"))
                .json(&statement)
                .send()
                .await?;
            let status = response.status();
            if !status.is_success() {
                return Err(Error::Api(format!(
                    "HTTP {status}: {}",
                    response.text().await?
                )));
            }
            let chunks: ByteStream = Box::pin(response.bytes_stream().map_err(io::Error::other));
            let mut subscription = Subscription {
                lines: FramedRead::new(
                    StreamReader::new(chunks),
                    LinesCodec::new_with_max_length(8 * 1024 * 1024),
                ),
                snapshot_in_progress: false,
            };
            match subscription.next_event().await? {
                QueryEvent::Columns(_) => {
                    subscription.snapshot_in_progress = true;
                    subscription.finish_snapshot().await?;
                    Ok(subscription)
                }
                QueryEvent::Change(..) => Err(Error::Protocol(
                    "subscription change preceded end-of-query".into(),
                )),
                QueryEvent::Error(error) => Err(Error::Api(error)),
                QueryEvent::Row(_, _) | QueryEvent::EndOfQuery { .. } => Err(Error::Protocol(
                    "subscription snapshot event arrived without columns".into(),
                )),
            }
        })
        .await
    }

    /// Open a subscription whose snapshot rows and changes the caller reads with
    /// [`Subscription::next_row_event`], starting with [`RowEvent::SnapshotBegan`].
    ///
    /// Only the request is bounded; a caller bounds reading the snapshot itself.
    ///
    /// # Errors
    ///
    /// Returns any request failure, or Corrosion's refusal of the query.
    pub(crate) async fn subscribe_rows(&self, statement: Statement) -> Result<Subscription, Error> {
        super::within_io_timeout(async {
            let response = self
                .client
                .post(self.base_url.join("v1/subscriptions").expect("static path"))
                .json(&statement)
                .send()
                .await?;
            let status = response.status();
            if !status.is_success() {
                return Err(Error::Api(format!(
                    "HTTP {status}: {}",
                    response.text().await?
                )));
            }
            let chunks: ByteStream = Box::pin(response.bytes_stream().map_err(io::Error::other));
            Ok(Subscription {
                lines: FramedRead::new(
                    StreamReader::new(chunks),
                    LinesCodec::new_with_max_length(8 * 1024 * 1024),
                ),
                snapshot_in_progress: false,
            })
        })
        .await
    }
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>>;

pub(crate) struct Subscription {
    lines: FramedRead<StreamReader<ByteStream, Bytes>, LinesCodec>,
    snapshot_in_progress: bool,
}

impl Subscription {
    /// A subscription already past its snapshot that reads raw event lines from `chunks`.
    #[cfg(test)]
    pub(crate) fn streaming(
        chunks: impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
    ) -> Self {
        Self {
            lines: FramedRead::new(
                StreamReader::new(Box::pin(chunks) as ByteStream),
                LinesCodec::new_with_max_length(8 * 1024 * 1024),
            ),
            snapshot_in_progress: false,
        }
    }

    /// Whether a snapshot is still open, which at a refresh tick means the stream is stuck.
    pub(crate) fn stalled(&self) -> bool {
        self.snapshot_in_progress
    }

    pub(crate) async fn changed(&mut self) -> Result<(), Error> {
        if self.snapshot_in_progress {
            return self.finish_snapshot().await;
        }
        match self.next_event().await? {
            QueryEvent::Change(..) => Ok(()),
            QueryEvent::Error(error) => Err(Error::Api(error)),
            QueryEvent::Columns(_) => {
                self.snapshot_in_progress = true;
                self.finish_snapshot().await
            }
            QueryEvent::Row(_, _) | QueryEvent::EndOfQuery { .. } => Err(Error::Protocol(
                "subscription snapshot event arrived without columns".into(),
            )),
        }
    }

    /// The next snapshot row or change, for a subscription opened with
    /// [`ApiClient::subscribe_rows`].
    ///
    /// # Errors
    ///
    /// Returns when the stream ends, Corrosion reports an error, or events arrive out of
    /// order.
    pub(crate) async fn next_row_event(&mut self) -> Result<RowEvent, Error> {
        let event = self.next_event().await?;
        if self.snapshot_in_progress {
            return match event {
                QueryEvent::Row(_, cells) => Ok(RowEvent::SnapshotRow(cells)),
                QueryEvent::EndOfQuery { .. } => {
                    self.snapshot_in_progress = false;
                    Ok(RowEvent::SnapshotEnded)
                }
                QueryEvent::Error(error) => Err(Error::Api(error)),
                QueryEvent::Columns(_) | QueryEvent::Change(..) => Err(Error::Protocol(
                    "subscription snapshot events arrived out of order".into(),
                )),
            };
        }
        match event {
            QueryEvent::Columns(columns) => {
                self.snapshot_in_progress = true;
                Ok(RowEvent::SnapshotBegan(columns))
            }
            QueryEvent::Change(ChangeType::Insert | ChangeType::Update, _, cells, _) => {
                Ok(RowEvent::Upsert(cells))
            }
            QueryEvent::Change(ChangeType::Delete, _, cells, _) => Ok(RowEvent::Delete(cells)),
            QueryEvent::Error(error) => Err(Error::Api(error)),
            QueryEvent::Row(_, _) | QueryEvent::EndOfQuery { .. } => Err(Error::Protocol(
                "subscription snapshot event arrived without columns".into(),
            )),
        }
    }

    async fn finish_snapshot(&mut self) -> Result<(), Error> {
        loop {
            match self.next_event().await? {
                QueryEvent::Row(_, _) => {}
                QueryEvent::EndOfQuery { .. } => {
                    self.snapshot_in_progress = false;
                    return Ok(());
                }
                QueryEvent::Error(error) => return Err(Error::Api(error)),
                QueryEvent::Columns(_) | QueryEvent::Change(..) => {
                    return Err(Error::Protocol(
                        "subscription snapshot events arrived out of order".into(),
                    ));
                }
            }
        }
    }

    async fn next_event(&mut self) -> Result<QueryEvent, Error> {
        loop {
            let line = self
                .lines
                .next()
                .await
                .ok_or_else(|| Error::Protocol("subscription stream closed".into()))?
                .map_err(|error| Error::Protocol(ployz_core::error_chain::inline(&error)))?;
            if !line.trim().is_empty() {
                return Ok(serde_json::from_str(&line)?);
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecResponse {
    results: Vec<ExecResult>,
    time: f64,
    #[serde(rename = "version")]
    _version: Option<u64>,
    #[serde(rename = "actor_id")]
    _actor_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
enum ExecResult {
    Executed {
        rows_affected: usize,
        #[serde(rename = "time")]
        _time: f64,
    },
    Error {
        error: String,
    },
}

#[derive(Debug)]
pub(crate) struct QueryResult {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl QueryResult {
    pub(crate) fn rows<const N: usize>(
        self,
        expected: [&str; N],
    ) -> Result<Vec<[Value; N]>, Error> {
        if self.columns != expected {
            return Err(Error::Protocol(format!(
                "unexpected columns: {}",
                self.columns
                    .iter()
                    .map(|column| format!("\"{}\"", column.escape_debug()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        self.rows
            .into_iter()
            .map(|row| {
                row.try_into()
                    .map_err(|_| Error::Protocol("row has unexpected width".into()))
            })
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum QueryEvent {
    Columns(Vec<String>),
    Row(u64, Vec<Value>),
    #[serde(rename = "eoq")]
    EndOfQuery {
        #[serde(rename = "time")]
        _time: f64,
        #[serde(default)]
        #[serde(rename = "change_id")]
        _change_id: Option<u64>,
    },
    /// A row of the subscribed query was inserted, updated or deleted: its row ID, its
    /// selected cells (a delete's are the row's last) and the change ID.
    Change(ChangeType, IgnoredAny, Vec<Value>, IgnoredAny),
    Error(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum ChangeType {
    Insert,
    Update,
    Delete,
}

/// One event of a subscription read with [`Subscription::next_row_event`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowEvent {
    /// A snapshot of the whole query begins: the first one when the subscription opens,
    /// a later one when Corrosion re-sends the query's result. Its rows follow.
    SnapshotBegan(Vec<String>),
    SnapshotRow(Vec<Value>),
    SnapshotEnded,
    /// A row was inserted or updated; its selected cells.
    Upsert(Vec<Value>),
    /// A row left the query's result; its last selected cells.
    Delete(Vec<Value>),
}

#[cfg(test)]
mod tests {
    #[test]
    fn unexpected_columns_escape_remote_values() {
        let error = super::QueryResult {
            columns: vec!["name, id\n\u{1b}[2J".into(), "id".into()],
            rows: Vec::new(),
        }
        .rows(["expected"])
        .unwrap_err()
        .to_string();
        assert!(error.contains(r#""name, id\n\u{1b}[2J", "id""#), "{error}");
        assert!(!error.chars().any(char::is_control), "{error}");
    }

    use std::{
        convert::Infallible,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use axum::{Router, body::Body, response::IntoResponse, routing::post};
    use bytes::Bytes;
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_stream::wrappers::UnboundedReceiverStream;

    use super::{ApiClient, Statement};
    use crate::corrosion::IO_TIMEOUT;

    #[tokio::test]
    async fn subscription_accepts_live_change_resnapshot_and_later_change() {
        const BEFORE_CANCEL: &[u8] = b"{\"columns\":[\"id\"]}\n\
{\"row\":[1,[\"initial\"]]}\n\
{\"eoq\":{\"time\":0.0}}\n\
{\"change\":[\"update\",1,[\"initial\"],1]}\n\
{\"columns\":[\"id\"]}\n";
        const AFTER_CANCEL: &[u8] = b"\
{\"row\":[2,[\"replacement\"]]}\n\
{\"eoq\":{\"time\":0.0}}\n\
{\"change\":[\"insert\",2,[\"replacement\"],2]}\n";
        let (events, receiver) = mpsc::unbounded_channel::<Result<Bytes, Infallible>>();
        let receiver = Arc::new(Mutex::new(Some(receiver)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_receiver = receiver.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/subscriptions",
                    post(move || {
                        let receiver = server_receiver.lock().unwrap().take().unwrap();
                        async move { Body::from_stream(UnboundedReceiverStream::new(receiver)) }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::http1(address, &"a".repeat(64)).unwrap();
        events.send(Ok(Bytes::from_static(BEFORE_CANCEL))).unwrap();

        tokio::time::timeout(Duration::from_secs(1), async {
            let mut subscription = client
                .subscribe(Statement::new("SELECT id FROM test", []))
                .await
                .unwrap();
            subscription.changed().await.unwrap();
            tokio::time::timeout(Duration::from_millis(100), subscription.changed())
                .await
                .expect_err("replacement snapshot should wait for end-of-query");
            assert!(subscription.snapshot_in_progress);
            events.send(Ok(Bytes::from_static(AFTER_CANCEL))).unwrap();
            subscription.changed().await.unwrap();
            subscription.changed().await.unwrap();
        })
        .await
        .unwrap();
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn query_times_out_when_corrosion_never_replies() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/queries",
                    post(|| async { std::future::pending::<Body>().await }),
                ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::http1(address, &"a".repeat(64)).unwrap();
        let error = tokio::time::timeout(
            IO_TIMEOUT + Duration::from_secs(1),
            client.query(Statement::new("SELECT 1", [])),
        )
        .await
        .expect("hung query must fail")
        .expect_err("hung query must fail");
        assert!(
            matches!(error, super::Error::Io(ref error) if error.kind() == std::io::ErrorKind::TimedOut),
            "{error}"
        );
        server.abort();
    }

    /// #2731: a connection that stops answering is dropped once its keepalive
    /// goes unanswered, so the next query dials a fresh one instead of timing out
    /// on the same dead connection forever.
    #[tokio::test(start_paused = true)]
    async fn a_silent_connection_is_replaced_after_its_keepalive_goes_unanswered() {
        use hyper::server::conn::http2;
        use hyper_util::{
            rt::{TokioExecutor, TokioIo},
            service::TowerToHyperService,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // The first connection is accepted and never read, as a Corrosion that
            // still takes packets but never answers them.
            let (black_hole, _) = listener.accept().await.unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let router = Router::new().route(
                    "/v1/queries",
                    post(|| async { "{\"columns\":[\"x\"]}\n{\"eoq\":{\"time\":0.0}}\n" }),
                );
                tokio::spawn(
                    http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router)),
                );
                let _ = &black_hole;
            }
        });
        let client = ApiClient::new(address, &"a".repeat(64)).unwrap();

        client
            .query(Statement::new("SELECT x", []))
            .await
            .expect_err("the silent connection must time out");
        tokio::time::sleep(super::KEEP_ALIVE_INTERVAL + super::KEEP_ALIVE_TIMEOUT).await;
        client
            .query(Statement::new("SELECT x", []))
            .await
            .expect("a fresh connection must answer");
        server.abort();
    }

    #[tokio::test]
    async fn a_burst_of_queries_stays_under_corrosions_load_shed_limit() {
        const CORROSION_ROUTE_LIMIT: usize = 128;
        let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_in_flight = in_flight.clone();
        // Each query holds its slot until the client has filled every one, so the burst
        // overlaps as much as the client allows. A shed query releases them too, so a client
        // that overshoots fails instead of hanging.
        let (saturated, saturated_rx) = tokio::sync::watch::channel(false);
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/queries",
                    post(move || {
                        let in_flight = server_in_flight.clone();
                        let saturated = saturated.clone();
                        let mut saturated_rx = saturated_rx.clone();
                        async move {
                            use std::sync::atomic::Ordering;
                            let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                            if now >= super::MAX_IN_FLIGHT.min(CORROSION_ROUTE_LIMIT + 1) {
                                saturated.send_replace(true);
                            }
                            let response = if now > CORROSION_ROUTE_LIMIT {
                                (
                                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                    "max concurrency limit reached",
                                )
                                    .into_response()
                            } else {
                                saturated_rx.wait_for(|full| *full).await.unwrap();
                                "{\"columns\":[\"x\"]}\n{\"eoq\":{\"time\":0.0}}\n".into_response()
                            };
                            in_flight.fetch_sub(1, Ordering::SeqCst);
                            response
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::new(address, &"a".repeat(64)).unwrap();
        let results = futures_util::future::join_all(
            (0..3 * CORROSION_ROUTE_LIMIT).map(|_| client.query(Statement::new("SELECT x", []))),
        )
        .await;
        let failures = results.iter().filter(|result| result.is_err()).count();
        assert_eq!(
            failures,
            0,
            "{:?}",
            results.into_iter().find_map(Result::err)
        );
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_query_that_never_gets_a_slot_names_the_queue() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/queries",
                    post(|| async { std::future::pending::<Body>().await }),
                ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::new(address, &"a".repeat(64)).unwrap();
        let results = futures_util::future::join_all(
            (0..=super::MAX_IN_FLIGHT).map(|_| client.query(Statement::new("SELECT 1", []))),
        )
        .await;
        let messages = results
            .into_iter()
            .map(|result| {
                ployz_core::error_chain::inline(&result.expect_err("hung query must fail"))
            })
            .collect::<Vec<_>>();
        let queued = messages
            .iter()
            .filter(|message| message.contains("waiting for a free Corrosion request slot"))
            .count();
        assert_eq!(queued, 1, "{messages:?}");
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_transaction_does_not_wait_behind_queued_queries() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route(
                        "/v1/queries",
                        post(|| async { std::future::pending::<Body>().await }),
                    )
                    .route(
                        "/v1/transactions",
                        post(|| async {
                            "{\"results\":[{\"rows_affected\":1,\"time\":0.0}],\"time\":0.0}"
                        }),
                    ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::new(address, &"a".repeat(64)).unwrap();
        let held = (0..=super::MAX_IN_FLIGHT)
            .map(|_| {
                let client = client.clone();
                tokio::spawn(async move { client.query(Statement::new("SELECT 1", [])).await })
            })
            .collect::<Vec<_>>();
        tokio::task::yield_now().await;
        client
            .execute([Statement::new("INSERT INTO t VALUES (1)", [])])
            .await
            .expect("a write must not queue behind reads");
        for task in held {
            task.abort();
        }
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn subscribe_times_out_when_the_snapshot_never_finishes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/subscriptions",
                    post(|| async {
                        let columns = futures_util::stream::once(async {
                            Ok::<_, Infallible>(Bytes::from_static(b"{\"columns\":[\"id\"]}\n"))
                        });
                        Body::from_stream(futures_util::StreamExt::chain(
                            columns,
                            futures_util::stream::pending(),
                        ))
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let client = ApiClient::http1(address, &"a".repeat(64)).unwrap();
        let error = tokio::time::timeout(
            IO_TIMEOUT + Duration::from_secs(1),
            client.subscribe(Statement::new("SELECT id FROM test", [])),
        )
        .await
        .expect("stalled subscription snapshot must fail")
        .err()
        .expect("stalled subscription snapshot must fail");
        assert!(
            matches!(error, super::Error::Io(ref error) if error.kind() == std::io::ErrorKind::TimedOut),
            "{error}"
        );
        server.abort();
    }

    /// A Corrosion whose `/v1/transactions` answers `body` to every request.
    async fn transactions_answering(
        body: &'static str,
    ) -> (ApiClient, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/v1/transactions", post(move || async move { body })),
            )
            .await
            .unwrap();
        });
        (ApiClient::http1(address, &"a".repeat(64)).unwrap(), server)
    }

    #[tokio::test]
    async fn a_counted_execute_answers_each_statements_rows_affected() {
        let (client, server) = transactions_answering(
            r#"{"results":[{"rows_affected":0,"time":0.0},{"rows_affected":1,"time":0.0}],"time":0.0}"#,
        )
        .await;
        let counts = client
            .execute_counted([
                Statement::new("UPDATE test SET id = 1 WHERE id = 0", []),
                Statement::new("UPDATE test SET id = 2 WHERE id = 1", []),
            ])
            .await
            .unwrap();
        assert_eq!(counts, [0, 1]);
        server.abort();
    }

    #[tokio::test]
    async fn a_counted_execute_is_an_error_when_a_statement_errors() {
        let (client, server) = transactions_answering(
            r#"{"results":[{"rows_affected":1,"time":0.0},{"error":"CHECK constraint failed"}],"time":0.0}"#,
        )
        .await;
        let error = client
            .execute_counted([
                Statement::new("UPDATE test SET id = 1", []),
                Statement::new("UPDATE test SET body = 'not json'", []),
            ])
            .await
            .unwrap_err();
        assert!(
            matches!(error, super::Error::Api(ref error) if error == "CHECK constraint failed"),
            "{error}"
        );
        server.abort();
    }
}
