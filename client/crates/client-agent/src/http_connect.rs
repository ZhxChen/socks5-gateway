use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use client_core::{Action, MatchContext, Target};
use secrecy::{ExposeSecret, SecretString};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::agent::AgentContext;
use crate::connect;
use crate::relay::{self, RelayOutcome};
use crate::tracker::{ConnectionGuard, ConnectionState};

const MAX_HEADER_BYTES: usize = 16 * 1024;

struct Established {
    upstream: TcpStream,
    guard: ConnectionGuard,
    prefix: Vec<u8>,
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    authority: String,
    headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthError {
    Missing,
    Invalid,
}

pub async fn serve(
    mut stream: TcpStream,
    peer: SocketAddr,
    context: Arc<AgentContext>,
) -> Result<()> {
    let handshake_result = tokio::select! {
        _ = context.cancel.cancelled() => return Ok(()),
        result = timeout(context.settings.handshake_timeout, establish(&mut stream, peer, &context)) => result,
    };

    let established = match handshake_result {
        Err(_) => {
            warn!(peer = %peer, "本地 HTTP CONNECT 握手超时");
            let _ = write_http_response(
                &mut stream,
                408,
                "Request Timeout",
                "读取 HTTP CONNECT 请求超时",
                &[],
            )
            .await;
            return Ok(());
        }
        Ok(Err(error)) => {
            debug!(peer = %peer, error = %error, "本地 HTTP CONNECT 请求失败");
            return Ok(());
        }
        Ok(Ok(established)) => established,
    };

    let Established {
        mut upstream,
        guard,
        prefix,
    } = established;
    let id = guard.id();
    let result = relay::relay(&mut stream, &mut upstream, &context.cancel, &prefix, &guard).await;
    let duration_ms = guard.elapsed_ms();

    match result {
        Ok(RelayOutcome::Completed { up, down }) => {
            guard.finish(ConnectionState::Closed, up, down, None);
            info!(
                conn_id = id,
                bytes_up = up,
                bytes_down = down,
                duration_ms,
                "connection closed"
            );
        }
        Ok(RelayOutcome::Cancelled) => {
            guard.finish(
                ConnectionState::Cancelled,
                0,
                0,
                Some("客户端或 agent 取消".into()),
            );
            info!(conn_id = id, duration_ms, "connection cancelled");
        }
        Err(error) => {
            guard.fail(error.to_string());
            warn!(conn_id = id, duration_ms, error = %error, "connection relay failed");
        }
    }

    Ok(())
}

async fn establish(
    stream: &mut TcpStream,
    peer: SocketAddr,
    context: &Arc<AgentContext>,
) -> Result<Established> {
    let (head, leftover) = read_head(stream).await?;
    let request = match parse_request(&head) {
        Ok(request) => request,
        Err(message) => {
            let _ = write_http_response(stream, 400, "Bad Request", &message, &[]).await;
            bail!("{message}");
        }
    };

    if request.method != "CONNECT" {
        let _ = write_http_response(
            stream,
            405,
            "Method Not Allowed",
            "本地入口只支持 CONNECT",
            &[("Allow", "CONNECT")],
        )
        .await;
        bail!("不支持的 HTTP 方法: {}", request.method);
    }

    if let Err(error) = authorize(&request.headers, context.settings.local_auth_token.as_ref()) {
        let message = match error {
            AuthError::Missing => "需要本地代理认证",
            AuthError::Invalid => "本地代理认证失败",
        };
        let _ = write_http_response(
            stream,
            407,
            "Proxy Authentication Required",
            message,
            &[(
                "Proxy-Authenticate",
                "Basic realm=\"socks5-gateway-client\"",
            )],
        )
        .await;
        bail!("{message}");
    }

    let (host, port) = match parse_authority(&request.authority) {
        Ok(value) => value,
        Err(message) => {
            let _ = write_http_response(stream, 400, "Bad Request", &message, &[]).await;
            bail!("{message}");
        }
    };
    let target = match Target::parse(&host, port) {
        Ok(target) => target,
        Err(error) => {
            let _ =
                write_http_response(stream, 400, "Bad Request", "CONNECT 目标地址无效", &[]).await;
            bail!("CONNECT 目标地址无效: {error}");
        }
    };

    let match_context = MatchContext::for_target(&target, None);
    let decision = context.engine.decide(&match_context);
    let guard = context.tracker.begin(
        target.authority(),
        None,
        decision.action,
        decision.server.clone(),
        decision.rule_name.clone(),
    );
    let conn_id = guard.id();

    info!(
        conn_id,
        peer = %peer,
        target = %target,
        action = %decision.action,
        rule = decision.rule_name.as_deref().unwrap_or("-"),
        server = decision.server.as_deref().unwrap_or("-"),
        "connection start"
    );

    if decision.action == Action::Block {
        warn!(conn_id, target = %target, "connection blocked by rule");
        let _ = write_http_response(stream, 403, "Forbidden", "被规则阻断", &[]).await;
        guard.fail("被规则阻断");
        return Err(anyhow::anyhow!("被规则阻断"));
    }

    match connect::open(context, &decision, &target).await {
        Ok(upstream) => {
            if let Err(error) = write_http_success(stream).await {
                guard.fail(format!("写 HTTP 200 应答失败: {error}"));
                return Err(error).context("写 HTTP 200 应答失败");
            }
            Ok(Established {
                upstream,
                guard,
                prefix: leftover,
            })
        }
        Err(error) => {
            let (status, reason) = error.http_status();
            let body = match status {
                403 => "被规则阻断",
                504 => "连接目标或代理服务器超时",
                _ => "代理连接失败，详情见客户端日志",
            };
            warn!(
                conn_id,
                target = %target,
                status,
                error = %error,
                "connection open failed"
            );
            let _ = write_http_response(stream, status, reason, body, &[]).await;
            guard.fail(error.to_string());
            Err(error.into())
        }
    }
}

async fn read_head(stream: &mut TcpStream) -> Result<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];

    loop {
        if buffer.len() > MAX_HEADER_BYTES {
            bail!("HTTP 请求头超过 {MAX_HEADER_BYTES} 字节");
        }
        let read = stream
            .read(&mut chunk)
            .await
            .context("读取 HTTP 请求头失败")?;
        if read == 0 {
            bail!("连接在 HTTP 请求头完成前关闭");
        }
        buffer.extend_from_slice(&chunk[..read]);

        if let Some(position) = find_subsequence(&buffer, b"\r\n\r\n") {
            let leftover = buffer[position + 4..].to_vec();
            let head = String::from_utf8(buffer[..position].to_vec())
                .context("HTTP 请求头不是有效 UTF-8")?;
            return Ok((head, leftover));
        }
    }
}

fn parse_request(head: &str) -> Result<HttpRequest, String> {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or_else(|| "缺少请求行".to_string())?;
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() != 3 {
        return Err("请求行格式无效".into());
    }
    if !parts[2].starts_with("HTTP/1.") {
        return Err("不支持的 HTTP 版本".into());
    }

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| format!("请求头格式无效: {line}"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }

    Ok(HttpRequest {
        method: parts[0].to_ascii_uppercase(),
        authority: parts[1].to_string(),
        headers,
    })
}

fn authorize(headers: &[(String, String)], token: Option<&SecretString>) -> Result<(), AuthError> {
    let Some(token) = token else {
        return Ok(());
    };
    let Some(value) = headers
        .iter()
        .find(|(name, _)| name == "proxy-authorization")
        .map(|(_, value)| value)
    else {
        return Err(AuthError::Missing);
    };

    let mut parts = value.splitn(2, char::is_whitespace);
    let scheme = parts.next().unwrap_or_default();
    let encoded = parts.next().unwrap_or_default().trim();
    if !scheme.eq_ignore_ascii_case("Basic") || encoded.is_empty() {
        return Err(AuthError::Invalid);
    }
    let decoded = STANDARD.decode(encoded).map_err(|_| AuthError::Invalid)?;
    let Some(colon) = decoded.iter().position(|byte| *byte == b':') else {
        return Err(AuthError::Invalid);
    };
    let password = &decoded[colon + 1..];
    let expected = token.expose_secret().as_bytes();
    if bool::from(password.ct_eq(expected)) {
        Ok(())
    } else {
        Err(AuthError::Invalid)
    }
}

fn parse_authority(authority: &str) -> Result<(String, u16), String> {
    let authority = authority.trim();
    if authority.is_empty() {
        return Err("CONNECT 目标为空".into());
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "IPv6 地址缺少 ']'".to_string())?;
        let host = rest[..end].to_string();
        let port = match rest[end + 1..].strip_prefix(':') {
            Some(value) => parse_port(value)?,
            None => 443,
        };
        return Ok((host, port));
    }

    let colon_count = authority.bytes().filter(|byte| *byte == b':').count();
    match colon_count {
        0 => Ok((authority.to_string(), 443)),
        1 => {
            let (host, port) = authority
                .rsplit_once(':')
                .ok_or_else(|| "CONNECT 目标缺少端口".to_string())?;
            if host.is_empty() {
                return Err("CONNECT 目标主机为空".into());
            }
            Ok((host.to_string(), parse_port(port)?))
        }
        _ => Err("IPv6 地址必须使用 [addr]:port 形式".into()),
    }
}

fn parse_port(value: &str) -> Result<u16, String> {
    let port = value
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("端口无效: {value}"))?;
    if port == 0 {
        return Err("端口不能为 0".into());
    }
    Ok(port)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn write_http_success(stream: &mut TcpStream) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 200 Connection Established\r\nProxy-Agent: socks5-gateway-client/{}\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    );
    stream.write_all(response.as_bytes()).await
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    message: &str,
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let body = format!("{message}\n");
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    response.push_str(&body);
    stream.write_all(response.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connect_authority() {
        assert_eq!(
            parse_authority("example.com:443").unwrap(),
            ("example.com".into(), 443)
        );
        assert_eq!(
            parse_authority("example.com").unwrap(),
            ("example.com".into(), 443)
        );
        assert_eq!(parse_authority("[::1]:8443").unwrap(), ("::1".into(), 8443));
        assert!(parse_authority("::1:443").is_err());
        assert!(parse_authority("example.com:0").is_err());
    }

    #[test]
    fn parses_basic_auth() {
        let token = SecretString::from("secret".to_string());
        let encoded = STANDARD.encode("any:secret");
        let headers = vec![("proxy-authorization".into(), format!("Basic {encoded}"))];
        assert!(authorize(&headers, Some(&token)).is_ok());

        let bad = vec![("proxy-authorization".into(), "Basic bm9wZQ==".into())];
        assert_eq!(authorize(&bad, Some(&token)), Err(AuthError::Invalid));
        assert_eq!(authorize(&[], Some(&token)), Err(AuthError::Missing));
        assert!(authorize(&[], None).is_ok());
    }
}
