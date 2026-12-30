//! 透明代理只应答单问题 IN 查询。保留原始问题大小写，不回显 EDNS 附加记录。
use crate::{fake_dns::FakeDns, nat::Packet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub(crate) fn upstreams(engine: &client_core::Engine) -> std::collections::HashSet<String> {
    let mut hosts = std::collections::HashSet::new();
    let mut add = |name: &str| {
        hosts.insert(name.trim().trim_end_matches('.').to_ascii_lowercase());
    };
    for server in engine.servers() {
        add(&server.host);
        if let Ok(url) = server.account_url() {
            if let Some(host) = url.host_str() {
                add(host);
            }
        }
    }
    hosts
}

fn word(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

// 指针只能指向更早的名称，限制跳数和展开长度，避免畸形压缩链。
fn name(b: &[u8], pos: &mut usize, compressed: bool) -> Option<String> {
    let mut at = *pos;
    let mut limit = at;
    let mut end = None;
    let mut out = String::new();
    for _ in 0..160 {
        let n = usize::from(*b.get(at)?);
        if n == 0 {
            *pos = end.unwrap_or(at + 1);
            return Some(out);
        }
        if compressed && n >= 192 {
            let ptr = usize::from(word(b, at)? & 0x3fff);
            if ptr < 12 || ptr >= limit {
                return None;
            }
            end.get_or_insert(at + 2);
            limit = ptr;
            at = ptr;
            continue;
        }
        if n > 63 {
            return None;
        }
        at += 1;
        let label = b.get(at..at + n)?;
        if !label
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return None;
        }
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(std::str::from_utf8(label).ok()?);
        if out.len() > 253 {
            return None;
        }
        at += n;
    }
    None
}

pub(crate) struct Query<'a> {
    pub host: String,
    pub kind: u16,
    id: u16,
    rd: bool,
    question: &'a [u8],
}
impl<'a> Query<'a> {
    pub fn parse(b: &'a [u8]) -> Option<Self> {
        let flags = word(b, 2)?;
        if flags & 0xfa00 != 0 || word(b, 4)? != 1 || word(b, 6)? != 0 || word(b, 8)? != 0 {
            return None;
        }
        let mut at = 12;
        let host = name(b, &mut at, false)?.to_ascii_lowercase();
        if host.is_empty() || word(b, at + 2)? != 1 {
            return None;
        }
        // 先验证附加记录的边界，避免为截断的 EDNS 查询合成成功应答。
        let mut end = at + 4;
        for _ in 0..word(b, 10)? {
            name(b, &mut end, true)?;
            end += 10 + usize::from(word(b, end + 8)?);
            if end > b.len() {
                return None;
            }
        }
        if end != b.len() {
            return None;
        }
        Some(Self {
            host,
            kind: word(b, at)?,
            id: word(b, 0)?,
            rd: flags & 256 != 0,
            question: &b[12..at + 4],
        })
    }
    pub fn eligible(&self) -> bool {
        matches!(self.kind, 1 | 28 | 64 | 65)
            && self.host.contains('.')
            && ![".local", ".lan", ".arpa", ".internal", ".localhost"]
                .iter()
                .any(|s| self.host.ends_with(s))
    }
    pub fn answer(&self, pool: &FakeDns) -> Option<Vec<u8>> {
        if !self.eligible() {
            return None;
        }
        let mut b = Vec::new();
        for v in [
            self.id,
            0x8080 | (u16::from(self.rd) << 8),
            1,
            u16::from(self.kind == 1),
            0,
            0,
        ] {
            b.extend(v.to_be_bytes());
        }
        b.extend(self.question);
        if self.kind == 1 {
            let IpAddr::V4(ip) = pool.allocate(&self.host)? else {
                return None;
            };
            b.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4]);
            b.extend(ip.octets());
        }
        Some(b)
    }
}

// b 为接收缓冲区，可能需在原查询末尾增加一条 A 记录。校验和由 WinDivert 重算。
pub(crate) fn reflect(p: Packet, b: &mut [u8], answer: &[u8]) -> Option<usize> {
    let udp = p.offset;
    let len = udp + 8 + answer.len();
    let packet = b.get_mut(..len)?;
    let udp_len = u16::try_from(len - udp).ok()?;
    if p.src.is_ipv4() {
        packet[2..4].copy_from_slice(&u16::try_from(len).ok()?.to_be_bytes());
    } else {
        packet[4..6].copy_from_slice(&u16::try_from(len - 40).ok()?.to_be_bytes());
    }
    p.reflect_from_relay(packet, p.dst.port());
    packet[udp + 2..udp + 4].copy_from_slice(&p.src.port().to_be_bytes());
    packet[udp + 4..udp + 6].copy_from_slice(&udp_len.to_be_bytes());
    packet[udp + 6..udp + 8].fill(0);
    packet[udp + 8..].copy_from_slice(answer);
    Some(len)
}

pub(crate) fn request(host: &str, kind: u16, id: u16) -> Option<Vec<u8>> {
    if host.len() > 253 {
        return None;
    }
    let mut b = Vec::new();
    for v in [id, 256, 1, 0, 0, 0] {
        b.extend(v.to_be_bytes());
    }
    for label in host.split('.') {
        if !(1..=63).contains(&label.len()) {
            return None;
        }
        b.push(label.len() as u8);
        b.extend(label.as_bytes());
    }
    b.push(0);
    b.extend(kind.to_be_bytes());
    b.extend([0, 1]);
    Some(b)
}

pub(crate) fn addresses(b: &[u8], host: &str, kind: u16, id: u16) -> Option<Vec<IpAddr>> {
    if word(b, 0)? != id || word(b, 2)? & 0xfa0f != 0x8000 || word(b, 4)? != 1 {
        return None;
    }
    let mut at = 12;
    if !name(b, &mut at, true)?.eq_ignore_ascii_case(host)
        || word(b, at)? != kind
        || word(b, at + 2)? != 1
    {
        return None;
    }
    at += 4;
    let mut result = Vec::new();
    let mut owner = host.to_owned();
    for _ in 0..word(b, 6)? {
        let rr = name(b, &mut at, true)?;
        let ty = word(b, at)?;
        let class = word(b, at + 2)?;
        let len = usize::from(word(b, at + 8)?);
        at += 10;
        let data = b.get(at..at + len)?;
        if class == 1 && rr.eq_ignore_ascii_case(&owner) {
            if ty == 5 {
                let mut alias = at;
                owner = name(b, &mut alias, true)?;
                if alias != at + len {
                    return None;
                }
            } else if ty == kind {
                let ip = match ty {
                    1 => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?)),
                    28 => IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?)),
                    _ => return None,
                };
                if !FakeDns::is_fake(ip) {
                    result.push(ip);
                }
            }
        }
        at += len;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reflect_clears_query_checksum() {
        let mut packet = [0u8; 40];
        packet[0] = 0x45;
        packet[3] = 40;
        packet[9] = 17;
        packet[23] = 53;
        packet[25] = 20;
        packet[26..28].copy_from_slice(&[0xab, 0xcd]);
        let p = Packet::parse(&packet).unwrap();
        reflect(p, &mut packet, &[0; 12]).unwrap();
        assert_eq!(&packet[26..28], &[0, 0]);
    }

    #[test]
    fn excludes_proxy_and_api_hosts() {
        let config = client_core::ClientConfig::parse_str(
            r#"
default_action="direct"
[[servers]]
name="node"
host="Gateway.Example."
api_url="https://API.Example:443/status"
port=1080
username="alice"
"#,
        )
        .unwrap();
        let names = upstreams(&client_core::Engine::compile(&config).unwrap());
        assert!(names.contains("gateway.example") && names.contains("api.example"));
    }

    #[test]
    fn fake_answer_and_nodata() {
        let pool = FakeDns::new();
        for kind in [28, 64, 65, 1] {
            let raw = request("Foo.Example", kind, 42).unwrap();
            let q = Query::parse(&raw).unwrap();
            assert_eq!(q.host, "foo.example");
            let b = q.answer(&pool).unwrap();
            assert_eq!(word(&b, 0), Some(42));
            assert_eq!(word(&b, 2), Some(0x8180));
            assert_eq!(&b[12..raw.len()], &raw[12..]);
            assert_eq!(word(&b, 6), Some(u16::from(kind == 1)));
            if kind == 1 {
                assert_eq!(&b[raw.len() + 6..], &[0, 0, 0, 1, 0, 4, 198, 18, 0, 1]);
                assert!(addresses(&b, &q.host, kind, 42).unwrap().is_empty());
            } else {
                assert_eq!(b.len(), raw.len());
                assert_eq!(pool.mapped_count(), 0);
            }
        }
    }
    #[test]
    fn rejects_invalid_and_excludes_local() {
        let mut raw = request("host.example", 1, 9).unwrap();
        for n in 0..raw.len() {
            assert!(Query::parse(&raw[..n]).is_none());
        }
        for (at, val) in [
            (2, 128),
            (2, 8),
            (5, 2),
            (12, 64),
            (12, 192),
            (raw.len() - 1, 3),
        ] {
            let mut bad = raw.clone();
            bad[at] = val;
            assert!(Query::parse(&bad).is_none());
        }
        raw[2] = 0;
        assert_eq!(
            word(
                &Query::parse(&raw).unwrap().answer(&FakeDns::new()).unwrap(),
                2
            ),
            Some(0x8080)
        );
        for host in [
            "localhost",
            "printer",
            "a.local",
            "x.lan",
            "home.arpa",
            "a.internal",
        ] {
            assert!(!Query::parse(&request(host, 1, 1).unwrap())
                .unwrap()
                .eligible());
        }
        for k in [6, 12, 15, 16, 33] {
            assert!(!Query::parse(&request("a.example", k, 1).unwrap())
                .unwrap()
                .eligible());
        }
    }
    #[test]
    fn edns_is_validated_but_not_echoed() {
        let mut b = request("foo.example", 28, 5).unwrap();
        let question_end = b.len();
        b[11] = 1;
        b.extend([0, 0, 41, 4, 208, 0, 0, 0, 0, 0, 0]);
        let answer = Query::parse(&b).unwrap().answer(&FakeDns::new()).unwrap();
        assert_eq!(answer.len(), question_end);
        assert_eq!(word(&answer, 10), Some(0));
        b.pop();
        assert!(Query::parse(&b).is_none());
    }
    #[test]
    fn compressed_alias_and_truncation() {
        for ip in [
            "192.0.2.5".parse::<IpAddr>().unwrap(),
            "2001:db8::1".parse().unwrap(),
        ] {
            let (kind, data) = match ip {
                IpAddr::V4(v) => (1, v.octets().to_vec()),
                IpAddr::V6(v) => (28, v.octets().to_vec()),
            };
            let mut b = request("a.example", kind, 7).unwrap();
            b[2] = 129;
            b[7] = 2;
            let at = b.len();
            b.extend([192, 12, 0, 5, 0, 1, 0, 0, 0, 1, 0, 4, 1, b'b', 192, 14]);
            b.extend([
                192,
                (at + 12) as u8,
                0,
                kind as u8,
                0,
                1,
                0,
                0,
                0,
                1,
                0,
                data.len() as u8,
            ]);
            b.extend(data);
            assert_eq!(addresses(&b, "a.example", kind, 7), Some(vec![ip]));
            for n in 0..b.len() {
                assert!(addresses(&b[..n], "a.example", kind, 7).is_none());
            }
            b[at + 1] = at as u8;
            assert!(addresses(&b, "a.example", kind, 7).is_none());
        }
    }
}
