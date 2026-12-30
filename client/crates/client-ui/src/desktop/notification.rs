use super::*;
use crate::tray::{native::Tray, Power, TrayAction, TraySnapshot};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        IsIconic, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    },
};

impl Desktop {
    fn tray_snapshot(&self) -> TraySnapshot {
        TraySnapshot {
            power: match &self.running {
                None => Power::Off,
                Some(t) if t.is_cancelled() => Power::Stopping,
                Some(_) => Power::On,
            },
            active: self.profile.as_ref().map(|p| p.id.clone()),
            profiles: self
                .store
                .iter()
                .flat_map(|s| s.entries())
                .map(|e| (e.profile_id.clone(), e.profile_name.clone()))
                .collect(),
        }
    }

    pub(super) fn install_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(handle) = HasWindowHandle::window_handle(&*window) else {
            return;
        };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return;
        };
        let hwnd = raw.hwnd.get();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.tray = Tray::start(self.tray_snapshot(), tx);
        if self.tray.is_none() {
            self.message = "系统托盘不可用，关闭窗口将退出程序。".into();
            return;
        }
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let hide = view
                .read_with(cx, |app, _| {
                    !app.quitting && app.tray.as_ref().is_some_and(Tray::available)
                })
                .unwrap_or(false);
            if hide {
                // ShowWindow 会同步触发窗口回调，等当前 GPUI 更新释放窗口后再调用。
                cx.spawn(async move |_| unsafe {
                    ShowWindow(hwnd as HWND, SW_HIDE);
                })
                .detach();
            }
            !hide
        });
        cx.observe_self(|app, _| {
            if let Some(tray) = &app.tray {
                tray.update(app.tray_snapshot());
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(action) = rx.recv().await {
                if action == TrayAction::Quit {
                    let Ok(wait) = this.update(cx, |app, cx| {
                        app.stop(None);
                        cx.notify();
                        app.running.as_ref().map(|_| app.stopped.clone())
                    }) else {
                        break;
                    };
                    if let Some(stopped) = wait {
                        tokio::select! {
                            _ = stopped.cancelled() => {},
                            _ = cx.background_executor().timer(Duration::from_secs(2)) => {},
                        }
                    }
                    let _ = cx.update(|window, cx| {
                        let _ = this.update(cx, |app, _| {
                            app.quitting = true;
                            drop(app.tray.take());
                        });
                        window.remove_window();
                        cx.quit();
                    });
                    break;
                }
                let Ok(show) = this.update(cx, |app, cx| {
                    let show = app.tray_action(action, cx);
                    cx.notify();
                    show
                }) else {
                    break;
                };
                if show {
                    unsafe {
                        let h = hwnd as HWND;
                        ShowWindow(
                            h,
                            if IsIconic(h) != 0 {
                                SW_RESTORE
                            } else {
                                SW_SHOW
                            },
                        );
                        SetForegroundWindow(h);
                    }
                    let _ = this.update_in(cx, |app, window, cx| {
                        cx.activate(true);
                        window.focus(&app.focus, cx);
                        window.refresh();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    // 返回 true 时恢复窗口。菜单可能在代理停止或配置变更之前已弹出，执行前再核对。
    fn tray_action(&mut self, action: TrayAction, cx: &mut Context<Self>) -> bool {
        if self.picking || self.account.changing || action == TrayAction::Show {
            return true;
        }
        if self
            .running
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return false;
        }
        match action {
            TrayAction::Power(true) if self.running.is_none() => {
                self.message.clear();
                self.start(cx);
                if self.running.is_none() {
                    self.home();
                    return true;
                }
            }
            TrayAction::Power(false) if self.running.is_some() => self.stop(None),
            TrayAction::Select(id) => {
                if self.profile.as_ref().is_some_and(|p| p.id == id)
                    || !self
                        .store
                        .as_ref()
                        .is_some_and(|s| s.entries().iter().any(|e| e.profile_id == id))
                {
                    return false;
                }
                self.message.clear();
                if self.running.is_some() {
                    self.stop(Some(Change::Select(id)));
                } else {
                    self.change(Change::Select(id));
                    return !self.message.is_empty();
                }
            }
            _ => {}
        }
        false
    }
}
