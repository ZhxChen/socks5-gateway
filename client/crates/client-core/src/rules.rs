use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use ipnet::IpNet;

use crate::config::{ClientConfig, RuleConfig, ServerConfig};
use crate::error::ConfigError;
use crate::model::{Action, Decision, MatchContext, RuleTrace};

/// 编译后的规则引擎。规则顺序与配置文件一致，首条命中生效。
#[derive(Debug, Clone)]
pub struct Engine {
    servers: BTreeMap<String, ServerConfig>,
    rules: Vec<CompiledRule>,
    default_action: Action,
    default_server: Option<String>,
}

/// 一次规则评估的完整结果，便于 CLI 或后续 UI 做解释。
#[derive(Debug, Clone)]
pub struct Evaluation {
    pub decision: Decision,
    pub traces: Vec<RuleTrace>,
}

impl Engine {
    pub fn compile(config: &ClientConfig) -> Result<Self, ConfigError> {
        config.validate()?;

        let mut servers = BTreeMap::new();
        for server in &config.servers {
            servers.insert(server.name.clone(), server.clone());
        }

        let mut rules = Vec::with_capacity(config.rules.len());
        for (index, rule) in config.rules.iter().enumerate() {
            rules.push(CompiledRule::compile(index, rule, &servers)?);
        }

        Ok(Self {
            servers,
            rules,
            default_action: config.default_action,
            default_server: config.default_server.clone(),
        })
    }

    pub fn server(&self, name: &str) -> Option<&ServerConfig> {
        self.servers.get(name)
    }

    pub fn servers(&self) -> impl Iterator<Item = &ServerConfig> {
        self.servers.values()
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn default_action(&self) -> Action {
        self.default_action
    }

    pub fn default_server(&self) -> Option<&str> {
        self.default_server.as_deref()
    }

    pub fn decide(&self, context: &MatchContext<'_>) -> Decision {
        self.evaluate(context).decision
    }

    pub fn explain(&self, context: &MatchContext<'_>) -> Vec<RuleTrace> {
        self.evaluate(context).traces
    }

    pub fn evaluate(&self, context: &MatchContext<'_>) -> Evaluation {
        let mut traces = Vec::with_capacity(self.rules.len());
        let mut first_match = None;

        for rule in &self.rules {
            let (matched, detail) = rule.evaluate(context);
            traces.push(RuleTrace {
                index: rule.index,
                name: rule.name.clone(),
                enabled: rule.enabled,
                matched,
                detail,
            });
            if matched && first_match.is_none() {
                first_match = Some(rule);
            }
        }

        let decision = match first_match {
            Some(rule) => Decision {
                action: rule.action,
                server: rule.server.clone(),
                rule_index: Some(rule.index),
                rule_name: Some(rule.name.clone()),
                reason: format!("命中规则 #{} {}", rule.index, rule.name),
            },
            None => Decision {
                action: self.default_action,
                server: if self.default_action == Action::Proxy {
                    self.default_server.clone()
                } else {
                    None
                },
                rule_index: None,
                rule_name: None,
                reason: format!("未命中任何规则，使用默认动作 {}", self.default_action),
            },
        };

        Evaluation { decision, traces }
    }
}

#[derive(Debug, Clone)]
struct CompiledRule {
    index: usize,
    name: String,
    enabled: bool,
    action: Action,
    server: Option<String>,
    apps: Vec<String>,
    domains: Vec<String>,
    ips: Vec<IpNet>,
    ports: Vec<PortRange>,
}

impl CompiledRule {
    fn compile(
        index: usize,
        rule: &RuleConfig,
        servers: &BTreeMap<String, ServerConfig>,
    ) -> Result<Self, ConfigError> {
        let prefix = format!("rules[{index}] {}", rule.name);

        let server = match rule.action {
            Action::Proxy => {
                let server = rule.server.clone().ok_or_else(|| {
                    ConfigError::Validation(format!("{prefix}: proxy 动作必须指定 server"))
                })?;
                if !servers.contains_key(&server) {
                    return Err(ConfigError::Validation(format!(
                        "{prefix}: 引用了不存在的服务器 {server}"
                    )));
                }
                Some(server)
            }
            Action::Direct | Action::Block => None,
        };

        let apps = rule
            .apps
            .iter()
            .map(|pattern| normalize_app_pattern(pattern))
            .collect();

        let mut domains = Vec::with_capacity(rule.domains.len());
        for pattern in &rule.domains {
            domains.push(normalize_domain_pattern(pattern).map_err(|error| {
                ConfigError::Validation(format!("{prefix}: domains 中的 {pattern:?} 无效: {error}"))
            })?);
        }

        let mut ips = Vec::with_capacity(rule.ips.len());
        for value in &rule.ips {
            ips.push(parse_ip_net(value).map_err(|error| {
                ConfigError::Validation(format!("{prefix}: ips 中的 {value:?} 无效: {error}"))
            })?);
        }

        let mut ports = Vec::new();
        for value in &rule.ports {
            ports.extend(parse_ports(value).map_err(|error| {
                ConfigError::Validation(format!("{prefix}: ports 中的 {value:?} 无效: {error}"))
            })?);
        }

        Ok(Self {
            index,
            name: rule.name.clone(),
            enabled: rule.enabled,
            action: rule.action,
            server,
            apps,
            domains,
            ips,
            ports,
        })
    }

    fn evaluate(&self, context: &MatchContext<'_>) -> (bool, String) {
        if !self.enabled {
            return (false, "已禁用".into());
        }

        if !self.apps.is_empty() {
            let Some(app) = context.app else {
                return (false, "规则限定应用，但当前连接没有可信应用身份".into());
            };
            let path = normalize_app_path(&app.path);
            if !self
                .apps
                .iter()
                .any(|pattern| wildcard_match(pattern, &path))
            {
                return (false, format!("应用不匹配: {}", app.path.display()));
            }
        }

        if !self.domains.is_empty() {
            let Some(host) = context.host else {
                return (false, "规则限定域名，但目标不是域名".into());
            };
            let host = host.to_lowercase();
            if !self
                .domains
                .iter()
                .any(|pattern| wildcard_match(pattern, &host))
            {
                return (false, format!("域名不匹配: {host}"));
            }
        }

        if !self.ips.is_empty() {
            let Some(ip) = context.ip else {
                return (false, "规则限定 IP，但目标没有 IP 地址".into());
            };
            if !self.ips.iter().any(|net| net.contains(&ip)) {
                return (false, format!("IP 不匹配: {ip}"));
            }
        }

        if !self.ports.is_empty() && !self.ports.iter().any(|range| range.contains(context.port)) {
            return (false, format!("端口不匹配: {}", context.port));
        }

        (true, "命中".into())
    }
}

#[derive(Debug, Clone, Copy)]
struct PortRange {
    start: u16,
    end: u16,
}

impl PortRange {
    fn contains(self, port: u16) -> bool {
        (self.start..=self.end).contains(&port)
    }
}

fn normalize_app_pattern(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

fn normalize_app_path(path: &Path) -> String {
    normalize_app_pattern(&path.to_string_lossy())
}

fn normalize_domain_pattern(raw: &str) -> Result<String, String> {
    let pattern = raw.trim().trim_end_matches('.');
    if pattern.is_empty() {
        return Err("不能为空".into());
    }
    if pattern.len() > 253 {
        return Err("长度超过 253 字节".into());
    }
    if pattern.starts_with('.') || pattern.split('.').any(str::is_empty) {
        return Err("域名标签不能为空".into());
    }
    if pattern.chars().any(|ch| {
        ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '[' | ']' | '#' | '@')
    }) {
        return Err("包含非法字符".into());
    }
    if !pattern.contains('*') && !pattern.contains('?') && pattern.parse::<IpAddr>().is_ok() {
        return Err("IP 地址应写在 ips 中，而不是 domains".into());
    }
    Ok(pattern.to_lowercase())
}

fn parse_ip_net(raw: &str) -> Result<IpNet, String> {
    let value = raw.trim();
    if let Ok(net) = value.parse::<IpNet>() {
        return Ok(net);
    }
    let ip: IpAddr = value
        .parse()
        .map_err(|_| format!("既不是 IP 也不是 CIDR: {value}"))?;
    let prefix = if ip.is_ipv4() { 32 } else { 128 };
    IpNet::new(ip, prefix).map_err(|error| format!("CIDR 无效: {error}"))
}

fn parse_ports(raw: &str) -> Result<Vec<PortRange>, String> {
    let mut ranges = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("包含空项".into());
        }
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (parse_port(start)?, parse_port(end)?),
            None => {
                let port = parse_port(part)?;
                (port, port)
            }
        };
        if start > end {
            return Err(format!("端口范围起点大于终点: {part}"));
        }
        ranges.push(PortRange { start, end });
    }
    Ok(ranges)
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let value = raw.trim();
    let port = value
        .parse::<u16>()
        .map_err(|_| format!("端口无效: {value}"))?;
    if port == 0 {
        return Err("端口不能为 0".into());
    }
    Ok(port)
}

/// 简单的 `*` / `?` 通配符匹配，`*` 可跨越点号。
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_text = 0usize;

    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            pi += 1;
            star_text = ti;
        } else if let Some(star_index) = star {
            pi = star_index + 1;
            star_text += 1;
            ti = star_text;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppIdentity, Target};

    fn compile(text: &str) -> Engine {
        Engine::compile(&ClientConfig::parse_str(text).unwrap()).unwrap()
    }

    fn base(extra: &str) -> String {
        format!(
            r#"
default_action = "direct"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false

[[servers]]
name = "node"
host = "127.0.0.1"
port = 1080
username = "alice"

{extra}
"#
        )
    }

    fn ctx<'a>(host: Option<&'a str>, ip: Option<IpAddr>, port: u16) -> MatchContext<'a> {
        MatchContext {
            app: None,
            host,
            ip,
            port,
        }
    }

    #[test]
    fn first_match_wins_and_default() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "all-direct"
action = "direct"

[[rules]]
name = "all-proxy"
action = "proxy"
server = "node"
"#,
        ));

        let decision = engine.decide(&ctx(Some("example.com"), None, 443));
        assert_eq!(decision.action, Action::Direct);
        assert_eq!(decision.rule_name.as_deref(), Some("all-direct"));

        let default_engine = compile(
            r#"
default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
"#,
        );
        let decision = default_engine.decide(&ctx(Some("example.com"), None, 443));
        assert_eq!(decision.action, Action::Block);
        assert!(decision.rule_name.is_none());
    }

    #[test]
    fn and_across_types_or_within_type() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "mixed"
action = "block"
domains = ["*.example.com", "api.test"]
ports = ["443", "8000-8100"]
"#,
        ));

        assert_eq!(
            engine.decide(&ctx(Some("a.example.com"), None, 443)).action,
            Action::Block
        );
        assert_eq!(
            engine.decide(&ctx(Some("api.test"), None, 8001)).action,
            Action::Block
        );
        assert_eq!(
            engine.decide(&ctx(Some("a.example.com"), None, 80)).action,
            Action::Direct
        );
        assert_eq!(
            engine.decide(&ctx(Some("other.test"), None, 443)).action,
            Action::Direct
        );
    }

    #[test]
    fn wildcard_does_not_match_apex() {
        assert!(wildcard_match("*.example.com", "a.example.com"));
        assert!(wildcard_match("*.example.com", "a.b.example.com"));
        assert!(!wildcard_match("*.example.com", "example.com"));
        assert!(wildcard_match("api-?.example.com", "api-1.example.com"));
        assert!(!wildcard_match("api-?.example.com", "api-12.example.com"));
    }

    #[test]
    fn cidr_and_port_ranges() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "lan"
action = "direct"
ips = ["10.0.0.0/8", "192.168.1.1", "::1/128"]
ports = ["1-1024", "8080"]
"#,
        ));

        assert_eq!(
            engine
                .decide(&ctx(None, Some("10.1.2.3".parse().unwrap()), 443))
                .action,
            Action::Direct
        );
        assert_eq!(
            engine
                .decide(&ctx(None, Some("192.168.1.1".parse().unwrap()), 8080))
                .action,
            Action::Direct
        );
        assert_eq!(
            engine
                .decide(&ctx(None, Some("::1".parse().unwrap()), 22))
                .action,
            Action::Direct
        );
        assert_eq!(
            engine
                .decide(&ctx(None, Some("10.1.2.3".parse().unwrap()), 9000))
                .action,
            Action::Direct
        );
    }

    #[test]
    fn domain_rules_do_not_match_ip_targets() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "domain-only"
action = "block"
domains = ["example.com"]
"#,
        ));
        let decision = engine.decide(&ctx(None, Some("93.184.216.34".parse().unwrap()), 443));
        assert_eq!(decision.action, Action::Direct);
        let traces = engine.explain(&ctx(None, Some("93.184.216.34".parse().unwrap()), 443));
        assert!(traces[0].detail.contains("目标不是域名"));
    }

    #[test]
    fn app_rules_require_identity() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "app"
action = "block"
apps = ["C:\\Apps\\demo.exe"]
"#,
        ));
        assert_eq!(
            engine.decide(&ctx(Some("example.com"), None, 443)).action,
            Action::Direct
        );

        let app = AppIdentity::new("C:\\Apps\\demo.exe");
        let context = MatchContext {
            app: Some(&app),
            host: Some("example.com"),
            ip: None,
            port: 443,
        };
        assert_eq!(engine.decide(&context).action, Action::Block);

        let other = AppIdentity::new("C:\\Apps\\other.exe");
        let context = MatchContext {
            app: Some(&other),
            host: Some("example.com"),
            ip: None,
            port: 443,
        };
        assert_eq!(engine.decide(&context).action, Action::Direct);
    }

    #[test]
    fn disabled_rule_is_skipped() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "disabled"
enabled = false
action = "block"
domains = ["example.com"]

[[rules]]
name = "proxy"
action = "proxy"
server = "node"
"#,
        ));
        let decision = engine.decide(&ctx(Some("example.com"), None, 443));
        assert_eq!(decision.action, Action::Proxy);
        assert_eq!(decision.server.as_deref(), Some("node"));
    }

    #[test]
    fn explain_marks_first_match() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "no"
action = "block"
domains = ["other.test"]

[[rules]]
name = "yes"
action = "proxy"
server = "node"
domains = ["example.com"]
"#,
        ));
        let evaluation = engine.evaluate(&ctx(Some("example.com"), None, 443));
        assert_eq!(evaluation.decision.rule_name.as_deref(), Some("yes"));
        assert_eq!(evaluation.traces.len(), 2);
        assert!(!evaluation.traces[0].matched);
        assert!(evaluation.traces[1].matched);
        assert!(evaluation.traces[0].detail.contains("域名不匹配"));
    }

    #[test]
    fn rejects_proxy_rule_with_unknown_server() {
        let text = base(
            r#"
[[rules]]
name = "bad"
action = "proxy"
server = "missing"
"#,
        );
        let config = ClientConfig::parse_str(&text).unwrap();
        let error = Engine::compile(&config).unwrap_err().to_string();
        assert!(error.contains("不存在的服务器"));
    }

    #[test]
    fn rejects_ip_in_domains() {
        let text = base(
            r#"
[[rules]]
name = "bad"
action = "block"
domains = ["1.2.3.4"]
"#,
        );
        let config = ClientConfig::parse_str(&text).unwrap();
        let error = Engine::compile(&config).unwrap_err().to_string();
        assert!(error.contains("ips"));
    }

    #[test]
    fn example_config_compiles() {
        let text = include_str!("../../../configs/client.example.toml");
        let config = ClientConfig::parse_str(text).unwrap();
        Engine::compile(&config).unwrap();
    }

    #[test]
    fn target_helpers_are_consistent() {
        let target = Target::parse_authority("example.com:443").unwrap();
        let decision = compile(&base("")).decide(&MatchContext::for_target(&target, None));
        assert_eq!(decision.action, Action::Direct);
    }
}
