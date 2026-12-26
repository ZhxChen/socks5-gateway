//! CLI 控制命名管道：常驻 agent 的 status / stop（版本化帧，仅当前用户 DACL）。
//!
//! 协议（每连接一个请求）：
//! - 请求 8 字节：magic `S5C1`、版本 `1`、命令（1=stop，2=status）、保留 2 字节必须为 0。
//! - 响应 8 字节头：magic `S5C2`、版本 `1`、状态（0=成功，1=请求无效，2=内部错误）、
//!   保留 2 字节；status 成功时后跟 u32 LE 长度 + UTF-8 文本。
//!
//! 控制客户端是本机同用户的 CLI，不做对端 PID 校验；DACL 已限制仅当前用户。

use std::sync::Arc;

use anyhow::{bail, Result};
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{info, warn};

use crate::agent::AgentContext;
use crate::pipe_server::create_pipe_server;

use tokio::net::windows::named_pipe::NamedPipeServer;

pub const REQUEST_MAGIC: &[u8; 4] = b"S5C1";
pub const RESPONSE_MAGIC: &[u8; 4] = b"S5C2";
pub const HEADER_LEN: usize = 8;
pub const PROTOCOL_VERSION: u8 = 1;

pub const COMMAND_STOP: u8 = 1;
pub const COMMAND_STATUS: u8 = 2;

pub const RESPONSE_OK: u8 = 0;
pub const RESPONSE_BAD_REQUEST: u8 = 1;
pub const RESPONSE_INTERNAL: u8 = 2;

/// 编码控制请求帧。
pub fn encode_request(command: u8) -> [u8; HEADER_LEN] {
    let mut frame = [0u8; HEADER_LEN];
    frame[0..4].copy_from_slice(REQUEST_MAGIC);
    frame[4] = PROTOCOL_VERSION;
    frame[5] = command;
    frame
}

/// 解码控制请求帧。
pub fn decode_request(frame: &[u8; HEADER_LEN]) -> Result<u8, &'static str> {
    if &frame[0..4] != REQUEST_MAGIC {
        return Err("控制请求 magic 无效");
    }
    if frame[4] != PROTOCOL_VERSION {
        return Err("控制请求版本不支持");
    }
    if frame[5] != COMMAND_STOP && frame[5] != COMMAND_STATUS {
        return Err("控制命令未知");
    }
    if frame[6..8].iter().any(|byte| *byte != 0) {
        return Err("控制请求保留字段非 0");
    }
    Ok(frame[5])
}

/// 编码控制响应帧（status 成功时携带文本负载）。
pub fn encode_response(status: u8, payload: Option<&str>) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEADER_LEN);
    frame.extend_from_slice(RESPONSE_MAGIC);
    frame.push(PROTOCOL_VERSION);
    frame.push(status);
    frame.extend_from_slice(&[0, 0]);
    if let Some(payload) = payload {
        let bytes = payload.as_bytes();
        frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(bytes);
    }
    frame
}

/// 解码控制响应帧。返回（状态，可选文本负载）。
pub fn decode_response(frame: &[u8]) -> Result<(u8, Option<String>)> {
    if frame.len() < HEADER_LEN {
        bail!("控制响应头不完整");
    }
    if &frame[0..4] != RESPONSE_MAGIC {
        bail!("控制响应 magic 无效");
    }
    if frame[4] != PROTOCOL_VERSION {
        bail!("控制响应版本不支持: {}", frame[4]);
    }
    let status = frame[5];
    let payload = if frame.len() > HEADER_LEN {
        if frame.len() < HEADER_LEN + 4 {
            bail!("控制响应负载长度头不完整");
        }
        let length = u32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]) as usize;
        if frame.len() != HEADER_LEN + 4 + length {
            bail!("控制响应负载长度不符");
        }
        Some(
            String::from_utf8(frame[HEADER_LEN + 4..].to_vec())
                .map_err(|_| anyhow::anyhow!("控制响应负载不是 UTF-8"))?,
        )
    } else {
        None
    };
    Ok((status, payload))
}

/// 控制管道服务端循环。`shutdown` 被 stop 命令或外部信号取消。
pub(crate) async fn serve(
    pipe_name: String,
    context: Arc<AgentContext>,
    shutdown: CancellationToken,
    cancel: CancellationToken,
) -> Result<()> {
    // FIRST_PIPE_INSTANCE：同名管道已存在说明已有 agent 在运行。
    let mut server = create_pipe_server(&pipe_name, true)
        .map_err(|error| anyhow::anyhow!("{error:#}（可能已有 agent 在运行）"))?;
    info!(pipe = %pipe_name, "控制管道已启动");

    let tasks = TaskTracker::new();
    loop {
        let connected = tokio::select! {
            _ = cancel.cancelled() => break,
            result = server.connect() => result,
        };
        if let Err(error) = connected {
            warn!(error = %error, "接受控制管道连接失败");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        let next = match create_pipe_server(&pipe_name, false) {
            Ok(next) => next,
            Err(error) => {
                warn!(error = %error, "创建下一个控制管道实例失败");
                break;
            }
        };
        let mut pipe = std::mem::replace(&mut server, next);
        let context = Arc::clone(&context);
        let shutdown = shutdown.clone();
        tasks.spawn(async move {
            if let Err(error) = handle_connection(&mut pipe, &context, &shutdown).await {
                tracing::debug!(error = %error, "控制管道请求失败");
            }
        });
    }
    tasks.close();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), tasks.wait()).await;
    Ok(())
}

async fn handle_connection(
    pipe: &mut NamedPipeServer,
    context: &Arc<AgentContext>,
    shutdown: &CancellationToken,
) -> Result<()> {
    let mut frame = [0u8; HEADER_LEN];
    tokio::time::timeout(
        context.settings.handshake_timeout,
        pipe.read_exact(&mut frame),
    )
    .await
    .map_err(|_| anyhow::anyhow!("读取控制请求超时"))??;
    let command = match decode_request(&frame) {
        Ok(command) => command,
        Err(error) => {
            pipe.write_all(&encode_response(RESPONSE_BAD_REQUEST, Some(error)))
                .await?;
            bail!("{error}");
        }
    };

    match command {
        COMMAND_STOP => {
            pipe.write_all(&encode_response(RESPONSE_OK, None)).await?;
            pipe.flush().await?;
            info!("收到 stop 命令，agent 开始停止");
            shutdown.cancel();
        }
        COMMAND_STATUS => {
            let text = render_status(context);
            pipe.write_all(&encode_response(RESPONSE_OK, Some(&text)))
                .await?;
            pipe.flush().await?;
        }
        _ => unreachable!("decode_request 已过滤未知命令"),
    }
    Ok(())
}

fn render_status(context: &Arc<AgentContext>) -> String {
    let snapshot = context.tracker.snapshot();
    let uptime = context.started_at.elapsed();
    let mut text = format!(
        "agent pid={} 运行 {} 分 {} 秒\n活跃连接 {}，累计 {}",
        std::process::id(),
        uptime.as_secs() / 60,
        uptime.as_secs() % 60,
        snapshot.active,
        snapshot.total
    );
    let shown = snapshot.recent.iter().rev().take(5).collect::<Vec<_>>();
    if !shown.is_empty() {
        text.push_str("\n最近连接:");
    }
    for record in shown {
        text.push_str(&format!(
            "\n  {} {} {} up={} down={} {}ms",
            record
                .started_at
                .format(&Rfc3339)
                .unwrap_or_else(|_| record.started_at.to_string()),
            record.target,
            record.state.as_str(),
            record.bytes_up,
            record.bytes_down,
            record.duration_ms
        ));
    }
    text
}

/// CLI 客户端：向控制管道发送一个请求并读取响应。管道可能忙，重试连接。
#[cfg(windows)]
pub async fn request(pipe_name: &str, command: u8) -> Result<(u8, Option<String>)> {
    use tokio::net::windows::named_pipe::ClientOptions;

    let started = std::time::Instant::now();
    let mut client = loop {
        match ClientOptions::new().open(pipe_name) {
            Ok(opened) => break opened,
            // 管道暂不存在可能是 agent 正在启动，短窗口内重试。
            Err(error) if error.raw_os_error() == Some(2) => {
                if started.elapsed() > std::time::Duration::from_secs(2) {
                    bail!("控制管道 {pipe_name} 不存在（agent 未运行？）");
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(_) if started.elapsed() > std::time::Duration::from_secs(5) => {
                bail!("连接控制管道 {pipe_name} 超时");
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    };

    client.write_all(&encode_request(command)).await?;
    client.flush().await?;

    let mut header = [0u8; HEADER_LEN];
    client.read_exact(&mut header).await?;
    if &header[0..4] != RESPONSE_MAGIC {
        bail!("控制响应 magic 无效");
    }
    if header[4] != PROTOCOL_VERSION {
        bail!("控制响应版本不支持: {}", header[4]);
    }
    if header[5] != RESPONSE_OK {
        return Ok((header[5], None));
    }
    if command != COMMAND_STATUS {
        return Ok((RESPONSE_OK, None));
    }
    let mut length_bytes = [0u8; 4];
    client.read_exact(&mut length_bytes).await?;
    let length = u32::from_le_bytes(length_bytes) as usize;
    let mut payload = vec![0u8; length];
    client.read_exact(&mut payload).await?;
    let text = String::from_utf8(payload).map_err(|_| anyhow::anyhow!("控制响应负载不是 UTF-8"))?;
    Ok((RESPONSE_OK, Some(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip() {
        let frame = encode_request(COMMAND_STATUS);
        assert_eq!(decode_request(&frame).unwrap(), COMMAND_STATUS);
        let frame = encode_request(COMMAND_STOP);
        assert_eq!(decode_request(&frame).unwrap(), COMMAND_STOP);

        let bad = encode_request(9);
        assert!(decode_request(&bad).is_err());
    }

    #[test]
    fn response_round_trip_with_and_without_payload() {
        let plain = encode_response(RESPONSE_OK, None);
        let (status, payload) = decode_response(&plain).unwrap();
        assert_eq!(status, RESPONSE_OK);
        assert!(payload.is_none());

        let with_payload = encode_response(RESPONSE_OK, Some("agent pid=1"));
        let (status, payload) = decode_response(&with_payload).unwrap();
        assert_eq!(status, RESPONSE_OK);
        assert_eq!(payload.as_deref(), Some("agent pid=1"));

        let invalid = encode_response(RESPONSE_BAD_REQUEST, Some("控制请求 magic 无效"));
        let (status, payload) = decode_response(&invalid).unwrap();
        assert_eq!(status, RESPONSE_BAD_REQUEST);
        assert!(payload.is_some());
    }
}
