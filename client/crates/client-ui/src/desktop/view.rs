use super::*;
mod pages;

#[derive(Clone, Copy)]
struct Colors {
    bg: u32,
    card: u32,
    soft: u32,
    ink: u32,
    muted: u32,
    edge: u32,
    accent: u32,
    notice: u32,
}
impl Desktop {
    fn colors(&self) -> Colors {
        if self.dark {
            Colors {
                bg: 0x10151c,
                card: 0x19212b,
                soft: 0x222d3a,
                ink: 0xe8eff6,
                muted: 0x9aaac0,
                edge: 0x303d4f,
                accent: 0x52d4b1,
                notice: 0xf5bd68,
            }
        } else {
            Colors {
                bg: 0xf1f5f8,
                card: 0xffffff,
                soft: 0xeaf0f5,
                ink: 0x192736,
                muted: 0x546579,
                edge: 0xd6dee7,
                accent: 0x087860,
                notice: 0x995300,
            }
        }
    }
    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        cmd: Command,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let c = self.colors();
        div()
            .id(id.into())
            .cursor_pointer()
            .rounded_md()
            .px_3()
            .py_2()
            .text_sm()
            .text_color(rgb(c.ink))
            .hover(move |style| style.bg(rgb(c.soft)).text_color(rgb(c.accent)))
            .on_click(cx.listener(move |this, _, w, cx| this.handle(cmd.clone(), w, cx)))
            .child(label.into())
    }
    fn panel(&self) -> Div {
        let c = self.colors();
        div()
            .flex()
            .flex_col()
            .bg(rgb(c.card))
            .rounded_xl()
            .border_1()
            .border_color(rgb(c.edge))
            .p_6()
            .gap_3()
    }
    fn input(&self, field: Field, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let (id, label, value) = match field {
            Field::Username => ("user", "用户名", &self.username),
            Field::Password => ("password", "密码", &self.password),
            Field::Account(i) => {
                let label = ["原密码", "新密码", "确认新密码"][i];
                (label, label, &self.account.fields[i])
            }
            Field::Admin => ("admin", "管理员密码", &self.admin),
            Field::Setting(key) => (key.label(), key.label(), &self.draft.fields[key as usize]),
        };
        let active = self.field == Some(field);
        let shown = |s: &str| {
            if !field.sensitive() {
                s.to_string()
            } else {
                "•".repeat(s.chars().count())
            }
        };
        let text = if active {
            format!(
                "{}│{}",
                shown(&value[..self.selection.end]),
                shown(&value[self.selection.end..])
            )
        } else {
            shown(value)
        };
        let focus = self.focus.clone();
        let entity = cx.entity();
        let input = div()
            .id(id)
            .flex()
            .items_center()
            .relative()
            .w_full()
            .h(px(42.))
            .px_3()
            .rounded_md()
            .cursor_text()
            .border_1()
            .border_color(rgb(if active { c.accent } else { c.edge }))
            .bg(rgb(c.bg))
            .on_click(cx.listener(move |s, _, w, cx| s.handle(Command::Focus(field), w, cx)))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(c.muted))
                    .w(px(if field == Field::Setting(Setting::ApiUrl) {
                        136.
                    } else {
                        92.
                    }))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .when(active && !self.selection.is_empty(), |d| d.bg(rgb(c.soft)))
                    .child(text),
            )
            .when(active, |d| {
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, cx| {
                            w.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            });
        div().child(input)
    }
    fn list(&self, cx: &Context<Self>) -> Stateful<Div> {
        let mut list = div()
            .id("profiles")
            .flex()
            .flex_col()
            .max_h(px(234.))
            .overflow_y_scroll();
        if let Some(store) = &self.store {
            for (i, entry) in store.entries().iter().enumerate() {
                let mark = if self
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.id == entry.profile_id)
                {
                    "✓  "
                } else {
                    ""
                };
                let kind = if entry.encrypted {
                    "受保护"
                } else {
                    "开放"
                };
                list = list.child(
                    self.button(
                        ("profile", i),
                        format!("{mark}{}   ·   {kind}", entry.profile_name),
                        Command::Select(entry.profile_id.clone()),
                        cx,
                    )
                    .truncate()
                    .flex_none(),
                );
            }
        }
        list
    }
    fn dropdown(&self, menu: Menu, cx: &Context<Self>) -> Div {
        let mut panel = self
            .panel()
            .p_2()
            .gap_1()
            .occlude()
            .shadow_lg()
            .absolute()
            .w(px(240.))
            .top(px(44.));
        match menu {
            Menu::Profiles | Menu::File => {
                if menu == Menu::Profiles {
                    panel = panel.relative().top_0().w_full().child(self.list(cx));
                } else {
                    panel = panel.left(px(164.))
                }
                panel = panel
                    .child(self.button("new-link", "＋  新建配置", Command::Create, cx))
                    .child(self.button("import-link", "导入配置文件…", Command::Import, cx))
                    .child(self.button("manage-link", MANAGE, Command::Page(MANAGE), cx));
            }
            Menu::Settings => {
                panel = panel.left(px(214.));
                for (i, s) in SETTINGS.iter().enumerate() {
                    panel = panel.child(self.button(("settings", i), *s, Command::Page(s), cx));
                }
            }
            Menu::View => {
                panel = panel
                    .left(px(268.))
                    .child(self.button("home-link", "返回主页", Command::Home, cx))
                    .child(self.button("logs-link", LOGS, Command::Page(LOGS), cx))
                    .child(self.button("theme-link", "切换深浅主题", Command::Theme, cx))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .text_xs()
                            .text_color(rgb(self.colors().muted))
                            .child(format!(
                                "v{} · {}",
                                env!("CARGO_PKG_VERSION"),
                                option_env!("S5_COMMIT").unwrap_or("dev")
                            )),
                    )
            }
        }
        panel
    }
    fn telemetry(&self, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let (up, down) = self
            .tracker
            .as_ref()
            .map_or((0, 0), |tracker| tracker.rates());
        let status = self.account.snapshot.as_ref().map(|v| &v.0);
        let amount = |n: u64| {
            let mut n = n as f64;
            for unit in ["B", "KB", "MB", "GB", "TB"] {
                if n < 1024. || unit == "TB" {
                    return if unit == "B" {
                        format!("{n:.0} B")
                    } else {
                        format!("{n:.1} {unit}")
                    };
                }
                n /= 1024.;
            }
            String::new()
        };
        let today = status.map_or_else(|| "—".into(), |s| amount(s.today_total_bytes));
        let history = status.map_or_else(|| "—".into(), |s| amount(s.history_total_bytes));
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(rgb(c.soft))
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_color(rgb(c.accent)).child(format!(
                        "↓ {}/s     ↑ {}/s",
                        amount(down),
                        amount(up)
                    )))
                    .child(
                        self.button(
                            "refresh",
                            if self.account.loading {
                                "同步中"
                            } else {
                                "刷新"
                            },
                            Command::Refresh,
                            cx,
                        )
                        .py_0()
                        .text_color(rgb(c.accent)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(format!("今日流量  {today}"))
                    .child(format!("历史总流量  {history}")),
            );
        let labels = self.account.limits();
        if !labels.is_empty() {
            let mut row = div().flex().flex_wrap().gap_2().justify_between().text_xs();
            for (label, warn) in labels {
                row = row.child(
                    div()
                        .text_color(rgb(if warn { c.notice } else { c.muted }))
                        .child(label),
                )
            }
            panel = panel.child(row);
        }
        if let Some(message) = &self.account.error {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(rgb(c.notice))
                    .child(message.clone()),
            );
        }
        panel
    }

    fn home_view(&self, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let card = self.panel().w(px(442.));
        let Some(p) = &self.profile else {
            return card
                .items_center()
                .py_8()
                .gap_4()
                .child(div().text_xl().child("添加第一个代理配置"))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(c.muted))
                        .child("自己填写服务器信息，或导入已有的配置文件。"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            self.button("create-first", "＋  新建配置", Command::Create, cx)
                                .bg(rgb(c.accent))
                                .text_color(rgb(if self.dark { 0x10151c } else { 0xffffff })),
                        )
                        .child(
                            self.button("begin", "导入配置文件…", Command::Import, cx)
                                .bg(rgb(c.soft)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(c.muted))
                        .child("支持 .s5profile 和 .toml 文件"),
                );
        };
        let running = self.running.is_some();
        let stopping = self
            .running
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled);
        let desc = if p.encrypted() {
            "受保护配置".to_owned()
        } else if let Some(s) = p.config().servers.first() {
            format!("{}:{}", s.host, s.port)
        } else {
            "开放配置".into()
        };
        let count = self.store.as_ref().map_or(0, |s| s.entries().len());
        let bar = div()
            .id("switch")
            .flex()
            .items_center()
            .justify_between()
            .bg(rgb(c.soft))
            .p_3()
            .rounded_lg()
            .cursor_pointer()
            .on_click(cx.listener(|s, _, w, cx| s.handle(Command::Menu(Menu::Profiles), w, cx)))
            .child(
                div()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if p.encrypted() { c.notice } else { c.muted }))
                            .child(desc),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(c.muted))
                    .child(format!("{count} 份   ▾")),
            );
        let power = div()
            .id("power")
            .size(px(116.))
            .rounded_full()
            .border_2()
            .border_color(rgb(c.accent))
            .bg(rgb(if running { 0x087860 } else { c.soft }))
            .cursor_pointer()
            .text_color(rgb(if running { 0xffffff } else { c.accent }))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .hover(|d| d.opacity(0.8))
            .on_click(cx.listener(|s, _, w, cx| s.handle(Command::Power, w, cx)))
            .child(
                div()
                    .font_family("Segoe UI Symbol")
                    .text_size(px(30.))
                    .child(if running { "■" } else { "▶" }),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if stopping {
                "正在关闭"
            } else if running {
                "关闭"
            } else {
                "开启"
            }));
        let mut apps = div().flex().flex_wrap().gap_1().items_center();
        for (i, a) in p.apps().iter().enumerate().filter(|(_, a)| a.enabled) {
            apps = apps.child(
                self.button(("app", i), a.label.clone(), Command::Shortcut(Some(i)), cx)
                    .max_w(px(340.))
                    .truncate()
                    .bg(rgb(c.soft)),
            );
        }
        if !p.encrypted() {
            apps = apps.child(
                self.button("choose", "＋  选择其他程序…", Command::Shortcut(None), cx)
                    .text_color(rgb(c.accent)),
            );
        }
        card.child(bar)
            .when(self.menu == Some(Menu::Profiles), |d| {
                d.child(self.dropdown(Menu::Profiles, cx))
            })
            .when(self.menu != Some(Menu::Profiles), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .py_2()
                        .child(power)
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(if running { c.accent } else { c.muted }))
                                .child(if running {
                                    "代理已开启"
                                } else {
                                    "代理未开启"
                                }),
                        ),
                )
            })
            .child(self.input(Field::Username, cx))
            .child(self.input(Field::Password, cx))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        self.button(
                            "remember",
                            if self.remember {
                                "☑  记住密码"
                            } else {
                                "☐  记住密码"
                            },
                            Command::Remember,
                            cx,
                        )
                        .text_color(rgb(c.muted)),
                    )
                    .child(
                        self.button("password-change", "修改密码…", Command::ChangePassword, cx)
                            .text_color(rgb(c.accent)),
                    ),
            )
            .child(self.telemetry(cx))
            .when(!p.encrypted() || p.apps().iter().any(|a| a.enabled), |d| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(c.edge))
                        .pt_3()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(c.muted))
                                .mb_2()
                                .child("快捷应用"),
                        )
                        .child(apps),
                )
            })
    }
    fn modal(&self, dialog: &Dialog, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let mut panel = self.panel().w(px(400.));
        let button = match dialog {
            Dialog::Password => {
                panel = panel
                    .child(div().text_lg().child("修改账号密码"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(c.muted))
                            .child(format!("{} · 新密码须为 6–72 字节", self.username)),
                    )
                    .child(self.input(Field::Account(0), cx))
                    .child(self.input(Field::Account(1), cx))
                    .child(self.input(Field::Account(2), cx));
                if self.account.changing {
                    "提交中…"
                } else {
                    "确认修改"
                }
            }
            Dialog::Unlock(_) => {
                panel = panel
                    .child(div().text_lg().child("解锁受保护的配置"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(c.muted))
                            .child("返回主页后自动锁定。"),
                    )
                    .child(self.input(Field::Admin, cx));
                "解锁"
            }
            Dialog::Change(change) => {
                let title = match change {
                    Change::Create => "断开当前代理并新建配置？",
                    Change::Select(_) => "切换配置？",
                    Change::Edit(_) => "切换配置并进入设置？",
                    Change::Delete(_, _) => "删除这份配置？",
                    Change::Import(_, _) => "导入并使用此配置？同一编号会更新原配置。",
                };
                panel = panel.child(title);
                if let Change::Delete(id, clear) = change {
                    let name = self
                        .store
                        .as_ref()
                        .and_then(|s| s.entries().iter().find(|e| &e.profile_id == id))
                        .map(|e| e.profile_name.clone())
                        .unwrap_or_default();
                    panel = panel
                        .child(div().truncate().text_color(rgb(c.notice)).child(name))
                        .child("此操作无法撤销，原始导入文件会保留。")
                        .child(self.button(
                            "clear",
                            format!(
                                "{}  一并清除 Windows 凭据管理器密码",
                                if *clear { "☑" } else { "☐" }
                            ),
                            Command::ClearPassword,
                            cx,
                        ));
                }
                if self.needs_stop(change) {
                    panel = panel.child(
                        div()
                            .text_sm()
                            .text_color(rgb(c.notice))
                            .child("将先断开当前代理，之后请手动开启。"),
                    )
                }
                "确认"
            }
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x060d1ab8))
            .flex()
            .items_center()
            .justify_center()
            .child(
                panel
                    .child(
                        div()
                            .text_color(rgb(c.notice))
                            .text_sm()
                            .child(self.message.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(self.button("cancel", "取消", Command::Cancel, cx))
                            .child(
                                self.button("confirm", button, Command::Confirm, cx)
                                    .bg(rgb(c.soft))
                                    .text_color(rgb(c.accent)),
                            ),
                    ),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors();
        let mut nav = div()
            .flex()
            .items_center()
            .bg(rgb(c.card))
            .border_b_1()
            .border_color(rgb(c.edge))
            .h(px(48.))
            .px_3()
            .flex_none()
            .child(
                div()
                    .w(px(152.))
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .bg(rgb(0x50d5b0))
                            .text_color(rgb(0x0b3025))
                            .font_weight(FontWeight::BOLD)
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .child("S5"),
                    )
                    .child(div().text_sm().child("socks5-client")),
            );
        for (label, item) in [
            ("文件", Menu::File),
            ("设置", Menu::Settings),
            ("查看", Menu::View),
        ] {
            nav = nav.child(
                self.button(label, label, Command::Menu(item), cx)
                    .when(self.menu == Some(item), |d| d.bg(rgb(c.soft))),
            );
        }
        nav = nav.child(div().flex_1()).child(self.button(
            "theme",
            if self.dark {
                "☀  浅色"
            } else {
                "☾  深色"
            },
            Command::Theme,
            cx,
        ));
        let content = match self.page {
            Some(page) => self.secondary(page, cx),
            None => self.home_view(cx),
        };
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(c.bg))
            .text_color(rgb(c.ink))
            .font_family("Microsoft YaHei UI")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(nav)
            .child(
                div()
                    .id(self.page.unwrap_or("body"))
                    .flex_1()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .min_h_full()
                            .py_4()
                            .gap_2()
                            .child(content),
                    ),
            )
            .when(!self.message.is_empty() && self.dialog.is_none(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .bg(rgb(c.soft))
                        .text_color(rgb(c.notice))
                        .child(self.message.clone()),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .text_xs()
                    .bg(rgb(c.card))
                    .text_color(rgb(c.muted))
                    .child(if self.running.is_some() {
                        "●  代理已开启"
                    } else {
                        "○  代理未开启"
                    })
                    .child(
                        if self.profile.as_ref().is_some_and(Profile::encrypted) && !self.unlocked {
                            "设置已锁定"
                        } else {
                            "socks5-client"
                        },
                    ),
            );
        if let Some(menu) = self.menu.filter(|m| *m != Menu::Profiles) {
            root = root.child(self.dropdown(menu, cx))
        }
        if let Some(dialog) = &self.dialog {
            root = root.child(self.modal(dialog, cx))
        }
        root
    }
}
