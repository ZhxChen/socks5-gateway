//! 只检查首个完整的 TLS ClientHello 或 HTTP 请求头，不解密、不保存报文。
pub(crate) fn sniff_host(buf: &[u8]) -> Option<String> {
    if buf.first() == Some(&22) {
        tls(buf)
    } else {
        http(buf)
    }
}

fn domain(bytes: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(bytes).ok()?;
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.len() > 253
        || !name.bytes().any(|c| c.is_ascii_alphabetic())
        || name.split('.').any(|s| {
            s.is_empty()
                || s.len() > 63
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

fn http(buf: &[u8]) -> Option<String> {
    let end = buf.windows(4).position(|v| v == b"\r\n\r\n")?;
    let mut lines = std::str::from_utf8(&buf[..end]).ok()?.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let method = parts.next()?;
    if method.is_empty()
        || !method.bytes().all(|c| c.is_ascii_uppercase())
        || parts.next()?.is_empty()
        || !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1")
        || parts.next().is_some()
    {
        return None;
    }
    let mut found = None;
    for line in lines {
        let (key, value) = line.split_once(':')?;
        if key.is_empty() || key.bytes().any(|b| b <= 32) {
            return None;
        }
        if key.eq_ignore_ascii_case("host") {
            if found.is_some() {
                return None;
            }
            let mut host = value.trim_matches([' ', '\t']);
            if let Some((h, p)) = host.split_once(':') {
                if !p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u16>().ok()? == 0 {
                    return None;
                }
                host = h;
            }
            found = Some(domain(host.as_bytes())?);
        }
    }
    found
}

fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, rest) = bytes.split_at_checked(len)?;
    *bytes = rest;
    Some(head)
}
fn vector<'a>(bytes: &mut &'a [u8], width: usize) -> Option<&'a [u8]> {
    let n = take(bytes, width)?
        .iter()
        .fold(0usize, |n, b| n * 256 + usize::from(*b));
    take(bytes, n)
}
fn tls(mut data: &[u8]) -> Option<String> {
    if !matches!(take(&mut data, 3)?, [22, 3, 1..=3]) {
        return None;
    }
    let mut record = vector(&mut data, 2)?;
    if take(&mut record, 1)? != [1] {
        return None;
    }
    let mut hello = vector(&mut record, 3)?;
    if !matches!(take(&mut hello, 2)?, [3, 1..=3]) {
        return None;
    }
    take(&mut hello, 32)?;
    if vector(&mut hello, 1)?.len() > 32 {
        return None;
    }
    let suites = vector(&mut hello, 2)?;
    if suites.is_empty() || suites.len() % 2 != 0 || vector(&mut hello, 1)?.is_empty() {
        return None;
    }
    let mut extensions = vector(&mut hello, 2)?;
    if !hello.is_empty() {
        return None;
    }
    let mut found = None;
    while !extensions.is_empty() {
        let kind = take(&mut extensions, 2)?;
        let mut body = vector(&mut extensions, 2)?;
        if kind == [0, 0] {
            if found.is_some() {
                return None;
            }
            let mut names = vector(&mut body, 2)?;
            if !body.is_empty() || take(&mut names, 1)? != [0] {
                return None;
            }
            found = Some(domain(vector(&mut names, 2)?)?);
            if !names.is_empty() {
                return None;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_host_is_unique_and_bounded() {
        let request = b"GET / HTTP/1.1\r\nHoST: Example.Org:8080\r\n\r\n";
        assert_eq!(sniff_host(request).as_deref(), Some("example.org"));
        for n in 0..request.len() {
            assert!(sniff_host(&request[..n]).is_none());
        }
        for h in [
            "127.0.0.1",
            "[::1]:80",
            "bad..org",
            "-bad.com",
            "bad name",
            "x.org:65536",
            "x.org\r\nHost: y.org",
            "a@b.org",
        ] {
            assert!(
                sniff_host(format!("GET / HTTP/1.0\r\nHost: {h}\r\n\r\n").as_bytes()).is_none()
            );
        }
    }
    #[test]
    fn malformed_requests_do_not_supply_a_destination() {
        for req in [
            " / HTTP/1.1\r\nHost: x.org\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: x.org:+80\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: x.org:0\r\n\r\n",
            "GET / HTTP/2.0\r\nHost: x.org\r\n\r\n",
            "GET / HTTP/1.1\r\nOther: header\r\n\r\nHost: x.org\r\n\r\n",
        ] {
            assert_eq!(sniff_host(req.as_bytes()), None);
        }
    }
    #[test]
    fn tls_server_name_and_truncation() {
        let mut msg = vec![22, 3, 1, 0, 67, 1, 0, 0, 63, 3, 3];
        msg.extend([0; 32]);
        msg.extend([0, 0, 2, 0x13, 1, 1, 0, 0, 20, 0, 0, 0, 16, 0, 14, 0, 0, 11]);
        msg.extend(b"Example.org");
        assert_eq!(sniff_host(&msg).as_deref(), Some("example.org"));
        for n in 0..msg.len() {
            assert!(sniff_host(&msg[..n]).is_none());
        }
        for i in 0..msg.len() {
            let mut bad = msg.clone();
            bad[i] = 255;
            let _ = sniff_host(&bad);
        }
        msg[60] = 0xff;
        assert!(sniff_host(&msg).is_none());
    }
}
