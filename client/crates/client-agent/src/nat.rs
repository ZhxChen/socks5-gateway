use client_core::AppIdentity;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Packet {
    pub src: SocketAddr,
    pub dst: SocketAddr,
    pub protocol: u8,
    pub syn: bool,
    pub sequence: u32,
    pub(crate) offset: usize,
}

fn word(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

impl Packet {
    pub fn parse(b: &[u8]) -> Option<Self> {
        let (src, dst, protocol, offset) = match b.first()? >> 4 {
            4 => {
                let header = usize::from(b[0] & 15) * 4;
                if header < 20 || usize::from(word(b, 2)?) != b.len() || word(b, 6)? & 0x3fff != 0 {
                    return None;
                }
                let ip = |i| -> Option<IpAddr> {
                    Some(<[u8; 4]>::try_from(b.get(i..i + 4)?).ok()?.into())
                };
                (ip(12)?, ip(16)?, b[9], header)
            }
            6 => {
                if usize::from(word(b, 4)?) + 40 != b.len() {
                    return None;
                }
                let ip = |i| -> Option<IpAddr> {
                    Some(Ipv6Addr::from(<[u8; 16]>::try_from(b.get(i..i + 16)?).ok()?).into())
                };
                let mut at = 40;
                let mut next = b[6];
                for _ in 0..8 {
                    if !matches!(next, 0 | 43 | 60) {
                        break;
                    }
                    next = *b.get(at)?;
                    at += (usize::from(*b.get(at + 1)?) + 1) * 8;
                }
                (ip(8)?, ip(24)?, next, at)
            }
            _ => return None,
        };
        let h = b.get(offset..)?;
        let (syn, sequence) = match protocol {
            6 if h.len() >= 20 && (20..=h.len()).contains(&(usize::from(h[12] >> 4) * 4)) => (
                h[13] & 0x17 == 2,
                u32::from_be_bytes(h[4..8].try_into().ok()?),
            ),
            17 if h.len() >= 8 && usize::from(word(h, 4)?) == h.len() => (false, 0),
            _ => return None,
        };
        let src = SocketAddr::new(src, word(h, 0)?);
        let dst = SocketAddr::new(dst, word(h, 2)?);
        Some(Self {
            src,
            dst,
            protocol,
            syn,
            sequence,
            offset,
        })
    }

    fn reflect(self, b: &mut [u8], field: usize, port: u16) {
        let (start, width) = if self.src.is_ipv4() { (12, 4) } else { (8, 16) };
        let (l, r) = b[start..start + 2 * width].split_at_mut(width);
        l.swap_with_slice(r);
        b[self.offset + field..self.offset + field + 2].copy_from_slice(&port.to_be_bytes());
    }
    pub fn reflect_to_relay(self, b: &mut [u8], relay: u16) {
        self.reflect(b, 2, relay)
    }
    pub fn reflect_from_relay(self, b: &mut [u8], port: u16) {
        self.reflect(b, 0, port)
    }
    pub fn key(self) -> Key {
        (self.src.ip(), self.dst.ip(), self.src.port())
    }
}

// 合成入站连接的本机地址、对端地址、客户端端口。原始目标端口在表项内另行核对。
pub(crate) type Key = (IpAddr, IpAddr, u16);
#[derive(Clone)]
pub(crate) struct Flow {
    pub target: SocketAddr,
    pub app: Option<AppIdentity>,
    pub inspect: bool,
    pub domain: Option<String>,
}

struct Entry {
    flow: Flow,
    sequence: u32,
    claimed: bool,
    expires: Option<Instant>,
}
pub(crate) struct NatTable {
    rows: HashMap<Key, Entry>,
    capacity: usize,
    sweep: Instant,
}
impl NatTable {
    pub fn new(capacity: usize) -> Self {
        Self {
            rows: HashMap::new(),
            capacity,
            sweep: Instant::now(),
        }
    }
    pub fn expire(&mut self, now: Instant) {
        if now >= self.sweep {
            self.rows.retain(|_, e| e.expires.is_none_or(|t| t > now));
            self.sweep = now + Duration::from_secs(1);
        }
    }
    pub fn insert(&mut self, p: Packet, flow: Flow, now: Instant) -> bool {
        self.expire(now);
        if !p.syn || self.rows.len() >= self.capacity || self.rows.contains_key(&p.key()) {
            return false;
        }
        self.rows.insert(
            p.key(),
            Entry {
                flow,
                sequence: p.sequence,
                claimed: false,
                expires: Some(now + Duration::from_secs(30)),
            },
        );
        true
    }
    // 反射后的四元组可能冲突，不能把新连接的数据交给旧连接。
    pub fn outgoing(&self, p: Packet) -> Option<bool> {
        let e = self.rows.get(&p.key())?;
        Some(e.flow.target == p.dst && (!p.syn || e.sequence == p.sequence))
    }
    pub fn reverse(&self, key: Key) -> Option<u16> {
        Some(self.rows.get(&key)?.flow.target.port())
    }
    pub fn claim(&mut self, key: Key) -> Option<Flow> {
        let e = self.rows.get_mut(&key)?;
        if e.claimed || e.expires.is_some_and(|t| t <= Instant::now()) {
            return None;
        }
        e.claimed = true;
        e.expires = None;
        Some(e.flow.clone())
    }
    pub fn finish(&mut self, key: Key) {
        if let Some(e) = self.rows.get_mut(&key) {
            // 为最后的 FIN / ACK 和重传保留映射。
            e.expires = Some(Instant::now() + Duration::from_secs(30));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(v6: bool, udp: bool) -> Vec<u8> {
        let n = if v6 { 40 } else { 20 };
        let mut b = vec![0; n + if udp { 8 } else { 20 }];
        let size = b.len() as u16;
        if v6 {
            b[0] = 0x60;
            b[4..6].copy_from_slice(&(size - 40).to_be_bytes());
            b[23] = 1;
            b[39] = 2;
        } else {
            b[0] = 0x45;
            b[2..4].copy_from_slice(&size.to_be_bytes());
            b[15] = 1;
            b[19] = 2;
        }
        b[if v6 { 6 } else { 9 }] = if udp { 17 } else { 6 };
        b[n..n + 4].copy_from_slice(&[0x13, 0x88, 1, 187]);
        if udp {
            b[n + 5] = 8;
        } else {
            b[n + 12] = 0x50;
            b[n + 13] = 2;
        }
        b
    }
    #[test]
    fn reflect_both_families_and_parse_udp() {
        for v6 in [false, true] {
            let mut b = sample(v6, false);
            let p = Packet::parse(&b).unwrap();
            assert!(p.syn && p.protocol == 6);
            p.reflect_to_relay(&mut b, 18080);
            let mapped = Packet::parse(&b).unwrap();
            assert_eq!(mapped.src, SocketAddr::new(p.dst.ip(), 5000));
            assert_eq!(mapped.dst, SocketAddr::new(p.src.ip(), 18080));
            let mut response = sample(v6, false);
            let offset = p.offset;
            response[offset..offset + 2].copy_from_slice(&18080u16.to_be_bytes());
            response[offset + 2..offset + 4].copy_from_slice(&5000u16.to_be_bytes());
            let r = Packet::parse(&response).unwrap();
            r.reflect_from_relay(&mut response, 443);
            let restored = Packet::parse(&response).unwrap();
            assert_eq!(restored.src, p.dst);
            assert_eq!(restored.dst, p.src);
            let udp = sample(v6, true);
            let u = Packet::parse(&udp).unwrap();
            assert_eq!((u.protocol, u.dst.port()), (17, 443));
            for n in 0..udp.len() {
                assert!(Packet::parse(&udp[..n]).is_none());
            }
        }
    }
    #[test]
    fn dns_reply_swaps_endpoints_and_updates_lengths() {
        for v6 in [false, true] {
            let mut b = sample(v6, true);
            let p = Packet::parse(&b).unwrap();
            b.resize(512, 0);
            let n = crate::dns::reflect(p, &mut b, &[42; 57]).unwrap();
            let reply = Packet::parse(&b[..n]).unwrap();
            assert_eq!((reply.src, reply.dst), (p.dst, p.src));
            assert_eq!(&b[reply.offset + 8..n], &[42; 57]);
            assert!(crate::dns::reflect(p, &mut b[..n - 1], &[42; 57]).is_none());
        }
    }
    #[test]
    fn rejects_fragments_and_short_headers() {
        let mut b = sample(false, false);
        b[6] = 32;
        assert!(Packet::parse(&b).is_none());
        b[6] = 0;
        b[32] = 0x40;
        assert!(Packet::parse(&b).is_none());
        let mut b = sample(true, false);
        b[6] = 44;
        assert!(Packet::parse(&b).is_none());
        b[6] = 60;
        b.splice(40..40, [6, 0, 0, 0, 0, 0, 0, 0]);
        b[5] = 28;
        assert!(Packet::parse(&b).unwrap().syn);
    }
    #[test]
    fn unclaimed_mapping_expires_and_cannot_authorize_another_peer() {
        let mut table = NatTable::new(1);
        let now = Instant::now();
        let p = Packet::parse(&sample(true, false)).unwrap();
        let flow = Flow {
            target: p.dst,
            app: None,
            domain: Some("test.example".into()),
            inspect: false,
        };
        assert!(table.insert(p, flow.clone(), now));
        let (local, remote, port) = p.key();
        let other = "2001:db8::7".parse().unwrap();
        assert!(table.claim((local, other, port)).is_none());
        assert!(table.claim((other, remote, port)).is_none());
        table.expire(now + Duration::from_secs(31));
        assert!(table.claim(p.key()).is_none());
        assert!(table.insert(p, flow, now + Duration::from_secs(32)));
        assert!(table.claim(p.key()).is_some());
    }
    #[test]
    fn bounded_claim_and_reuse() {
        let now = Instant::now();
        let mut table = NatTable::new(1);
        let p = Packet::parse(&sample(false, false)).unwrap();
        let flow = Flow {
            target: p.dst,
            app: None,
            domain: Some("test.example".into()),
            inspect: true,
        };
        assert!(table.insert(p, flow.clone(), now));
        assert_eq!(table.outgoing(p), Some(true));
        assert_eq!(table.reverse(p.key()), Some(443));
        let mut conflict = p;
        conflict.dst.set_port(80);
        assert_eq!(table.outgoing(conflict), Some(false));
        conflict = p;
        conflict.sequence += 1;
        assert_eq!(table.outgoing(conflict), Some(false));
        conflict.src.set_port(5001);
        assert_eq!(table.outgoing(conflict), None);
        assert!(!table.insert(conflict, flow.clone(), now));
        assert!(table.claim(conflict.key()).is_none());
        let entry = table.claim(p.key()).unwrap();
        assert!(entry.app.is_none() && entry.inspect);
        assert_eq!(entry.domain.as_deref(), Some("test.example"));
        assert!(table.claim(p.key()).is_none());
        table.expire(now + Duration::from_secs(100));
        assert_eq!(table.reverse(p.key()), Some(443));
        table.finish(p.key());
        table.expire(now + Duration::from_secs(200));
        assert!(table.insert(p, flow, now));
        table.expire(now + Duration::from_secs(300));
        assert_eq!(table.reverse(p.key()), None);
    }
}
