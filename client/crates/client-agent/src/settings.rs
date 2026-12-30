use std::net::SocketAddr;
use std::time::Duration;

use client_core::{ClientConfig, ConfigError};
use secrecy::SecretString;

/// 从配置解析出的运行时设置。
#[derive(Debug, Clone)]
pub struct AgentSettings {
    pub socks5_addr: SocketAddr,
    pub http_addr: Option<SocketAddr>,
    pub local_auth_token: Option<SecretString>,
    pub connect_timeout: Duration,
    pub handshake_timeout: Duration,
    pub auth_failure_cooldown: Duration,
    pub max_connections: usize,
    pub recent_connections: usize,
    pub transparent_proxy_enabled: bool,
    pub transparent_dns_enabled: bool,
    pub block_quic_on_proxy: bool,
    pub hook_ipc_enabled: bool,
    pub hook_ipc_pipe: String,
    pub control_ipc_enabled: bool,
    pub control_ipc_pipe: String,
}

impl AgentSettings {
    pub fn from_config(config: &ClientConfig) -> Result<Self, ConfigError> {
        config.agent.validate().map_err(ConfigError::Validation)?;

        let socks5_addr: SocketAddr = config.agent.local_socks5_listen.parse().map_err(|_| {
            ConfigError::Validation("agent.local_socks5_listen 不是有效的 SocketAddr".into())
        })?;
        let http_addr = if config.agent.local_http_connect_enabled {
            Some(
                config
                    .agent
                    .local_http_connect_listen
                    .parse()
                    .map_err(|_| {
                        ConfigError::Validation(
                            "agent.local_http_connect_listen 不是有效的 SocketAddr".into(),
                        )
                    })?,
            )
        } else {
            None
        };

        Ok(Self {
            socks5_addr,
            http_addr,
            local_auth_token: config
                .agent
                .local_auth_token
                .as_ref()
                .map(|token| SecretString::from(token.clone())),
            connect_timeout: Duration::from_secs(config.agent.connect_timeout_seconds),
            handshake_timeout: Duration::from_secs(config.agent.local_handshake_timeout_seconds),
            auth_failure_cooldown: Duration::from_secs(config.agent.auth_failure_cooldown_seconds),
            max_connections: config.agent.max_connections,
            recent_connections: config.agent.recent_connections,
            transparent_proxy_enabled: config.agent.transparent_proxy_enabled,
            transparent_dns_enabled: config.agent.transparent_dns_enabled,
            block_quic_on_proxy: config.agent.block_quic_on_proxy,
            hook_ipc_enabled: config.agent.hook_ipc_enabled,
            hook_ipc_pipe: config.agent.hook_ipc_pipe.clone(),
            control_ipc_enabled: config.agent.control_ipc_enabled,
            control_ipc_pipe: config.agent.control_ipc_pipe.clone(),
        })
    }
}
