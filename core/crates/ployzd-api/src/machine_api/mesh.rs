//! Mesh connections this Machine accepts follow committed assignments, including while idle.
use std::{
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use futures_util::{
    FutureExt,
    future::{BoxFuture, Fuse, FusedFuture},
};
use ployz_core::{MESH_PREFIX_BYTES, ManagementAddress};
use ployzd_core::machine::{LocalMachineRecord, RecordOwner};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    sync::watch,
};
use tonic::transport::server::Connected;

pub(super) type Records = watch::Receiver<Arc<LocalMachineRecord>>;

pub(crate) struct MeshIo {
    stream: TcpStream,
    removed: Fuse<BoxFuture<'static, io::ErrorKind>>,
}

impl MeshIo {
    pub(crate) fn incoming(stream: TcpStream, peer: IpAddr, records: Records) -> Self {
        // An explicitly open listener also accepts non-mesh clients during enrollment.
        let address = match peer {
            IpAddr::V6(ip) if ip.octets().starts_with(&MESH_PREFIX_BYTES) => {
                Some(ManagementAddress(ip))
            }
            IpAddr::V4(_) | IpAddr::V6(_) => None,
        };
        let bound = address.and_then(|addr| records.borrow().mesh_member_at(&addr));
        let removed = RecordOwner::peer_disconnect(records, move |record| {
            let Some(address) = address else { return false };
            let Some(peer) = &bound else { return true };
            record.mesh_member_at(&address).as_ref() != Some(peer)
        })
        .boxed()
        .fuse();
        Self { stream, removed }
    }

    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if self.removed.is_terminated() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if let Poll::Ready(reason) = self.removed.poll_unpin(cx) {
            return Err(reason.into());
        }
        Ok(())
    }
}

impl Connected for MeshIo {
    type ConnectInfo = <TcpStream as Connected>::ConnectInfo;

    fn connect_info(&self) -> Self::ConnectInfo {
        self.stream.connect_info()
    }
}

impl AsyncRead for MeshIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for MeshIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
