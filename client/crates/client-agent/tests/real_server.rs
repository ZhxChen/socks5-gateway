use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use client_agent::{Agent, AuthCooldown, ConnectionState, ResolvedCredential, UpstreamClient};
use client_core::{Action, ClientConfig, ServerConfig, Target, TargetHost};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

struct RealServer {
    host: String,
    port: u16,
    username: String,
    password: String,
    target: Target,
}

fn load_env() -> RealServer {
    let upstream = std::env::var("SOCKS5_TEST_UPSTREAM")
        .expect("必须设置 SOCKS5_TEST_UPSTREAM，格式 host:port");
    let upstream_target = Target::parse_authority(&upstream).expect("SOCKS5_TEST_UPSTREAM 无效");
    let host = upstream_target.host_string();
    let port = upstream_target.port();

    let username = std::env::var("SOCKS5_TEST_USERNAME").expect("必须设置 SOCKS5_TEST_USERNAME");
    let password = std::env::var("SOCKS5_TEST_PASSWORD").expect("必须设置 SOCKS5_TEST_PASSWORD");
    let target =
        std::env::var("SOCKS5_TEST_TARGET").unwrap_or_else(|_| "example.com:80".to_string());
    let target = Target::parse_authority(&target).expect("SOCKS5_TEST_TARGET 无效");

    RealServer {
        host,
        port,
        username,
        password,
        target,
    }
}

fn server_config(real: &RealServer) -> ServerConfig {
    ServerConfig {
        name: "real".into(),
        host: real.host.clone(),
        port: real.port,
        username: real.username.clone(),
        api_url: None,
        credential_target: None,
        connect_timeout_seconds: Some(10),
        note: None,
    }
}

fn http_request(target: &Target) -> Vec<u8> {
    format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        target.authority()
    )
    .into_bytes()
}

async fn read_http_response(stream: &mut TcpStream) -> Vec<u8> {
    let mut buffer = vec![0u8; 512];
    let read = timeout(Duration::from_secs(10), stream.read(&mut buffer))
        .await
        .expect("等待真实服务器响应超时")
        .expect("读取真实服务器响应失败");
    assert!(read > 0, "真实服务器返回空响应");
    buffer.truncate(read);
    buffer
}

async fn drain_to_eof(stream: &mut TcpStream) {
    let mut buffer = [0u8; 1024];
    let _ = timeout(Duration::from_secs(5), async {
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "需要 SOCKS5_TEST_UPSTREAM/USERNAME/PASSWORD，并连接真实服务端"]
async fn upstream_client_connects_to_real_server() {
    let real = load_env();
    let client = UpstreamClient::new(
        server_config(&real),
        ResolvedCredential::new(real.username.clone(), real.password.clone()),
        Duration::from_secs(10),
        Arc::new(AuthCooldown::new(Duration::ZERO)),
    );

    let mut stream = client
        .connect(&real.target)
        .await
        .expect("真实服务器 SOCKS5 连接失败");
    stream
        .write_all(&http_request(&real.target))
        .await
        .expect("写入 HTTP 请求失败");
    let response = read_http_response(&mut stream).await;
    assert!(
        response.starts_with(b"HTTP/"),
        "响应不是 HTTP: {:?}",
        String::from_utf8_lossy(&response[..response.len().min(64)])
    );
}

#[tokio::test]
#[ignore = "需要 SOCKS5_TEST_UPSTREAM/USERNAME/PASSWORD，并连接真实服务端"]
async fn agent_relays_to_real_server() {
    let real = load_env();
    let text = format!(
        r#"default_action = "proxy"
default_server = "real"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 10
local_handshake_timeout_seconds = 10
auth_failure_cooldown_seconds = 0
max_connections = 8
recent_connections = 8

[[servers]]
name = "real"
host = "{}"
port = {}
username = "{}"
"#,
        real.host, real.port, real.username
    );
    let config = ClientConfig::parse_str(&text).expect("真实测试配置无效");
    let credentials = HashMap::from([(
        "real".to_string(),
        ResolvedCredential::new(real.username.clone(), real.password.clone()),
    )]);

    let agent = Agent::bind(&config, credentials)
        .await
        .expect("绑定本地入口失败");
    let proxy = agent.socks5_local_addr();
    let tracker = agent.tracker();
    let cancel = CancellationToken::new();
    let join = tokio::spawn(agent.run(cancel.clone()));

    let mut stream = socks_connect(proxy, &real.target).await;
    stream
        .write_all(&http_request(&real.target))
        .await
        .expect("写入 HTTP 请求失败");
    let response = read_http_response(&mut stream).await;
    assert!(
        response.starts_with(b"HTTP/"),
        "响应不是 HTTP: {:?}",
        String::from_utf8_lossy(&response[..response.len().min(64)])
    );
    drain_to_eof(&mut stream).await;
    drop(stream);

    timeout(Duration::from_secs(3), async {
        loop {
            if !tracker.snapshot().recent.is_empty() {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("等待连接记录超时");
    let snapshot = tracker.snapshot();
    assert_eq!(snapshot.recent[0].action, Action::Proxy);
    assert_eq!(snapshot.recent[0].state, ConnectionState::Closed);

    cancel.cancel();
    let _ = timeout(Duration::from_secs(3), join).await;
}

/// Hook 全链路验收：受控测试程序经 Hook DLL -> agent 命名管道 -> 真实服务端完成 HTTP 请求。
///
/// 前置：
/// - `SOCKS5_TEST_UPSTREAM/USERNAME/PASSWORD`（同其他真实服务端测试）。
/// - `SOCKS5_TEST_HOOK_BIN_DIR`：包含 `socks5-hook-launcher.exe`、`socks5hook.dll`、
///   `hook-test-target.exe` 的构建输出目录（`scripts\build-hook-windows.cmd` 产物）。
/// - `SOCKS5_TEST_HOOK_TARGET`：Hook 链路测试目标，默认用 `SOCKS5_TEST_TARGET`；
///   建议传纯 IP（如 Docker 宿主机自身的管理端口），不依赖 Windows 本地 DNS。
/// - agent 使用 DLL 固定的默认管道名；凭据由测试内存注入，不依赖凭据管理器，可在 SSH 会话运行。
#[tokio::test]
#[ignore = "需要 SOCKS5_TEST_UPSTREAM/USERNAME/PASSWORD、SOCKS5_TEST_HOOK_BIN_DIR 和真实服务端"]
async fn hook_pipe_relays_to_real_server() {
    let real = load_env();
    let hook_bin = std::env::var("SOCKS5_TEST_HOOK_BIN_DIR")
        .expect("必须设置 SOCKS5_TEST_HOOK_BIN_DIR（scripts\\build-hook-windows.cmd 的输出目录）");
    let hook_bin = hook_bin.trim_end_matches(['\\', '/']);

    // Hook 只上报 IPv4 目标。默认用 SOCKS5_TEST_HOOK_TARGET（如 Docker 宿主机自身端口），
    // 避免依赖 Windows 本地 DNS：热点/内网 DNS 可能返回被干扰的 IP，服务端按 IP 连接会被重置。
    // 传域名目标时走 --dns 模式：getaddrinfo 被 Hook 拦截返回假 IP，agent 还原域名后按域名代理。
    let hook_target =
        std::env::var("SOCKS5_TEST_HOOK_TARGET").unwrap_or_else(|_| real.target.authority());
    let hook_target = Target::parse_authority(&hook_target).expect("SOCKS5_TEST_HOOK_TARGET 无效");
    let port_text = hook_target.port().to_string();
    // SOCKS5_TEST_HOOK_MODE 选 Hook 路径：http（默认，阻塞 connect）、
    // connectex（重叠 I/O）、nonblocking（WSAEWOULDBLOCK 语义）、
    // loadlib（运行时加载 helper DLL 后发请求）。
    let hook_mode = std::env::var("SOCKS5_TEST_HOOK_MODE").unwrap_or_else(|_| "http".to_string());
    let (rule_condition, target_args, expect_marker) = match &hook_target.host {
        TargetHost::Ip(std::net::IpAddr::V4(ip)) => {
            let ip_text = ip.to_string();
            let (args, marker) = match hook_mode.as_str() {
                "connectex" => (
                    vec![
                        "--connectex".to_string(),
                        ip_text.clone(),
                        port_text.clone(),
                    ],
                    "HOOK_OK_CONNECTEX",
                ),
                "nonblocking" => (
                    vec![
                        "--nonblocking".to_string(),
                        ip_text.clone(),
                        port_text.clone(),
                    ],
                    "HOOK_OK_NONBLOCKING",
                ),
                "loadlib" => (
                    vec!["--loadlib".to_string(), ip_text.clone(), port_text.clone()],
                    "HOOK_OK_LOADLIB",
                ),
                _ => (
                    vec![
                        ip_text.clone(),
                        port_text.clone(),
                        "--http".to_string(),
                        ip_text.clone(),
                    ],
                    "HOOK_OK_HTTP",
                ),
            };
            (format!("ips = [\"{ip_text}/32\"]"), args, marker)
        }
        TargetHost::Ip(_) => panic!("该测试要求 IPv4 目标"),
        TargetHost::Domain(name) => (
            format!("domains = [\"{name}\"]"),
            vec!["--dns".to_string(), name.clone(), port_text.clone()],
            "HOOK_OK_DNS",
        ),
    };

    // 规则只代理该目标；default_action = direct，若规则未命中会直连并被断言发现。
    let text = format!(
        r#"default_action = "direct"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 10
local_handshake_timeout_seconds = 10
auth_failure_cooldown_seconds = 0
max_connections = 8
recent_connections = 8
hook_ipc_enabled = true

[[servers]]
name = "real"
host = "{}"
port = {}
username = "{}"

[[rules]]
name = "proxy-real"
action = "proxy"
server = "real"
{rule_condition}
"#,
        real.host, real.port, real.username
    );
    let config = ClientConfig::parse_str(&text).expect("真实 Hook 测试配置无效");
    let credentials = HashMap::from([(
        "real".to_string(),
        ResolvedCredential::new(real.username.clone(), real.password.clone()),
    )]);

    let agent = Agent::bind(&config, credentials)
        .await
        .expect("绑定本地入口失败");
    let tracker = agent.tracker();
    let cancel = CancellationToken::new();
    let join = tokio::spawn(agent.run(cancel.clone()));

    let mut command = tokio::process::Command::new(format!(r"{hook_bin}\socks5-hook-launcher.exe"));
    command.args([
        "--wait",
        "--dll",
        &format!(r"{hook_bin}\socks5hook.dll"),
        "--",
        &format!(r"{hook_bin}\hook-test-target.exe"),
    ]);
    command.args(&target_args);
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("启动 launcher 失败");
    let mut stdout_pipe = child.stdout.take().expect("launcher stdout 未捕获");
    let mut stderr_pipe = child.stderr.take().expect("launcher stderr 未捕获");
    let read_stdout = async {
        let mut buffer = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buffer).await;
        buffer
    };
    let read_stderr = async {
        let mut buffer = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buffer).await;
        buffer
    };
    let (status, stdout_bytes, stderr_bytes) = match timeout(Duration::from_secs(45), async {
        tokio::join!(child.wait(), read_stdout, read_stderr)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => {
            let _ = child.start_kill();
            // 杀掉后管道写端关闭，回收已产生的输出帮助定位。
            let mut stdout_bytes = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut stdout_bytes).await;
            let stdout = String::from_utf8_lossy(&stdout_bytes);
            panic!("launcher 运行超时，已终止；目标输出:\n{stdout}");
        }
    };
    let status = status.expect("等待 launcher 失败");
    let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
    assert!(
        status.success(),
        "launcher 退出码非零: {:?}\nstdout: {stdout}\nstderr: {stderr}",
        status.code()
    );
    assert!(
        stdout.contains(expect_marker),
        "目标输出缺少 {expect_marker}:\nstdout: {stdout}\nstderr: {stderr}"
    );
    if matches!(hook_target.host, TargetHost::Domain(_)) {
        // 域名模式下 getaddrinfo 必须返回 198.18.0.0/15 的假 IP，而不是真实解析结果。
        assert!(
            stdout.contains("RESOLVED 198.18.") || stdout.contains("RESOLVED 198.19."),
            "getaddrinfo 未返回假 IP:\nstdout: {stdout}"
        );
    }

    timeout(Duration::from_secs(3), async {
        loop {
            if !tracker.snapshot().recent.is_empty() {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("等待连接记录超时");
    let snapshot = tracker.snapshot();
    let record = &snapshot.recent[0];
    assert_eq!(record.action, Action::Proxy, "记录: {record:?}");
    assert_eq!(record.state, ConnectionState::Closed, "记录: {record:?}");
    assert_eq!(
        record.rule.as_deref(),
        Some("proxy-real"),
        "记录: {record:?}"
    );
    let app = record.app.as_deref().expect("缺少 Hook 应用身份");
    assert!(app.ends_with("hook-test-target.exe"), "应用身份异常: {app}");

    cancel.cancel();
    let _ = timeout(Duration::from_secs(3), join).await;
}

async fn socks_connect(proxy: SocketAddr, target: &Target) -> TcpStream {
    let mut stream = TcpStream::connect(proxy)
        .await
        .expect("连接本地 SOCKS5 失败");
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);

    let mut request = vec![5, 1, 0];
    match &target.host {
        TargetHost::Domain(host) => {
            request.push(3);
            request.push(host.len() as u8);
            request.extend_from_slice(host.as_bytes());
        }
        TargetHost::Ip(std::net::IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        TargetHost::Ip(std::net::IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
    }
    request.extend_from_slice(&target.port.to_be_bytes());
    stream.write_all(&request).await.unwrap();

    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(head[0], 5);
    assert_eq!(head[1], 0, "本地代理拒绝连接: 0x{:02x}", head[1]);
    match head[3] {
        1 => {
            let mut rest = [0u8; 6];
            stream.read_exact(&mut rest).await.unwrap();
        }
        4 => {
            let mut rest = [0u8; 18];
            stream.read_exact(&mut rest).await.unwrap();
        }
        3 => {
            let length = stream.read_u8().await.unwrap() as usize;
            let mut rest = vec![0u8; length + 2];
            stream.read_exact(&mut rest).await.unwrap();
        }
        other => panic!("未知 ATYP: {other}"),
    }
    stream
}
