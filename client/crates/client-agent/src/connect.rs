use std::io;
use std::sync::Arc;

use client_core::{Action, Decision, Target};
use tokio::net::TcpStream;

use crate::agent::AgentContext;
use crate::direct;
use crate::protocol::SocksReply;
use crate::upstream::{UpstreamClient, UpstreamError};

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("直连目标 {target} 失败: {source}")]
    Direct {
        target: String,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Upstream(#[from] UpstreamError),
    #[error("规则引用了不存在的服务器: {0}")]
    MissingServer(String),
    #[error("缺少服务器 {0} 的凭据")]
    MissingCredential(String),
    #[error("连接被规则阻断")]
    Blocked,
}

impl OpenError {
    pub fn socks_reply(&self) -> SocksReply {
        match self {
            Self::Direct { source, .. } => reply_for_io(source.kind()),
            Self::Upstream(error) => upstream_reply(error),
            Self::MissingServer(_) | Self::MissingCredential(_) => SocksReply::GeneralFailure,
            Self::Blocked => SocksReply::ConnectionNotAllowed,
        }
    }

    pub fn http_status(&self) -> (u16, &'static str) {
        match self {
            Self::Direct { source, .. } => match source.kind() {
                io::ErrorKind::TimedOut => (504, "Gateway Timeout"),
                io::ErrorKind::PermissionDenied => (403, "Forbidden"),
                _ => (502, "Bad Gateway"),
            },
            Self::Upstream(error) => match error {
                UpstreamError::Timeout { .. } => (504, "Gateway Timeout"),
                _ => (502, "Bad Gateway"),
            },
            Self::MissingServer(_) | Self::MissingCredential(_) => (502, "Bad Gateway"),
            Self::Blocked => (403, "Forbidden"),
        }
    }
}

pub(crate) async fn open(
    context: &AgentContext,
    decision: &Decision,
    target: &Target,
) -> Result<TcpStream, OpenError> {
    match decision.action {
        Action::Direct => direct::connect(target, context.settings.connect_timeout)
            .await
            .map_err(|source| OpenError::Direct {
                target: target.authority(),
                source,
            }),
        Action::Proxy => {
            let server_name = decision
                .server
                .as_deref()
                .ok_or_else(|| OpenError::MissingServer("<规则未指定>".into()))?;
            let server = context
                .engine
                .server(server_name)
                .ok_or_else(|| OpenError::MissingServer(server_name.to_string()))?;
            let credential = context
                .credentials
                .get(server_name)
                .cloned()
                .ok_or_else(|| OpenError::MissingCredential(server_name.to_string()))?;
            let connect_timeout = server.connect_timeout(context.settings.connect_timeout);
            let client = UpstreamClient::new(
                server.clone(),
                credential,
                connect_timeout,
                Arc::clone(&context.cooldowns),
            );
            client.connect(target).await.map_err(OpenError::from)
        }
        Action::Block => Err(OpenError::Blocked),
    }
}

fn reply_for_io(kind: io::ErrorKind) -> SocksReply {
    match kind {
        io::ErrorKind::ConnectionRefused => SocksReply::ConnectionRefused,
        io::ErrorKind::TimedOut => SocksReply::HostUnreachable,
        io::ErrorKind::PermissionDenied => SocksReply::ConnectionNotAllowed,
        _ => SocksReply::GeneralFailure,
    }
}

fn upstream_reply(error: &UpstreamError) -> SocksReply {
    match error {
        UpstreamError::Connect { source, .. } => reply_for_io(source.kind()),
        UpstreamError::Io { .. } => SocksReply::GeneralFailure,
        UpstreamError::Protocol { .. } => SocksReply::GeneralFailure,
        UpstreamError::AuthFailed { .. } => SocksReply::GeneralFailure,
        UpstreamError::MethodRejected { .. } => SocksReply::GeneralFailure,
        UpstreamError::ConnectRejected { reply, .. } => *reply,
        UpstreamError::Timeout { .. } => SocksReply::HostUnreachable,
        UpstreamError::AuthCooldown { .. } => SocksReply::GeneralFailure,
        UpstreamError::DomainTooLong { .. } => SocksReply::GeneralFailure,
    }
}
