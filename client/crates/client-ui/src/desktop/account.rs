use super::*;
use client_agent::{
    account::{Account, Error, Status},
    CredentialHandle,
};
use std::time::{Duration, Instant};
use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};

#[derive(Default)]
pub(super) struct AccountState {
    pub api: Option<Account>,
    pub snapshot: Option<(Status, Instant)>,
    pub credentials: Option<CredentialHandle>,
    pub fields: [String; 3],
    pub changing: bool,
    pub loading: bool,
    pub error: Option<String>,
    generation: u64,
    last: Option<Instant>,
    pub poll: bool,
}

impl AccountState {
    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn limits(&self) -> Vec<(String, bool)> {
        let mut labels = Vec::new();
        let Some((status, at)) = &self.snapshot else {
            return labels;
        };
        if let Some(seconds) = status
            .remaining_duration_seconds
            .filter(|_| status.duration_limit_enabled)
        {
            let elapsed = if status.active_conns > 0 {
                at.elapsed().as_secs()
            } else {
                0
            };
            let left = seconds.saturating_sub(elapsed);
            labels.push((
                format!(
                    "剩余 {}:{:02}:{:02}",
                    left / 3600,
                    left / 60 % 60,
                    left % 60
                ),
                left < 1800,
            ));
        }
        if let Some(expiry) = status
            .expires_at
            .as_ref()
            .filter(|_| status.expire_enabled)
            .and_then(|v| OffsetDateTime::parse(v, &Rfc3339).ok())
        {
            let local = expiry.to_offset(UtcOffset::from_hms(8, 0, 0).unwrap());
            labels.push((
                format!(
                    "到期 {:04}-{:02}-{:02} {:02}:{:02} (UTC+8)",
                    local.year(),
                    local.month() as u8,
                    local.day(),
                    local.hour(),
                    local.minute()
                ),
                (expiry - OffsetDateTime::now_utc()).whole_seconds() < 86400,
            ));
        }
        labels
    }
}

impl Desktop {
    fn account_server(&self) -> Option<&client_core::ServerConfig> {
        let cfg = self.profile.as_ref()?.config();
        cfg.servers
            .iter()
            .find(|s| Some(&s.name) == cfg.default_server.as_ref())
            .or_else(|| cfg.servers.first())
    }

    pub(super) fn watch_account(&mut self, cx: &mut Context<Self>) {
        if self.remember {
            self.refresh_account(cx)
        }
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this
                .update(cx, |app, cx| {
                    if app.account.poll
                        && app
                            .account
                            .last
                            .is_none_or(|at| at.elapsed() >= Duration::from_secs(15))
                    {
                        app.refresh_account(cx);
                    }
                    if app.page.is_none() || app.page == Some(LOGS) {
                        cx.notify()
                    }
                })
                .is_err()
            {
                break;
            }
        })
        .detach()
    }

    pub(super) fn refresh_account(&mut self, cx: &mut Context<Self>) {
        if self.account.loading || self.account.changing || self.dialog.is_some() {
            return;
        }
        let Some(server) = self.account_server() else {
            return;
        };
        let Some(rt) = &self.runtime else { return };
        if self.username.trim().is_empty() || self.password.is_empty() {
            self.account.error = Some("请输入账号和密码后刷新".into());
            return;
        }
        let Ok(mut api) = Account::new(server) else {
            self.account.error = Some("账号服务地址无效".into());
            return;
        };
        let username = self.username.clone();
        let password = secrecy::SecretString::from(self.password.clone());
        let saved = self.account.api.clone();
        let generation = self.account.generation;
        self.account.loading = true;
        self.account.last = Some(Instant::now());
        let task = rt.spawn(async move {
            if let Some(existing) = saved {
                match existing.status().await {
                    Err(Error::Unauthorized) => {}
                    result => return result.map(|s| (existing, s)),
                }
            }
            api.login(&username, password.expose_secret()).await?;
            api.status().await.map(|s| (api, s))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or(Err(Error::Network));
            let _ = this.update(cx, |app, cx| {
                let a = &mut app.account;
                if a.generation != generation {
                    return;
                }
                a.loading = false;
                match result {
                    Ok((api, s)) => {
                        a.api = Some(api);
                        a.snapshot = Some((s, Instant::now()));
                        a.error = None;
                        a.poll = true;
                    }
                    Err(e) => {
                        a.poll = matches!(e, Error::Network);
                        if !a.poll {
                            a.api = None
                        }
                        a.snapshot = None;
                        a.error = Some(e.to_string())
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }

    pub(super) fn change_password(&mut self, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog::Password);
        let [old, next, repeat] = &self.account.fields;
        if old.is_empty() || self.username.trim().is_empty() {
            self.message = "请填写用户名与原密码".into();
            return;
        }
        if !(6..=72).contains(&next.len()) || old == next {
            self.message = "新密码须为 6–72 字节且与原密码不同".into();
            return;
        }
        if next != repeat {
            self.message = "两次输入的新密码不一致".into();
            return;
        }
        let (Some(server), Some(rt)) = (self.account_server(), &self.runtime) else {
            self.message = "账号服务不可用".into();
            return;
        };
        let Ok(mut api) = Account::new(server) else {
            self.message = "账号服务地址无效".into();
            return;
        };
        let server_name = server.name.clone();
        let username = self.username.clone();
        let saved = self.account.api.clone();
        let old = secrecy::SecretString::from(old.clone());
        let new = secrecy::SecretString::from(next.clone());
        let task = rt.spawn(async move {
            if let Some(mut existing) = saved {
                match existing
                    .password(old.expose_secret(), new.expose_secret())
                    .await
                {
                    Err(Error::Unauthorized) => {}
                    result => return result.map(|_| existing),
                }
            }
            api.login(&username, old.expose_secret()).await?;
            api.password(old.expose_secret(), new.expose_secret())
                .await
                .map(|_| api)
        });
        self.account.changing = true;
        self.account.generation = self.account.generation.wrapping_add(1);
        self.account.loading = false;
        self.set_field(None);
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or(Err(Error::Network));
            let _ = this.update(cx, |app, cx| {
                app.account.changing = false;
                match result {
                    Ok(api) => {
                        app.password = std::mem::take(&mut app.account.fields[1]);
                        app.account.fields = Default::default();
                        app.dialog = None;
                        app.account.api = Some(api);
                        if let Some(creds) = &app.account.credentials {
                            creds.update_password(&server_name, &app.username, &app.password);
                        }
                        let saved = app.store.as_mut().is_some_and(|store| {
                            store
                                .remember(
                                    &app.username,
                                    app.remember.then_some(app.password.as_str()),
                                )
                                .is_ok()
                        });
                        app.message = if saved {
                            "密码已更新。"
                        } else {
                            "密码已修改，Windows 凭据更新失败，下次请手动输入新密码。"
                        }
                        .into();
                        app.refresh_account(cx);
                    }
                    Err(err) => app.message = err.to_string(),
                }
                cx.notify()
            });
        })
        .detach()
    }
}

#[cfg(test)]
mod tests {
    use super::{AccountState, Duration, Instant, Status};
    #[test]
    fn hidden_limits_and_idle_time() {
        let mut a = AccountState::default();
        let mut s = Status {
            today_total_bytes: 0,
            history_total_bytes: 0,
            active_conns: 0,
            duration_limit_enabled: false,
            remaining_duration_seconds: Some(100),
            expire_enabled: false,
            expires_at: Some("2032-01-01T00:00:00Z".into()),
        };
        a.snapshot = Some((s, Instant::now()));
        assert!(a.limits().is_empty());
        s = a.snapshot.take().unwrap().0;
        s.duration_limit_enabled = true;
        s.expire_enabled = true;
        a.snapshot = Some((s, Instant::now() - Duration::from_secs(60)));
        assert_eq!(a.limits()[0], ("剩余 0:01:40".into(), true));
        assert!(a.limits()[1].0.contains("08:00"));
        a.snapshot.as_mut().unwrap().0.active_conns = 1;
        assert!(a.limits()[0].0.starts_with("剩余 0:00:"));
    }
}
