//! Hook 命名管道入口与一次性 rendezvous 连接。
//!
//! 该路径只用于 Windows Hook 原型：目标进程的 DLL 把目标地址交给 agent，
//! agent 完成规则决策和上游连接后，返回一个带 nonce 的本地监听端口。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use client_core::{Action, AppIdentity, MatchContext, Target};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};

use crate::agent::AgentContext;
use crate::connect;
use crate::fake_dns::{
    decode_dns_request, encode_dns_response, FakeDns, DNS_NAME_MAX, DNS_REQUEST_MAGIC,
    DNS_STATUS_BAD_REQUEST, DNS_STATUS_INTERNAL, DNS_STATUS_OK,
};
use crate::relay::{self, RelayOutcome};
use crate::tracker::ConnectionState;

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
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

const REQUEST_MAGIC: &[u8; 4] = b"S5G1";
const RESPONSE_MAGIC: &[u8; 4] = b"S5R1";
const FRAME_LEN: usize = 32;
const PROTOCOL_VERSION: u8 = 1;

const PIPE_BUFFER_SIZE: u32 = 65536;

const STATUS_OK: u8 = 0;
const STATUS_BLOCKED: u8 = 1;
const STATUS_OPEN_FAILED: u8 = 2;
const STATUS_BAD_REQUEST: u8 = 3;
const STATUS_IDENTITY_FAILED: u8 = 4;
const STATUS_INTERNAL: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HookRequest {
    family: u8,
    port: u16,
    address: [u8; 16],
}

impl HookRequest {
    fn decode(frame: &[u8; FRAME_LEN]) -> Result<Self, &'static str> {
        if &frame[0..4] != REQUEST_MAGIC {
            return Err("请求 magic 无效");
        }
        if frame[4] != PROTOCOL_VERSION {
            return Err("请求版本不支持");
        }
        let family = frame[5];
        if family != 4 && family != 6 {
            return Err("请求地址族不支持");
        }
        let port = u16::from_be_bytes([frame[6], frame[7]]);
        if port == 0 {
            return Err("请求端口为 0");
        }
        if frame[24..].iter().any(|byte| *byte != 0) {
            return Err("请求保留字段非 0");
        }
        let mut address = [0u8; 16];
        address.copy_from_slice(&frame[8..24]);
        Ok(Self {
            family,
            port,
            address,
        })
    }

    fn ip(self) -> Result<IpAddr, &'static str> {
        match self.family {
            4 => {
                if self.address[4..].iter().any(|byte| *byte != 0) {
                    return Err("IPv4 请求包含多余地址字节");
                }
                Ok(IpAddr::V4(Ipv4Addr::new(
                    self.address[0],
                    self.address[1],
                    self.address[2],
                    self.address[3],
                )))
            }
            6 => Ok(IpAddr::V6(Ipv6Addr::from(self.address))),
            _ => Err("请求地址族不支持"),
        }
    }
}

fn response(status: u8, port: u16, nonce: &[u8; 16]) -> [u8; FRAME_LEN] {
    let mut frame = [0u8; FRAME_LEN];
    frame[0..4].copy_from_slice(RESPONSE_MAGIC);
    frame[4] = PROTOCOL_VERSION;
    frame[5] = status;
    frame[6..8].copy_from_slice(&port.to_be_bytes());
    frame[8..24].copy_from_slice(nonce);
    frame
}

pub(crate) async fn serve(
    pipe_name: String,
    context: Arc<AgentContext>,
    limiter: Arc<Semaphore>,
    tasks: TaskTracker,
    cancel: CancellationToken,
) -> Result<()> {
    let mut server = create_pipe_server(&pipe_name)?;
    info!(pipe = %pipe_name, "Hook 命名管道已启动");

    loop {
        let connected = tokio::select! {
            _ = cancel.cancelled() => break,
            result = server.connect() => result,
        };
        if let Err(error) = connected {
            warn!(error = %error, "接受 Hook 命名管道连接失败");
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }

        let next = match create_pipe_server(&pipe_name) {
            Ok(next) => next,
            Err(error) => {
                warn!(error = %error, "创建下一个 Hook 管道实例失败");
                break;
            }
        };
        let mut pipe = std::mem::replace(&mut server, next);
        let context = Arc::clone(&context);
        let permit = match Arc::clone(&limiter).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                tasks.spawn(async move {
                    let _ = write_response(&mut pipe, STATUS_INTERNAL, 0, &[0; 16]).await;
                });
                continue;
            }
        };
        tasks.spawn(async move {
            let _permit = permit;
            if let Err(error) = handle_connection(pipe, context).await {
                debug!(error = %error, "Hook 管道请求失败");
            }
        });
    }

    Ok(())
}

async fn handle_connection(mut pipe: NamedPipeServer, context: Arc<AgentContext>) -> Result<()> {
    let pid = match pipe_client_pid(&pipe) {
        Ok(pid) => pid,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_IDENTITY_FAILED, 0, &[0; 16]).await;
            bail!("{error}");
        }
    };
    let app = match process_identity(pid) {
        Ok(app) => app,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_IDENTITY_FAILED, 0, &[0; 16]).await;
            bail!("{error}");
        }
    };

    // 先读 8 字节头分派帧类型：connect（S5G1，32 字节）或 DNS（S5D1，变长）。
    let mut header = [0u8; 8];
    if timeout(
        context.settings.handshake_timeout,
        pipe.read_exact(&mut header),
    )
    .await
    .is_err()
    {
        let _ = write_response(&mut pipe, STATUS_BAD_REQUEST, 0, &[0; 16]).await;
        bail!("读取 Hook 请求头超时");
    }

    if &header[0..4] == DNS_REQUEST_MAGIC {
        return handle_dns_request(pipe, &context, &header).await;
    }

    let mut rest = [0u8; FRAME_LEN - 8];
    if timeout(
        context.settings.handshake_timeout,
        pipe.read_exact(&mut rest),
    )
    .await
    .is_err()
    {
        let _ = write_response(&mut pipe, STATUS_BAD_REQUEST, 0, &[0; 16]).await;
        bail!("读取 Hook 请求超时");
    }
    let mut frame = [0u8; FRAME_LEN];
    frame[..header.len()].copy_from_slice(&header);
    frame[header.len()..].copy_from_slice(&rest);
    let request = match HookRequest::decode(&frame) {
        Ok(request) => request,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_BAD_REQUEST, 0, &[0; 16]).await;
            bail!("{error}");
        }
    };
    let ip = match request.ip() {
        Ok(ip) => ip,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_BAD_REQUEST, 0, &[0; 16]).await;
            bail!("{error}");
        }
    };
    // 假 IP 还原：池内且仍有映射时按域名构造目标，使域名规则和上游远程解析生效；
    // 段内未映射（agent 重启、池覆盖）按未知 IP 走现有规则。
    let host = if FakeDns::is_fake(ip) {
        context
            .fake_dns
            .resolve(ip)
            .unwrap_or_else(|| ip.to_string())
    } else {
        ip.to_string()
    };
    let target = match Target::parse(&host, request.port) {
        Ok(target) => target,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_BAD_REQUEST, 0, &[0; 16]).await;
            bail!("无效 Hook 目标 {host}:{}: {error}", request.port);
        }
    };

    let match_context = MatchContext::for_target(&target, Some(&app));
    let decision = context.engine.decide(&match_context);
    let guard = context.tracker.begin(
        target.authority(),
        Some(app.path.display().to_string()),
        decision.action,
        decision.server.clone(),
        decision.rule_name.clone(),
    );
    let conn_id = guard.id();
    info!(
        conn_id,
        app = %app.path.display(),
        pid = app.pid.unwrap_or(0),
        target = %target,
        action = %decision.action,
        rule = decision.rule_name.as_deref().unwrap_or("-"),
        server = decision.server.as_deref().unwrap_or("-"),
        "hook connection start"
    );

    if decision.action == Action::Block {
        let _ = write_response(&mut pipe, STATUS_BLOCKED, 0, &[0; 16]).await;
        guard.fail("被规则阻断");
        return Ok(());
    }

    let mut upstream = match connect::open(&context, &decision, &target).await {
        Ok(upstream) => upstream,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_OPEN_FAILED, 0, &[0; 16]).await;
            guard.fail(error.to_string());
            return Ok(());
        }
    };

    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await {
        Ok(listener) => listener,
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_INTERNAL, 0, &[0; 16]).await;
            guard.fail(format!("创建 rendezvous 监听器失败: {error}"));
            return Ok(());
        }
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(error) => {
            let _ = write_response(&mut pipe, STATUS_INTERNAL, 0, &[0; 16]).await;
            guard.fail(format!("读取 rendezvous 地址失败: {error}"));
            return Ok(());
        }
    };
    let nonce = make_nonce();
    if write_response(&mut pipe, STATUS_OK, port, &nonce)
        .await
        .is_err()
    {
        guard.fail("写 Hook 成功响应失败");
        return Ok(());
    }
    drop(pipe);

    let accepted = timeout(context.settings.handshake_timeout, listener.accept()).await;
    let (mut client, _) = match accepted {
        Ok(Ok(pair)) => pair,
        Ok(Err(error)) => {
            guard.fail(format!("接受 rendezvous 连接失败: {error}"));
            return Ok(());
        }
        Err(_) => {
            guard.fail("等待 rendezvous 连接超时");
            return Ok(());
        }
    };

    let mut received = [0u8; 16];
    let nonce_ok = timeout(
        context.settings.handshake_timeout,
        client.read_exact(&mut received),
    )
    .await
    .map(|result| result.is_ok())
    .unwrap_or(false);
    if !nonce_ok || received != nonce {
        guard.fail("rendezvous nonce 校验失败");
        return Ok(());
    }

    let result = relay::relay(&mut client, &mut upstream, &context.cancel, &[]).await;
    match result {
        Ok(RelayOutcome::Completed { up, down }) => {
            guard.finish(ConnectionState::Closed, up, down, None)
        }
        Ok(RelayOutcome::Cancelled) => guard.finish(
            ConnectionState::Cancelled,
            0,
            0,
            Some("agent 已停止".into()),
        ),
        Err(error) => guard.fail(format!("Hook 转发失败: {error}")),
    }
    Ok(())
}

async fn write_response(
    pipe: &mut NamedPipeServer,
    status: u8,
    port: u16,
    nonce: &[u8; 16],
) -> std::io::Result<()> {
    pipe.write_all(&response(status, port, nonce)).await?;
    pipe.flush().await
}

/// 处理 Hook DNS 请求：分配假 IP 并返回。不产生连接记录。
async fn handle_dns_request(
    mut pipe: NamedPipeServer,
    context: &Arc<AgentContext>,
    header: &[u8; 8],
) -> Result<()> {
    let respond = async |pipe: &mut NamedPipeServer, status, ip| {
        pipe.write_all(&encode_dns_response(status, ip)).await?;
        pipe.flush().await
    };

    let name_len = header[5] as usize;
    if header[4] != PROTOCOL_VERSION
        || name_len == 0
        || name_len > DNS_NAME_MAX
        || header[6..8].iter().any(|byte| *byte != 0)
    {
        let _ = respond(&mut pipe, DNS_STATUS_BAD_REQUEST, None).await;
        bail!("DNS 请求头无效");
    }
    let mut name = vec![0u8; name_len];
    if timeout(
        context.settings.handshake_timeout,
        pipe.read_exact(&mut name),
    )
    .await
    .is_err()
    {
        let _ = respond(&mut pipe, DNS_STATUS_BAD_REQUEST, None).await;
        bail!("读取 DNS 请求域名超时");
    }

    let mut frame = Vec::with_capacity(8 + name_len);
    frame.extend_from_slice(header);
    frame.extend_from_slice(&name);
    let domain = match decode_dns_request(&frame) {
        Ok(domain) => domain,
        Err(error) => {
            let _ = respond(&mut pipe, DNS_STATUS_BAD_REQUEST, None).await;
            bail!("{error}");
        }
    };
    // IP 字面量不需要假 IP（真实 getaddrinfo 也不会发起查询），DLL 应自行放行。
    if domain.parse::<IpAddr>().is_ok() {
        let _ = respond(&mut pipe, DNS_STATUS_BAD_REQUEST, None).await;
        bail!("DNS 请求包含 IP 字面量 {domain}");
    }

    let allocated = match context.fake_dns.allocate(&domain) {
        Some(IpAddr::V4(ip)) => Some(ip),
        _ => None,
    };
    let status = if allocated.is_some() {
        DNS_STATUS_OK
    } else {
        DNS_STATUS_INTERNAL
    };
    if respond(&mut pipe, status, allocated).await.is_err() {
        bail!("写 DNS 响应失败");
    }
    debug!(domain = %domain, ip = ?allocated, "hook dns allocated fake ip");
    Ok(())
}

/// 创建带显式 DACL 的 Hook 命名管道实例：仅允许当前用户访问。
///
/// tokio 的 `ServerOptions` 不支持自定义安全属性，因此用原生
/// `CreateNamedPipeW` 创建（参数与 tokio 默认行为一致），再包回
/// `NamedPipeServer`。
fn create_pipe_server(pipe_name: &str) -> Result<NamedPipeServer> {
    let mut name: Vec<u16> = pipe_name.encode_utf16().collect();
    name.push(0);
    let security = pipe_security_attributes()?;
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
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
            .with_context(|| format!("创建 Hook 命名管道 {pipe_name} 失败"));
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
        bail!("打开进程 Token 失败: {}", std::io::Error::last_os_error());
    }
    let mut length = 0u32;
    let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
    if length == 0 {
        CloseHandle(token);
        bail!(
            "查询 Token 用户信息大小失败: {}",
            std::io::Error::last_os_error()
        );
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
        bail!(
            "查询 Token 用户信息失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let user = &*(buffer.as_ptr() as *const TOKEN_USER);
    let mut sid_string: PWSTR = std::ptr::null_mut();
    if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 {
        bail!(
            "转换用户 SID 为字符串失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut len = 0usize;
    while *sid_string.add(len) != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, len));
    LocalFree(sid_string as _);
    Ok(text)
}

fn pipe_client_pid(pipe: &NamedPipeServer) -> Result<u32> {
    let mut pid = 0u32;
    let ok = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as _, &mut pid) };
    if ok == 0 {
        bail!(
            "读取管道客户端 PID 失败: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(pid)
}

fn process_identity(pid: u32) -> Result<AppIdentity> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        bail!(
            "打开 Hook 客户端进程 {pid} 失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut buffer = vec![0u16; 32_768];
    let mut len = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        bail!(
            "查询 Hook 客户端进程 {pid} 路径失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let path = String::from_utf16_lossy(&buffer[..len as usize]);
    Ok(AppIdentity::new(path).with_pid(pid))
}

fn make_nonce() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let left =
        (nanos as u64) ^ ((nanos >> 64) as u64) ^ ((std::process::id() as u64) << 32) ^ counter;
    let right = left.rotate_left(29) ^ (counter.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut nonce = [0u8; 16];
    nonce[..8].copy_from_slice(&left.to_le_bytes());
    nonce[8..].copy_from_slice(&right.to_le_bytes());
    nonce
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip_ipv4() {
        let mut frame = [0u8; FRAME_LEN];
        frame[0..4].copy_from_slice(REQUEST_MAGIC);
        frame[4] = 1;
        frame[5] = 4;
        frame[6..8].copy_from_slice(&443u16.to_be_bytes());
        frame[8..12].copy_from_slice(&[192, 0, 2, 1]);
        let request = HookRequest::decode(&frame).unwrap();
        assert_eq!(
            request.ip().unwrap(),
            "192.0.2.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(request.port, 443);
    }

    #[test]
    fn rejects_bad_request() {
        let mut frame = [0u8; FRAME_LEN];
        frame[0..4].copy_from_slice(b"BAD!");
        assert!(HookRequest::decode(&frame).is_err());

        frame[0..4].copy_from_slice(REQUEST_MAGIC);
        frame[4] = 1;
        frame[5] = 4;
        frame[6..8].copy_from_slice(&80u16.to_be_bytes());
        frame[8..12].copy_from_slice(&[127, 0, 0, 1]);
        frame[24] = 1;
        assert!(HookRequest::decode(&frame).is_err());
    }

    #[cfg(windows)]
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
