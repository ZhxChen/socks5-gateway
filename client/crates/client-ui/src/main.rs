#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(windows))]
fn main() {
    eprintln!("仅支持 Windows 10/11 x64");
}

#[cfg(windows)]
mod desktop;
#[cfg(all(test, not(windows)))]
#[path = "desktop/input.rs"]
mod input;
#[cfg(any(windows, test))]
mod tray;
#[cfg(windows)]
fn main() {
    desktop::run();
}
