//! Hook DNS 拦截：假 IP 池与域名映射（D5 修订）。
//!
//! Hook DLL 把应用的域名解析请求经命名管道交给 agent；agent 从 `198.18.0.0/15`
//! 分配假 IP 并记录 `假 IP -> 域名` 映射。后续 connect 到假 IP 时还原域名，
//! 使域名规则生效、proxy 动作以域名 ATYP 交上游远程解析。
//!
//! 池满时覆盖最旧映射；不做 TTL 失效（应用可能长期持有 addrinfo）。
//! Hook 与透明代理共享映射，透明代理丢弃无映射的假 IP 连接。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::Instant;

/// DNS 请求帧 magic：`S5D1`，变长（8 字节头 + 域名）。
pub const DNS_REQUEST_MAGIC: &[u8; 4] = b"S5D1";
/// DNS 响应帧 magic：`S5A1`，固定 32 字节。
pub const DNS_RESPONSE_MAGIC: &[u8; 4] = b"S5A1";
/// DNS 响应帧长度。
pub const DNS_FRAME_LEN: usize = 32;
/// 域名长度上限（SOCKS5 域名 ATYP 的 255 内取 DNS 主名上限）。
pub const DNS_NAME_MAX: usize = 253;
/// DNS 帧头部长度。
pub const DNS_HEADER_LEN: usize = 8;

pub const DNS_STATUS_OK: u8 = 0;
pub const DNS_STATUS_BAD_REQUEST: u8 = 1;
pub const DNS_STATUS_INTERNAL: u8 = 2;
pub const DNS_STATUS_POOL_EXHAUSTED: u8 = 3;

const FAKE_POOL_BASE: u32 = 0xC612_0000; // 198.18.0.0
const FAKE_POOL_SIZE: u32 = 1 << 17; // /15 = 131072 个地址；0 号保留给网络地址

#[derive(Debug)]
struct Mapping {
    domain: String,
    #[allow(dead_code)]
    allocated_at: Instant,
    last_used: Instant,
}

#[derive(Debug)]
struct Inner {
    next_offset: u32,
    mappings: HashMap<IpAddr, Mapping>,
    domains: HashMap<String, IpAddr>,
}

/// 假 IP 池。线程安全；单个实例随 agent 生命周期存活。
#[derive(Debug)]
pub struct FakeDns {
    inner: Mutex<Inner>,
}

impl FakeDns {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_offset: 1,
                mappings: HashMap::new(),
                domains: HashMap::new(),
            }),
        }
    }

    /// 为域名分配一个假 IP。池循环复用，返回值实际上不会是 None（保留给语义完整性）。
    /// 域名统一规范化：小写、去末尾 `.`（与 decode_dns_request 一致，防调用方绕过）。
    pub fn allocate(&self, domain: &str) -> Option<IpAddr> {
        let mut domain = domain.to_ascii_lowercase();
        if domain.ends_with('.') {
            domain.pop();
        }
        if domain.is_empty() {
            return None;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(&ip) = inner.domains.get(&domain) {
            inner.mappings.get_mut(&ip)?.last_used = Instant::now();
            return Some(ip);
        }
        let offset = inner.next_offset;
        inner.next_offset = if offset + 1 >= FAKE_POOL_SIZE {
            1
        } else {
            offset + 1
        };
        let ip = IpAddr::V4(Ipv4Addr::from(FAKE_POOL_BASE + offset));
        if let Some(old) = inner.mappings.remove(&ip) {
            inner.domains.remove(&old.domain);
        }
        inner.domains.insert(domain.clone(), ip);
        inner.mappings.insert(
            ip,
            Mapping {
                domain,
                allocated_at: Instant::now(),
                last_used: Instant::now(),
            },
        );
        Some(ip)
    }

    /// connect 还原：假 IP 在池内且仍有映射时返回域名，并刷新最近使用。
    pub fn resolve(&self, ip: IpAddr) -> Option<String> {
        if !Self::is_fake(ip) {
            return None;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mapping = inner.mappings.get_mut(&ip)?;
        mapping.last_used = Instant::now();
        Some(mapping.domain.clone())
    }

    /// 是否属于假 IP 段。段内但无映射的目标按未知 IP 处理，不伪造域名。
    pub fn is_fake(ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => {
                let raw = u32::from(v4);
                (FAKE_POOL_BASE..FAKE_POOL_BASE + FAKE_POOL_SIZE).contains(&raw)
            }
            IpAddr::V6(_) => false,
        }
    }

    pub fn mapped_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .mappings
            .len()
    }
}

impl Default for FakeDns {
    fn default() -> Self {
        Self::new()
    }
}

/// 解码 DNS 请求帧（8 字节头 + 域名）。返回规范化的域名：小写、去末尾 `.`。
pub fn decode_dns_request(frame: &[u8]) -> Result<String, &'static str> {
    if frame.len() < DNS_HEADER_LEN {
        return Err("DNS 请求帧头不完整");
    }
    if &frame[0..4] != DNS_REQUEST_MAGIC {
        return Err("DNS 请求 magic 无效");
    }
    if frame[4] != 1 {
        return Err("DNS 请求版本不支持");
    }
    let name_len = frame[5] as usize;
    if name_len == 0 || name_len > DNS_NAME_MAX {
        return Err("DNS 请求域名长度无效");
    }
    if frame[6..8].iter().any(|byte| *byte != 0) {
        return Err("DNS 请求保留字段非 0");
    }
    if frame.len() != DNS_HEADER_LEN + name_len {
        return Err("DNS 请求帧长度与域名长度不符");
    }
    let name = &frame[DNS_HEADER_LEN..];
    if !name.iter().all(u8::is_ascii) {
        return Err("DNS 请求域名包含非 ASCII 字符");
    }
    let mut domain = std::str::from_utf8(name)
        .map_err(|_| "DNS 请求域名不是 UTF-8")?
        .to_ascii_lowercase();
    if domain.ends_with('.') {
        domain.pop();
    }
    if domain.is_empty() {
        return Err("DNS 请求域名为空");
    }
    if domain.split('.').any(|label| label.is_empty()) {
        return Err("DNS 请求域名含空标签");
    }
    Ok(domain)
}

/// 编码 DNS 响应帧：状态 + 假 IPv4。
pub fn encode_dns_response(status: u8, ip: Option<Ipv4Addr>) -> [u8; DNS_FRAME_LEN] {
    let mut frame = [0u8; DNS_FRAME_LEN];
    frame[0..4].copy_from_slice(DNS_RESPONSE_MAGIC);
    frame[4] = 1;
    frame[5] = status;
    if let Some(ip) = ip {
        frame[8..12].copy_from_slice(&ip.octets());
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_distinct_fake_ips_and_restores_domain() {
        let pool = FakeDns::new();
        let first = pool.allocate("Example.COM.").unwrap();
        let second = pool.allocate("other.example").unwrap();
        assert_ne!(first, second);
        assert!(FakeDns::is_fake(first));
        assert!(FakeDns::is_fake(second));
        assert_eq!(pool.resolve(first).unwrap(), "example.com");
        assert_eq!(pool.resolve(second).unwrap(), "other.example");
        assert_eq!(pool.mapped_count(), 2);
    }

    #[test]
    fn non_fake_ips_are_not_resolved() {
        let pool = FakeDns::new();
        assert!(!FakeDns::is_fake("192.0.2.1".parse::<IpAddr>().unwrap()));
        assert!(pool
            .resolve("192.0.2.1".parse::<IpAddr>().unwrap())
            .is_none());
    }

    #[test]
    fn reuses_normalized_names_and_evicts_reverse_entry() {
        let pool = FakeDns::new();
        let ip = pool.allocate("One.Example.").unwrap();
        assert_eq!(pool.allocate("one.example"), Some(ip));
        pool.inner.lock().unwrap().next_offset = 1;
        assert_eq!(pool.allocate("two.example"), Some(ip));
        assert_ne!(pool.allocate("one.example"), Some(ip));
        assert_eq!(pool.resolve(ip).as_deref(), Some("two.example"));
    }
    #[test]
    fn wraps_around_pool_end() {
        let pool = FakeDns::new();
        {
            let mut inner = pool
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.next_offset = FAKE_POOL_SIZE - 1;
        }
        let last = pool.allocate("a.example").unwrap();
        let wrapped = pool.allocate("b.example").unwrap();
        assert_eq!(
            last,
            IpAddr::V4(Ipv4Addr::from(FAKE_POOL_BASE + FAKE_POOL_SIZE - 1))
        );
        assert_eq!(wrapped, IpAddr::V4(Ipv4Addr::from(FAKE_POOL_BASE + 1)));
        assert_eq!(pool.resolve(last).unwrap(), "a.example");
        assert_eq!(pool.resolve(wrapped).unwrap(), "b.example");
    }

    #[test]
    fn decodes_request_with_normalization() {
        let mut frame = vec![b'S', b'5', b'D', b'1', 1, 11, 0, 0];
        frame.extend_from_slice(b"Example.COM");
        assert_eq!(decode_dns_request(&frame).unwrap(), "example.com");

        let mut trailing = vec![b'S', b'5', b'D', b'1', 1, 12, 0, 0];
        trailing.extend_from_slice(b"example.com.");
        assert_eq!(decode_dns_request(&trailing).unwrap(), "example.com");
    }

    #[test]
    fn rejects_bad_dns_requests() {
        assert!(decode_dns_request(b"S5G1\x01\x03\0\0abc").is_err());
        assert!(decode_dns_request(b"S5D1\x02\x03\0\0abc").is_err());
        assert!(decode_dns_request(b"S5D1\x01\x00\0\0").is_err());
        assert!(decode_dns_request(b"S5D1\x01\x04\0\0abc").is_err());
        assert!(decode_dns_request(b"S5D1\x01\x03\x01\0abc").is_err());

        let mut non_ascii = vec![b'S', b'5', b'D', b'1', 1, 3, 0, 0];
        non_ascii.extend_from_slice(&[0xE4, 0xB8, 0xAD]);
        assert!(decode_dns_request(&non_ascii).is_err());

        let mut empty_label = vec![b'S', b'5', b'D', b'1', 1, 3, 0, 0];
        empty_label.extend_from_slice(b"a..b");
        assert!(decode_dns_request(&empty_label).is_err());
    }

    #[test]
    fn encodes_response() {
        let frame = encode_dns_response(DNS_STATUS_OK, Some(Ipv4Addr::from(0xC612_0001)));
        assert_eq!(&frame[0..4], DNS_RESPONSE_MAGIC);
        assert_eq!(frame[5], DNS_STATUS_OK);
        assert_eq!(&frame[8..12], &[198, 18, 0, 1]);

        let failed = encode_dns_response(DNS_STATUS_POOL_EXHAUSTED, None);
        assert_eq!(failed[5], DNS_STATUS_POOL_EXHAUSTED);
        assert!(&failed[8..12].iter().all(|byte| *byte == 0));
    }
}
