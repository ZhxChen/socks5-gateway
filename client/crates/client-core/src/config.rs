use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::model::Action;

/// 客户端配置根。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    #[serde(default)]
    pub agent: AgentConfig,
    pub default_action: Action,
    #[serde(default)]
    pub default_server: Option<String>,
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
    #[serde(default)]
    pub rules: Vec<RuleConfig>,
}

impl ClientConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_str_with_path(&text, path)
    }

    /// 测试和诊断用：从内存字符串解析配置。
    pub fn parse_str(text: &str) -> Result<Self, ConfigError> {
        Self::parse_str_with_path(text, Path::new("<memory>"))
    }

    fn parse_str_with_path(text: &str, path: &Path) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        self.agent.validate().map_err(ConfigError::Validation)?;

        let mut server_names = HashSet::new();
        for (index, server) in self.servers.iter().enumerate() {
            server
                .validate()
                .map_err(|error| ConfigError::Validation(format!("servers[{index}]: {error}")))?;
            if !server_names.insert(server.name.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "服务器名称重复: {}",
                    server.name
                )));
            }
        }

        let mut rule_names = HashSet::new();
        for (index, rule) in self.rules.iter().enumerate() {
            rule.validate_shape()
                .map_err(|error| ConfigError::Validation(format!("rules[{index}]: {error}")))?;
            if !rule_names.insert(rule.name.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "规则名称重复: {}",
                    rule.name
                )));
            }
        }

        match self.default_action {
            Action::Proxy => {
                let Some(default_server) = self.default_server.as_deref() else {
                    return Err(ConfigError::Validation(
                        "default_action = \"proxy\" 时必须设置 default_server".into(),
                    ));
                };
                if !server_names.contains(default_server) {
                    return Err(ConfigError::Validation(format!(
                        "default_server 引用了不存在的服务器: {default_server}"
                    )));
                }
            }
            Action::Direct | Action::Block => {
                if self.default_server.is_some() {
                    return Err(ConfigError::Validation(
                        "只有 default_action = \"proxy\" 时才允许设置 default_server".into(),
                    ));
                }
            }
        }

        Ok(())
    }
}

/// 本地入口、超时和容量设置。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct AgentConfig {
    pub log_level: String,
    pub local_socks5_listen: String,
    pub local_http_connect_enabled: bool,
    pub local_http_connect_listen: String,
    /// 可选的本机入口令牌。启用后 SOCKS5 客户端用该值作为密码，
    /// HTTP CONNECT 使用 `Proxy-Authorization: Basic base64(任意用户名:令牌)`。
    pub local_auth_token: Option<String>,
    pub connect_timeout_seconds: u64,
    pub local_handshake_timeout_seconds: u64,
    pub auth_failure_cooldown_seconds: u64,
    pub max_connections: usize,
    pub recent_connections: usize,
    #[serde(default)]
    pub transparent_proxy_enabled: bool,
    #[serde(default = "default_true")]
    pub transparent_dns_enabled: bool,
    #[serde(default = "default_true")]
    pub block_quic_on_proxy: bool,
    /// 是否启动 Hook 命名管道入口；默认关闭，只有 Hook 原型/受控测试启用。
    pub hook_ipc_enabled: bool,
    /// Hook 命名管道名称，必须位于 `\\.\pipe\` 下。
    pub hook_ipc_pipe: String,
    /// 是否启动 CLI 控制命名管道（status/stop）；默认开启。
    pub control_ipc_enabled: bool,
    /// 控制命名管道名称，必须位于 `\\.\pipe\` 下。
    pub control_ipc_pipe: String,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            log_level: "info".into(),
            local_socks5_listen: "127.0.0.1:1081".into(),
            local_http_connect_enabled: true,
            local_http_connect_listen: "127.0.0.1:1082".into(),
            local_auth_token: None,
            connect_timeout_seconds: 10,
            local_handshake_timeout_seconds: 15,
            auth_failure_cooldown_seconds: 5,
            max_connections: 512,
            recent_connections: 200,
            transparent_proxy_enabled: false,
            transparent_dns_enabled: true,
            block_quic_on_proxy: true,
            hook_ipc_enabled: false,
            hook_ipc_pipe: r"\\.\pipe\socks5-gateway-client".into(),
            control_ipc_enabled: true,
            control_ipc_pipe: r"\\.\pipe\socks5-gateway-client-control".into(),
        }
    }
}

impl AgentConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.log_level.trim().is_empty() {
            return Err("agent.log_level 不能为空".into());
        }
        validate_seconds(
            "agent.connect_timeout_seconds",
            self.connect_timeout_seconds,
            1,
            300,
        )?;
        validate_seconds(
            "agent.local_handshake_timeout_seconds",
            self.local_handshake_timeout_seconds,
            1,
            300,
        )?;
        if self.auth_failure_cooldown_seconds > 300 {
            return Err("agent.auth_failure_cooldown_seconds 不能超过 300".into());
        }
        if !(1..=100_000).contains(&self.max_connections) {
            return Err("agent.max_connections 必须在 1..=100000 之间".into());
        }
        if !(1..=100_000).contains(&self.recent_connections) {
            return Err("agent.recent_connections 必须在 1..=100000 之间".into());
        }
        if self.hook_ipc_enabled {
            validate_pipe_name("agent.hook_ipc_pipe", &self.hook_ipc_pipe)?;
        }
        if self.control_ipc_enabled {
            validate_pipe_name("agent.control_ipc_pipe", &self.control_ipc_pipe)?;
            if self.control_ipc_pipe == self.hook_ipc_pipe {
                return Err("agent.control_ipc_pipe 不能与 agent.hook_ipc_pipe 相同".into());
            }
        }

        let socks5: SocketAddr = self
            .local_socks5_listen
            .parse()
            .map_err(|_| "agent.local_socks5_listen 不是有效的 SocketAddr".to_string())?;

        if self.local_http_connect_enabled {
            let http: SocketAddr = self
                .local_http_connect_listen
                .parse()
                .map_err(|_| "agent.local_http_connect_listen 不是有效的 SocketAddr".to_string())?;
            if http.port() != 0 && socks5.port() != 0 && http == socks5 {
                return Err("agent 的 SOCKS5 与 HTTP CONNECT 监听地址不能相同".into());
            }
        }

        if let Some(token) = &self.local_auth_token {
            if token.is_empty() {
                return Err("agent.local_auth_token 不能是空字符串；不启用请删除该字段".into());
            }
            if token.len() > 1024 {
                return Err("agent.local_auth_token 不能超过 1024 字节".into());
            }
            if token.chars().any(char::is_control) {
                return Err("agent.local_auth_token 不能包含控制字符".into());
            }
        }

        Ok(())
    }
}

/// 一个上游 SOCKS5 服务端。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// Windows 凭据管理器中的目标名；省略时使用 `socks5-gateway-client/{name}/{username}`。
    #[serde(default)]
    pub credential_target: Option<String>,
    #[serde(default)]
    pub connect_timeout_seconds: Option<u64>,
    #[serde(default)]
    pub note: Option<String>,
}

impl ServerConfig {
    pub fn account_url(&self) -> Result<url::Url, String> {
        let host = self.host.trim();
        let default = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("http://[{host}]:8080")
        } else {
            format!("http://{host}:8080")
        };
        let raw = self
            .api_url
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(&default);
        let error = "状态/账号服务地址须为 HTTP 或 HTTPS 地址，不能包含凭据、参数或片段";
        let url = url::Url::parse(raw).map_err(|_| error)?;
        if !matches!(url.scheme(), "http" | "https")
            || !raw.contains("://")
            || raw.contains(['\\', '\n', '\r'])
            || url.host().is_none()
            || url.port() == Some(0)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(error.into());
        }
        Ok(url)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("name 不能为空".into());
        }
        if self.name.len() > 64 {
            return Err("name 不能超过 64 字节".into());
        }
        if !self
            .name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        {
            return Err("name 只能包含 ASCII 字母、数字、'-'、'_'、'.'".into());
        }

        let host = self.host.trim();
        if host.is_empty() {
            return Err("host 不能为空".into());
        }
        if host
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '/' | '\\' | '#' | '@'))
        {
            return Err("host 包含非法字符".into());
        }

        if self.api_url.is_some() {
            self.account_url()?;
        }
        if self.port == 0 {
            return Err("port 不能为 0".into());
        }
        if self.username.is_empty() {
            return Err("username 不能为空".into());
        }
        if self.username.len() > 255 {
            return Err("username 不能超过 255 字节（SOCKS5 用户名长度上限）".into());
        }
        if self.username.chars().any(char::is_control) {
            return Err("username 不能包含控制字符".into());
        }

        if let Some(target) = &self.credential_target {
            let target = target.trim();
            if target.is_empty() {
                return Err("credential_target 不能是空字符串".into());
            }
            if target.len() > 1024 {
                return Err("credential_target 不能超过 1024 字节".into());
            }
            if target.contains('\0') {
                return Err("credential_target 不能包含 NUL".into());
            }
        }

        if let Some(timeout) = self.connect_timeout_seconds {
            validate_seconds("connect_timeout_seconds", timeout, 1, 300)?;
        }

        Ok(())
    }

    /// 实际使用的 Windows 凭据目标名。
    pub fn effective_credential_target(&self) -> String {
        match &self.credential_target {
            Some(target) => target.trim().to_string(),
            None => format!("socks5-gateway-client/{}/{}", self.name, self.username),
        }
    }

    pub fn connect_timeout(&self, default: Duration) -> Duration {
        self.connect_timeout_seconds
            .map(Duration::from_secs)
            .unwrap_or(default)
    }

    /// 返回不带 IPv6 方括号的主机。
    pub fn normalized_host(&self) -> &str {
        let host = self.host.trim();
        host.strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host)
    }
}

/// 一条规则。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub action: Action,
    #[serde(default)]
    pub server: Option<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub ips: Vec<String>,
    #[serde(default)]
    pub ports: Vec<String>,
}

impl RuleConfig {
    pub fn validate_shape(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("name 不能为空".into());
        }
        if self.name.len() > 128 {
            return Err("name 不能超过 128 字节".into());
        }
        if self.name.chars().any(char::is_control) {
            return Err("name 不能包含控制字符".into());
        }

        match self.action {
            Action::Proxy => {
                let Some(server) = self.server.as_deref() else {
                    return Err("action = \"proxy\" 时必须设置 server".into());
                };
                if server.trim().is_empty() {
                    return Err("server 不能为空".into());
                }
            }
            Action::Direct | Action::Block => {
                if self.server.is_some() {
                    return Err("只有 action = \"proxy\" 时才允许设置 server".into());
                }
            }
        }

        validate_condition_list("apps", &self.apps)?;
        validate_condition_list("domains", &self.domains)?;
        validate_condition_list("ips", &self.ips)?;
        validate_condition_list("ports", &self.ports)?;

        Ok(())
    }
}

fn validate_condition_list(field: &str, values: &[String]) -> Result<(), String> {
    for (index, value) in values.iter().enumerate() {
        if value.trim().is_empty() {
            return Err(format!("{field}[{index}] 不能为空"));
        }
        if value.chars().any(char::is_control) {
            return Err(format!("{field}[{index}] 不能包含控制字符"));
        }
    }
    Ok(())
}

fn validate_seconds(field: &str, value: u64, min: u64, max: u64) -> Result<(), String> {
    if !(min..=max).contains(&value) {
        return Err(format!("{field} 必须在 {min}..={max} 之间"));
    }
    Ok(())
}

fn validate_pipe_name(field: &str, value: &str) -> Result<(), String> {
    if !value.starts_with(r"\\.\pipe\") {
        return Err(format!("{field} 必须以 \\\\.\\pipe\\ 开头"));
    }
    if value.len() > 200 {
        return Err(format!("{field} 不能超过 200 字节"));
    }
    if value.chars().any(|ch| ch.is_control() || ch == '\0') {
        return Err(format!("{field} 不能包含控制字符"));
    }
    Ok(())
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_config(extra: &str) -> String {
        format!(
            r#"
default_action = "direct"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false

{extra}
"#
        )
    }

    #[test]
    fn parses_minimal_config() {
        let config = ClientConfig::parse_str(&minimal_config("")).unwrap();
        config.validate().unwrap();
        assert_eq!(config.default_action, Action::Direct);
        assert_eq!(config.agent.local_socks5_listen, "127.0.0.1:0");
        assert!(!config.agent.local_http_connect_enabled);
        assert!(config.agent.transparent_dns_enabled);
        let disabled =
            ClientConfig::parse_str(&minimal_config("transparent_dns_enabled = false")).unwrap();
        assert!(!disabled.agent.transparent_dns_enabled);
    }

    #[test]
    fn validates_hook_pipe_only_when_enabled() {
        let config = ClientConfig::parse_str(&minimal_config(
            "hook_ipc_enabled = true\nhook_ipc_pipe = \"\\\\\\\\.\\\\pipe\\\\socks5-test\"",
        ))
        .unwrap();
        config.validate().unwrap();
        assert!(config.agent.hook_ipc_enabled);
        assert_eq!(config.agent.hook_ipc_pipe, r"\\.\pipe\socks5-test");
    }

    #[test]
    fn rejects_invalid_hook_pipe_when_enabled() {
        let config = ClientConfig::parse_str(&minimal_config(
            "hook_ipc_enabled = true\nhook_ipc_pipe = \"C:\\\\pipe\\\\x\"",
        ))
        .unwrap();
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_missing_default_action() {
        let error = ClientConfig::parse_str("").unwrap_err();
        assert!(error.to_string().contains("default_action"));
    }

    #[test]
    fn rejects_duplicate_server_names() {
        let text = minimal_config(
            r#"
[[servers]]
name = "dup"
host = "127.0.0.1"
port = 1080
username = "a"

[[servers]]
name = "dup"
host = "127.0.0.1"
port = 1081
username = "b"
"#,
        );
        let config = ClientConfig::parse_str(&text).unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("服务器名称重复"));
    }

    #[test]
    fn derives_credential_target() {
        let server = ServerConfig {
            name: "home".into(),
            host: "127.0.0.1".into(),
            port: 1080,
            username: "alice".into(),
            api_url: None,
            credential_target: None,
            connect_timeout_seconds: None,
            note: None,
        };
        assert_eq!(
            server.effective_credential_target(),
            "socks5-gateway-client/home/alice"
        );
    }

    #[test]
    fn rejects_proxy_without_server() {
        let text = minimal_config(
            r#"
[[rules]]
name = "bad"
action = "proxy"
domains = ["example.com"]
"#,
        );
        let config = ClientConfig::parse_str(&text).unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("必须设置 server"));
    }

    #[test]
    fn rejects_token_with_control_char() {
        let text = r#"
default_action = "direct"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
local_auth_token = "bad\u0001token"
"#;
        let config = ClientConfig::parse_str(text).unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("控制字符"));
    }
}
