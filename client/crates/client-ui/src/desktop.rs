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

mod account;
mod files;
mod input;
mod notification;
mod settings;
use settings::{Draft, Edit, Setting};
mod view;

const KEY: &[u8; 32] = include_bytes!(concat!(env!("OUT_DIR"), "/profile.key"));
const SETTINGS: [&str; 4] = ["代理服务", "代理规则", "过代理程序与参数", "导出配置文件"];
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
    Create,
    Import,
    Select(String),
    Page(&'static str),
    Focus(Field),
    Power,
    Remember,
    Refresh,
    ChangePassword,
    Confirm,
    Cancel,
    Edit(Edit),
    ManageEdit(String),
    Remove(String),
    ClearPassword,
    Filter(Option<client_core::Action>),
    Shortcut(Option<usize>),
}
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Username,
    Password,
    Admin,
    Account(usize),
    Setting(Setting),
}
impl Field {
    fn sensitive(self) -> bool {
        matches!(
            self,
            Self::Password
                | Self::Account(_)
                | Self::Admin
                | Self::Setting(Setting::Pin | Setting::Repeat)
        )
    }
}
enum Change {
    Create,
    Edit(String),
    Delete(String, bool),
    Select(String),
    Import(String, String),
}
enum Dialog {
    Password,
    Unlock(&'static str),
    Change(Change),
}

struct Desktop {
    account: account::AccountState,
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
    draft: Draft,
    tracker: Option<std::sync::Arc<client_agent::Tracker>>,
    filter: Option<client_core::Action>,
    picking: bool,
    tray: Option<crate::tray::native::Tray>,
    quitting: bool,
    stopped: CancellationToken,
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
            account: Default::default(),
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
            draft: Draft::default(),
            tracker: None,
            filter: None,
            picking: false,
            tray: None,
            quitting: false,
            stopped: CancellationToken::new(),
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
        app.install_tray(window, cx);
        app.watch_account(cx);
        app
    }

    fn home(&mut self) {
        self.menu = None;
        self.page = None;
        self.dialog = None;
        self.admin.clear();
        self.unlocked = false;
        self.draft = Draft::default();
        self.filter = None;
        self.set_field(None);
    }

    fn activate(&mut self, profile: Profile) {
        self.home();
        self.account.reset();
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
                    self.account.poll = true;
                }
                Ok(None) => {}
                Err(_) => self.message = "无法读取已保存的密码，请重新输入。".into(),
            }
        }
    }

    fn request_change(&mut self, change: Change) {
        let updating = match &change {
            Change::Import(text, name) => match Profile::decode(text, name, KEY) {
                Ok(p) => {
                    let existing = self
                        .store
                        .as_ref()
                        .and_then(|store| store.entries().iter().find(|e| e.profile_id == p.id));
                    // 导入文件不能借同一配置编号将旧密码重定向到新的账号服务。
                    if existing.is_some_and(|e| !e.username.is_empty())
                        && p.config().servers.iter().any(|server| {
                            server.api_url.is_some()
                                && !self.profile.as_ref().is_some_and(|old| {
                                    old.id == p.id
                                        && old.config().servers.iter().any(|prev| {
                                            prev.name == server.name
                                                && prev.account_url() == server.account_url()
                                        })
                                })
                        })
                    {
                        self.message =
                            "请先切换至原配置，在代理服务中确认账号地址后再导入。".into();
                        return;
                    }
                    existing.is_some()
                }
                Err(_) => {
                    self.message = "无法导入，请检查文件内容和发行版本。".into();
                    return;
                }
            },
            Change::Create => false,
            Change::Delete(_, _) => true,
            Change::Edit(id) => {
                if self.profile.as_ref().is_some_and(|p| &p.id == id) {
                    self.open_page(SETTINGS[0]);
                    return;
                }
                false
            }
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
        let creating = matches!(change, Change::Create);
        let edit = creating || matches!(change, Change::Edit(_));
        let result = match change {
            Change::Delete(id, clear) => {
                let was_active = store.current().is_some_and(|e| e.profile_id == id);
                let result = store.remove(&id, clear);
                let removed = !store.entries().iter().any(|e| e.profile_id == id);
                if was_active && removed {
                    let next = store.active();
                    self.home();
                    self.account.reset();
                    self.profile = None;
                    self.password.clear();
                    self.username.clear();
                    self.remember = false;
                    match next {
                        Ok(Some(profile)) => self.activate(profile),
                        Ok(None) => {}
                        Err(_) => self.message = "无法打开下一份配置，请手动切换。".into(),
                    }
                }
                if result.is_err() {
                    self.message = if removed {
                        "配置已移除，但本地副本清理失败。"
                    } else {
                        "无法删除，请检查本地文件及密码访问权限。"
                    }
                    .into();
                }
                self.page = Some(MANAGE);
                return;
            }
            Change::Create => store.create_blank(),
            Change::Edit(id) | Change::Select(id) => store.switch(&id),
            Change::Import(text, name) => store.import(&text, &name),
        };
        match result {
            Ok(profile) => {
                self.activate(profile);
                if edit {
                    self.open_page(SETTINGS[0]);
                }
            }
            Err(_) if creating => {
                self.message = "无法新建配置，请检查本地写入权限和 Windows 登录状态。".into()
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                self.message = "无法更新，请检查本地权限或使用新配置编号。".into()
            }
            Err(_) => self.message = "无法加载配置，请检查文件与 Windows 登录状态。".into(),
        }
    }

    fn needs_stop(&self, change: &Change) -> bool {
        self.running.is_some()
            && !matches!(change, Change::Delete(id,_) if self.profile.as_ref().is_some_and(|p| &p.id!=id))
    }

    fn open_page(&mut self, page: &'static str) {
        self.set_field(None);
        if page == MANAGE {
            self.home();
            self.page = Some(page);
            return;
        }
        let Some(p) = &self.profile else {
            self.message = "请先新建或导入配置。".into();
            return;
        };
        if p.encrypted() && !self.unlocked && (page != LOGS || p.lock_connections_view) {
            self.dialog = Some(Dialog::Unlock(page));
            self.set_field(Some(Field::Admin));
            return;
        }
        self.page = Some(page);
        self.draft = Draft::new(p);
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入配置文件".into()),
        });
        self.picking = true;
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |app, cx| {
                app.picking = false;
                if !matches!(result, Ok(Ok(_))) {
                    app.message = "无法打开配置文件选择窗口。".into();
                }
                cx.notify();
            });
            let Ok(Ok(Some(paths))) = result else {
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
        let agent = match runtime.block_on(Agent::bind(&config, credentials)) {
            Ok(agent) => agent,
            Err(error) => {
                self.message = format!("开启失败：{error}");
                return;
            }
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
        self.tracker = Some(agent.tracker());
        self.account.credentials = Some(agent.credentials());
        let task = runtime.spawn(agent.run(token.clone()));
        self.stopped = CancellationToken::new();
        let stopped = self.stopped.clone();
        self.running = Some(token);
        self.home();
        self.refresh_account(cx);
        cx.spawn(async move |this, cx| {
            let success = matches!(task.await, Ok(Ok(())));
            stopped.cancel();
            let _ = this.update(cx, |app, cx| {
                if let Some(token) = app.running.take() {
                    token.cancel();
                }
                app.tracker = None;
                app.account.credentials = None;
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
        if self.quitting
            || self.account.changing
            || self.picking
            || self
                .running
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return;
        }
        if self.dialog.is_some()
            && !matches!(
                cmd,
                Command::Confirm
                    | Command::Cancel
                    | Command::Focus(Field::Admin | Field::Account(_))
                    | Command::ClearPassword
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
            Command::Create => self.request_change(Change::Create),
            Command::Import => {
                self.home();
                self.pick(cx)
            }
            Command::Select(id) => self.request_change(Change::Select(id)),
            Command::Page(page) => self.open_page(page),
            Command::ManageEdit(id) => self.request_change(Change::Edit(id)),
            Command::Remove(id) => {
                self.set_field(None);
                self.dialog = Some(Dialog::Change(Change::Delete(id, true)));
            }
            Command::ClearPassword => {
                if let Some(Dialog::Change(Change::Delete(_, clear))) = &mut self.dialog {
                    *clear = !*clear;
                }
            }
            Command::Cancel => {
                self.account.fields = Default::default();
                self.dialog = None;
                self.admin.clear();
                self.set_field(None)
            }
            Command::Refresh => self.refresh_account(cx),
            Command::ChangePassword => {
                if self.username.trim().is_empty() {
                    self.message = "请先填写用户名".into()
                } else {
                    self.dialog = Some(Dialog::Password);
                    self.account.fields = Default::default();
                    self.set_field(Some(Field::Account(0)));
                }
            }
            Command::Confirm => match self.dialog.take() {
                Some(Dialog::Password) => self.change_password(cx),
                Some(Dialog::Unlock(page)) => {
                    if self.profile.as_ref().is_some_and(|p| p.verify(&self.admin)) {
                        self.unlocked = true;
                        self.open_page(page);
                        self.set_field(None);
                    } else {
                        self.message = "管理员密码不正确，请重试。".into();
                        self.dialog = Some(Dialog::Unlock(page));
                    }
                    self.admin.clear();
                    self.selection = 0..0;
                }
                Some(Dialog::Change(change)) => {
                    if self.needs_stop(&change) {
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
                if self.running.is_none()
                    || matches!(field, Field::Admin | Field::Account(_) | Field::Setting(_))
                {
                    self.set_field(Some(field))
                }
            }
            Command::Remember => {
                if self.running.is_none() {
                    self.remember = !self.remember
                }
            }
            Command::Shortcut(index) => self.shortcut(index, cx),
            Command::Edit(edit) => self.edit(edit, cx),
            Command::Filter(filter) => self.filter = filter,
        }
        cx.notify();
    }
}
