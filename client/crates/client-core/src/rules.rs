use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use ipnet::IpNet;

use crate::config::{ClientConfig, RuleConfig, ServerConfig};
use crate::error::ConfigError;
use crate::model::{Action, AppIdentity, Decision, MatchContext, RuleTrace};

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

    /// 系统 DNS 看不到真正的应用，未知的应用和端口不能排除前置代理或阻断规则。
    /// 仅凭 IP 才能命中的规则留到建连时判断。
    pub fn direct_dns(&self, host: &str, app: Option<&AppIdentity>) -> bool {
        for r in self.rules.iter().filter(|r| r.enabled) {
            if app.is_some() && r.check_app(app).is_err() {
                continue;
            }
            let hit = r.domains.iter().any(|p| wildcard_match(p, host));
            let any = r.domains.is_empty() && r.ips.is_empty();
            if !hit && !any {
                continue;
            }
            if r.action != Action::Direct {
                return false;
            }
            if r.ports.is_empty() && (app.is_some() || r.apps.is_empty()) {
                return true;
            }
        }
        self.default_action == Action::Direct
    }

    /// 已有 IP 足以命中时，无需等待该条或后续规则的域名条件。
    pub fn may_match_domain_before(
        &self,
        app: Option<&AppIdentity>,
        ip: IpAddr,
        port: u16,
    ) -> bool {
        for r in &self.rules {
            if !r.enabled
                || (!r.ports.is_empty() && !r.ports.iter().any(|p| p.contains(port)))
                || r.check_app(app).is_err()
            {
                continue;
            }
            if r.ips.iter().any(|net| net.contains(ip)) {
                return false;
            }
            if !r.domains.is_empty() {
                return true;
            }
            if r.ips.is_empty() {
                return false;
            }
        }
        false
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
    ips: Vec<IpMatcher>,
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
            .map(|pattern| {
                let pattern = normalize_app_pattern(pattern);
                if pattern.contains('/') {
                    pattern
                } else {
                    pattern.to_lowercase()
                }
            })
            .collect();

        let mut domains = Vec::with_capacity(rule.domains.len());
        for pattern in &rule.domains {
            domains.push(normalize_domain_pattern(pattern).map_err(|error| {
                ConfigError::Validation(format!("{prefix}: domains 中的 {pattern:?} 无效: {error}"))
            })?);
        }

        let mut ips = Vec::with_capacity(rule.ips.len());
        for value in &rule.ips {
            ips.push(parse_ip_matcher(value).map_err(|error| {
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

    fn check_app(&self, app: Option<&AppIdentity>) -> Result<(), String> {
        if self.apps.is_empty() {
            return Ok(());
        }
        let app = app.ok_or("规则限定应用，但当前连接没有可信应用身份")?;
        let path = normalize_app_path(&app.path);
        let filename = path.rsplit('/').next().unwrap_or_default().to_lowercase();
        if self.apps.iter().any(|pattern| {
            wildcard_match(
                pattern,
                if pattern.contains('/') {
                    &path
                } else {
                    &filename
                },
            )
        }) {
            Ok(())
        } else {
            Err(format!("应用不匹配: {}", app.path.display()))
        }
    }

    fn evaluate(&self, context: &MatchContext<'_>) -> (bool, String) {
        if !self.enabled {
            return (false, "已禁用".into());
        }

        if let Err(detail) = self.check_app(context.app) {
            return (false, detail);
        }

        // 域名和 IP 同属目标主机条件。直接使用调用方提供的目标，不额外解析 DNS。
        if !self.domains.is_empty() || !self.ips.is_empty() {
            let host = context
                .host
                .filter(|_| !self.domains.is_empty())
                .map(str::to_lowercase);
            let domain_hit = host.as_ref().is_some_and(|h| {
                self.domains
                    .iter()
                    .any(|pattern| wildcard_match(pattern, h))
            });
            let ip_hit = context
                .ip
                .is_some_and(|ip| self.ips.iter().any(|net| net.contains(ip)));
            if !domain_hit && !ip_hit {
                let detail = if self.ips.is_empty() {
                    match host {
                        Some(h) => format!("域名不匹配: {h}"),
                        None => "规则限定域名，但目标不是域名".into(),
                    }
                } else if self.domains.is_empty() {
                    match context.ip {
                        Some(ip) => format!("IP 不匹配: {ip}"),
                        None => "规则限定 IP，但目标没有 IP 地址".into(),
                    }
                } else {
                    "目标主机不匹配".into()
                };
                return (false, detail);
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

#[derive(Debug, Clone)]
enum IpMatcher {
    Network(IpNet),
    Range(std::ops::RangeInclusive<IpAddr>),
}

impl IpMatcher {
    fn contains(&self, ip: IpAddr) -> bool {
        match self {
            Self::Network(net) => net.contains(&ip),
            Self::Range(range) => range.contains(&ip),
        }
    }
}

fn parse_ip_matcher(raw: &str) -> Result<IpMatcher, String> {
    if let Some((left, right)) = raw.split_once('-') {
        let start = left
            .trim()
            .parse::<IpAddr>()
            .map_err(|_| "IP 范围起点无效")?;
        let end = right
            .trim()
            .parse::<IpAddr>()
            .map_err(|_| "IP 范围终点无效")?;
        if start.is_ipv4() != end.is_ipv4() {
            return Err("IP 范围两端必须使用相同的地址类型".into());
        }
        if start > end {
            return Err("IP 范围起点大于终点".into());
        }
        return Ok(IpMatcher::Range(start..=end));
    }
    parse_ip_net(raw).map(IpMatcher::Network)
}

/// 规则编辑器将统一目标栏拆成原有的域名和 IP 列表。
pub fn split_targets(raw: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let mut domains = Vec::new();
    let mut ips = Vec::new();
    if raw.trim().is_empty() {
        return Ok((domains, ips));
    }
    for value in raw.split([';', ',']).map(str::trim) {
        if value.is_empty() {
            return Err("目标主机包含空项".into());
        }
        // 连字符也可出现在域名中。不能把拼错的数字地址静默当作域名。
        let looks_like_ip = |s: &str| {
            let s = s.trim();
            s.contains(':')
                || (s.contains('.') && s.bytes().all(|b| b == b'.' || b.is_ascii_digit()))
        };
        if value.contains('/')
            || looks_like_ip(value)
            || value.split_once('-').is_some_and(|(a, b)| {
                a.trim().parse::<IpAddr>().is_ok()
                    || b.trim().parse::<IpAddr>().is_ok()
                    || (looks_like_ip(a) && looks_like_ip(b))
            })
        {
            parse_ip_matcher(value).map_err(|e| format!("目标地址 {value} 无效，{e}"))?;
            ips.push(value.to_owned());
        } else {
            normalize_domain_pattern(value).map_err(|e| format!("目标主机 {value} 无效，{e}"))?;
            domains.push(value.to_owned());
        }
    }
    Ok((domains, ips))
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
    for part in raw.split([';', ',']) {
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
    fn mixed_host_conditions_keep_app_and_port_constraints() {
        let engine = compile(&base(
            r#"
[[rules]]
name="browser"
action="block"
apps=["msedge.exe", "chrome*.exe"]
domains=["*.example.org"]
ips=["10.0.0.0/8", "192.168.1.1-192.168.1.255"]
ports=["80;443,8000-8080"]
"#,
        ));
        let check = |path: &str, host: &str, port| {
            let target = Target::parse(host, port).unwrap();
            let app = AppIdentity::new(path);
            engine
                .decide(&MatchContext::for_target(&target, Some(&app)))
                .action
        };
        assert_eq!(
            check(r"C:\Apps\MSEdge.exe", "one.example.org", 443),
            Action::Block
        );
        assert_eq!(check("chrome-beta.exe", "10.1.2.3", 80), Action::Block);
        assert_eq!(
            check("D:/browser/Chrome.exe", "192.168.1.255", 8080),
            Action::Block
        );
        assert_eq!(check("msedge.exe", "one.example.org", 8081), Action::Direct);
        assert_eq!(check("other.exe", "10.1.2.3", 80), Action::Direct);
        assert_eq!(check("msedge.exe", "192.168.2.1", 80), Action::Direct);
        assert_eq!(
            engine
                .decide(&ctx(Some("one.example.org"), None, 443))
                .action,
            Action::Direct
        );
        let app = AppIdentity::new("msedge.exe");
        let mut both = ctx(
            Some("unmatched.org"),
            Some("10.0.0.1".parse().unwrap()),
            443,
        );
        both.app = Some(&app);
        assert!(engine.explain(&both)[0].matched);
    }

    #[test]
    fn direct_dns_preserves_possible_earlier_proxy() {
        let engine = compile(&base(
            r#"
[[rules]]
name="browser"
apps=["edge.exe"]
ports=["443"]
domains=["*.example"]
action="proxy"
server="node"
[[rules]]
name="direct"
domains=["*.example"]
action="direct"
"#,
        ));
        let browser = AppIdentity::new("Edge.exe");
        assert!(!engine.direct_dns("a.example", Some(&browser)));
        assert!(!engine.direct_dns("a.example", None));
        assert!(engine.direct_dns("other.test", None));
        assert!(engine.direct_dns("other.test", Some(&browser)));
        assert!(engine.direct_dns("a.example", Some(&AppIdentity::new("other.exe"))));
    }

    #[test]
    fn direct_dns_global_exception_before_app_proxy() {
        let engine = compile(&base(
            r#"
[[rules]]
name="local"
domains=["*.cn"]
action="direct"
[[rules]]
name="browser"
apps=["edge.exe"]
action="proxy"
server="node"
"#,
        ));
        let edge = AppIdentity::new("edge.exe");
        let other = AppIdentity::new("other.exe");
        for app in [None, Some(&edge), Some(&other)] {
            assert!(engine.direct_dns("baidu.cn", app));
        }
        assert!(!engine.direct_dns("google.com", None));
        assert!(!engine.direct_dns("google.com", Some(&edge)));
        assert!(engine.direct_dns("google.com", Some(&other)));
    }

    #[test]
    fn direct_dns_defers_ip_only_rules() {
        let engine = compile(&base(
            r#"
[[rules]]
name="vpn"
ips=["10.0.0.0/8"]
action="proxy"
server="node"
"#,
        ));
        assert!(engine.direct_dns("a.example", None));
        assert!(engine.direct_dns("a.example", Some(&AppIdentity::new("edge.exe"))));
    }

    #[test]
    fn direct_dns_app_exception_needs_identity() {
        let mut config = ClientConfig::parse_str(&base(
            r#"
[[rules]]
name="browser"
apps=["edge.exe"]
action="direct"
"#,
        ))
        .unwrap();
        config.default_action = Action::Proxy;
        config.default_server = Some("node".into());
        let engine = Engine::compile(&config).unwrap();
        assert!(!engine.direct_dns("a.example", None));
        assert!(engine.direct_dns("a.example", Some(&AppIdentity::new("edge.exe"))));
    }

    #[test]
    fn direct_dns_preserves_port_specific_block() {
        let engine = compile(&base(
            r#"
[[rules]]
name="deny"
ports=["443"]
action="block"
"#,
        ));
        assert!(!engine.direct_dns("a.example", None));
    }

    #[test]
    fn domain_probe_obeys_order_identity_port_and_enabled_state() {
        let engine = compile(&base(
            r#"
[[rules]]
name="off"
enabled=false
domains=["ignored.example"]
action="block"
[[rules]]
name="lan"
ips=["10.0.0.0/8"]
action="direct"
[[rules]]
name="browser"
apps=["edge.exe"]
ports=["443"]
domains=["*.example.com"]
ips=["192.0.2.1"]
action="proxy"
server="node"
[[rules]]
name="stop"
action="block"
[[rules]]
name="late"
domains=["*"]
action="direct"
"#,
        ));
        let app = AppIdentity::new("Edge.exe");
        let ip = "203.0.113.4".parse().unwrap();
        assert!(engine.may_match_domain_before(Some(&app), ip, 443));
        assert!(!engine.may_match_domain_before(None, ip, 443));
        assert!(!engine.may_match_domain_before(Some(&app), ip, 80));
        for addr in ["10.1.2.3", "192.0.2.1"] {
            assert!(!engine.may_match_domain_before(Some(&app), addr.parse().unwrap(), 443));
        }
    }

    #[test]
    fn browser_proxy_respects_direct_exceptions_and_fallback() {
        let engine = compile(&base(
            r#"
[[rules]]
name = "intranet"
action = "direct"
domains = ["*.internal.example"]
ips = ["192.168.0.0/16"]
[[rules]]
name = "browser"
action = "proxy"
server = "node"
apps = ["msedge.exe"]
"#,
        ));
        let app = AppIdentity::new(r"C:\Program Files\Browser\msedge.exe");
        for (host, identity, action, rule) in [
            (
                "wiki.internal.example",
                Some(&app),
                Action::Direct,
                Some("intranet"),
            ),
            ("192.168.10.9", Some(&app), Action::Direct, Some("intranet")),
            ("example.org", Some(&app), Action::Proxy, Some("browser")),
            ("example.org", None, Action::Direct, None),
        ] {
            let target = Target::parse(host, 443).unwrap();
            let decision = engine.decide(&MatchContext::for_target(&target, identity));
            assert_eq!(decision.action, action);
            assert_eq!(decision.rule_name.as_deref(), rule);
            assert_eq!(
                decision.server.as_deref(),
                (action == Action::Proxy).then_some("node")
            );
        }
    }

    #[test]
    fn path_patterns_still_require_matching_directory() {
        let engine = compile(&base(
            r#"
[[rules]]
name="path"
action="block"
apps=["C:/Apps/*.exe"]
"#,
        ));
        for (path, matched) in [
            (r"C:\Apps\demo.exe", true),
            ("D:/Apps/demo.exe", false),
            ("demo.exe", false),
        ] {
            let app = AppIdentity::new(path);
            let mut context = ctx(Some("site.test"), None, 80);
            context.app = Some(&app);
            assert_eq!(engine.explain(&context)[0].matched, matched);
        }
    }

    #[test]
    fn ranges_are_inclusive_and_never_cross_address_families() {
        let engine = compile(&base(
            r#"
[[rules]]
name="ranges"
action="block"
ips=["192.168.1.1 - 192.168.1.255","2001:db8::1-2001:db8::f"]
"#,
        ));
        for ip in [
            "192.168.1.1",
            "192.168.1.150",
            "192.168.1.255",
            "2001:db8::1",
            "2001:db8::f",
        ] {
            assert!(engine.explain(&ctx(None, Some(ip.parse().unwrap()), 443))[0].matched);
        }
        for ip in ["192.168.1.0", "192.168.2.0", "2001:db8::10"] {
            assert!(!engine.explain(&ctx(None, Some(ip.parse().unwrap()), 443))[0].matched);
        }
        assert_eq!(
            engine.explain(&ctx(Some("example.org"), None, 80))[0].detail,
            "规则限定 IP，但目标没有 IP 地址"
        );
        for range in [
            "192.168.1.1-::1",
            "::2-::1",
            "10.1.1.2-10.1.1.1",
            "10.2.3.4-",
            "-192.168.0.1",
            "1.2.3.4-bad",
        ] {
            let mut config = ClientConfig::parse_str(&base("")).unwrap();
            config.rules = crate::profile::Profile::blank("test".into())
                .config()
                .rules
                .clone();
            config.rules[0].ips = vec![range.into()];
            assert!(Engine::compile(&config).is_err(), "{range}");
            assert!(split_targets(range).is_err(), "{range}");
        }
    }

    #[test]
    fn unified_targets_split_without_confusing_hyphenated_domains() {
        let (domains,ips)=split_targets("localhost; api-gw.example.com, *.test; ::1;10.0.0.0/8, 192.168.0.1-192.168.0.2;127.0.0.1").unwrap();
        assert_eq!(domains, ["localhost", "api-gw.example.com", "*.test"]);
        assert_eq!(
            ips,
            ["::1", "10.0.0.0/8", "192.168.0.1-192.168.0.2", "127.0.0.1"]
        );
        assert_eq!(split_targets("  ").unwrap(), (vec![], vec![]));
        for value in [
            "a;;b",
            "abc..test",
            "300.0.0.1",
            "10.0.0.0/33",
            "bad:80",
            "http://example.com",
        ] {
            assert!(split_targets(value).is_err(), "{value}");
        }
        for value in ["1;0", "443;65536", "80;;81", "100-99"] {
            assert!(parse_ports(value).is_err());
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
