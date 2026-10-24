use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::TargetError;

/// 规则命中后的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Direct,
    Proxy,
    Block,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Proxy => "proxy",
            Self::Block => "block",
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 应用身份。首期仅作为规则模型的一部分，等 Hook 接入后才会由本地入口传入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppIdentity {
    pub path: PathBuf,
    pub pid: Option<u32>,
}

impl AppIdentity {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            pid: None,
        }
    }

    pub fn with_pid(mut self, pid: u32) -> Self {
        self.pid = Some(pid);
        self
    }
}

/// 目标地址的两种可信形式：域名或 IP。
///
/// SOCKS5 请求本身携带 ATYP，客户端不会对域名目标做反向解析来“补出” IP，
/// 因此规则匹配只使用调用方实际提供的形式。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TargetHost {
    Domain(String),
    Ip(IpAddr),
}

/// 一次连接的目标。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub host: TargetHost,
    pub port: u16,
}

impl Target {
    pub fn parse(host: &str, port: u16) -> Result<Self, TargetError> {
        if port == 0 {
            return Err(TargetError::ZeroPort);
        }

        let host = host.trim();
        let host = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);

        if host.is_empty() {
            return Err(TargetError::EmptyHost);
        }

        if let Ok(ip) = host.parse::<IpAddr>() {
            return Self::ip(ip, port);
        }

        Self::domain(host, port)
    }

    /// 解析 `host:port`、`[IPv6]:port` 形式。
    pub fn parse_authority(authority: &str) -> Result<Self, TargetError> {
        let authority = authority.trim();
        if authority.is_empty() {
            return Err(TargetError::InvalidAuthority("地址为空".into()));
        }

        if let Some(rest) = authority.strip_prefix('[') {
            let Some(end) = rest.find(']') else {
                return Err(TargetError::InvalidAuthority(format!(
                    "IPv6 地址缺少 ']': {authority}"
                )));
            };
            let host = &rest[..end];
            let port = rest[end + 1..]
                .strip_prefix(':')
                .ok_or_else(|| TargetError::InvalidAuthority(format!("缺少端口: {authority}")))?;
            return Self::parse(host, parse_port(port)?);
        }

        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| TargetError::InvalidAuthority(format!("缺少端口: {authority}")))?;
        if host.contains(':') {
            return Err(TargetError::InvalidAuthority(format!(
                "IPv6 地址必须写成 [addr]:port: {authority}"
            )));
        }
        Self::parse(host, parse_port(port)?)
    }

    pub fn domain(host: impl AsRef<str>, port: u16) -> Result<Self, TargetError> {
        if port == 0 {
            return Err(TargetError::ZeroPort);
        }
        Ok(Self {
            host: TargetHost::Domain(normalize_domain(host.as_ref())?),
            port,
        })
    }

    pub fn ip(ip: IpAddr, port: u16) -> Result<Self, TargetError> {
        if port == 0 {
            return Err(TargetError::ZeroPort);
        }
        Ok(Self {
            host: TargetHost::Ip(ip),
            port,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn domain_name(&self) -> Option<&str> {
        match &self.host {
            TargetHost::Domain(host) => Some(host),
            TargetHost::Ip(_) => None,
        }
    }

    pub fn ip_addr(&self) -> Option<IpAddr> {
        match &self.host {
            TargetHost::Ip(ip) => Some(*ip),
            TargetHost::Domain(_) => None,
        }
    }

    /// 用于系统解析/直连的主机字符串，不带 IPv6 方括号。
    pub fn host_string(&self) -> String {
        match &self.host {
            TargetHost::Domain(host) => host.clone(),
            TargetHost::Ip(ip) => ip.to_string(),
        }
    }

    /// 带方括号的 IPv6 authority 形式。
    pub fn authority(&self) -> String {
        match &self.host {
            TargetHost::Domain(host) => format!("{host}:{}", self.port),
            TargetHost::Ip(IpAddr::V4(ip)) => format!("{ip}:{}", self.port),
            TargetHost::Ip(IpAddr::V6(ip)) => format!("[{ip}]:{}", self.port),
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.authority())
    }
}

fn parse_port(value: &str) -> Result<u16, TargetError> {
    if value.is_empty() {
        return Err(TargetError::InvalidAuthority("端口为空".into()));
    }
    let port = value
        .parse::<u16>()
        .map_err(|_| TargetError::InvalidAuthority(format!("端口无效: {value}")))?;
    if port == 0 {
        return Err(TargetError::ZeroPort);
    }
    Ok(port)
}

fn normalize_domain(input: &str) -> Result<String, TargetError> {
    let host = input.trim().trim_end_matches('.');
    if host.is_empty() {
        return Err(TargetError::EmptyHost);
    }
    if host.len() > 253 {
        return Err(TargetError::DomainTooLong);
    }
    if host.starts_with('.') || host.split('.').any(str::is_empty) {
        return Err(TargetError::InvalidHost(input.to_string()));
    }
    if host.chars().any(|ch| {
        ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '[' | ']' | '?' | '#' | '*' | '@')
    }) {
        return Err(TargetError::InvalidHost(input.to_string()));
    }
    Ok(host.to_lowercase())
}

/// 规则匹配上下文。
///
/// `host` 与 `ip` 互斥：域名目标没有解析后的 IP，IP 目标没有域名。
#[derive(Debug, Clone, Copy)]
pub struct MatchContext<'a> {
    pub app: Option<&'a AppIdentity>,
    pub host: Option<&'a str>,
    pub ip: Option<IpAddr>,
    pub port: u16,
}

impl<'a> MatchContext<'a> {
    pub fn for_target(target: &'a Target, app: Option<&'a AppIdentity>) -> Self {
        Self {
            app,
            host: target.domain_name(),
            ip: target.ip_addr(),
            port: target.port,
        }
    }
}

/// 最终出站决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    pub server: Option<String>,
    pub rule_index: Option<usize>,
    pub rule_name: Option<String>,
    pub reason: String,
}

/// 单条规则的诊断结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleTrace {
    pub index: usize,
    pub name: String,
    pub enabled: bool,
    pub matched: bool,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_domain_and_ip() {
        let domain = Target::parse_authority("Example.COM.:443").unwrap();
        assert_eq!(domain.domain_name(), Some("example.com"));
        assert_eq!(domain.authority(), "example.com:443");

        let ipv4 = Target::parse_authority("127.0.0.1:1080").unwrap();
        assert_eq!(ipv4.ip_addr(), Some("127.0.0.1".parse().unwrap()));

        let ipv6 = Target::parse_authority("[::1]:443").unwrap();
        assert_eq!(ipv6.ip_addr(), Some("::1".parse().unwrap()));
        assert_eq!(ipv6.authority(), "[::1]:443");
    }

    #[test]
    fn enforces_domain_length_limit() {
        let maximum = "a".repeat(253);
        let target = Target::parse(&maximum, 80).unwrap();
        assert_eq!(target.domain_name().unwrap().len(), 253);

        let too_long = "a".repeat(254);
        assert!(matches!(
            Target::parse(&too_long, 80),
            Err(TargetError::DomainTooLong)
        ));
    }

    #[test]
    fn rejects_invalid_authority() {
        assert!(matches!(
            Target::parse_authority("example.com"),
            Err(TargetError::InvalidAuthority(_))
        ));
        assert!(matches!(
            Target::parse_authority("::1:443"),
            Err(TargetError::InvalidAuthority(_))
        ));
        assert!(matches!(
            Target::parse_authority("example.com:0"),
            Err(TargetError::ZeroPort)
        ));
        assert!(matches!(
            Target::parse_authority("bad host:443"),
            Err(TargetError::InvalidHost(_))
        ));
    }
}
