use client_agent::{Agent, ResolvedCredential};
use client_core::profile::{Profile, MAX_BYTES};
use client_platform::{
    profiles::{Dpapi, ProfileStore},
    system_store,
};
use gpui::{prelude::*, Context, *};
use secrecy::ExposeSecret;
use std::{io::Read, path::PathBuf};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

mod input;
mod view;

const KEY: &[u8; 32] = include_bytes!(concat!(env!("OUT_DIR"), "/profile.key"));
const SETTINGS: [&str; 4] = [
    "服务器地址与端口",
    "代理网段与分流规则",
    "过代理程序与参数",
    "导出配置文件",
];
const LOGS: &str = "连接记录";
const MANAGE: &str = "管理配置列表";

pub fn run() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(850.), px(700.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("S5  ·  socks5-client".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(600.), px(620.))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Desktop::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    File,
    Settings,
    View,
    Profiles,
}
#[derive(Clone)]
enum Command {
    Menu(Menu),
    Home,
    Theme,
    Import,
    Select(String),
    Page(&'static str),
    Focus(Field),
    Power,
    Remember,
    Confirm,
    Cancel,
    Shortcut,
}
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Username,
    Password,
    Admin,
}
enum Change {
    Select(String),
    Import(String, String),
}
enum Dialog {
    Unlock(&'static str),
    Change(Change),
}

struct Desktop {
    focus: FocusHandle,
    store: Option<ProfileStore<Dpapi>>,
    profile: Option<Profile>,
    dark: bool,
    menu: Option<Menu>,
    page: Option<&'static str>,
    dialog: Option<Dialog>,
    unlocked: bool,
    username: String,
    password: String,
    admin: String,
    field: Option<Field>,
    selection: std::ops::Range<usize>,
    marked: Option<std::ops::Range<usize>>,
    remember: bool,
    message: String,
    runtime: Option<Runtime>,
    running: Option<CancellationToken>,
    after_stop: Option<Change>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if let Some(token) = self.running.take() {
            token.cancel()
        }
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background()
        }
    }
}

impl Desktop {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let store = std::env::var_os("LOCALAPPDATA").and_then(|d| {
            ProfileStore::open(
                PathBuf::from(d).join("socks5-gateway-client/profiles"),
                Dpapi,
                system_store(),
                *KEY,
            )
            .ok()
        });
        let mut app = Self {
            focus,
            store,
            profile: None,
            dark: true,
            menu: None,
            page: None,
            dialog: None,
            unlocked: false,
            username: String::new(),
            password: String::new(),
            admin: String::new(),
            field: None,
            selection: 0..0,
            marked: None,
            remember: false,
            message: String::new(),
            runtime: Runtime::new().ok(),
            running: None,
            after_stop: None,
        };
        if let Some(store) = &app.store {
            match store.active() {
                Ok(Some(profile)) => app.activate(profile),
                Ok(None) => {}
                Err(_) => {
                    app.message = "无法解锁本地配置，请使用原 Windows 账户或重新导入。".into()
                }
            }
        } else {
            app.message = "无法打开本地配置目录。".into()
        }
        app
    }

    fn home(&mut self) {
        self.menu = None;
        self.page = None;
        self.dialog = None;
        self.admin.clear();
        self.unlocked = false;
        self.set_field(None);
    }

    fn activate(&mut self, profile: Profile) {
        self.home();
        self.profile = Some(profile);
        self.username.clear();
        self.password.clear();
        self.remember = false;
        if let Some(store) = &self.store {
            if let Some(entry) = store.current() {
                self.username.clone_from(&entry.username);
            }
            match store.remembered() {
                Ok(Some(user)) => {
                    self.password.clone_from(user.secret.expose_secret());
                    self.remember = true;
                }
                Ok(None) => {}
                Err(_) => self.message = "无法读取已保存的密码，请重新输入。".into(),
            }
        }
    }

    fn request_change(&mut self, change: Change) {
        let updating = match &change {
            Change::Import(text, name) => match Profile::decode(text, name, KEY) {
                Ok(p) => self
                    .store
                    .as_ref()
                    .is_some_and(|s| s.entries().iter().any(|e| e.profile_id == p.id)),
                Err(_) => {
                    self.message = "无法导入，请检查文件内容和发行版本。".into();
                    return;
                }
            },
            Change::Select(id) => {
                if self.profile.as_ref().is_some_and(|p| &p.id == id) {
                    self.home();
                    return;
                }
                false
            }
        };
        self.home();
        if self.running.is_some() || updating {
            self.dialog = Some(Dialog::Change(change));
        } else {
            self.change(change)
        }
    }

    fn change(&mut self, change: Change) {
        let Some(store) = &mut self.store else {
            self.message = "本地配置不可用。".into();
            return;
        };
        let result = match change {
            Change::Select(id) => store.switch(&id),
            Change::Import(text, name) => store.import(&text, &name),
        };
        match result {
            Ok(profile) => self.activate(profile),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                self.message = "无法更新，请检查本地权限或使用新配置编号。".into()
            }
            Err(_) => self.message = "无法加载配置，请检查文件与 Windows 登录状态。".into(),
        }
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入配置文件".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = result.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let mut text = String::new();
            let read = std::fs::File::open(path)
                .and_then(|file| file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text));
            let _ = this.update(cx, |app, cx| {
                if read.is_err() || text.len() > MAX_BYTES {
                    app.message = "文件无法读取或超过 2 MB。".into();
                } else {
                    app.request_change(Change::Import(text, name))
                }
                cx.notify()
            });
        })
        .detach();
    }

    fn stop(&mut self, after: Option<Change>) {
        if let Some(token) = &self.running {
            self.after_stop = after;
            token.cancel();
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let (Some(p), Some(store), Some(runtime)) = (&self.profile, &mut self.store, &self.runtime)
        else {
            self.message = "配置或运行环境不可用。".into();
            return;
        };
        if self.username.trim().is_empty()
            || self.password.is_empty()
            || self.username.len() > 255
            || self.password.len() > 255
        {
            self.message = "请填写用户名和密码，每项最多 255 字节。".into();
            return;
        }
        let mut config = p.config().clone();
        let credentials = config
            .servers
            .iter_mut()
            .map(|s| {
                s.username.clone_from(&self.username);
                (
                    s.name.clone(),
                    ResolvedCredential::new(self.username.clone(), self.password.clone()),
                )
            })
            .collect();
        // 托管连接记录不通过原有 CLI 的独立查询入口暴露。
        if p.encrypted() && p.lock_connections_view {
            config.agent.control_ipc_enabled = false
        }
        let Ok(agent) = runtime.block_on(Agent::bind(&config, credentials)) else {
            self.message = "开启失败，请检查配置或本地端口占用。".into();
            return;
        };
        if store
            .remember(
                &self.username,
                self.remember.then_some(self.password.as_str()),
            )
            .is_err()
        {
            self.message = "无法更新保存的账号信息，请检查 Windows 登录状态。".into();
            return;
        }
        let token = CancellationToken::new();
        let task = runtime.spawn(agent.run(token.clone()));
        self.running = Some(token);
        self.home();
        cx.spawn(async move |this, cx| {
            let success = matches!(task.await, Ok(Ok(())));
            let _ = this.update(cx, |app, cx| {
                app.running = None;
                let next = app.after_stop.take();
                if !success {
                    app.message = "代理已停止，请检查本地运行环境。".into()
                } else if let Some(change) = next {
                    app.change(change)
                }
                cx.notify()
            });
        })
        .detach()
    }

    fn handle(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .running
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return;
        }
        if self.dialog.is_some()
            && !matches!(
                cmd,
                Command::Confirm | Command::Cancel | Command::Focus(Field::Admin)
            )
        {
            return;
        }
        self.message.clear();
        let old = self.menu.take();
        window.focus(&self.focus, cx);
        match cmd {
            Command::Menu(menu) => {
                self.set_field(None);
                if old != Some(menu) {
                    self.menu = Some(menu)
                }
            }
            Command::Home => self.home(),
            Command::Theme => self.dark = !self.dark,
            Command::Import => {
                self.home();
                self.pick(cx)
            }
            Command::Select(id) => self.request_change(Change::Select(id)),
            Command::Page(page) => {
                self.set_field(None);
                let protected = self
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.encrypted() && (page != LOGS || p.lock_connections_view));
                if page == MANAGE {
                    self.unlocked = false;
                    self.page = Some(page)
                } else if self.profile.is_none() {
                    self.message = "请先导入配置文件。".into()
                } else if protected && !self.unlocked {
                    self.dialog = Some(Dialog::Unlock(page));
                    self.set_field(Some(Field::Admin));
                } else {
                    self.page = Some(page)
                }
            }
            Command::Cancel => {
                self.dialog = None;
                self.admin.clear();
                self.set_field(None)
            }
            Command::Confirm => match self.dialog.take() {
                Some(Dialog::Unlock(page)) => {
                    if self.profile.as_ref().is_some_and(|p| p.verify(&self.admin)) {
                        self.unlocked = true;
                        self.page = Some(page);
                        self.set_field(None);
                    } else {
                        self.message = "管理员密码不正确，请重试。".into();
                        self.dialog = Some(Dialog::Unlock(page));
                    }
                    self.admin.clear();
                    self.selection = 0..0;
                }
                Some(Dialog::Change(change)) => {
                    if self.running.is_some() {
                        self.stop(Some(change))
                    } else {
                        self.change(change)
                    }
                }
                None => {}
            },
            Command::Power => {
                if self.running.is_some() {
                    self.stop(None)
                } else {
                    self.start(cx)
                }
            }
            Command::Focus(field) => {
                if self.running.is_none() || field == Field::Admin {
                    self.set_field(Some(field))
                }
            }
            Command::Remember => {
                if self.running.is_none() {
                    self.remember = !self.remember
                }
            }
            Command::Shortcut => self.message = "快捷启动将在下一阶段开放。".into(),
        }
        cx.notify();
    }
}
