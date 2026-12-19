//! HTTP/2 on one QUIC stream inside the browser, where tonic's `Channel` doesn't build.

use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
};

use hyper::{
    body::Incoming,
    client::conn::http2::{self, SendRequest},
};
use ployz_core::{RPC_CONNECTION_WINDOW_BYTES, RPC_STREAM_WINDOW_BYTES};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tonic::body::Body;

#[derive(Clone, Copy)]
struct Local;

impl<F: Future<Output = ()> + 'static> hyper::rt::Executor<F> for Local {
    fn execute(&self, future: F) {
        wasm_bindgen_futures::spawn_local(future);
    }
}

const READ_CHUNK: usize = 16 * 1024;

struct Io<T> {
    inner: T,
    chunk: Box<[u8; READ_CHUNK]>,
}

impl<T> Io<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            chunk: Box::new([0; READ_CHUNK]),
        }
    }
}

impl<T: AsyncRead + Unpin> hyper::rt::Read for Io<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let room = buf.remaining().min(READ_CHUNK);
        let Some(chunk) = this.chunk.get_mut(..room) else {
            return Poll::Ready(Ok(()));
        };
        let mut read = ReadBuf::new(chunk);
        std::task::ready!(Pin::new(&mut this.inner).poll_read(cx, &mut read))?;
        buf.put_slice(read.filled());
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> hyper::rt::Write for Io<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[derive(Clone)]
pub(crate) struct Http2(SendRequest<Body>);

impl tower_service::Service<http::Request<Body>> for Http2 {
    type Response = http::Response<Incoming>;
    type Error = hyper::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>>>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        Box::pin(self.0.send_request(request))
    }
}

fn builder<E: Clone>(executor: E) -> http2::Builder<E> {
    let mut builder = http2::Builder::new(executor);
    builder
        .initial_stream_window_size(RPC_STREAM_WINDOW_BYTES)
        .initial_connection_window_size(RPC_CONNECTION_WINDOW_BYTES)
        // h2 times each stream it reset with `Instant::now()`, which panics in the
        // browser; with no reset kept, a cancelled stream's late frames are ignored instead.
        .max_concurrent_reset_streams(0)
        // Each late frame on such a stream counts as one more reset of h2's own, and h2
        // drops the connection at its cap, though the peer is our own Machine.
        .max_local_error_reset_streams(None);
    builder
}

pub(crate) async fn handshake<T>(
    io: T,
) -> Result<(Http2, tokio::sync::oneshot::Receiver<()>), hyper::Error>
where
    T: AsyncRead + AsyncWrite + Unpin + 'static,
{
    let (sender, connection) = builder(Local).handshake(Io::new(io)).await?;
    let (finished, ended) = tokio::sync::oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        let _ended = connection.await;
        let _sent = finished.send(());
    });
    Ok((Http2(sender), ended))
}

#[cfg(test)]
#[path = "http2_tests.rs"]
mod tests;
