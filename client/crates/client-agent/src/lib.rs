//! socks5-gateway 客户端本地转发核心。
//!
//! 数据路径：本地 SOCKS5 / HTTP CONNECT 入口 -> 规则 -> 直连或上游 SOCKS5。

mod agent;
mod auth_cooldown;
mod connect;
#[cfg(windows)]
pub mod control;
mod credentials;
mod direct;
pub mod fake_dns;
#[cfg(windows)]
mod hook_ipc;
mod http_connect;
#[cfg(windows)]
mod pipe_server;
pub mod protocol;
mod relay;
mod settings;
mod socks5_local;
mod tracker;
mod upstream;

pub use agent::Agent;
pub use auth_cooldown::AuthCooldown;
pub use credentials::{resolve_credentials, resolve_server_credential, ResolvedCredential};
pub use protocol::SocksReply;
pub use settings::AgentSettings;
pub use tracker::{ConnectionGuard, ConnectionRecord, ConnectionState, Tracker, TrackerSnapshot};
pub use upstream::{UpstreamClient, UpstreamError};
