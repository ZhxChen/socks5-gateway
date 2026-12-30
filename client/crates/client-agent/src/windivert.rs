//! WinDivert 2.2 x64. 所有驱动资源由一次运行持有，退出时先唤醒阻塞的接收线程。
mod resolver;
use crate::{
    agent::AgentContext,
    connect, dns,
    fake_dns::FakeDns,
    nat::{Flow, Key, NatTable, Packet},
    relay::{relay, RelayOutcome},
    sniff::sniff_host,
    ConnectionState,
};
use anyhow::{bail, Context, Result};
use client_core::{Action, AppIdentity, MatchContext, Target};
pub(crate) use resolver::Resolver;
use std::{
    collections::HashMap,
    ffi::{c_void, CStr, CString},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_util::task::TaskTracker;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, FreeLibrary, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE,
        HMODULE, INVALID_HANDLE_VALUE,
    },
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
    System::{
        LibraryLoader::{GetProcAddress, LoadLibraryW},
        Threading::{
            GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

#[repr(C)]
#[derive(Default)]
struct WindivertAddress {
    timestamp: i64,
    flags: u32,
    reserved: u32,
    data: [u32; 16],
}
const _: () = assert!(size_of::<WindivertAddress>() == 80);
const OUTBOUND: u32 = 1 << 17;
const NETWORK: i32 = 0;
const SOCKET: i32 = 3;
const SNIFF_RECV_ONLY: u64 = 1 | 4;
const BOTH: i32 = 3;

type Open = unsafe extern "C" fn(*const u8, i32, i16, u64) -> HANDLE;
type Recv = unsafe extern "C" fn(HANDLE, *mut u8, u32, *mut u32, *mut WindivertAddress) -> i32;
type SendPacket =
    unsafe extern "C" fn(HANDLE, *const u8, u32, *mut u32, *const WindivertAddress) -> i32;
type Shutdown = unsafe extern "C" fn(HANDLE, i32) -> i32;
type Close = unsafe extern "C" fn(HANDLE) -> i32;
type SetParam = unsafe extern "C" fn(HANDLE, i32, u64) -> i32;
type GetParam = unsafe extern "C" fn(HANDLE, i32, *mut u64) -> i32;
type Checksums = unsafe extern "C" fn(*mut u8, u32, *mut WindivertAddress, u64) -> i32;

struct Module(usize);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0 as HMODULE);
        }
    }
}
struct Api {
    _module: Module,
    open: Open,
    recv: Recv,
    send: SendPacket,
    shutdown: Shutdown,
    close: Close,
    set: SetParam,
    get: GetParam,
    checksums: Checksums,
}

impl Api {
    fn load() -> Result<Arc<Self>> {
        let mut dir = std::env::current_exe().context("无法定位客户端目录")?;
        dir.pop();
        let dll = dir.join("WinDivert.dll");
        if !dll.is_file() || !dir.join("WinDivert64.sys").is_file() {
            bail!("请将官方 WinDivert 2.2 x64 的 WinDivert.dll 和 WinDivert64.sys 放在客户端同一目录，或关闭透明代理。");
        }
        let path: Vec<_> = dll.as_os_str().encode_wide().chain([0]).collect();
        // 仅使用客户端所在目录的绝对路径；导出符号的生存期由 Arc<Api> 保证。
        let raw = unsafe { LoadLibraryW(path.as_ptr()) };
        if raw.is_null() {
            bail!("无法加载 WinDivert.dll，请检查是否为官方 2.2 x64 版本。");
        }
        let module = Module(raw as usize);
        macro_rules! symbol {
            ($name:literal,$ty:ty) => {{
                let f = unsafe { GetProcAddress(raw, concat!($name, "\0").as_ptr()) }
                    .context("WinDivert.dll 接口不完整，请使用 2.2 x64 版本。")?;
                // 类型与 WinDivert 2.2 的 windivert.h 一致。
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(f) }
            }};
        }
        Ok(Arc::new(Self {
            open: symbol!("WinDivertOpen", Open),
            recv: symbol!("WinDivertRecv", Recv),
            send: symbol!("WinDivertSend", SendPacket),
            shutdown: symbol!("WinDivertShutdown", Shutdown),
            close: symbol!("WinDivertClose", Close),
            set: symbol!("WinDivertSetParam", SetParam),
            get: symbol!("WinDivertGetParam", GetParam),
            checksums: symbol!("WinDivertHelperCalcChecksums", Checksums),
            _module: module,
        }))
    }

    fn channel(self: &Arc<Self>, filter: &CStr, layer: i32, flags: u64) -> Result<Arc<Channel>> {
        let handle = unsafe { (self.open)(filter.as_ptr().cast(), layer, 0, flags) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                bail!("启用透明代理需以管理员身份运行客户端。");
            }
            bail!("无法打开 WinDivert 2.2，请检查驱动签名与系统权限（{error}）。");
        }
        let channel = Arc::new(Channel {
            api: self.clone(),
            handle: handle as usize,
        });
        for (param, expected) in [(3, 2), (4, 2)] {
            let mut actual = 0;
            if unsafe { (self.get)(handle, param, &mut actual) } == 0 || actual != expected {
                bail!("系统加载的 WinDivert 驱动不是 2.2 版本。");
            }
        }
        if unsafe { (self.set)(handle, 0, 8192) } == 0 {
            bail!("无法设置透明代理队列。");
        }
        Ok(channel)
    }
}

struct Channel {
    api: Arc<Api>,
    handle: usize,
}
impl Channel {
    fn shutdown(&self) {
        unsafe {
            (self.api.shutdown)(self.handle as HANDLE, BOTH);
        }
    }
    fn receive(&self, buf: &mut [u8], addr: &mut WindivertAddress) -> Option<usize> {
        let mut n = 0;
        let ptr = if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr()
        };
        let received = if buf.is_empty() { null_mut() } else { &mut n };
        let ok = unsafe {
            (self.api.recv)(self.handle as HANDLE, ptr, buf.len() as u32, received, addr)
        };
        (ok != 0 && n as usize <= buf.len()).then_some(n as usize)
    }
    fn inject(&self, b: &mut [u8], addr: &mut WindivertAddress, reflect: bool) -> bool {
        let n = b.len() as u32;
        if reflect {
            addr.flags &= !OUTBOUND;
            if unsafe { (self.api.checksums)(b.as_mut_ptr(), n, addr, 0) } == 0 {
                return false;
            }
        }
        unsafe { (self.api.send)(self.handle as HANDLE, b.as_ptr(), n, null_mut(), addr) != 0 }
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        unsafe {
            (self.api.close)(self.handle as HANDLE);
        }
    }
}

// 绑定事件可能先于 CONNECT，端口复用时优先核对完整的远端地址。
struct Owner {
    local: IpAddr,
    remote: SocketAddr,
    pid: u32,
    at: Instant,
}
type Owners = Mutex<HashMap<(u8, u16), Owner>>;
fn socket_ip(words: &[u32]) -> IpAddr {
    let mut octets = [0; 16];
    for (part, w) in octets
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(words.iter().rev())
    {
        part.copy_from_slice(&w.to_be_bytes());
    }
    Ipv6Addr::from(octets).to_canonical()
}
fn watch(s: &Channel, owners: &Owners) {
    let mut addr = WindivertAddress::default();
    while s.receive(&mut [], &mut addr).is_some() {
        let d = &addr.data;
        let protocol = d[14] as u8;
        let port = d[13] as u16;
        if port == 0 || !matches!(protocol, 6 | 17) {
            continue;
        }
        let owner = Owner {
            local: socket_ip(&d[5..9]),
            remote: SocketAddr::new(socket_ip(&d[9..13]), (d[13] >> 16) as u16),
            pid: d[4],
            at: Instant::now(),
        };
        owners.lock().unwrap().insert((protocol, port), owner);
    }
}

// 缓冲区采用 32 位对齐；这四种 MIB 表均为一个 DWORD 计数和紧随其后的 DWORD 对齐行。
fn pid_from_table(p: Packet) -> Option<u32> {
    let family = if p.src.is_ipv4() { AF_INET } else { AF_INET6 } as u32;
    let mut buf = vec![0u32; 4096];
    for _ in 0..3 {
        let mut size = (buf.len() * 4) as u32;
        let ptr = buf.as_mut_ptr().cast::<c_void>();
        let status = unsafe {
            if p.protocol == 6 {
                GetExtendedTcpTable(ptr, &mut size, 0, family, TCP_TABLE_OWNER_PID_ALL, 0)
            } else {
                GetExtendedUdpTable(ptr, &mut size, 0, family, UDP_TABLE_OWNER_PID, 0)
            }
        };
        if status == ERROR_INSUFFICIENT_BUFFER && size <= 32 * 1024 * 1024 {
            buf.resize((size as usize).div_ceil(4), 0);
            continue;
        }
        if status != 0 || buf.is_empty() {
            return None;
        }
        let count = buf[0] as usize;
        macro_rules! rows {
            ($ty:ty) => {{
                if count > (buf.len() - 1) * 4 / size_of::<$ty>() {
                    return None;
                }
                unsafe { std::slice::from_raw_parts(buf[1..].as_ptr().cast::<$ty>(), count) }
            }};
        }
        let port = |x: u32| u16::from_be(x as u16);
        let ip4 = |x: u32| IpAddr::V4(Ipv4Addr::from(x.to_ne_bytes()));
        let ip6 = |x: [u8; 16]| IpAddr::V6(Ipv6Addr::from(x));
        let local = |ip: IpAddr, n: u32| {
            port(n) == p.src.port()
                && (ip == p.src.ip() || (p.protocol == 17 && ip.is_unspecified()))
        };
        let remote = |ip: IpAddr, n: u32| port(n) == p.dst.port() && ip == p.dst.ip();
        return match (p.protocol, p.src.is_ipv4()) {
            (6, true) => rows!(MIB_TCPROW_OWNER_PID)
                .iter()
                .find(|r| {
                    local(ip4(r.dwLocalAddr), r.dwLocalPort)
                        && remote(ip4(r.dwRemoteAddr), r.dwRemotePort)
                })
                .map(|r| r.dwOwningPid),
            (6, false) => rows!(MIB_TCP6ROW_OWNER_PID)
                .iter()
                .find(|r| {
                    local(ip6(r.ucLocalAddr), r.dwLocalPort)
                        && remote(ip6(r.ucRemoteAddr), r.dwRemotePort)
                })
                .map(|r| r.dwOwningPid),
            (_, true) => rows!(MIB_UDPROW_OWNER_PID)
                .iter()
                .find(|r| local(ip4(r.dwLocalAddr), r.dwLocalPort))
                .map(|r| r.dwOwningPid),
            (_, false) => rows!(MIB_UDP6ROW_OWNER_PID)
                .iter()
                .find(|r| local(ip6(r.ucLocalAddr), r.dwLocalPort))
                .map(|r| r.dwOwningPid),
        };
    }
    None
}

fn owner(owners: &Owners, p: Packet) -> Option<u32> {
    let key = (p.protocol, p.src.port());
    if let Some(o) = owners.lock().unwrap().get(&key) {
        if o.at.elapsed() < Duration::from_secs(15)
            && (o.local.is_unspecified() || o.local == p.src.ip())
            && (o.remote == p.dst || (p.protocol == 17 && o.remote.port() == 0))
        {
            return Some(o.pid);
        }
    }
    let pid = pid_from_table(p)?;
    owners.lock().unwrap().insert(
        key,
        Owner {
            local: p.src.ip(),
            remote: p.dst,
            pid,
            at: Instant::now(),
        },
    );
    Some(pid)
}

#[derive(Default)]
struct Processes(HashMap<u32, (u64, AppIdentity)>);
impl Processes {
    fn resolve(&mut self, pid: u32) -> Option<AppIdentity> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let result = unsafe {
            GetProcessTimes(
                h,
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3],
            )
        };
        let created =
            (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
        let identity = if result == 0 {
            None
        } else if let Some((_, app)) = self.0.get(&pid).filter(|e| e.0 == created) {
            Some(app.clone())
        } else {
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            if unsafe { QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) } == 0 {
                None
            } else {
                let app =
                    AppIdentity::new(String::from_utf16_lossy(&path[..len as usize])).with_pid(pid);
                if self.0.len() >= 4096 {
                    self.0.clear();
                }
                self.0.insert(pid, (created, app.clone()));
                Some(app)
            }
        };
        unsafe {
            CloseHandle(h);
        }
        identity
    }
}

type Table = Arc<Mutex<NatTable>>;
#[derive(Clone, Copy)]
struct Ports {
    v4: u16,
    v6: Option<u16>,
}
impl Ports {
    fn for_packet(self, p: Packet) -> Option<u16> {
        if p.src.is_ipv4() {
            Some(self.v4)
        } else {
            self.v6
        }
    }
}

fn excluded(ip: IpAddr) -> bool {
    ip.is_loopback()
        || ip.is_multicast()
        || ip.is_unspecified()
        || match ip {
            IpAddr::V4(a) => a.is_link_local() || a.is_broadcast(),
            IpAddr::V6(a) => a.is_unicast_link_local(),
        }
}
enum Route {
    Pass,
    Reflect,
    Reply(usize),
    Drop,
}
struct Router {
    ctx: Arc<AgentContext>,
    ports: Ports,
    table: Table,
    owners: Arc<Owners>,
    processes: Processes,
    upstreams: std::collections::HashSet<String>,
}
impl Router {
    fn dns(&mut self, p: Packet, buf: &mut [u8], n: usize) -> Route {
        if p.src.ip() == p.dst.ip()
            || p.dst.ip().is_multicast()
            || p.dst.ip().is_unspecified()
            || matches!(p.dst.ip(), IpAddr::V4(v) if v.is_broadcast())
        {
            return Route::Pass;
        }
        let resolver = &self.ctx.resolver;
        if resolver.bypass(p.src) {
            return Route::Pass;
        }
        resolver.observe(p.dst.ip());
        let Some(query) = dns::Query::parse(&buf[p.offset + 8..n]) else {
            return Route::Pass;
        };
        if !query.eligible() {
            return Route::Pass;
        }
        let pid = owner(&self.owners, p);
        if pid == Some(std::process::id()) {
            return Route::Pass;
        }
        let app = pid.and_then(|id| self.processes.resolve(id)).filter(|app| {
            app.path
                .file_name()
                .is_some_and(|name| !name.eq_ignore_ascii_case("svchost.exe"))
        });
        let engine = &self.ctx.engine;
        if self.upstreams.contains(&query.host) || engine.direct_dns(&query.host, app.as_ref()) {
            return Route::Pass;
        }
        let Some(answer) = query.answer(&self.ctx.fake_dns) else {
            return Route::Drop;
        };
        dns::reflect(p, buf, &answer).map_or(Route::Drop, Route::Reply)
    }
    fn route(&mut self, buf: &mut [u8], n: usize) -> Route {
        let b = &mut buf[..n];
        let Some(p) = Packet::parse(b) else {
            return Route::Pass;
        };
        if p.protocol == 17 && p.dst.port() == 53 && self.ctx.settings.transparent_dns_enabled {
            return self.dns(p, buf, n);
        }
        let fake = FakeDns::is_fake(p.dst.ip());
        if !fake && (excluded(p.src.ip()) || excluded(p.dst.ip()) || p.src.ip() == p.dst.ip()) {
            return Route::Pass;
        }
        let listener = self.ports.for_packet(p);
        if p.protocol == 6 {
            let mut table = self.table.lock().unwrap();
            table.expire(Instant::now());
            if listener == Some(p.src.port()) {
                let key = (p.src.ip(), p.dst.ip(), p.dst.port());
                let Some(port) = table.reverse(key) else {
                    return Route::Drop;
                };
                p.reflect_from_relay(b, port);
                return Route::Reflect;
            }
            if let Some(matches) = table.outgoing(p) {
                if !matches {
                    return Route::Drop;
                }
                let Some(port) = listener else {
                    return Route::Drop;
                };
                p.reflect_to_relay(b, port);
                return Route::Reflect;
            }
            if !p.syn {
                return if fake { Route::Drop } else { Route::Pass };
            }
        } else if p.dst.port() != 443 || !self.ctx.settings.block_quic_on_proxy {
            return Route::Pass;
        }
        // 未能定位 TCP 连接时丢弃这次 SYN，等重传时重查，避免重定向中继自身。
        let pid = owner(&self.owners, p);
        if pid == Some(std::process::id()) {
            return Route::Pass;
        }
        if pid.is_none() && p.protocol == 6 {
            return Route::Drop;
        }
        let app = pid.and_then(|id| self.processes.resolve(id));
        let domain = if fake {
            let Some(host) = self.ctx.fake_dns.resolve(p.dst.ip()) else {
                return Route::Drop;
            };
            Some(host)
        } else {
            None
        };
        let context = MatchContext {
            app: app.as_ref(),
            ip: (!fake).then_some(p.dst.ip()),
            host: domain.as_deref(),
            port: p.dst.port(),
        };
        let decision = self.ctx.engine.decide(&context);
        let inspect = !fake
            && (self
                .ctx
                .engine
                .may_match_domain_before(context.app, p.dst.ip(), context.port)
                || (decision.action == Action::Proxy
                    && matches!(context.port, 80 | 443 | 8080 | 8443)));
        if !fake && !inspect && decision.action == Action::Direct {
            return Route::Pass;
        }
        if p.protocol == 17 {
            return Route::Drop;
        }
        if !inspect && decision.action == Action::Block {
            self.ctx
                .tracker
                .begin(
                    domain
                        .as_ref()
                        .map_or_else(|| p.dst.to_string(), |h| format!("{h}:{}", p.dst.port())),
                    app.map(|a| a.path.display().to_string()),
                    Action::Block,
                    None,
                    decision.rule_name,
                )
                .fail("连接被规则阻断");
            return Route::Drop;
        }
        let Some(port) = listener else {
            return Route::Drop;
        };
        let flow = Flow {
            target: p.dst,
            domain,
            app,
            inspect,
        };
        if !self.table.lock().unwrap().insert(p, flow, Instant::now()) {
            return Route::Drop;
        }
        p.reflect_to_relay(b, port);
        Route::Reflect
    }

    fn pump(mut self, s: &Channel) {
        let mut buf = vec![0u8; 65535 + 40];
        let mut addr = WindivertAddress::default();
        while let Some(n) = s.receive(&mut buf, &mut addr) {
            // 过滤器只捕获发往临时监听端口的外部入站包，全部拒绝。
            if addr.flags & OUTBOUND == 0 {
                continue;
            }
            let route = self.route(&mut buf, n);
            let (len, reflect) = match route {
                Route::Drop => continue,
                Route::Pass => (n, false),
                Route::Reflect => (n, true),
                Route::Reply(len) => (len, true),
            };
            if !s.inject(&mut buf[..len], &mut addr, reflect) {
                tracing::debug!("透明代理数据包发送失败");
            }
        }
    }
}

// peek 不消费首包，短时等待跨 TCP 段的 ClientHello，超时后保留原 IP。
async fn hostname(stream: &TcpStream) -> Option<String> {
    timeout(Duration::from_millis(250), async {
        let mut buf = vec![0; 18432];
        loop {
            let n = stream.peek(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            let data = &buf[..n];
            if let Some(host) = sniff_host(data) {
                return Some(host);
            }
            if n == buf.len()
                || (data[0] != 22 && !data[0].is_ascii_uppercase())
                || (data[0] == 22
                    && n >= 5
                    && n >= 5 + usize::from(u16::from_be_bytes([data[3], data[4]])))
                || data.windows(4).any(|w| w == b"\r\n\r\n")
            {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .ok()
    .flatten()
}

async fn forward(mut stream: TcpStream, flow: Flow, ctx: Arc<AgentContext>) {
    let dst = flow.target;
    let fake = flow.domain.is_some();
    let host = if fake {
        flow.domain
    } else if flow.inspect {
        hostname(&stream).await
    } else {
        None
    };
    let decision = ctx.engine.decide(&MatchContext {
        app: flow.app.as_ref(),
        ip: (!fake).then_some(dst.ip()),
        host: host.as_deref(),
        port: dst.port(),
    });
    let Ok(original) = Target::ip(dst.ip(), dst.port()) else {
        return;
    };
    let target = match host.as_deref().map(|h| Target::domain(h, dst.port())) {
        Some(Ok(t)) => t,
        _ if fake => return,
        _ => original.clone(),
    };
    let guard = ctx.tracker.begin(
        target.authority(),
        flow.app.map(|a| a.path.display().to_string()),
        decision.action,
        decision.server.clone(),
        decision.rule_name.clone(),
    );
    // 只有映射还原的域名允许重新解析，嗅探到的 Host 不能改变直连目的地址。
    let result = if fake && decision.action == Action::Direct {
        let host = host.as_deref().unwrap();
        timeout(ctx.settings.connect_timeout, async {
            let ips = ctx.resolver.resolve(host).await;
            let addrs: Vec<_> = ips
                .into_iter()
                .map(|ip| SocketAddr::new(ip, dst.port()))
                .collect();
            if addrs.is_empty() {
                bail!("直连 DNS 解析失败");
            }
            let stream = TcpStream::connect(addrs.as_slice()).await?;
            let _ = stream.set_nodelay(true);
            Ok(stream)
        })
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("直连超时")))
    } else {
        let destination = if decision.action == Action::Proxy {
            &target
        } else {
            &original
        };
        connect::open(&ctx, &decision, destination)
            .await
            .map_err(Into::into)
    };
    let mut upstream = match result {
        Ok(s) => s,
        Err(e) => {
            guard.fail(e.to_string());
            return;
        }
    };
    match relay(&mut stream, &mut upstream, &ctx.cancel, &[], &guard).await {
        Ok(RelayOutcome::Completed { up, down }) => {
            guard.finish(ConnectionState::Closed, up, down, None)
        }
        Ok(RelayOutcome::Cancelled) => guard.finish(ConnectionState::Cancelled, 0, 0, None),
        Err(e) => guard.fail(e.to_string()),
    }
}

async fn accept(
    listener: TcpListener,
    table: Table,
    ctx: Arc<AgentContext>,
    limiter: Arc<Semaphore>,
    tasks: TaskTracker,
) {
    loop {
        let result = tokio::select! {_ = ctx.cancel.cancelled()=>break, res=listener.accept()=>res};
        let Ok((stream, peer)) = result else {
            ctx.cancel.cancel();
            break;
        };
        let Ok(local) = stream.local_addr() else {
            continue;
        };
        let key: Key = (local.ip(), peer.ip(), peer.port());
        let Ok(permit) = limiter.clone().try_acquire_owned() else {
            continue;
        };
        let Some(flow) = table.lock().unwrap().claim(key) else {
            continue;
        };
        let table = table.clone();
        let ctx = ctx.clone();
        tasks.spawn(async move {
            let _permit = permit;
            tokio::select! {_=ctx.cancel.cancelled()=>{},_=forward(stream,flow,ctx.clone())=>{}}
            table.lock().unwrap().finish(key);
        });
    }
}

pub(crate) struct Divert {
    flush_dns: bool,
    channels: Vec<Arc<Channel>>,
    threads: Vec<thread::JoinHandle<()>>,
    listeners: Vec<TcpListener>,
    table: Table,
}
impl Divert {
    pub async fn bind(ctx: Arc<AgentContext>) -> Result<Self> {
        let api = Api::load()?;
        let v4 = TcpListener::bind("0.0.0.0:0")
            .await
            .context("绑定 IPv4 透明代理入口失败")?;
        let v6 = TcpListener::bind("[::]:0").await.ok();
        let ports = Ports {
            v4: v4.local_addr()?.port(),
            v6: v6
                .as_ref()
                .map(|s| s.local_addr().map(|a| a.port()))
                .transpose()?,
        };
        let mut filter = format!("(inbound and tcp and ((ip and tcp.DstPort == {})", ports.v4);
        if let Some(port) = ports.v6 {
            filter.push_str(&format!(" or (ipv6 and tcp.DstPort == {port})"));
        }
        filter.push_str(")) or (outbound and !loopback and (tcp");
        if ctx.settings.block_quic_on_proxy {
            filter.push_str(" or (udp and udp.DstPort == 443)");
        }
        let flush_dns =
            ctx.settings.transparent_proxy_enabled && ctx.settings.transparent_dns_enabled;
        if flush_dns {
            ctx.resolver.seed();
            filter.push_str(" or (udp and udp.DstPort == 53)");
        }
        filter.push_str("))");
        let filter = CString::new(filter)?;
        let socket = api.channel(
            c"event == CONNECT or event == BIND",
            SOCKET,
            SNIFF_RECV_ONLY,
        )?;
        let network = api.channel(&filter, NETWORK, 0)?;
        let table = Arc::new(Mutex::new(NatTable::new(
            ctx.settings
                .max_connections
                .saturating_mul(4)
                .clamp(4096, 65536),
        )));
        let owners = Arc::new(Owners::default());
        let router = Router {
            ctx: ctx.clone(),
            ports,
            table: table.clone(),
            owners: owners.clone(),
            processes: Processes::default(),
            upstreams: dns::upstreams(&ctx.engine),
        };
        let mut divert = Self {
            flush_dns,
            channels: vec![socket.clone(), network.clone()],
            threads: vec![],
            listeners: std::iter::once(v4).chain(v6).collect(),
            table,
        };
        let stop = ctx.cancel.clone();
        divert.threads.push(
            thread::Builder::new()
                .name("socket-events".into())
                .spawn(move || {
                    let _stop = stop.drop_guard();
                    // 任一接收线程意外退出，通知运行层同时关闭另一条通道。
                    watch(&socket, &owners);
                })
                .context("启动进程识别失败")?,
        );
        divert.threads.push(
            thread::Builder::new()
                .name("tcp-routing".into())
                .spawn(move || {
                    let _stop = ctx.cancel.clone().drop_guard();
                    router.pump(&network);
                })
                .context("启动透明代理失败")?,
        );
        Ok(divert)
    }
    pub fn start(&mut self, ctx: Arc<AgentContext>, limiter: Arc<Semaphore>, tasks: &TaskTracker) {
        for listener in self.listeners.drain(..) {
            tasks.spawn(accept(
                listener,
                self.table.clone(),
                ctx.clone(),
                limiter.clone(),
                tasks.clone(),
            ));
        }
    }
}

impl Drop for Divert {
    fn drop(&mut self) {
        for c in &self.channels {
            c.shutdown();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.channels.clear();
        if self.flush_dns {
            // 先关闭 NETWORK，避免系统刷新后再次得到假 IP。
            unsafe {
                let dll = windows_sys::Win32::System::LibraryLoader::LoadLibraryExW(
                    windows_sys::w!("dnsapi.dll"),
                    null_mut(),
                    windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32,
                );
                if !dll.is_null() {
                    let _module = Module(dll as usize);
                    if let Some(proc) =
                        GetProcAddress(dll, c"DnsFlushResolverCache".as_ptr().cast())
                    {
                        let flush: unsafe extern "system" fn() -> i32 = std::mem::transmute(proc);
                        flush();
                    }
                }
            }
        }
    }
}
