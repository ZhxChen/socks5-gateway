use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use client_core::{Target, TargetError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const VERSION: u8 = 0x05;
pub const AUTH_VERSION: u8 = 0x01;

pub const METHOD_NO_AUTH: u8 = 0x00;
pub const METHOD_USERNAME_PASSWORD: u8 = 0x02;
pub const METHOD_NO_ACCEPTABLE: u8 = 0xFF;

pub const CMD_CONNECT: u8 = 0x01;

pub const ATYP_IPV4: u8 = 0x01;
pub const ATYP_DOMAIN: u8 = 0x03;
pub const ATYP_IPV6: u8 = 0x04;

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("读取 SOCKS5 数据失败: {0}")]
    Io(#[from] io::Error),
    #[error("不支持的 SOCKS5 版本: {0}")]
    Version(u8),
    #[error("不支持的地址类型: {0}")]
    AddressType(u8),
    #[error("域名长度无效: {0}")]
    DomainLength(usize),
    #[error("域名不是有效 UTF-8")]
    DomainUtf8,
    #[error("目标地址无效: {0}")]
    Target(#[from] TargetError),
}

/// SOCKS5 应答码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocksReply {
    Succeeded,
    GeneralFailure,
    ConnectionNotAllowed,
    NetworkUnreachable,
    HostUnreachable,
    ConnectionRefused,
    TtlExpired,
    CommandNotSupported,
    AddressTypeNotSupported,
    Unknown(u8),
}

impl SocksReply {
    pub fn from_code(code: u8) -> Self {
        match code {
            0x00 => Self::Succeeded,
            0x01 => Self::GeneralFailure,
            0x02 => Self::ConnectionNotAllowed,
            0x03 => Self::NetworkUnreachable,
            0x04 => Self::HostUnreachable,
            0x05 => Self::ConnectionRefused,
            0x06 => Self::TtlExpired,
            0x07 => Self::CommandNotSupported,
            0x08 => Self::AddressTypeNotSupported,
            other => Self::Unknown(other),
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Succeeded => 0x00,
            Self::GeneralFailure => 0x01,
            Self::ConnectionNotAllowed => 0x02,
            Self::NetworkUnreachable => 0x03,
            Self::HostUnreachable => 0x04,
            Self::ConnectionRefused => 0x05,
            Self::TtlExpired => 0x06,
            Self::CommandNotSupported => 0x07,
            Self::AddressTypeNotSupported => 0x08,
            Self::Unknown(code) => code,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Succeeded => "成功",
            Self::GeneralFailure => "代理服务器一般性失败",
            Self::ConnectionNotAllowed => "连接不被允许",
            Self::NetworkUnreachable => "网络不可达",
            Self::HostUnreachable => "主机不可达",
            Self::ConnectionRefused => "连接被拒绝",
            Self::TtlExpired => "TTL 过期",
            Self::CommandNotSupported => "命令不支持",
            Self::AddressTypeNotSupported => "地址类型不支持",
            Self::Unknown(_) => "未知应答码",
        }
    }
}

impl std::fmt::Display for SocksReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(code) => write!(f, "{}（0x{code:02x}）", self.message()),
            _ => f.write_str(self.message()),
        }
    }
}

/// 从本地请求或上游应答中读取 ATYP 之后的地址和端口。
pub async fn read_target<R>(reader: &mut R, atyp: u8) -> Result<Target, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    match atyp {
        ATYP_IPV4 => {
            let mut bytes = [0u8; 4];
            reader.read_exact(&mut bytes).await?;
            let port = read_port(reader).await?;
            Ok(Target::ip(Ipv4Addr::from(bytes).into(), port)?)
        }
        ATYP_IPV6 => {
            let mut bytes = [0u8; 16];
            reader.read_exact(&mut bytes).await?;
            let port = read_port(reader).await?;
            Ok(Target::ip(Ipv6Addr::from(bytes).into(), port)?)
        }
        ATYP_DOMAIN => {
            let len = reader.read_u8().await? as usize;
            if len == 0 {
                return Err(ProtocolError::DomainLength(0));
            }
            let mut bytes = vec![0u8; len];
            reader.read_exact(&mut bytes).await?;
            let host = String::from_utf8(bytes).map_err(|_| ProtocolError::DomainUtf8)?;
            let port = read_port(reader).await?;
            Ok(Target::domain(host, port)?)
        }
        other => Err(ProtocolError::AddressType(other)),
    }
}

/// 编码 ATYP + 地址 + 端口，用于上游 CONNECT 请求。
pub fn encode_target(target: &Target) -> Result<Vec<u8>, ProtocolError> {
    let mut out = Vec::with_capacity(1 + 1 + 16 + 2);
    match &target.host {
        client_core::TargetHost::Domain(host) => {
            let bytes = host.as_bytes();
            if bytes.is_empty() || bytes.len() > 255 {
                return Err(ProtocolError::DomainLength(bytes.len()));
            }
            out.push(ATYP_DOMAIN);
            out.push(bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
        client_core::TargetHost::Ip(std::net::IpAddr::V4(ip)) => {
            out.push(ATYP_IPV4);
            out.extend_from_slice(&ip.octets());
        }
        client_core::TargetHost::Ip(std::net::IpAddr::V6(ip)) => {
            out.push(ATYP_IPV6);
            out.extend_from_slice(&ip.octets());
        }
    }
    out.extend_from_slice(&target.port.to_be_bytes());
    Ok(out)
}

pub async fn write_connect_request<W>(writer: &mut W, target: &Target) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
{
    let encoded = encode_target(target)?;
    writer.write_all(&[VERSION, CMD_CONNECT, 0x00]).await?;
    writer.write_all(&encoded).await?;
    Ok(())
}

/// 读取上游 CONNECT 应答，并消费其中的 BND.ADDR/BND.PORT。
pub async fn read_reply<R>(reader: &mut R) -> Result<SocksReply, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let mut head = [0u8; 4];
    reader.read_exact(&mut head).await?;
    if head[0] != VERSION {
        return Err(ProtocolError::Version(head[0]));
    }
    consume_address(reader, head[3]).await?;
    Ok(SocksReply::from_code(head[1]))
}

pub async fn write_reply<W>(writer: &mut W, reply: SocksReply, bound: SocketAddr) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut out = Vec::with_capacity(22);
    out.extend_from_slice(&[VERSION, reply.code(), 0x00]);
    match bound.ip() {
        std::net::IpAddr::V4(ip) => {
            out.push(ATYP_IPV4);
            out.extend_from_slice(&ip.octets());
        }
        std::net::IpAddr::V6(ip) => {
            out.push(ATYP_IPV6);
            out.extend_from_slice(&ip.octets());
        }
    }
    out.extend_from_slice(&bound.port().to_be_bytes());
    writer.write_all(&out).await
}

async fn read_port<R>(reader: &mut R) -> Result<u16, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let mut bytes = [0u8; 2];
    reader.read_exact(&mut bytes).await?;
    Ok(u16::from_be_bytes(bytes))
}

async fn consume_address<R>(reader: &mut R, atyp: u8) -> Result<(), ProtocolError>
where
    R: AsyncRead + Unpin,
{
    match atyp {
        ATYP_IPV4 => {
            let mut rest = [0u8; 6];
            reader.read_exact(&mut rest).await?;
        }
        ATYP_IPV6 => {
            let mut rest = [0u8; 18];
            reader.read_exact(&mut rest).await?;
        }
        ATYP_DOMAIN => {
            let len = reader.read_u8().await? as usize;
            let mut rest = vec![0u8; len + 2];
            reader.read_exact(&mut rest).await?;
        }
        other => return Err(ProtocolError::AddressType(other)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn target_roundtrip() {
        for authority in ["example.com:443", "127.0.0.1:1080", "[::1]:8443"] {
            let target = Target::parse_authority(authority).unwrap();
            let encoded = encode_target(&target).unwrap();
            let (mut tx, mut rx) = duplex(128);
            tx.write_all(&encoded[1..]).await.unwrap();
            let atyp = encoded[0];
            let decoded = read_target(&mut rx, atyp).await.unwrap();
            assert_eq!(decoded, target);
        }
    }

    #[tokio::test]
    async fn reply_roundtrip() {
        let (mut tx, mut rx) = duplex(64);
        write_reply(&mut tx, SocksReply::Succeeded, "0.0.0.0:0".parse().unwrap())
            .await
            .unwrap();
        let reply = read_reply(&mut rx).await.unwrap();
        assert_eq!(reply, SocksReply::Succeeded);
    }
}
