//! 客户端共享核心：配置、规则与模型。
//!
//! 该 crate 不依赖 tokio、GPUI 或任何 Windows API，便于单独测试。

pub mod config;
pub mod error;
pub mod model;
pub mod profile;
pub mod rules;

pub use config::{AgentConfig, ClientConfig, RuleConfig, ServerConfig};
pub use error::{ConfigError, TargetError};
pub use model::{Action, AppIdentity, Decision, MatchContext, RuleTrace, Target, TargetHost};
pub use rules::{Engine, Evaluation};
