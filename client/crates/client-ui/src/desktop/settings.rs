use super::*;
use client_core::{
    profile::Shortcut, rules::split_targets, Action, AppIdentity, ClientConfig, Engine,
    MatchContext, RuleConfig, Target,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Setting {
    Host,
    ApiUrl,
    Port,
    Timeout,
    Target,
    TestApp,
    RuleName,
    RuleApps,
    RuleTargets,
    RulePorts,
    Label,
    Path,
    Name,
    Pin,
    Repeat,
}

impl Setting {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::ApiUrl => "状态/账号服务地址",
            Self::Host => "服务器地址",
            Self::Port => "端口",
            Self::Timeout => "超时（秒）",
            Self::Target => "目标及端口",
            Self::TestApp => "测试程序",
            Self::RuleName => "规则名称",
            Self::RuleApps => "应用程序",
            Self::RuleTargets => "目标主机",
            Self::RulePorts => "目标端口",
            Self::Label => "应用名称",
            Self::Path => "程序路径",
            Self::Name => "配置名称",
            Self::Pin => "管理员密码",
            Self::Repeat => "确认密码",
        }
    }
}

pub(super) struct RuleEditor {
    pub index: Option<usize>,
    pub action: Action,
    pub server: Option<String>,
}

pub(super) fn action_label(action: Action, server: Option<&str>) -> String {
    match action {
        Action::Direct => "直连".into(),
        Action::Proxy => format!("代理 · {}", server.unwrap_or("未选择")),
        Action::Block => "阻断".into(),
    }
}

#[derive(Default)]
pub(super) struct Draft {
    pub fields: [String; Setting::Repeat as usize + 1],
    pub server: usize,
    pub encrypted: bool,
    pub lock: bool,
    pub diagnosis: String,
    pub editor: Option<RuleEditor>,
    pub deleting: Option<usize>,
}

impl Draft {
    pub(super) fn new(p: &Profile) -> Self {
        let mut draft = Self {
            encrypted: p.encrypted(),
            lock: !p.encrypted() || p.lock_connections_view,
            ..Default::default()
        };
        draft.fields[Setting::Name as usize] = p.name.clone();
        draft.fields[Setting::Target as usize] = "example.com:443".into();
        draft.server(p, 0);
        draft
    }

    fn open_rule(&mut self, config: &ClientConfig, index: Option<usize>) {
        let rule = index.and_then(|i| config.rules.get(i));
        self.deleting = None;
        self.fields[Setting::RuleName as usize] = rule.map(|r| r.name.clone()).unwrap_or_default();
        self.fields[Setting::RuleApps as usize] =
            rule.map(|r| r.apps.join("; ")).unwrap_or_default();
        self.fields[Setting::RuleTargets as usize] = rule
            .map(|r| {
                r.domains
                    .iter()
                    .chain(&r.ips)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default();
        self.fields[Setting::RulePorts as usize] =
            rule.map(|r| r.ports.join("; ")).unwrap_or_default();
        let (action, server) = match rule {
            Some(r) => (r.action, r.server.clone()),
            None => {
                let server = config
                    .default_server
                    .clone()
                    .or_else(|| config.servers.first().map(|s| s.name.clone()));
                (
                    if server.is_some() {
                        Action::Proxy
                    } else {
                        Action::Direct
                    },
                    server,
                )
            }
        };
        self.editor = Some(RuleEditor {
            index,
            action,
            server,
        });
    }

    fn apply_rule(&self, config: &mut ClientConfig) -> Result<(), String> {
        let form = self.editor.as_ref().ok_or("请先选择规则。")?;
        let name = self.get(Setting::RuleName).trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("请填写规则名称，最多 128 字节。".into());
        }
        if name.eq_ignore_ascii_case("Default")
            || name == "默认规则"
            || config
                .rules
                .iter()
                .enumerate()
                .any(|(i, r)| Some(i) != form.index && r.name.trim().eq_ignore_ascii_case(name))
        {
            return Err("规则名称已使用，请换一个名称。".into());
        }
        let (domains, ips) = split_targets(self.get(Setting::RuleTargets))?;
        let apps = self.get(Setting::RuleApps).trim();
        let ports = self.get(Setting::RulePorts).trim();
        let apps: Vec<String> = if apps.is_empty() {
            vec![]
        } else {
            apps.split(';').map(|a| a.trim().to_owned()).collect()
        };
        if apps.iter().any(String::is_empty) {
            return Err("程序列表包含空项，请检查分号。".into());
        }
        let enabled = form
            .index
            .and_then(|i| config.rules.get(i))
            .is_none_or(|r| r.enabled);
        let rule = RuleConfig {
            name: name.into(),
            enabled,
            action: form.action,
            server: form.server.clone(),
            apps,
            domains,
            ips,
            ports: if ports.is_empty() {
                vec![]
            } else {
                ports
                    .split([';', ','])
                    .map(|s| s.trim().to_owned())
                    .collect()
            },
        };
        if let Some(i) = form.index {
            *config
                .rules
                .get_mut(i)
                .ok_or("找不到这条规则，请返回列表。")? = rule;
        } else {
            config.rules.push(rule);
        }
        Engine::compile(config).map_err(|_| {
            "请检查端口和所选服务器。端口范围为 1–65535，可填写 80; 443; 8000-8080。".to_owned()
        })?;
        Ok(())
    }

    fn server(&mut self, p: &Profile, index: usize) {
        if let Some(s) = p.config().servers.get(index) {
            self.server = index;
            self.fields[Setting::Host as usize] = s.host.clone();
            self.fields[Setting::ApiUrl as usize] = s.api_url.clone().unwrap_or_default();
            self.fields[Setting::Port as usize] = s.port.to_string();
            self.fields[Setting::Timeout as usize] = s
                .connect_timeout_seconds
                .unwrap_or(p.config().agent.connect_timeout_seconds)
                .to_string();
        }
    }
    pub(super) fn get(&self, key: Setting) -> &str {
        &self.fields[key as usize]
    }
}

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Server(usize),
    Save,
    Rule(usize),
    OpenRule(Option<usize>),
    CancelRule,
    SaveRule,
    Route(Action, Option<usize>),
    AskDelete(Option<usize>),
    DeleteRule(usize),
    Move(usize, usize),
    Explain,
    ToggleApp(usize),
    RemoveApp(usize),
    AddApp,
    Browse,
    Transparent,
    TransparentDns,
    BlockQuic,
    Enable,
    Encrypt,
    Lock,
    Export,
}

impl Desktop {
    pub(super) fn edit(&mut self, edit: Edit, cx: &mut Context<Self>) {
        self.set_field(None);
        let Some(p) = self.profile.as_ref() else {
            return;
        };
        if !self.page.is_some_and(|page| SETTINGS.contains(&page))
            || (p.encrypted() && !self.unlocked)
        {
            return;
        }
        let draft = &mut self.draft;
        match edit {
            Edit::Server(i) => return draft.server(p, i),
            Edit::OpenRule(index) => {
                draft.open_rule(p.config(), index);
                return;
            }
            Edit::CancelRule => {
                draft.editor = None;
                return;
            }
            Edit::AskDelete(index) => {
                draft.deleting = index;
                return;
            }
            Edit::Route(action, index) if draft.editor.is_some() => {
                if let Some(form) = draft.editor.as_mut() {
                    form.action = action;
                    form.server = index
                        .and_then(|i| p.config().servers.get(i))
                        .map(|s| s.name.clone());
                }
                return;
            }
            Edit::Explain => {
                let Ok(target) = Target::parse_authority(draft.get(Setting::Target).trim()) else {
                    draft.diagnosis = "请填写域名或 IP 和端口，例如 example.com:443。".into();
                    return;
                };
                let Ok(engine) = Engine::compile(p.config()) else {
                    self.message = "规则无效。".into();
                    return;
                };
                let path = draft.get(Setting::TestApp).trim();
                let app = (!path.is_empty()).then(|| AppIdentity::new(path));
                let traces = engine.explain(&MatchContext::for_target(&target, app.as_ref()));
                draft.diagnosis = match traces.iter().position(|t| t.matched) {
                    Some(i) => {
                        let r = &p.config().rules[i];
                        format!(
                            "命中第 {} 条 · {}   →   {}",
                            i + 1,
                            r.name,
                            action_label(r.action, r.server.as_deref())
                        )
                    }
                    None => format!(
                        "命中默认规则   →   {}",
                        action_label(engine.default_action(), engine.default_server())
                    ),
                };
                return;
            }
            Edit::Encrypt => {
                draft.encrypted = !draft.encrypted;
                draft.fields[Setting::Pin as usize].clear();
                draft.fields[Setting::Repeat as usize].clear();
                return;
            }
            Edit::Lock => {
                draft.lock = !draft.lock;
                return;
            }
            Edit::Export => return self.export(cx),
            Edit::Browse => return self.pick_program(false, cx),
            _ => {}
        }
        if self.running.is_some() {
            self.message = "请先回到主页关闭代理，再修改配置。".into();
            return;
        }
        let mut config = p.config().clone();
        let mut apps = p.apps().to_vec();
        let mut changed_endpoint = false;
        let mut name = p.name.as_str();
        match edit {
            Edit::Save => {
                name = draft.get(Setting::Name).trim();
                if name.is_empty()
                    || name.chars().count() > 80
                    || name.chars().any(char::is_control)
                {
                    self.message = "配置名称需为 1–80 个字符。".into();
                    return;
                }
                if let Some(s) = config.servers.get_mut(draft.server) {
                    let (Ok(port), Ok(timeout)) = (
                        draft.get(Setting::Port).trim().parse::<u16>(),
                        draft.get(Setting::Timeout).trim().parse::<u64>(),
                    ) else {
                        self.message = "请填写有效的端口和超时时间。".into();
                        return;
                    };
                    let host = draft.get(Setting::Host).trim();
                    let endpoint = draft.get(Setting::ApiUrl).trim();
                    let api_url = (!endpoint.is_empty()).then(|| endpoint.to_owned());
                    changed_endpoint = s.host != host || s.port != port || s.api_url != api_url;
                    s.api_url = api_url;
                    s.host = host.into();
                    s.port = port;
                    s.connect_timeout_seconds = Some(timeout);
                    if let Err(message) = s.account_url() {
                        self.message = message;
                        return;
                    }
                    if s.validate().is_err() {
                        self.message =
                            "请检查服务器地址、端口（1–65535）及超时（1–300 秒）。".into();
                        return;
                    }
                }
            }
            Edit::SaveRule => {
                if let Err(reason) = draft.apply_rule(&mut config) {
                    self.message = reason;
                    return;
                }
            }
            Edit::Route(action, index) => {
                config.default_action = action;
                config.default_server = index
                    .and_then(|i| config.servers.get(i))
                    .map(|s| s.name.clone());
                if Engine::compile(&config).is_err() {
                    self.message = "默认规则无效，请检查所选服务器。".into();
                    return;
                }
            }
            Edit::DeleteRule(i) if draft.deleting == Some(i) && i < config.rules.len() => {
                config.rules.remove(i);
            }
            Edit::Rule(i) => {
                if let Some(rule) = config.rules.get_mut(i) {
                    rule.enabled = !rule.enabled
                }
            }
            Edit::Move(i, j) if i < config.rules.len() && j < config.rules.len() => {
                config.rules.swap(i, j)
            }
            Edit::ToggleApp(i) => {
                if let Some(app) = apps.get_mut(i) {
                    app.enabled = !app.enabled
                }
            }
            Edit::RemoveApp(i) if i < apps.len() => {
                apps.remove(i);
            }
            Edit::Transparent => {
                config.agent.transparent_proxy_enabled = !config.agent.transparent_proxy_enabled
            }
            Edit::TransparentDns => {
                config.agent.transparent_dns_enabled = !config.agent.transparent_dns_enabled
            }
            Edit::BlockQuic => config.agent.block_quic_on_proxy = !config.agent.block_quic_on_proxy,
            Edit::Enable => config.agent.hook_ipc_enabled = !config.agent.hook_ipc_enabled,
            Edit::AddApp => {
                let label = draft.get(Setting::Label).trim();
                let path = draft.get(Setting::Path).trim();
                if label.is_empty() || !files::program_path(std::path::Path::new(path)) {
                    self.message = "请填写应用名称和本地 .exe 文件的完整路径。".into();
                    return;
                }
                apps.push(Shortcut {
                    label: label.into(),
                    path: path.into(),
                    enabled: true,
                });
            }
            _ => return,
        }
        let Some(store) = &mut self.store else { return };
        if changed_endpoint && store.remember(&self.username, None).is_err() {
            self.message = "无法清除旧凭据，未更改服务地址。".into();
            return;
        }
        match store.save_active(&p.id, name, config, apps) {
            Ok(next) => {
                if matches!(edit, Edit::Save) {
                    draft.fields[Setting::Name as usize].clone_from(&next.name);
                }
                if matches!(edit, Edit::AddApp) {
                    draft.fields[Setting::Label as usize].clear();
                    draft.fields[Setting::Path as usize].clear();
                }
                draft.diagnosis.clear();
                draft.deleting = None;
                draft.editor = None;
                if changed_endpoint {
                    self.account.reset();
                    self.password.clear();
                    self.remember = false;
                    self.message = "已保存新地址。请在主页重新输入代理密码。".into();
                } else {
                    self.message = "已保存。".into();
                }
                self.profile = Some(next);
            }
            Err(_) => self.message = "保存失败，请检查配置、文件权限及 Windows 登录状态。".into(),
        }
    }
}
