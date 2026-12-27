use crate::tracker::ConnectionGuard;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayOutcome {
    Completed { up: u64, down: u64 },
    Cancelled,
}

/// 双向转发。`prefix` 是 HTTP CONNECT 请求头之后已经读入的客户端数据。
pub async fn relay(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
    cancel: &CancellationToken,
    prefix: &[u8],
    guard: &ConnectionGuard,
) -> io::Result<RelayOutcome> {
    let mut upstream = Meter {
        socket: upstream,
        guard,
        upload: true,
    };
    let mut client = Meter {
        socket: client,
        guard,
        upload: false,
    };
    if !prefix.is_empty() {
        upstream.write_all(prefix).await?;
    }

    let copy = tokio::io::copy_bidirectional(&mut client, &mut upstream);
    tokio::select! {
        result = copy => {
            let (up, down) = result?;
            Ok(RelayOutcome::Completed {
                up: up + prefix.len() as u64,
                down,
            })
        }
        _ = cancel.cancelled() => Ok(RelayOutcome::Cancelled),
    }
}

struct Meter<'a> {
    socket: &'a mut TcpStream,
    guard: &'a ConnectionGuard,
    upload: bool,
}

impl AsyncRead for Meter<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.socket).poll_read(cx, buf)
    }
}
impl AsyncWrite for Meter<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut *self.socket).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = result {
            self.guard.written(self.upload, n)
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.socket).poll_shutdown(cx)
    }
}
