use std::io;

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
) -> io::Result<RelayOutcome> {
    if !prefix.is_empty() {
        upstream.write_all(prefix).await?;
    }

    let copy = tokio::io::copy_bidirectional(client, upstream);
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
