use super::*;
use client_core::{profile::Shortcut, Engine, MatchContext, Target};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Setting {
    Host,
    Port,
    Timeout,
    Target,
    Label,
    Path,
    Name,
    Pin,
    Repeat,
}

impl Setting {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Host => "服务器地址",
            Self::Port => "端口",
            Self::Timeout => "超时（秒）",
            Self::Target => "目标及端口",
            Self::Label => "应用名称",
            Self::Path => "程序路径",
            Self::Name => "配置名称",
            Self::Pin => "管理员密码",
            Self::Repeat => "确认密码",
        }
    }
}

#[derive(Default)]
pub(super) struct Draft {
    pub fields: [String; Setting::Repeat as usize + 1],
    pub server: usize,
    pub encrypted: bool,
    pub lock: bool,
    pub diagnosis: String,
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

    fn server(&mut self, p: &Profile, index: usize) {
        if let Some(s) = p.config().servers.get(index) {
            self.server = index;
            self.fields[Setting::Host as usize] = s.host.clone();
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
    Move(usize, usize),
    Explain,
    ToggleApp(usize),
    RemoveApp(usize),
    AddApp,
    Browse,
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
            Edit::Explain => {
                let Ok(target) = Target::parse_authority(draft.get(Setting::Target).trim()) else {
                    draft.diagnosis = "请填写域名或 IP 和端口，例如 example.com:443。".into();
                    return;
                };
                let Ok(engine) = Engine::compile(p.config()) else {
                    self.message = "规则无效。".into();
                    return;
                };
                let traces = engine.explain(&MatchContext::for_target(&target, None));
                draft.diagnosis = match traces.iter().position(|t| t.matched) {
                    Some(i) => format!(
                        "第 {} 条 · {}   →   {}",
                        i + 1,
                        traces[i].name,
                        p.config().rules[i].action
                    ),
                    None => format!("未命中规则   →   默认 {}", engine.default_action()),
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
                    changed_endpoint = s.host != host || s.port != port;
                    s.host = host.into();
                    s.port = port;
                    s.connect_timeout_seconds = Some(timeout);
                    if s.validate().is_err() {
                        self.message =
                            "请检查服务器地址、端口（1–65535）及超时（1–300 秒）。".into();
                        return;
                    }
                }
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
                if changed_endpoint {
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
