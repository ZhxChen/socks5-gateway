use super::*;
use std::{
    io::Write,
    path::{Component, Path, Prefix},
};

pub(super) fn program_path(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        && !path.components().any(|c| matches!(c, Component::ParentDir))
}

impl Desktop {
    pub(super) fn export(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.profile else { return };
        if self.page != Some(SETTINGS[3]) || (p.encrypted() && !self.unlocked) {
            return;
        }
        let d = &self.draft;
        let pin = d.encrypted.then(|| d.get(Setting::Pin));
        if pin.is_some_and(|s| s.trim().is_empty() || s != d.get(Setting::Repeat)) {
            self.message = "请输入管理员密码，并确保两次输入一致。".into();
            return;
        }
        let Ok(wire) = p.export(d.get(Setting::Name), pin, d.lock, KEY) else {
            self.message = "请检查方案名称（1–80 个字符）及导出选项。".into();
            return;
        };
        let folder = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let result = cx.prompt_for_new_path(&folder, Some("profile.s5profile"));
        self.picking = true;
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |app, cx| {
                app.picking = false;
                cx.notify();
                let mut path = match result {
                    Ok(Ok(Some(path))) => path,
                    Ok(Ok(None)) => return,
                    _ => {
                        app.message = "无法打开保存窗口。".into();
                        return;
                    }
                };
                if path.extension().is_none() {
                    path.set_extension("s5profile");
                }
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("s5profile"))
                {
                    app.message = "请使用 .s5profile 文件扩展名。".into();
                    return;
                }
                // Never truncate another profile or follow an existing link.
                match std::fs::File::create_new(&path) {
                    Ok(mut file) => {
                        if file
                            .write_all(wire.as_bytes())
                            .and_then(|_| file.sync_all())
                            .is_err()
                        {
                            drop(file);
                            let _ = std::fs::remove_file(path);
                            app.message = "导出失败，请检查磁盘空间。".into();
                            return;
                        }
                        app.draft.fields[Setting::Pin as usize].clear();
                        app.draft.fields[Setting::Repeat as usize].clear();
                        app.message = "已导出配置，当前配置保持不变。".into();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        app.message = "文件已存在，请使用新文件名。".into()
                    }
                    Err(_) => app.message = "无法保存文件，请检查写入权限。".into(),
                }
            });
        })
        .detach();
    }

    pub(super) fn pick_program(&mut self, launch: bool, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择本地程序（.exe）".into()),
        });
        self.picking = true;
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |app, cx| {
                app.picking = false;
                cx.notify();
                let Ok(Ok(Some(paths))) = result else { return };
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                if !program_path(&path) || !path.is_file() {
                    app.message = "请选择本地 .exe 文件。".into();
                    return;
                }
                if launch {
                    if app.profile.as_ref().is_some_and(|p| !p.encrypted()) {
                        app.launch(path, cx);
                    }
                } else if app.page == Some(SETTINGS[1]) && app.draft.editor.is_some() {
                    let Some(name) = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.contains([';', '*', '?']))
                    else {
                        app.message = "程序文件名无效或包含分隔符。".into();
                        return;
                    };
                    let field = &mut app.draft.fields[Setting::RuleApps as usize];
                    if !field
                        .split(';')
                        .any(|s| s.trim().eq_ignore_ascii_case(name))
                    {
                        let current = field.trim_end().trim_end_matches(';');
                        let joined = if current.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{current}; {name}")
                        };
                        if joined.len() > 4096 {
                            app.message = "程序列表过长，请另建一条规则。".into();
                            return;
                        }
                        *field = joined;
                    }
                } else if app.page == Some(SETTINGS[2]) {
                    let label = &mut app.draft.fields[Setting::Label as usize];
                    if label.trim().is_empty() {
                        *label = path
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                    }
                    app.draft.fields[Setting::Path as usize] = path.to_string_lossy().into_owned();
                }
            });
        })
        .detach();
    }

    pub(super) fn shortcut(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(p) = &self.profile else { return };
        if self.running.is_none() {
            self.message = "请先开启代理，再启动快捷应用。".into();
            return;
        }
        if let Some(i) = index {
            if let Some(app) = p.apps().get(i).filter(|a| a.enabled) {
                self.launch(PathBuf::from(&app.path), cx);
            }
        } else if !p.encrypted() {
            self.pick_program(true, cx);
        }
    }

    fn launch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (Some(profile), Some(token)) = (&self.profile, &self.running) else {
            return;
        };
        if token.is_cancelled()
            || (profile.encrypted()
                && !profile
                    .apps()
                    .iter()
                    .any(|a| a.enabled && Path::new(&a.path) == path))
        {
            return;
        }
        let settings = &profile.config().agent;
        let direct = settings.transparent_proxy_enabled;
        if !direct
            && (!settings.hook_ipc_enabled
                || settings.hook_ipc_pipe != client_core::AgentConfig::default().hook_ipc_pipe)
        {
            self.message = "此配置未启用标准快捷启动，请联系配置管理员。".into();
            return;
        }
        if !program_path(&path) || !path.is_file() {
            self.message = "找不到本地应用，请检查安装位置。".into();
            return;
        }
        let mut command = if direct {
            // 透明代理在网络层处理新连接，无需为应用加载快捷启动组件。
            let mut program = std::process::Command::new(&path);
            if let Some(parent) = path.parent() {
                program.current_dir(parent);
            }
            program
        } else {
            use std::os::windows::process::CommandExt;
            let Ok(mut dir) = std::env::current_exe() else {
                self.message = "无法定位客户端目录。".into();
                return;
            };
            dir.pop();
            let launcher = dir.join("socks5-hook-launcher.exe");
            let library = dir.join("socks5hook.dll");
            if !launcher.is_file() || !library.is_file() {
                self.message="缺少快捷启动组件，请将 socks5-hook-launcher.exe 和 socks5hook.dll 放在客户端目录。".into();
                return;
            }
            let mut program = std::process::Command::new(launcher);
            program
                .arg("--dll")
                .arg(library)
                .arg("--")
                .arg(path)
                .creation_flags(0x08000000); // CREATE_NO_WINDOW
            program
        };
        self.message = "正在启动应用…".into();
        let token = token.clone();
        let result = cx.background_executor().spawn(async move {
            if token.is_cancelled() {
                return false;
            }
            if direct {
                command.spawn().is_ok()
            } else {
                command.status().is_ok_and(|s| s.success())
            }
        });
        let id = profile.id.clone();
        cx.spawn(async move |this, cx| {
            let ok = result.await;
            let _ = this.update(cx, |app, cx| {
                if app.profile.as_ref().is_some_and(|p| p.id == id)
                    && app.running.is_some()
                    && app.page.is_none()
                {
                    app.message = if ok {
                        "已启动应用。"
                    } else if direct {
                        "启动失败，请检查程序路径或权限。"
                    } else {
                        "启动失败，请检查快捷启动组件和应用是否为 64 位。"
                    }
                    .into();
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
