use std::io;
use std::time::Duration;

use client_core::Target;
use tokio::net::TcpStream;
use tokio::time::timeout;

/// 直连目标。域名由本机系统解析，仅用于明确标记为 direct 的流量。
pub async fn connect(target: &Target, connect_timeout: Duration) -> io::Result<TcpStream> {
    let host = target.host_string();
    let stream = timeout(
        connect_timeout,
        TcpStream::connect((host.as_str(), target.port)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接目标超时"))??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}
