use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use client_agent::{Agent, ConnectionRecord, ConnectionState, ResolvedCredential, Tracker};
use client_core::{Action, ClientConfig, Target, TargetHost};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

struct MockUpstream {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    requests: mpsc::UnboundedReceiver<MockRequest>,
    _handle: JoinHandle<()>,
}

#[derive(Debug)]
struct MockRequest {
    username: String,
    password: String,
    target: String,
}

async fn start_mock_upstream(auth_fail: bool) -> MockUpstream {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    start_mock_upstream_on(listener, auth_fail).await
}

async fn start_mock_upstream_v6(auth_fail: bool) -> Option<MockUpstream> {
    let listener = match TcpListener::bind(("::1", 0)).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("跳过 IPv6 上游测试: 无法监听 ::1: {error}");
            return None;
        }
    };
    Some(start_mock_upstream_on(listener, auth_fail).await)
}

async fn start_mock_upstream_on(listener: TcpListener, auth_fail: bool) -> MockUpstream {
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let (sender, requests) = mpsc::unbounded_channel();
    let accepted_task = Arc::clone(&accepted);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            accepted_task.fetch_add(1, Ordering::SeqCst);
            let sender = sender.clone();
            tokio::spawn(async move {
                if let Err(error) = handle_mock(socket, auth_fail, sender).await {
                    eprintln!("mock upstream error: {error}");
                }
            });
        }
    });

    MockUpstream {
        addr,
        accepted,
        requests,
        _handle: handle,
    }
}

async fn handle_mock(
    mut socket: TcpStream,
    auth_fail: bool,
    requests: mpsc::UnboundedSender<MockRequest>,
) -> anyhow::Result<()> {
    let mut greeting = [0u8; 2];
    socket.read_exact(&mut greeting).await?;
    anyhow::ensure!(greeting[0] == 5, "bad socks version");
    let mut methods = vec![0u8; greeting[1] as usize];
    socket.read_exact(&mut methods).await?;
    anyhow::ensure!(
        methods.contains(&2),
        "client did not offer username/password"
    );
    socket.write_all(&[5, 2]).await?;

    let mut version = [0u8; 1];
    socket.read_exact(&mut version).await?;
    anyhow::ensure!(version[0] == 1, "bad auth version");

    let mut length = [0u8; 1];
    socket.read_exact(&mut length).await?;
    let mut username = vec![0u8; length[0] as usize];
    socket.read_exact(&mut username).await?;

    socket.read_exact(&mut length).await?;
    let mut password = vec![0u8; length[0] as usize];
    socket.read_exact(&mut password).await?;

    let username = String::from_utf8(username)?;
    let password = String::from_utf8(password)?;
    if auth_fail || username != "alice" || password != "secret" {
        socket.write_all(&[1, 1]).await?;
        return Ok(());
    }
    socket.write_all(&[1, 0]).await?;

    let mut head = [0u8; 4];
    socket.read_exact(&mut head).await?;
    anyhow::ensure!(head[0] == 5 && head[1] == 1, "bad request");
    let target = read_mock_target(&mut socket, head[3]).await?;
    requests
        .send(MockRequest {
            username,
            password,
            target: target.clone(),
        })
        .ok();

    socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;

    let mut buffer = [0u8; 4096];
    loop {
        let read = socket.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        socket.write_all(&buffer[..read]).await?;
    }
    Ok(())
}

async fn read_mock_target(socket: &mut TcpStream, atyp: u8) -> anyhow::Result<String> {
    let host = match atyp {
        1 => {
            let mut bytes = [0u8; 4];
            socket.read_exact(&mut bytes).await?;
            std::net::Ipv4Addr::from(bytes).to_string()
        }
        4 => {
            let mut bytes = [0u8; 16];
            socket.read_exact(&mut bytes).await?;
            std::net::Ipv6Addr::from(bytes).to_string()
        }
        3 => {
            let length = socket.read_u8().await? as usize;
            let mut bytes = vec![0u8; length];
            socket.read_exact(&mut bytes).await?;
            String::from_utf8(bytes)?
        }
        other => anyhow::bail!("bad atyp {other}"),
    };
    let port = socket.read_u16().await?;
    if host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

fn proxy_config(
    upstream: SocketAddr,
    extra_rules: &str,
    local_token: Option<&str>,
    http_enabled: bool,
    cooldown_seconds: u64,
) -> ClientConfig {
    proxy_config_for_host(
        "127.0.0.1",
        upstream,
        extra_rules,
        local_token,
        http_enabled,
        cooldown_seconds,
    )
}

fn proxy_config_for_host(
    host: &str,
    upstream: SocketAddr,
    extra_rules: &str,
    local_token: Option<&str>,
    http_enabled: bool,
    cooldown_seconds: u64,
) -> ClientConfig {
    let token = match local_token {
        Some(token) => format!("local_auth_token = \"{token}\"\n"),
        None => String::new(),
    };
    let text = format!(
        r#"default_action = "proxy"
default_server = "mock"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = {http_enabled}
local_http_connect_listen = "127.0.0.1:0"
{token}connect_timeout_seconds = 2
local_handshake_timeout_seconds = 3
auth_failure_cooldown_seconds = {cooldown_seconds}
max_connections = 32
recent_connections = 32

[[servers]]
name = "mock"
host = "{host}"
port = {port}
username = "alice"

{extra_rules}
"#,
        port = upstream.port(),
    );
    ClientConfig::parse_str(&text).unwrap()
}

fn hook_config(upstream: SocketAddr, pipe: &str) -> ClientConfig {
    let text = format!(
        r#"default_action = "proxy"
default_server = "mock"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 2
local_handshake_timeout_seconds = 3
max_connections = 32
recent_connections = 32
hook_ipc_enabled = true
hook_ipc_pipe = '{pipe}'

[[servers]]
name = "mock"
host = "127.0.0.1"
port = {port}
username = "alice"
"#,
        port = upstream.port(),
    );
    ClientConfig::parse_str(&text).unwrap()
}

fn hook_block_config(pipe: &str) -> ClientConfig {
    let text = format!(
        r#"default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 2
local_handshake_timeout_seconds = 3
max_connections = 32
recent_connections = 32
hook_ipc_enabled = true
hook_ipc_pipe = '{pipe}'
"#
    );
    ClientConfig::parse_str(&text).unwrap()
}

fn hook_pipe_name() -> String {
    static COUNTER: AtomicUsize = AtomicUsize::new(1);
    format!(
        r"\\.\pipe\socks5-gateway-client-test-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

fn credentials() -> HashMap<String, ResolvedCredential> {
    HashMap::from([(
        "mock".to_string(),
        ResolvedCredential::new("alice", "secret"),
    )])
}

struct RunningAgent {
    socks5: SocketAddr,
    http: Option<SocketAddr>,
    tracker: Arc<Tracker>,
    cancel: CancellationToken,
    join: JoinHandle<anyhow::Result<()>>,
}

impl RunningAgent {
    async fn shutdown(self) {
        self.cancel.cancel();
        let _ = timeout(Duration::from_secs(3), self.join).await;
    }
}

async fn start_agent(
    config: ClientConfig,
    credentials: HashMap<String, ResolvedCredential>,
) -> RunningAgent {
    let agent = Agent::bind(&config, credentials).await.unwrap();
    let socks5 = agent.socks5_local_addr();
    let http = agent.http_local_addr();
    let tracker = agent.tracker();
    let cancel = CancellationToken::new();
    let join = tokio::spawn(agent.run(cancel.clone()));
    RunningAgent {
        socks5,
        http,
        tracker,
        cancel,
        join,
    }
}

async fn start_echo() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    match socket.read(&mut buffer).await {
                        Ok(0) => break,
                        Ok(read) => {
                            if socket.write_all(&buffer[..read]).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    });
    addr
}

async fn start_echo_v6() -> Option<SocketAddr> {
    let listener = match TcpListener::bind(("::1", 0)).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("跳过 IPv6 测试: 无法监听 ::1: {error}");
            return None;
        }
    };
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    match socket.read(&mut buffer).await {
                        Ok(0) => break,
                        Ok(read) => {
                            if socket.write_all(&buffer[..read]).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    });
    Some(addr)
}

fn block_config(
    local_token: Option<&str>,
    http_enabled: bool,
    handshake_seconds: u64,
    max_connections: usize,
) -> ClientConfig {
    let token = match local_token {
        Some(token) => format!("local_auth_token = \"{token}\"\n"),
        None => String::new(),
    };
    let text = format!(
        r#"default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = {http_enabled}
local_http_connect_listen = "127.0.0.1:0"
{token}connect_timeout_seconds = 2
local_handshake_timeout_seconds = {handshake_seconds}
auth_failure_cooldown_seconds = 0
max_connections = {max_connections}
recent_connections = 32
"#,
    );
    ClientConfig::parse_str(&text).unwrap()
}

fn direct_config(ip_rule: &str, max_connections: usize, handshake_seconds: u64) -> ClientConfig {
    let text = format!(
        r#"default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 2
local_handshake_timeout_seconds = {handshake_seconds}
auth_failure_cooldown_seconds = 0
max_connections = {max_connections}
recent_connections = 32

[[rules]]
name = "local-direct"
action = "direct"
ips = ["{ip_rule}"]
"#,
    );
    ClientConfig::parse_str(&text).unwrap()
}

fn proxy_timeout_config(upstream: SocketAddr, timeout_seconds: u64) -> ClientConfig {
    let text = format!(
        r#"default_action = "proxy"
default_server = "mock"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = true
local_http_connect_listen = "127.0.0.1:0"
connect_timeout_seconds = {timeout_seconds}
local_handshake_timeout_seconds = 5
auth_failure_cooldown_seconds = 0
max_connections = 32
recent_connections = 32

[[servers]]
name = "mock"
host = "127.0.0.1"
port = {port}
username = "alice"
"#,
        port = upstream.port(),
    );
    ClientConfig::parse_str(&text).unwrap()
}

async fn start_stall_upstream() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                if socket.read_exact(&mut greeting).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; greeting[1] as usize];
                if socket.read_exact(&mut methods).await.is_err() {
                    return;
                }
                // 选择用户名/密码后不再回复，迫使客户端在认证阶段超时。
                let _ = socket.write_all(&[5, 2]).await;
                sleep(Duration::from_secs(30)).await;
            });
        }
    });
    addr
}

async fn start_stall_connect_upstream() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                if socket.read_exact(&mut greeting).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; greeting[1] as usize];
                if socket.read_exact(&mut methods).await.is_err() {
                    return;
                }
                if socket.write_all(&[5, 2]).await.is_err() {
                    return;
                }

                let mut version = [0u8; 1];
                if socket.read_exact(&mut version).await.is_err() {
                    return;
                }
                let mut length = [0u8; 1];
                if socket.read_exact(&mut length).await.is_err() {
                    return;
                }
                let mut username = vec![0u8; length[0] as usize];
                if socket.read_exact(&mut username).await.is_err() {
                    return;
                }
                if socket.read_exact(&mut length).await.is_err() {
                    return;
                }
                let mut password = vec![0u8; length[0] as usize];
                if socket.read_exact(&mut password).await.is_err() {
                    return;
                }
                if socket.write_all(&[1, 0]).await.is_err() {
                    return;
                }

                let mut head = [0u8; 4];
                if socket.read_exact(&mut head).await.is_err() {
                    return;
                }
                if read_mock_target(&mut socket, head[3]).await.is_err() {
                    return;
                }
                // 认证成功且收到 CONNECT 目标后，不在 CONNECT 阶段回复。
                sleep(Duration::from_secs(30)).await;
            });
        }
    });
    addr
}

async fn socks_greeting(proxy: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    stream
}

async fn read_socks_reply_code(stream: &mut TcpStream) -> u8 {
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(head[0], 5);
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
        other => panic!("unexpected reply ATYP {other}"),
    }
    head[1]
}

async fn http_status(proxy: SocketAddr, request: &[u8]) -> Option<u16> {
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    stream.write_all(request).await.unwrap();

    let mut buffer = Vec::new();
    loop {
        let mut chunk = [0u8; 128];
        let read = match timeout(Duration::from_secs(2), stream.read(&mut chunk)).await {
            Ok(Ok(read)) => read,
            Ok(Err(_)) | Err(_) => break,
        };
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() >= 12 {
            break;
        }
    }
    if buffer.len() < 12 {
        return None;
    }
    std::str::from_utf8(&buffer[9..12]).ok()?.parse().ok()
}

async fn socks_open(
    proxy: SocketAddr,
    authority: &str,
    auth: Option<(&str, &str)>,
) -> Result<TcpStream, u8> {
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    let methods: &[u8] = if auth.is_some() {
        &[5, 1, 2]
    } else {
        &[5, 1, 0]
    };
    stream.write_all(methods).await.unwrap();

    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    if method[1] == 0xFF {
        return Err(0xFF);
    }
    if method[1] == 2 {
        let (username, password) = auth.expect("server requested auth");
        let mut auth_request = vec![1, username.len() as u8];
        auth_request.extend_from_slice(username.as_bytes());
        auth_request.push(password.len() as u8);
        auth_request.extend_from_slice(password.as_bytes());
        stream.write_all(&auth_request).await.unwrap();

        let mut auth_reply = [0u8; 2];
        stream.read_exact(&mut auth_reply).await.unwrap();
        if auth_reply[1] != 0 {
            return Err(0xFF);
        }
    }

    let target = Target::parse_authority(authority).unwrap();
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
        other => panic!("bad atyp {other}"),
    }

    if head[1] != 0 {
        return Err(head[1]);
    }
    Ok(stream)
}

async fn http_open(
    proxy: SocketAddr,
    authority: &str,
    auth: Option<(&str, &str)>,
) -> Result<TcpStream, u16> {
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some((username, password)) = auth {
        let encoded = STANDARD.encode(format!("{username}:{password}").as_bytes());
        request.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();

    let mut status_bytes = [0u8; 12];
    stream.read_exact(&mut status_bytes).await.unwrap();
    let status = std::str::from_utf8(&status_bytes[9..12])
        .unwrap()
        .parse::<u16>()
        .unwrap();
    read_until_headers_end(&mut stream).await;

    if status == 200 {
        Ok(stream)
    } else {
        Err(status)
    }
}

async fn read_until_headers_end(stream: &mut TcpStream) {
    let mut window = [0u8; 4];
    loop {
        let byte = stream.read_u8().await.unwrap();
        window.rotate_left(1);
        window[3] = byte;
        if window == *b"\r\n\r\n" {
            break;
        }
    }
}

async fn wait_for_records(tracker: &Arc<Tracker>, count: usize) -> Vec<ConnectionRecord> {
    timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = tracker.snapshot();
            if snapshot.recent.len() >= count {
                return snapshot.recent;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out waiting for connection records")
}

#[tokio::test]
async fn proxy_relay_records_rule_and_upstream_request() {
    let mut mock = start_mock_upstream(false).await;
    let config = proxy_config(mock.addr, "", None, false, 0);
    let agent = start_agent(config, credentials()).await;

    let mut stream = socks_open(agent.socks5, "example.test:80", None)
        .await
        .unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    assert_eq!(agent.tracker.rates(), (4, 4));
    sleep(Duration::from_millis(1100)).await;
    assert_eq!(agent.tracker.rates(), (0, 0));
    drop(stream);

    let records = wait_for_records(&agent.tracker, 1).await;
    assert_eq!(records[0].target, "example.test:80");
    assert_eq!(records[0].action, Action::Proxy);
    assert_eq!(records[0].server.as_deref(), Some("mock"));
    assert_eq!(records[0].state, ConnectionState::Closed);
    assert_eq!(records[0].bytes_up, 4);
    assert_eq!(records[0].bytes_down, 4);

    let request = timeout(Duration::from_secs(1), mock.requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.username, "alice");
    assert_eq!(request.password, "secret");
    assert_eq!(request.target, "example.test:80");

    agent.shutdown().await;
}

#[tokio::test]
async fn block_rule_returns_not_allowed() {
    let mock = start_mock_upstream(false).await;
    let config = proxy_config(
        mock.addr,
        r#"
[[rules]]
name = "blocked"
action = "block"
domains = ["blocked.test"]
"#,
        None,
        false,
        0,
    );
    let agent = start_agent(config, credentials()).await;

    let result = socks_open(agent.socks5, "blocked.test:443", None).await;
    assert_eq!(result.err(), Some(2));
    assert_eq!(mock.accepted.load(Ordering::SeqCst), 0);

    agent.shutdown().await;
}

#[tokio::test]
async fn direct_rule_connects_without_upstream() {
    let echo = start_echo().await;
    let text = r#"
default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 2
local_handshake_timeout_seconds = 3
auth_failure_cooldown_seconds = 0
max_connections = 32
recent_connections = 32

[[rules]]
name = "local-direct"
action = "direct"
ips = ["127.0.0.1/32"]
"#;
    let config = ClientConfig::parse_str(text).unwrap();
    let agent = start_agent(config, HashMap::new()).await;

    let authority = format!("127.0.0.1:{}", echo.port());
    let mut stream = socks_open(agent.socks5, &authority, None).await.unwrap();
    stream.write_all(b"direct").await.unwrap();
    let mut echoed = [0u8; 6];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"direct");
    drop(stream);

    let records = wait_for_records(&agent.tracker, 1).await;
    assert_eq!(records[0].action, Action::Direct);
    assert_eq!(records[0].target, authority);

    agent.shutdown().await;
}

#[tokio::test]
async fn http_connect_relays_and_records() {
    let mut mock = start_mock_upstream(false).await;
    let config = proxy_config(mock.addr, "", None, true, 0);
    let agent = start_agent(config, credentials()).await;

    let mut stream = http_open(agent.http.unwrap(), "example.test:80", None)
        .await
        .unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    drop(stream);

    let records = wait_for_records(&agent.tracker, 1).await;
    assert_eq!(records[0].target, "example.test:80");
    assert_eq!(records[0].action, Action::Proxy);

    let request = timeout(Duration::from_secs(1), mock.requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.target, "example.test:80");

    agent.shutdown().await;
}

#[tokio::test]
async fn local_auth_protects_both_entrypoints() {
    let mut mock = start_mock_upstream(false).await;
    let config = proxy_config(mock.addr, "", Some("local-secret"), true, 0);
    let agent = start_agent(config, credentials()).await;

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(0xFF)
    );
    assert_eq!(
        socks_open(
            agent.socks5,
            "example.test:80",
            Some(("any", "wrong-password")),
        )
        .await
        .err(),
        Some(0xFF)
    );
    let mut socks = socks_open(
        agent.socks5,
        "example.test:80",
        Some(("any", "local-secret")),
    )
    .await
    .unwrap();
    socks.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    socks.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");

    let http = agent.http.unwrap();
    assert_eq!(
        http_open(http, "example.test:80", None).await.err(),
        Some(407)
    );
    assert_eq!(
        http_open(http, "example.test:80", Some(("any", "wrong-password")),)
            .await
            .err(),
        Some(407)
    );
    let mut http_stream = http_open(http, "example.test:80", Some(("any", "local-secret")))
        .await
        .unwrap();
    http_stream.write_all(b"ping").await.unwrap();
    http_stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");

    drop(socks);
    drop(http_stream);
    let _ = timeout(Duration::from_secs(1), mock.requests.recv()).await;
    agent.shutdown().await;
}

#[tokio::test]
async fn auth_failure_does_not_fallback_and_honors_cooldown() {
    let mock = start_mock_upstream(true).await;
    let config = proxy_config(mock.addr, "", None, false, 5);
    let agent = start_agent(config, credentials()).await;

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(1)
    );
    assert_eq!(mock.accepted.load(Ordering::SeqCst), 1);

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(1)
    );
    assert_eq!(mock.accepted.load(Ordering::SeqCst), 1);

    agent.shutdown().await;
}

#[tokio::test]
async fn malformed_socks5_requests_are_rejected_without_killing_agent() {
    let agent = start_agent(block_config(None, false, 3, 32), HashMap::new()).await;

    let mut stream = socks_greeting(agent.socks5).await;
    stream
        .write_all(&[5, 2, 0, 1, 127, 0, 0, 1, 0, 80])
        .await
        .unwrap();
    assert_eq!(read_socks_reply_code(&mut stream).await, 7);
    drop(stream);

    let mut stream = socks_greeting(agent.socks5).await;
    stream.write_all(&[5, 1, 0, 9]).await.unwrap();
    assert_eq!(read_socks_reply_code(&mut stream).await, 8);
    drop(stream);

    let mut stream = TcpStream::connect(agent.socks5).await.unwrap();
    stream.write_all(&[4, 1, 0]).await.unwrap();
    let mut byte = [0u8; 1];
    let closed = match timeout(Duration::from_secs(2), stream.read(&mut byte)).await {
        Ok(Ok(read)) => read == 0,
        Ok(Err(_)) => true,
        Err(_) => false,
    };
    assert!(closed, "错误版本的连接应被关闭");
    drop(stream);

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(2)
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn idle_socks5_handshake_times_out() {
    let agent = start_agent(block_config(None, false, 1, 32), HashMap::new()).await;
    let mut stream = TcpStream::connect(agent.socks5).await.unwrap();
    let started = Instant::now();

    let mut byte = [0u8; 1];
    let closed = match timeout(Duration::from_secs(3), stream.read(&mut byte)).await {
        Ok(Ok(read)) => read == 0,
        Ok(Err(_)) => true,
        Err(_) => false,
    };
    assert!(closed, "空闲握手应在超时后关闭");
    assert!(started.elapsed() >= Duration::from_millis(700));
    drop(stream);

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(2)
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn http_rejects_invalid_method_and_authority() {
    let agent = start_agent(block_config(None, true, 3, 32), HashMap::new()).await;
    let http = agent.http.unwrap();

    assert_eq!(
        http_status(http, b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n").await,
        Some(405)
    );
    assert_eq!(
        http_status(
            http,
            b"CONNECT example.com:0 HTTP/1.1\r\nHost: example.com:0\r\n\r\n",
        )
        .await,
        Some(400)
    );
    assert_eq!(
        http_status(
            http,
            b"CONNECT example.com:80 HTTP/1.1\r\nHost: example.com:80\r\n\r\n",
        )
        .await,
        Some(403)
    );

    agent.shutdown().await;
}

#[tokio::test]
async fn oversized_http_headers_are_rejected() {
    let agent = start_agent(block_config(None, true, 3, 32), HashMap::new()).await;
    let http = agent.http.unwrap();

    let mut request =
        Vec::from(&b"CONNECT example.com:80 HTTP/1.1\r\nHost: example.com:80\r\nX-Fill: "[..]);
    request.extend(std::iter::repeat_n(b'a', 20 * 1024));
    request.extend_from_slice(b"\r\n\r\n");

    let status = http_status(http, &request).await;
    assert!(
        status.is_none() || matches!(status, Some(400 | 431)),
        "超大请求应被拒绝，实际状态: {status:?}"
    );
    assert_eq!(
        http_status(
            http,
            b"CONNECT example.com:80 HTTP/1.1\r\nHost: example.com:80\r\n\r\n",
        )
        .await,
        Some(403)
    );

    agent.shutdown().await;
}

#[tokio::test]
async fn max_connections_limits_concurrent_clients() {
    let echo = start_echo().await;
    let agent = start_agent(direct_config("127.0.0.1/32", 1, 3), HashMap::new()).await;
    let authority = format!("127.0.0.1:{}", echo.port());

    let first = socks_open(agent.socks5, &authority, None).await.unwrap();

    let mut second = TcpStream::connect(agent.socks5).await.unwrap();
    second.write_all(&[5, 1, 0]).await.unwrap();
    let mut reply = [0u8; 2];
    let read = match timeout(Duration::from_secs(2), second.read(&mut reply)).await {
        Ok(Ok(read)) => read,
        Ok(Err(_)) => 0,
        Err(_) => panic!("达到连接上限时，第二个连接应被立即关闭"),
    };
    assert_eq!(read, 0);
    drop(second);

    drop(first);
    timeout(Duration::from_secs(2), async {
        loop {
            if agent.tracker.snapshot().active == 0 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    sleep(Duration::from_millis(100)).await;

    let third = socks_open(agent.socks5, &authority, None).await.unwrap();
    drop(third);
    agent.shutdown().await;
}

#[tokio::test]
async fn half_close_still_receives_response() {
    let echo = start_echo().await;
    let agent = start_agent(direct_config("127.0.0.1/32", 32, 3), HashMap::new()).await;
    let authority = format!("127.0.0.1:{}", echo.port());

    let mut stream = socks_open(agent.socks5, &authority, None).await.unwrap();
    stream.write_all(b"half").await.unwrap();
    stream.shutdown().await.unwrap();

    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"half");

    let mut rest = Vec::new();
    let _ = timeout(Duration::from_secs(1), stream.read_to_end(&mut rest)).await;
    drop(stream);
    agent.shutdown().await;
}

#[tokio::test]
async fn ipv6_direct_target_when_loopback_available() {
    let Some(echo) = start_echo_v6().await else {
        return;
    };
    let agent = start_agent(direct_config("::1/128", 32, 3), HashMap::new()).await;
    let authority = format!("[::1]:{}", echo.port());

    let mut stream = socks_open(agent.socks5, &authority, None).await.unwrap();
    stream.write_all(b"v6").await.unwrap();
    let mut echoed = [0u8; 2];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"v6");
    drop(stream);

    agent.shutdown().await;
}

#[tokio::test]
async fn upstream_auth_timeout_maps_to_socks_and_http_failures() {
    let stall = start_stall_upstream().await;
    let agent = start_agent(proxy_timeout_config(stall, 1), credentials()).await;

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(4)
    );
    assert_eq!(
        http_open(agent.http.unwrap(), "example.test:80", None)
            .await
            .err(),
        Some(504)
    );

    agent.shutdown().await;
}

#[tokio::test]
async fn proxy_to_ipv6_upstream_when_available() {
    let Some(mut mock) = start_mock_upstream_v6(false).await else {
        return;
    };
    let config = proxy_config_for_host("::1", mock.addr, "", None, false, 0);
    let agent = start_agent(config, credentials()).await;

    let mut stream = socks_open(agent.socks5, "example.test:80", None)
        .await
        .unwrap();
    stream.write_all(b"v6up").await.unwrap();
    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"v6up");
    drop(stream);

    let request = timeout(Duration::from_secs(1), mock.requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.target, "example.test:80");

    agent.shutdown().await;
}

#[tokio::test]
async fn upstream_connect_stage_timeout_maps_to_socks_and_http_failures() {
    let stall = start_stall_connect_upstream().await;
    let agent = start_agent(proxy_timeout_config(stall, 1), credentials()).await;

    assert_eq!(
        socks_open(agent.socks5, "example.test:80", None)
            .await
            .err(),
        Some(4)
    );
    assert_eq!(
        http_open(agent.http.unwrap(), "example.test:80", None)
            .await
            .err(),
        Some(504)
    );

    agent.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn hook_pipe_relays_and_records_app_identity() {
    let mut mock = start_mock_upstream(false).await;
    let pipe = hook_pipe_name();
    let agent = start_agent(hook_config(mock.addr, &pipe), credentials()).await;
    let mut client = open_hook_pipe(&pipe).await;

    let mut request = [0u8; 32];
    request[0..4].copy_from_slice(b"S5G1");
    request[4] = 1;
    request[5] = 4;
    request[6..8].copy_from_slice(&80u16.to_be_bytes());
    request[8..12].copy_from_slice(&[192, 0, 2, 10]);
    client.write_all(&request).await.unwrap();

    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5R1");
    assert_eq!(response[4], 1);
    assert_eq!(response[5], 0);
    let port = u16::from_be_bytes([response[6], response[7]]);
    let nonce = &response[8..24];

    // nonce 经管道回传，rendezvous 连接直接承载数据。
    client.write_all(nonce).await.unwrap();
    drop(client);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(b"hook").await.unwrap();
    let mut echoed = [0u8; 4];
    timeout(Duration::from_secs(2), stream.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"hook");

    let request = timeout(Duration::from_secs(1), mock.requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.target, "192.0.2.10:80");

    drop(stream);
    let record = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = agent.tracker.snapshot().recent.into_iter().next() {
                if record.state != ConnectionState::Failed {
                    break record;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(record.target, "192.0.2.10:80");
    assert!(record
        .app
        .as_deref()
        .is_some_and(|app| app.to_lowercase().contains("integration")));

    agent.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn hook_pipe_blocked_returns_status_and_no_upstream() {
    let pipe = hook_pipe_name();
    let agent = start_agent(hook_block_config(&pipe), HashMap::new()).await;
    let mut client = open_hook_pipe(&pipe).await;

    let mut request = [0u8; 32];
    request[0..4].copy_from_slice(b"S5G1");
    request[4] = 1;
    request[5] = 4;
    request[6..8].copy_from_slice(&80u16.to_be_bytes());
    request[8..12].copy_from_slice(&[192, 0, 2, 10]);
    client.write_all(&request).await.unwrap();

    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5R1");
    assert_eq!(response[5], 1);

    let record = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = agent.tracker.snapshot().recent.into_iter().next() {
                if record.state == ConnectionState::Failed {
                    break record;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(record.action, Action::Block);
    assert_eq!(record.target, "192.0.2.10:80");
    assert!(record.error.as_deref().unwrap_or("").contains("阻断"));

    agent.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn hook_pipe_rejects_malformed_frame() {
    let pipe = hook_pipe_name();
    let agent = start_agent(hook_block_config(&pipe), HashMap::new()).await;
    let mut client = open_hook_pipe(&pipe).await;

    let mut request = [0u8; 32];
    request[0..4].copy_from_slice(b"BAD!");
    client.write_all(&request).await.unwrap();
    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5R1");
    assert_eq!(response[5], 3);

    agent.shutdown().await;
}

#[cfg(windows)]
async fn open_hook_pipe(path: &str) -> NamedPipeClient {
    for _ in 0..100 {
        match ClientOptions::new().open(path) {
            Ok(client) => return client,
            Err(_) => sleep(Duration::from_millis(20)).await,
        }
    }
    panic!("无法连接 Hook 管道 {path}");
}

#[cfg(windows)]
fn dns_request_frame(domain: &str) -> Vec<u8> {
    let mut frame = Vec::with_capacity(8 + domain.len());
    frame.extend_from_slice(b"S5D1");
    frame.push(1);
    frame.push(domain.len() as u8);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(domain.as_bytes());
    frame
}

#[cfg(windows)]
#[tokio::test]
async fn control_pipe_reports_status_and_stop_ends_agent() {
    let mock = start_mock_upstream(false).await;
    let pipe = format!("{}-control", hook_pipe_name());
    let text = format!(
        r#"default_action = "proxy"
default_server = "mock"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
connect_timeout_seconds = 2
local_handshake_timeout_seconds = 3
max_connections = 32
recent_connections = 32
hook_ipc_enabled = true
hook_ipc_pipe = '{hook_pipe}'
control_ipc_enabled = true
control_ipc_pipe = '{pipe}'

[[servers]]
name = "mock"
host = "127.0.0.1"
port = {port}
username = "alice"
"#,
        hook_pipe = hook_pipe_name(),
        port = mock.addr.port(),
    );
    let config = ClientConfig::parse_str(&text).unwrap();
    let agent = start_agent(config, credentials()).await;

    let (status, payload) =
        client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS)
            .await
            .expect("status 请求失败");
    assert_eq!(status, client_agent::control::RESPONSE_OK);
    let text = payload.expect("status 响应缺少文本");
    assert!(
        text.contains(&format!("pid={}", std::process::id())),
        "{text}"
    );
    assert!(text.contains("活跃连接"), "{text}");

    let (status, _) = client_agent::control::request(&pipe, client_agent::control::COMMAND_STOP)
        .await
        .expect("stop 请求失败");
    assert_eq!(status, client_agent::control::RESPONSE_OK);

    // stop 后 agent.run() 应该结束，避免测试挂起。
    timeout(Duration::from_secs(5), agent.shutdown())
        .await
        .expect("stop 后 agent 未退出");
    // 管道已随 agent 关闭，后续请求报错。
    assert!(
        client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS)
            .await
            .is_err()
    );
}

#[cfg(windows)]
#[tokio::test]
async fn control_pipe_rejects_bad_frame_without_dying() {
    let mock = start_mock_upstream(false).await;
    let pipe = format!("{}-control-bad", hook_pipe_name());
    let text = format!(
        r#"default_action = "proxy"
default_server = "mock"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
max_connections = 8
recent_connections = 8
control_ipc_enabled = true
control_ipc_pipe = '{pipe}'

[[servers]]
name = "mock"
host = "127.0.0.1"
port = {port}
username = "alice"
"#,
        port = mock.addr.port(),
    );
    let config = ClientConfig::parse_str(&text).unwrap();
    let agent = start_agent(config, credentials()).await;

    let mut client = loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe) {
            Ok(client) => break client,
            Err(_) => sleep(Duration::from_millis(20)).await,
        }
    };
    use tokio::io::AsyncWriteExt as _;
    let mut bad = [0u8; 8];
    bad[0..4].copy_from_slice(b"BAD!");
    client.write_all(&bad).await.unwrap();
    let mut response = [0u8; 8];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5C2");
    assert_eq!(response[5], client_agent::control::RESPONSE_BAD_REQUEST);

    // agent 仍存活：status 正常返回。
    let (status, _) = client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS)
        .await
        .expect("畸形帧后 status 失败");
    assert_eq!(status, client_agent::control::RESPONSE_OK);

    agent.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn hook_pipe_dns_allocates_fake_ip_and_rejects_literals() {
    let mock = start_mock_upstream(false).await;
    let pipe = hook_pipe_name();
    let agent = start_agent(hook_config(mock.addr, &pipe), credentials()).await;

    let mut client = open_hook_pipe(&pipe).await;
    client
        .write_all(&dns_request_frame("Example.Test"))
        .await
        .unwrap();
    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5A1");
    assert_eq!(response[4], 1);
    assert_eq!(response[5], 0);
    let octets = [response[8], response[9], response[10], response[11]];
    assert_eq!(octets[0], 198);
    assert!(
        octets[1] == 18 || octets[1] == 19,
        "假 IP 不在 198.18.0.0/15: {octets:?}"
    );
    drop(client);

    // IP 字面量不需要假 IP，返回请求无效。
    let mut client = open_hook_pipe(&pipe).await;
    client
        .write_all(&dns_request_frame("192.0.2.1"))
        .await
        .unwrap();
    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5A1");
    assert_eq!(response[5], 1);

    agent.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn hook_pipe_connect_restores_domain_for_upstream() {
    let mut mock = start_mock_upstream(false).await;
    let pipe = hook_pipe_name();
    let agent = start_agent(hook_config(mock.addr, &pipe), credentials()).await;

    let mut client = open_hook_pipe(&pipe).await;
    client
        .write_all(&dns_request_frame("example.test"))
        .await
        .unwrap();
    let mut dns_response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut dns_response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dns_response[5], 0);
    let fake_ip = std::net::Ipv4Addr::new(
        dns_response[8],
        dns_response[9],
        dns_response[10],
        dns_response[11],
    );
    drop(client);

    let mut client = open_hook_pipe(&pipe).await;
    let mut request = [0u8; 32];
    request[0..4].copy_from_slice(b"S5G1");
    request[4] = 1;
    request[5] = 4;
    request[6..8].copy_from_slice(&80u16.to_be_bytes());
    request[8..12].copy_from_slice(&fake_ip.octets());
    client.write_all(&request).await.unwrap();

    let mut response = [0u8; 32];
    timeout(Duration::from_secs(2), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&response[0..4], b"S5R1");
    assert_eq!(response[5], 0);
    let port = u16::from_be_bytes([response[6], response[7]]);
    let nonce = &response[8..24];

    // nonce 经管道回传，rendezvous 连接直接承载数据。
    client.write_all(nonce).await.unwrap();
    drop(client);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(b"hook").await.unwrap();
    let mut echoed = [0u8; 4];
    timeout(Duration::from_secs(2), stream.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"hook");

    // 上游收到的是域名 ATYP 而非假 IP，服务端才能远程解析。
    let request = timeout(Duration::from_secs(1), mock.requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.target, "example.test:80");

    drop(stream);
    let record = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = agent.tracker.snapshot().recent.into_iter().next() {
                if record.state != ConnectionState::Failed {
                    break record;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(record.target, "example.test:80");

    agent.shutdown().await;
}
