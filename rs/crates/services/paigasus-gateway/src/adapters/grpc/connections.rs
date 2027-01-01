// SPDX-License-Identifier: Apache-2.0

//! A limit of the connections of one listener (SMA-1158). Each connection holds a file of the
//! process, and the HTTP listener of the chat calls needs files too. A connection over the limit is
//! closed at once.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_stream::{Stream, StreamExt};
use tonic::transport::server::Connected;

/// One connection and its place. The drop gives the place back.
pub struct Limited<T> {
    inner: T,
    _place: OwnedSemaphorePermit,
}

/// `incoming`, but at most `limit` connections at one time.
pub fn limit_connections<T>(incoming: impl Stream<Item = io::Result<T>>, limit: usize) -> impl Stream<Item = io::Result<Limited<T>>> {
    let places = Arc::new(Semaphore::new(limit));
    incoming.filter_map(move |connection| match connection {
        // The drop of the connection closes it.
        Ok(inner) => Arc::clone(&places).try_acquire_owned().ok().map(|_place| Ok(Limited { inner, _place })),
        Err(error) => Some(Err(error)),
    })
}

impl<T: Connected> Connected for Limited<T> {
    type ConnectInfo = T::ConnectInfo;

    fn connect_info(&self) -> Self::ConnectInfo {
        self.inner.connect_info()
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Limited<T> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Limited<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}
