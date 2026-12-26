use super::*;
use client_core::Action;

fn row() -> Div {
    div().flex().items_center().gap_1()
}
fn check(selected: bool, label: &str) -> String {
    format!("{}  {label}", if selected { "☑" } else { "☐" })
}

impl Desktop {
    fn note(&self, label: impl Into<SharedString>) -> Div {
        div()
            .text_sm()
            .text_color(rgb(self.colors().muted))
            .child(label.into())
    }
    fn primary(&self, label: &'static str, edit: Edit, cx: &Context<Self>) -> Stateful<Div> {
        let c = self.colors();
        self.button(label, label, Command::Edit(edit), cx)
            .bg(rgb(c.soft))
            .text_color(rgb(c.accent))
    }
    pub(super) fn secondary(&self, page: &'static str, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let mut panel = self.panel().w_full().max_w(px(792.)).flex_none().child(
            row()
                .child(self.button("return", "←  返回主页", Command::Home, cx))
                .child(div().flex_1())
                .when_some(self.profile.as_ref(), |d, p| {
                    d.child(self.note(p.name.clone()).max_w(px(240.)).truncate())
                })
                .when(self.unlocked, |d| {
                    d.child(
                        self.button("lock", "立即锁定", Command::Home, cx)
                            .text_color(rgb(c.notice)),
                    )
                }),
        );
        if page == MANAGE {
            return panel
                .child(
                    row()
                        .justify_between()
                        .child(div().text_xl().child(page))
                        .child(
                            row()
                                .child(
                                    self.button("create", "＋  新建配置", Command::Create, cx)
                                        .bg(rgb(c.soft))
                                        .text_color(rgb(c.accent)),
                                )
                                .child(self.button("more", "导入配置文件…", Command::Import, cx)),
                        ),
                )
                .child(self.management(cx));
        }
        let Some(p) = &self.profile else { return panel };
        if page == LOGS {
            return panel
                .child(div().text_xl().child(page))
                .child(self.history(cx));
        }
        if p.encrypted() && !self.unlocked {
            return panel;
        }
        let mut tabs = row()
            .flex_wrap()
            .pb_2()
            .border_b_1()
            .border_color(rgb(c.edge));
        for (i, title) in SETTINGS.into_iter().enumerate() {
            tabs = tabs.child(
                self.button(("tab", i), title, Command::Page(title), cx)
                    .when(page == title, |d| {
                        d.bg(rgb(c.soft)).text_color(rgb(c.accent))
                    }),
            );
        }
        panel = panel.child(tabs);
        if self.running.is_some() && page != SETTINGS[3] {
            panel = panel.child(
                self.note("正在使用此配置。请先关闭代理再保存更改。")
                    .text_color(rgb(c.notice)),
            );
        }
        if page == SETTINGS[0] {
            let mut servers = row().flex_wrap();
            for (i, s) in p.config().servers.iter().enumerate() {
                servers = servers.child(
                    self.button(
                        ("server", i),
                        s.name.clone(),
                        Command::Edit(Edit::Server(i)),
                        cx,
                    )
                    .when(self.draft.server == i, |d| {
                        d.bg(rgb(c.soft)).text_color(rgb(c.accent))
                    }),
                );
            }
            panel
                .child(self.input(Field::Setting(Setting::Name), cx))
                .when(p.config().servers.is_empty(), |d| {
                    d.child(self.note("此配置未指定上游服务器。"))
                })
                .when(!p.config().servers.is_empty(), |d| {
                    d.when(p.config().servers.len() > 1, |d| d.child(servers))
                        .child(self.input(Field::Setting(Setting::Host), cx))
                        .child(self.input(Field::Setting(Setting::Port), cx))
                        .child(self.input(Field::Setting(Setting::Timeout), cx))
                        .child(
                            self.note("超时范围 1–300 秒。修改地址或端口会清除已保存的代理密码。"),
                        )
                })
                .child(
                    row()
                        .justify_end()
                        .child(self.primary("保存配置", Edit::Save, cx)),
                )
        } else if page == SETTINGS[1] {
            panel.child(self.rules(p, cx))
        } else if page == SETTINGS[2] {
            panel.child(self.programs(p, cx))
        } else {
            panel.child(self.export_options(cx))
        }
    }

    fn management(&self, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let mut list = div().flex().flex_col().gap_2();
        let Some(s) = &self.store else {
            return list.child("无法读取配置目录。");
        };
        if s.entries().is_empty() {
            return list.child(self.note("还没有配置，可新建或导入配置。"));
        }
        for (i, e) in s.entries().iter().enumerate() {
            let id = &e.profile_id;
            let active = self.profile.as_ref().is_some_and(|p| &p.id == id);
            list = list.child(
                row()
                    .border_t_1()
                    .border_color(rgb(c.edge))
                    .py_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(e.profile_name.clone()))
                            .child(self.note(if e.encrypted {
                                "受保护 · 设置需验证密码"
                            } else {
                                "开放配置"
                            })),
                    )
                    .child(
                        self.button(
                            ("select", i),
                            if active { "✓ 当前" } else { "切换" },
                            Command::Select(id.clone()),
                            cx,
                        )
                        .when(active, |d| d.text_color(rgb(c.accent))),
                    )
                    .child(self.button(
                        ("manage", i),
                        if active { "设置" } else { "切换并设置" },
                        Command::ManageEdit(id.clone()),
                        cx,
                    ))
                    .child(
                        self.button(("remove", i), "删除", Command::Remove(id.clone()), cx)
                            .text_color(rgb(c.notice)),
                    ),
            );
        }
        list
    }

    fn rules(&self, p: &Profile, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let rules = &p.config().rules;
        let mut list = div()
            .id("rules")
            .flex()
            .flex_col()
            .max_h(px(236.))
            .overflow_y_scroll();
        for (i, r) in rules.iter().enumerate() {
            let mut conditions = Vec::new();
            for (name, values) in [
                ("网段", &r.ips),
                ("域名", &r.domains),
                ("端口", &r.ports),
                ("程序", &r.apps),
            ] {
                if !values.is_empty() {
                    conditions.push(format!("{name}  {}", values.join("、")));
                }
            }
            let action = match &r.server {
                Some(name) => format!("{} · {name}", r.action),
                None => r.action.to_string(),
            };
            list = list.child(
                row()
                    .flex_none()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(c.edge))
                    .child(
                        self.button(
                            ("enabled", i),
                            if r.enabled { "☑" } else { "☐" },
                            Command::Edit(Edit::Rule(i)),
                            cx,
                        )
                        .when(r.enabled, |d| d.text_color(rgb(c.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(format!("{}   {}", i + 1, r.name)))
                            .child(self.note(conditions.join("   /   ")).text_xs()),
                    )
                    .child(self.note(action))
                    .when(i > 0, |d| {
                        d.child(self.button(
                            ("up", i),
                            "↑",
                            Command::Edit(Edit::Move(i, i - 1)),
                            cx,
                        ))
                    })
                    .when(i + 1 < rules.len(), |d| {
                        d.child(self.button(
                            ("down", i),
                            "↓",
                            Command::Edit(Edit::Move(i, i + 1)),
                            cx,
                        ))
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.note(format!(
                "共 {} 条 · 自上而下首次命中生效 · 默认 {} · 调整后自动保存",
                rules.len(),
                p.config().default_action
            )))
            .child(list)
            .child("规则诊断")
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .child(self.input(Field::Setting(Setting::Target), cx)),
                    )
                    .child(self.primary("检查匹配", Edit::Explain, cx)),
            )
            .child(if self.draft.diagnosis.is_empty() {
                self.note("按目标地址与端口预演，不发起网络请求。")
            } else {
                self.note(self.draft.diagnosis.clone())
                    .text_color(rgb(c.accent))
            })
    }

    fn programs(&self, p: &Profile, cx: &Context<Self>) -> Div {
        let a = &p.config().agent;
        let c = self.colors();
        let mut list = div()
            .id("programs")
            .flex()
            .flex_col()
            .max_h(px(165.))
            .overflow_y_scroll();
        for (i, app) in p.apps().iter().enumerate() {
            list = list.child(
                row()
                    .flex_none()
                    .py_1()
                    .child(
                        self.button(
                            ("toggle", i),
                            check(app.enabled, &app.label),
                            Command::Edit(Edit::ToggleApp(i)),
                            cx,
                        )
                        .truncate()
                        .max_w(px(210.)),
                    )
                    .child(self.note(app.path.clone()).flex_1().truncate())
                    .child(
                        self.button(("delete", i), "移除", Command::Edit(Edit::RemoveApp(i)), cx)
                            .text_color(rgb(c.notice)),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.note(format!(
                "本地 SOCKS5   {}      HTTP CONNECT   {}",
                a.local_socks5_listen,
                if a.local_http_connect_enabled {
                    &a.local_http_connect_listen
                } else {
                    "未启用"
                }
            )))
            .child(
                row()
                    .child(
                        self.button(
                            "enable",
                            check(a.hook_ipc_enabled, "启用快捷启动"),
                            Command::Edit(Edit::Enable),
                            cx,
                        )
                        .bg(rgb(c.soft)),
                    )
                    .child(self.note("仅支持本地 64 位程序 · 修改后自动保存")),
            )
            .child(list)
            .child(self.input(Field::Setting(Setting::Label), cx))
            .child(self.input(Field::Setting(Setting::Path), cx))
            .child(
                row()
                    .justify_end()
                    .child(self.button("browse", "选择程序…", Command::Edit(Edit::Browse), cx))
                    .child(self.primary("＋ 添加到主页", Edit::AddApp, cx)),
            )
    }

    fn export_options(&self, cx: &Context<Self>) -> Div {
        let d = &self.draft;
        let c = self.colors();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.input(Field::Setting(Setting::Name), cx))
            .child(
                self.button(
                    "encrypt",
                    check(d.encrypted, "加密配置文件并设置管理员密码"),
                    Command::Edit(Edit::Encrypt),
                    cx,
                )
                .bg(rgb(c.soft)),
            )
            .when(d.encrypted, |v| {
                v.child(self.input(Field::Setting(Setting::Pin), cx))
                    .child(self.input(Field::Setting(Setting::Repeat), cx))
                    .child(self.button(
                        "protect-logs",
                        check(d.lock, "查看连接记录时也需要管理员密码"),
                        Command::Edit(Edit::Lock),
                        cx,
                    ))
                    .child(self.note("导入后可直接开启代理。查看或修改设置需输入管理员密码。"))
            })
            .when(!d.encrypted, |v| {
                v.child(
                    self.note("开放配置会明文保存服务器、规则和程序路径，导入后可自由修改。")
                        .text_color(rgb(c.notice)),
                )
            })
            .child(self.note("仅导出已保存的配置，不包含代理账号、密码和本机入口令牌。"))
            .child(
                row()
                    .justify_end()
                    .child(self.primary("另存为 .s5profile…", Edit::Export, cx)),
            )
    }

    fn history(&self, cx: &Context<Self>) -> Div {
        let c = self.colors();
        let mut filters = row();
        for (i, (choice, label)) in [
            (None, "全部"),
            (Some(Action::Proxy), "代理"),
            (Some(Action::Direct), "直连"),
            (Some(Action::Block), "阻断"),
        ]
        .into_iter()
        .enumerate()
        {
            filters = filters.child(
                self.button(("filter", i), label, Command::Filter(choice), cx)
                    .when(self.filter == choice, |d| {
                        d.bg(rgb(c.soft)).text_color(rgb(c.accent))
                    }),
            );
        }
        let panel = div().flex().flex_col().gap_2().child(filters);
        let Some(t) = &self.tracker else {
            return panel.child(self.note("开启代理后，可在这里查看近期连接。"));
        };
        let snapshot = t.snapshot();
        let mut list = div()
            .id("records")
            .flex()
            .flex_col()
            .max_h(px(340.))
            .overflow_y_scroll();
        let mut count = 0;
        for r in snapshot
            .recent
            .iter()
            .rev()
            .filter(|r| self.filter.is_none_or(|a| r.action == a))
            .take(100)
        {
            count += 1;
            let time = r.started_at;
            let app = r
                .app
                .as_deref()
                .and_then(|s| std::path::Path::new(s).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("本地连接");
            let state = match r.state {
                client_agent::ConnectionState::Closed => "已关闭",
                client_agent::ConnectionState::Cancelled => "已取消",
                client_agent::ConnectionState::Failed => "失败",
            };
            list = list.child(
                div()
                    .flex_none()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(c.edge))
                    .child(
                        row()
                            .child(self.note(format!(
                                "{:02}:{:02}:{:02}",
                                time.hour(),
                                time.minute(),
                                time.second()
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .child(format!("  {app}  →  {}", r.target)),
                            )
                            .child(self.note(r.action.as_str()).text_color(rgb(c.accent)))
                            .child(self.note(state)),
                    )
                    .child(
                        row()
                            .child(
                                self.note(format!("规则  {}", r.rule.as_deref().unwrap_or("默认")))
                                    .flex_1()
                                    .truncate(),
                            )
                            .child(
                                self.note(format!("↑ {} B     ↓ {} B", r.bytes_up, r.bytes_down)),
                            ),
                    ),
            );
        }
        panel
            .child(self.note(format!(
                "活动 {}   ·   累计 {}   ·   最近结束的 {} 条连接   ·   UTC 时间",
                snapshot.active, snapshot.total, count
            )))
            .when(count == 0, |d| d.child(self.note("暂无符合条件的记录。")))
            .child(list)
    }
}
