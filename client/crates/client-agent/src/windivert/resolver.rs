use crate::{dns, fake_dns::FakeDns};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::Duration,
};
use tokio::{net::UdpSocket, time::timeout};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetNetworkParams, FIXED_INFO_W2KSP1};

#[derive(Default)]
struct BypassPorts(Mutex<HashSet<(bool, u16)>>);

// 异步查询被取消或超时也必须注销端口。IPv4 和 IPv6 可同时使用相同端口号。
struct Registration<'a> {
    ports: &'a BypassPorts,
    key: (bool, u16),
}
impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.ports.0.lock().unwrap().remove(&self.key);
    }
}

#[derive(Default)]
pub(crate) struct Resolver {
    ports: BypassPorts,
    servers: Mutex<Vec<IpAddr>>,
}

impl Resolver {
    pub(super) fn bypass(&self, addr: SocketAddr) -> bool {
        self.ports
            .0
            .lock()
            .unwrap()
            .contains(&(addr.is_ipv4(), addr.port()))
    }
    pub(super) fn observe(&self, ip: IpAddr) {
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || FakeDns::is_fake(ip) {
            return;
        }
        let mut servers = self.servers.lock().unwrap();
        servers.retain(|s| *s != ip);
        servers.insert(0, ip);
        servers.truncate(8);
    }
    // GetNetworkParams 返回调用方缓冲区内的链表。使用与 FIXED_INFO 对齐的存储。
    pub(super) fn seed(&self) {
        let mut len = 0;
        unsafe { GetNetworkParams(std::ptr::null_mut(), &mut len) };
        if !(size_of::<FIXED_INFO_W2KSP1>()..=1024 * 1024).contains(&(len as usize)) {
            return;
        }
        let mut storage = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        let info = storage.as_mut_ptr().cast::<FIXED_INFO_W2KSP1>();
        if unsafe { GetNetworkParams(info, &mut len) } != 0 {
            return;
        }
        let mut list = Vec::new();
        let mut row = Some(unsafe { &(*info).DnsServerList });
        while let Some(r) = row {
            let raw = r.IpAddress.String.map(|c| c as u8);
            if let Ok(s) = std::ffi::CStr::from_bytes_until_nul(&raw) {
                if let Ok(ip) = s.to_string_lossy().parse() {
                    list.push(ip);
                }
            }
            row = unsafe { r.Next.as_ref() };
        }
        for ip in list.into_iter().rev() {
            self.observe(ip);
        }
    }
    async fn query(&self, server: IpAddr, host: &str, kind: u16) -> Option<Vec<IpAddr>> {
        let bind = if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(bind).await.ok()?;
        let key = (server.is_ipv4(), socket.local_addr().ok()?.port());
        self.ports.0.lock().unwrap().insert(key);
        let _registration = Registration {
            ports: &self.ports,
            key,
        };
        socket.connect(SocketAddr::new(server, 53)).await.ok()?;
        let id = std::hash::BuildHasher::hash_one(
            &std::collections::hash_map::RandomState::new(),
            (key, host, kind),
        ) as u16;
        socket.send(&dns::request(host, kind, id)?).await.ok()?;
        let mut b = [0; 4096];
        let n = socket.recv(&mut b).await.ok()?;
        dns::addresses(&b[..n], host, kind, id)
    }
    pub(super) async fn resolve(&self, host: &str) -> Vec<IpAddr> {
        let servers = self.servers.lock().unwrap().clone();
        for server in servers {
            let lookup =
                |kind| timeout(Duration::from_millis(1200), self.query(server, host, kind));
            let (a, aaaa) = tokio::join!(lookup(1), lookup(28));
            let ips: Vec<_> = [a, aaaa]
                .into_iter()
                .filter_map(|r| r.ok().flatten())
                .flatten()
                .collect();
            if !ips.is_empty() {
                return ips;
            }
        }
        vec![]
    }
}
