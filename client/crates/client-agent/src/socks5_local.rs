use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use client_core::{Action, MatchContext};
use secrecy::{ExposeSecret, SecretString};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::agent::AgentContext;
use crate::connect;
use crate::protocol::{
    read_target, write_reply, ProtocolError, SocksReply, AUTH_VERSION, CMD_CONNECT,
    METHOD_NO_ACCEPTABLE, METHOD_NO_AUTH, METHOD_USERNAME_PASSWORD, VERSION,
};
use crate::relay::{self, RelayOutcome};
use crate::tracker::{ConnectionGuard, ConnectionState};

struct Established {
    upstream: TcpStream,
    guard: ConnectionGuard,
    prefix: Vec<u8>,
}

pub async fn serve(
    mut stream: TcpStream,
    peer: SocketAddr,
    context: Arc<AgentContext>,
) -> Result<()> {
    let handshake_result = tokio::select! {
        _ = context.cancel.cancelled() => return Ok(()),
        result = timeout(context.settings.handshake_timeout, establish(&mut stream, peer, &context)) => result,
    };

    let established = match handshake_result {
        Err(_) => {
            warn!(peer = %peer, "本地 SOCKS5 握手超时");
            return Ok(());
        }
        Ok(Err(error)) => {
            debug!(peer = %peer, error = %error, "本地 SOCKS5 请求失败");
            return Ok(());
        }
        Ok(Ok(established)) => established,
    };

    let Established {
        mut upstream,
        guard,
        prefix,
    } = established;
    let id = guard.id();
    let result = relay::relay(&mut stream, &mut upstream, &context.cancel, &prefix, &guard).await;
    let duration_ms = guard.elapsed_ms();

    match result {
        Ok(RelayOutcome::Completed { up, down }) => {
            guard.finish(ConnectionState::Closed, up, down, None);
            info!(
                conn_id = id,
                bytes_up = up,
                bytes_down = down,
                duration_ms,
                "connection closed"
            );
        }
        Ok(RelayOutcome::Cancelled) => {
            guard.finish(
                ConnectionState::Cancelled,
                0,
                0,
                Some("客户端或 agent 取消".into()),
            );
            info!(conn_id = id, duration_ms, "connection cancelled");
        }
        Err(error) => {
            guard.fail(error.to_string());
            warn!(conn_id = id, duration_ms, error = %error, "connection relay failed");
        }
    }

    Ok(())
}

async fn establish(
    stream: &mut TcpStream,
    peer: SocketAddr,
    context: &Arc<AgentContext>,
) -> Result<Established> {
    negotiate(stream, context).await?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .context("读取 SOCKS5 请求头失败")?;
    if head[0] != VERSION {
        bail!("不支持的 SOCKS5 请求版本: {}", head[0]);
    }
    if head[2] != 0 {
        bail!("SOCKS5 请求保留字段非零: {}", head[2]);
    }
    if head[1] != CMD_CONNECT {
        // 先消费目标地址，避免在 Windows 上带着未读数据关闭连接而触发 RST，
        // 导致客户端收不到错误应答。
        let _ = read_target(stream, head[3]).await;
        write_reply(
            stream,
            SocksReply::CommandNotSupported,
            "0.0.0.0:0".parse().expect("静态地址"),
        )
        .await
        .context("写 SOCKS5 应答失败")?;
        bail!("不支持的 SOCKS5 命令: {}", head[1]);
    }

    let target = match read_target(stream, head[3]).await {
        Ok(target) => target,
        Err(ProtocolError::AddressType(atyp)) => {
            write_reply(
                stream,
                SocksReply::AddressTypeNotSupported,
                "0.0.0.0:0".parse().expect("静态地址"),
            )
            .await
            .context("写 SOCKS5 应答失败")?;
            bail!("不支持的 SOCKS5 地址类型: {atyp}");
        }
        Err(error) => {
            return Err(anyhow::Error::new(error).context("读取 SOCKS5 目标失败"));
        }
    };

    let match_context = MatchContext::for_target(&target, None);
    let decision = context.engine.decide(&match_context);
    let guard = context.tracker.begin(
        target.authority(),
        None,
        decision.action,
        decision.server.clone(),
        decision.rule_name.clone(),
    );
    let conn_id = guard.id();

    info!(
        conn_id,
        peer = %peer,
        target = %target,
        action = %decision.action,
        rule = decision.rule_name.as_deref().unwrap_or("-"),
        server = decision.server.as_deref().unwrap_or("-"),
        "connection start"
    );

    if decision.action == Action::Block {
        warn!(conn_id, target = %target, "connection blocked by rule");
        let _ = write_reply(
            stream,
            SocksReply::ConnectionNotAllowed,
            "0.0.0.0:0".parse().expect("静态地址"),
        )
        .await;
        guard.fail("被规则阻断");
        return Err(anyhow::anyhow!("被规则阻断"));
    }

    match connect::open(context, &decision, &target).await {
        Ok(upstream) => {
            if let Err(error) = write_reply(
                stream,
                SocksReply::Succeeded,
                "0.0.0.0:0".parse().expect("静态地址"),
            )
            .await
            {
                guard.fail(format!("写 SOCKS5 成功应答失败: {error}"));
                return Err(error).context("写 SOCKS5 成功应答失败");
            }
            Ok(Established {
                upstream,
                guard,
                prefix: Vec::new(),
            })
        }
        Err(error) => {
            let reply = error.socks_reply();
            warn!(
                conn_id,
                target = %target,
                reply = %reply,
                error = %error,
                "connection open failed"
            );
            let _ = write_reply(stream, reply, "0.0.0.0:0".parse().expect("静态地址")).await;
            guard.fail(error.to_string());
            Err(error.into())
        }
    }
}

async fn negotiate(stream: &mut TcpStream, context: &AgentContext) -> Result<()> {
    let mut head = [0u8; 2];
    stream
        .read_exact(&mut head)
        .await
        .context("读取 SOCKS5 握手失败")?;
    if head[0] != VERSION {
        bail!("不支持的 SOCKS5 版本: {}", head[0]);
    }

    let count = head[1] as usize;
    if count == 0 {
        bail!("客户端没有提供认证方法");
    }
    let mut methods = vec![0u8; count];
    stream
        .read_exact(&mut methods)
        .await
        .context("读取认证方法失败")?;

    let require_auth = context.settings.local_auth_token.is_some();
    let chosen = if require_auth {
        if methods.contains(&METHOD_USERNAME_PASSWORD) {
            METHOD_USERNAME_PASSWORD
        } else {
            METHOD_NO_ACCEPTABLE
        }
    } else if methods.contains(&METHOD_NO_AUTH) {
        METHOD_NO_AUTH
    } else {
        METHOD_NO_ACCEPTABLE
    };

    stream
        .write_all(&[VERSION, chosen])
        .await
        .context("写认证方法选择失败")?;

    if chosen == METHOD_NO_ACCEPTABLE {
        bail!("没有双方都支持的认证方法");
    }

    if chosen == METHOD_USERNAME_PASSWORD {
        let token = context
            .settings
            .local_auth_token
            .as_ref()
            .expect("选择用户名/密码方法时一定配置了令牌");
        authenticate(stream, token).await?;
    }

    Ok(())
}

async fn authenticate(stream: &mut TcpStream, token: &SecretString) -> Result<()> {
    let version = stream.read_u8().await.context("读取认证版本失败")?;
    if version != AUTH_VERSION {
        let _ = stream.write_all(&[AUTH_VERSION, 1]).await;
        bail!("不支持的认证版本: {version}");
    }

    let username_len = stream.read_u8().await.context("读取用户名长度失败")? as usize;
    let mut _username = vec![0u8; username_len];
    stream
        .read_exact(&mut _username)
        .await
        .context("读取用户名失败")?;

    let password_len = stream.read_u8().await.context("读取密码长度失败")? as usize;
    let mut password = vec![0u8; password_len];
    stream
        .read_exact(&mut password)
        .await
        .context("读取密码失败")?;

    let expected = token.expose_secret().as_bytes();
    let accepted = bool::from(password.as_slice().ct_eq(expected));

    stream
        .write_all(&[AUTH_VERSION, if accepted { 0 } else { 1 }])
        .await
        .context("写认证结果失败")?;

    if !accepted {
        bail!("本地入口认证失败");
    }

    Ok(())
}
