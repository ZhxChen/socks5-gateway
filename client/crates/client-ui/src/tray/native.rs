use super::{Power, TrayAction, TraySnapshot, POWER, QUIT, SHOW};
use std::{
    cell::OnceCell,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::{
    w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const CALLBACK: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const SHUTDOWN: u32 = WM_APP + 3;
const CLASS: *const u16 = w!("Socks5Client.Tray");

struct Shared {
    snapshot: Mutex<TraySnapshot>,
    available: AtomicBool,
}

pub struct Tray {
    hwnd: usize,
    shared: Arc<Shared>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Tray {
    pub fn start(snapshot: TraySnapshot, tx: UnboundedSender<TrayAction>) -> Option<Self> {
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(snapshot),
            available: AtomicBool::new(false),
        });
        let state = shared.clone();
        let (ready, rx) = std::sync::mpsc::channel();
        let worker = thread::Builder::new()
            .name("notification-area".into())
            .spawn(move || {
                // 辅助窗口、菜单、图标和消息泵均归此线程所有。
                unsafe {
                    let module = GetModuleHandleW(null());
                    let icon = LoadImageW(
                        module,
                        std::ptr::without_provenance(1), // MAKEINTRESOURCEW(1)
                        IMAGE_ICON,
                        GetSystemMetrics(SM_CXSMICON),
                        GetSystemMetrics(SM_CYSMICON),
                        LR_SHARED,
                    );
                    let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
                    if icon.is_null() || taskbar == 0 {
                        return;
                    }
                    let class = WNDCLASSW {
                        lpfnWndProc: Some(proc),
                        hInstance: module,
                        lpszClassName: CLASS,
                        ..std::mem::zeroed()
                    };
                    if RegisterClassW(&class) == 0 {
                        return;
                    }
                    // 隐藏的顶层窗口才能收到 Explorer 重建任务栏的广播。
                    let hwnd = CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        CLASS,
                        null(),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        null_mut(),
                        null_mut(),
                        module,
                        null(),
                    );
                    if !hwnd.is_null() {
                        STATE.with(|cell| {
                            let state = cell.get_or_init(|| State {
                                shared: state,
                                tx,
                                taskbar,
                                icon,
                            });
                            state.update(hwnd, NIM_ADD);
                            if state.shared.available.load(Ordering::Acquire)
                                && ready.send(hwnd as usize).is_ok()
                            {
                                let mut msg: MSG = std::mem::zeroed();
                                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                                    TranslateMessage(&msg);
                                    DispatchMessageW(&msg);
                                }
                            }
                            state.shared.available.store(false, Ordering::Release);
                            state.update(hwnd, NIM_DELETE);
                        });
                        DestroyWindow(hwnd);
                    }
                    UnregisterClassW(CLASS, module);
                }
            })
            .ok()?;
        match rx.recv() {
            Ok(hwnd) => Some(Self {
                hwnd,
                shared,
                worker: Some(worker),
            }),
            Err(_) => {
                let _ = worker.join();
                None
            }
        }
    }
    pub fn available(&self) -> bool {
        self.shared.available.load(Ordering::Acquire)
    }
    pub fn update(&self, next: TraySnapshot) {
        if self
            .shared
            .snapshot
            .lock()
            .unwrap()
            .replace_if_changed(next)
        {
            unsafe {
                PostMessageW(self.hwnd as HWND, REFRESH, 0, 0);
            }
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
            PostMessageW(self.hwnd as HWND, SHUTDOWN, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct State {
    shared: Arc<Shared>,
    tx: UnboundedSender<TrayAction>,
    taskbar: u32,
    icon: HICON,
}
thread_local! {
    static STATE: OnceCell<State> = const { OnceCell::new() };
}

impl State {
    fn update(&self, hwnd: HWND, op: u32) {
        let tip = self.shared.snapshot.lock().unwrap().tooltip();
        unsafe {
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: CALLBACK,
                hIcon: self.icon,
                szTip: tip,
                ..std::mem::zeroed()
            };
            if op == NIM_DELETE {
                Shell_NotifyIconW(op, &data);
                return;
            }
            let mut ok = Shell_NotifyIconW(op, &data) != 0;
            if !ok {
                ok =
                    Shell_NotifyIconW(if op == NIM_ADD { NIM_MODIFY } else { NIM_ADD }, &data) != 0;
            }
            self.shared.available.store(ok, Ordering::Release);
            if !ok {
                let _ = self.tx.send(TrayAction::Show);
            }
        }
    }
    fn event(&self, hwnd: HWND, msg: u32, l: LPARAM) -> bool {
        match msg {
            SHUTDOWN => unsafe {
                EndMenu();
                PostQuitMessage(0)
            },
            WM_CLOSE => {}
            REFRESH => self.update(hwnd, NIM_MODIFY),
            m if m == self.taskbar => self.update(hwnd, NIM_ADD),
            CALLBACK => {
                let action = match l as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(TrayAction::Show),
                    WM_RBUTTONUP => {
                        // 不持锁进入菜单的嵌套消息循环。
                        let snapshot = self.shared.snapshot.lock().unwrap().clone();
                        popup(hwnd, &snapshot)
                    }
                    _ => None,
                };
                if let Some(action) = action {
                    let _ = self.tx.send(action);
                }
            }
            _ => return false,
        }
        true
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if STATE.with(|s| s.get().is_some_and(|s| s.event(hwnd, msg, l))) {
        0
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}

fn append(menu: HMENU, flags: u32, id: usize, label: &str) -> bool {
    let label: Vec<u16> = label.replace('&', "&&").encode_utf16().chain([0]).collect();
    unsafe { AppendMenuW(menu, flags, id, label.as_ptr()) != 0 }
}

fn popup(hwnd: HWND, s: &TraySnapshot) -> Option<TrayAction> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        append(menu, MF_STRING, SHOW as usize, "显示主窗口");
        SetMenuDefaultItem(menu, SHOW, 0);
        append(menu, MF_SEPARATOR, 0, "");
        let (power, enabled) = s.power_item();
        append(
            menu,
            if enabled { MF_STRING } else { MF_GRAYED },
            POWER as usize,
            power,
        );
        let profiles = CreatePopupMenu();
        if !profiles.is_null() {
            if s.profiles.is_empty() {
                append(profiles, MF_GRAYED, 0, "暂无配置");
            }
            for (cmd, name, current) in s.profiles() {
                let flags = if current { MF_CHECKED } else { MF_STRING };
                append(profiles, flags, cmd as usize, name);
            }
            let flags = if s.power == Power::Stopping {
                MF_GRAYED
            } else {
                0
            };
            if !append(menu, MF_POPUP | flags, profiles as usize, "切换配置") {
                DestroyMenu(profiles);
            }
        }
        append(menu, MF_SEPARATOR, 0, "");
        append(menu, MF_STRING, QUIT as usize, "退出");
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            point.x,
            point.y,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        s.action(cmd as u32)
    }
}
