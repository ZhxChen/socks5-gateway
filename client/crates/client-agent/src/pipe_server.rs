//! Windows 命名管道服务端创建：显式“仅当前用户”DACL（D5 决策前的 P1-4 项）。
//!
//! tokio 的 `ServerOptions` 不支持自定义安全属性，因此用原生 `CreateNamedPipeW`
//! 创建（参数与 tokio 默认行为一致），再包回 `NamedPipeServer`。

use std::sync::OnceLock;

use anyhow::{Context, Result};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::core::PWSTR;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const PIPE_BUFFER_SIZE: u32 = 65536;

/// 创建带显式 DACL 的命名管道实例：仅允许当前用户访问。
///
/// `first_instance` 时加 `FILE_FLAG_FIRST_PIPE_INSTANCE`，同名管道已存在则失败，
/// 用于常驻 agent 的单实例保护。
pub(crate) fn create_pipe_server(pipe_name: &str, first_instance: bool) -> Result<NamedPipeServer> {
    let mut name: Vec<u16> = pipe_name.encode_utf16().collect();
    name.push(0);
    let security = pipe_security_attributes()?;
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first_instance {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER_SIZE,
            PIPE_BUFFER_SIZE,
            0,
            security,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(anyhow::Error::from(std::io::Error::last_os_error()))
            .with_context(|| format!("创建命名管道 {pipe_name} 失败"));
    }
    let server = unsafe { NamedPipeServer::from_raw_handle(handle) }?;
    Ok(server)
}

/// 进程级缓存的管道安全属性，描述符只创建一次，随进程存活，不释放。
struct PipeSecurity {
    attributes: SECURITY_ATTRIBUTES,
}

unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

fn pipe_security_attributes() -> Result<&'static SECURITY_ATTRIBUTES> {
    static SECURITY: OnceLock<Result<PipeSecurity, String>> = OnceLock::new();
    let security = SECURITY.get_or_init(|| unsafe { init_pipe_security() });
    security
        .as_ref()
        .map(|security| {
            // 描述符地址固定，返回引用不会悬垂
            &security.attributes
        })
        .map_err(|error| anyhow::anyhow!("{error}"))
}

unsafe fn init_pipe_security() -> Result<PipeSecurity, String> {
    let sid = current_user_sid_string().map_err(|error| error.to_string())?;
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let mut sddl_wide: Vec<u16> = sddl.encode_utf16().collect();
    sddl_wide.push(0);
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl_wide.as_ptr(),
        SDDL_REVISION_1,
        &mut descriptor,
        std::ptr::null_mut(),
    );
    if ok == 0 {
        return Err(format!(
            "转换管道安全描述符失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(PipeSecurity {
        attributes: SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        },
    })
}

unsafe fn current_user_sid_string() -> Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
        return Err(last_error("打开进程 Token 失败"));
    }
    let mut length = 0u32;
    let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
    if length == 0 {
        CloseHandle(token);
        return Err(last_error("查询 Token 用户信息大小失败"));
    }
    let mut buffer = vec![0u8; length as usize];
    let ok = GetTokenInformation(
        token,
        TokenUser,
        buffer.as_mut_ptr() as _,
        length,
        &mut length,
    );
    CloseHandle(token);
    if ok == 0 {
        return Err(last_error("查询 Token 用户信息失败"));
    }
    let user = &*(buffer.as_ptr() as *const TOKEN_USER);
    let mut sid_string: PWSTR = std::ptr::null_mut();
    if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 {
        return Err(last_error("转换用户 SID 为字符串失败"));
    }
    let mut len = 0usize;
    while *sid_string.add(len) != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, len));
    LocalFree(sid_string as _);
    Ok(text)
}

fn last_error(message: &str) -> anyhow::Error {
    anyhow::anyhow!("{message}: {}", std::io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_security_descriptor_targets_current_user() {
        let security = pipe_security_attributes().expect("构建管道安全属性失败");
        assert_eq!(
            security.nLength as usize,
            std::mem::size_of::<SECURITY_ATTRIBUTES>()
        );
        assert!(!security.lpSecurityDescriptor.is_null());
    }
}
