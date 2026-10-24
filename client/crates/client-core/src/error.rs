use std::path::PathBuf;

/// 配置读取、解析或校验失败。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("读取配置 {path} 失败: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("解析配置 {path} 失败: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("配置校验失败: {0}")]
    Validation(String),
}

/// 目标地址解析失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TargetError {
    #[error("目标主机为空")]
    EmptyHost,
    #[error("目标端口不能为 0")]
    ZeroPort,
    #[error("目标地址格式无效: {0}")]
    InvalidAuthority(String),
    #[error("目标主机包含非法字符: {0}")]
    InvalidHost(String),
    #[error("域名过长（最大 253 字节）")]
    DomainTooLong,
}
