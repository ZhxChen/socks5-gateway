use std::io;
use std::sync::Arc;
use std::time::Duration;

use client_core::{ServerConfig, Target};
use secrecy::ExposeSecret;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};

use crate::auth_cooldown::AuthCooldown;
use crate::credentials::ResolvedCredential;
use crate::protocol::{
    encode_target, read_reply, ProtocolError, SocksReply, AUTH_VERSION, CMD_CONNECT,
    METHOD_USERNAME_PASSWORD, VERSION,
};

#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    #[error("连接代理服务器 {server} 失败: {source}")]
    Connect {
        server: String,
        #[source]
        source: io::Error,
    },
    #[error("与代理服务器 {server} 通信失败（{stage}）: {source}")]
    Io {
        server: String,
        stage: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("代理服务器 {server} 协议错误: {detail}")]
    Protocol { server: String, detail: String },
    #[error(
        "代理服务器 {server} 认证失败（状态码 {status}）；请检查账号、密码、账号状态和源 IP 绑定"
    )]
    AuthFailed { server: String, status: u8 },
    #[error("代理服务器 {server} 不接受用户名/密码认证（返回方法 0x{method:02x}）")]
    MethodRejected { server: String, method: u8 },
    #[error("代理服务器 {server} 拒绝目标 {target}: {reply}")]
    ConnectRejected {
        server: String,
        target: String,
        reply: SocksReply,
    },
    #[error("连接代理服务器 {server} 超时（{stage}）")]
    Timeout { server: String, stage: &'static str },
    #[error("代理服务器 {server} 认证失败后冷却中，请在 {remaining_secs} 秒后重试")]
    AuthCooldown { server: String, remaining_secs: u64 },
    #[error("目标 {target} 的域名长度超过 255 字节")]
    DomainTooLong { target: String },
}

/// 一次性的上游 SOCKS5 客户端。SOCKS5 的连接不能复用于不同目标，
/// 因此每个业务连接都会重新建立并认证。
pub struct UpstreamClient {
    server: ServerConfig,
    credential: ResolvedCredential,
    connect_timeout: Duration,
    cooldowns: Arc<AuthCooldown>,
}

impl UpstreamClient {
    pub fn new(
        server: ServerConfig,
        credential: ResolvedCredential,
        connect_timeout: Duration,
        cooldowns: Arc<AuthCooldown>,
    ) -> Self {
        Self {
            server,
            credential,
            connect_timeout,
            cooldowns,
        }
    }

    pub async fn connect(&self, target: &Target) -> Result<TcpStream, UpstreamError> {
        let label = format!(
            "{} ({}:{})",
            self.server.name,
            self.server.host.trim(),
            self.server.port
        );

        if let Some(remaining) = self.cooldowns.remaining(&self.server.name) {
            return Err(UpstreamError::AuthCooldown {
                server: self.server.name.clone(),
                remaining_secs: remaining.as_secs().max(1),
            });
        }

        let deadline = Instant::now() + self.connect_timeout;
        let host = self.server.normalized_host();
        let mut stream = timeout_at(deadline, TcpStream::connect((host, self.server.port)))
            .await
            .map_err(|_| UpstreamError::Timeout {
                server: self.server.name.clone(),
                stage: "TCP 连接",
            })?
            .map_err(|source| UpstreamError::Connect {
                server: label.clone(),
                source,
            })?;
        let _ = stream.set_nodelay(true);

        let method_request = [VERSION, 0x01, METHOD_USERNAME_PASSWORD];
        write_all_deadline(
            &mut stream,
            &method_request,
            deadline,
            &label,
            "发送认证方法",
        )
        .await?;

        let mut method_reply = [0u8; 2];
        read_exact_deadline(
            &mut stream,
            &mut method_reply,
            deadline,
            &label,
            "读取认证方法",
        )
        .await?;
        if method_reply[0] != VERSION {
            return Err(UpstreamError::Protocol {
                server: label,
                detail: format!("认证方法应答版本为 {}", method_reply[0]),
            });
        }
        if method_reply[1] != METHOD_USERNAME_PASSWORD {
            return Err(UpstreamError::MethodRejected {
                server: label,
                method: method_reply[1],
            });
        }
        let username = self.credential.username.as_bytes();
        let password = self.credential.password.expose_secret().as_bytes();
        if username.is_empty() || username.len() > 255 {
            return Err(UpstreamError::Protocol {
                server: label,
                detail: "用户名长度不在 1..=255 范围内".into(),
            });
        }
        if password.is_empty() || password.len() > 255 {
            return Err(UpstreamError::Protocol {
                server: label,
                detail: "密码长度不在 1..=255 范围内".into(),
            });
        }

        let mut auth = Vec::with_capacity(3 + username.len() + password.len());
        auth.push(AUTH_VERSION);
        auth.push(username.len() as u8);
        auth.extend_from_slice(username);
        auth.push(password.len() as u8);
        auth.extend_from_slice(password);
        write_all_deadline(&mut stream, &auth, deadline, &label, "发送用户名/密码").await?;

        let mut auth_reply = [0u8; 2];
        read_exact_deadline(
            &mut stream,
            &mut auth_reply,
            deadline,
            &label,
            "读取认证结果",
        )
        .await?;
        if auth_reply[0] != AUTH_VERSION {
            return Err(UpstreamError::Protocol {
                server: label,
                detail: format!("认证应答版本为 {}", auth_reply[0]),
            });
        }
        if auth_reply[1] != 0 {
            self.cooldowns.mark_failure(&self.server.name);
            return Err(UpstreamError::AuthFailed {
                server: label,
                status: auth_reply[1],
            });
        }
        self.cooldowns.clear(&self.server.name);

        let encoded = encode_target(target).map_err(|error| match error {
            ProtocolError::DomainLength(_) => UpstreamError::DomainTooLong {
                target: target.authority(),
            },
            other => UpstreamError::Protocol {
                server: label.clone(),
                detail: other.to_string(),
            },
        })?;
        let mut request = Vec::with_capacity(3 + encoded.len());
        request.extend_from_slice(&[VERSION, CMD_CONNECT, 0x00]);
        request.extend_from_slice(&encoded);
        write_all_deadline(&mut stream, &request, deadline, &label, "发送 CONNECT 请求").await?;

        let reply = timeout_at(deadline, read_reply(&mut stream))
            .await
            .map_err(|_| UpstreamError::Timeout {
                server: self.server.name.clone(),
                stage: "读取 CONNECT 应答",
            })?
            .map_err(|error| match error {
                ProtocolError::Io(source) => UpstreamError::Io {
                    server: label.clone(),
                    stage: "读取 CONNECT 应答",
                    source,
                },
                other => UpstreamError::Protocol {
                    server: label.clone(),
                    detail: other.to_string(),
                },
            })?;

        if reply != SocksReply::Succeeded {
            return Err(UpstreamError::ConnectRejected {
                server: label,
                target: target.authority(),
                reply,
            });
        }

        Ok(stream)
    }
}

async fn read_exact_deadline(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
    server: &str,
    stage: &'static str,
) -> Result<(), UpstreamError> {
    timeout_at(deadline, stream.read_exact(buffer))
        .await
        .map_err(|_| UpstreamError::Timeout {
            server: server.to_string(),
            stage,
        })?
        .map(|_| ())
        .map_err(|source| UpstreamError::Io {
            server: server.to_string(),
            stage,
            source,
        })
}

async fn write_all_deadline(
    stream: &mut TcpStream,
    buffer: &[u8],
    deadline: Instant,
    server: &str,
    stage: &'static str,
) -> Result<(), UpstreamError> {
    timeout_at(deadline, stream.write_all(buffer))
        .await
        .map_err(|_| UpstreamError::Timeout {
            server: server.to_string(),
            stage,
        })?
        .map_err(|source| UpstreamError::Io {
            server: server.to_string(),
            stage,
            source,
        })
}
