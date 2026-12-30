//! socks5-gateway 客户端本地转发核心。
//!
//! 数据路径：本地 SOCKS5 / HTTP CONNECT 入口 -> 规则 -> 直连或上游 SOCKS5。

#[cfg(windows)]
pub mod account;
mod agent;
mod auth_cooldown;
mod connect;
#[cfg(windows)]
pub mod control;
mod credentials;
mod direct;
#[cfg(any(windows, test))]
mod dns;
pub mod fake_dns;
#[cfg(windows)]
mod hook_ipc;
mod http_connect;
#[cfg(any(windows, test))]
mod nat;
#[cfg(windows)]
mod pipe_server;
pub mod protocol;
mod relay;
mod settings;
#[cfg(any(windows, test))]
mod sniff;
mod socks5_local;
mod tracker;
mod upstream;
#[cfg(windows)]
mod windivert;

pub use agent::{Agent, CredentialHandle};
pub use auth_cooldown::AuthCooldown;
pub use credentials::{resolve_credentials, resolve_server_credential, ResolvedCredential};
pub use protocol::SocksReply;
pub use settings::AgentSettings;
pub use tracker::{ConnectionGuard, ConnectionRecord, ConnectionState, Tracker, TrackerSnapshot};
pub use upstream::{UpstreamClient, UpstreamError};
