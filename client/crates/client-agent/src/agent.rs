use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use client_core::{ClientConfig, Engine};
use secrecy::ExposeSecret;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};

use crate::auth_cooldown::AuthCooldown;
use crate::credentials::ResolvedCredential;
use crate::fake_dns::FakeDns;
use crate::http_connect;
use crate::settings::AgentSettings;
use crate::socks5_local;
use crate::tracker::Tracker;

pub(crate) struct AgentContext {
    pub(crate) engine: Engine,
    pub(crate) settings: AgentSettings,
    pub(crate) credentials: CredentialHandle,
    pub(crate) tracker: Arc<Tracker>,
    #[cfg(windows)]
    pub(crate) resolver: crate::windivert::Resolver,
    pub(crate) fake_dns: Arc<FakeDns>,
    pub(crate) started_at: Instant,
    pub(crate) cancel: CancellationToken,
}

/// 本地代理 agent：绑定回环入口、执行规则并转发 TCP。
///
/// 当前版本由 CLI 进程内启动；Hook 通过命名管道访问同一 agent，但独立常驻
/// agent 进程和 CLI 控制 IPC 尚未拆分。
pub struct Agent {
    context: Arc<AgentContext>,
    socks5_listener: TcpListener,
    http_listener: Option<TcpListener>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    #[cfg(windows)]
    divert: Option<crate::windivert::Divert>,
}

impl Agent {
    pub async fn bind(
        config: &ClientConfig,
        credentials: HashMap<String, ResolvedCredential>,
    ) -> Result<Self> {
        let engine = Engine::compile(config)?;
        let settings = AgentSettings::from_config(config)?;
        validate_credentials(&engine, &credentials)?;

        let socks5_listener = TcpListener::bind(settings.socks5_addr)
            .await
            .with_context(|| {
                format!(
                    "本地 SOCKS5 入口 {} 无法启动，请检查端口是否被占用",
                    settings.socks5_addr
                )
            })?;
        let http_listener = match settings.http_addr {
            Some(addr) => Some(TcpListener::bind(addr).await.with_context(|| {
                format!("本地 HTTP CONNECT 入口 {addr} 无法启动，请检查端口是否被占用")
            })?),
            None => None,
        };

        let cancel = CancellationToken::new();
        let tracker = Arc::new(Tracker::new(settings.recent_connections));
        let credentials = CredentialHandle::new(credentials, settings.auth_failure_cooldown);
        let context = Arc::new(AgentContext {
            engine,
            settings,
            credentials,
            tracker,
            #[cfg(windows)]
            resolver: Default::default(),
            fake_dns: Arc::new(FakeDns::new()),
            started_at: Instant::now(),
            cancel: cancel.clone(),
        });

        #[cfg(not(windows))]
        if context.settings.transparent_proxy_enabled {
            bail!("透明代理仅支持 Windows 10/11 x64。");
        }
        #[cfg(windows)]
        let divert = if context.settings.transparent_proxy_enabled {
            Some(crate::windivert::Divert::bind(context.clone()).await?)
        } else {
            None
        };
        Ok(Self {
            #[cfg(windows)]
            divert,
            context,
            socks5_listener,
            http_listener,
            tasks: TaskTracker::new(),
            cancel,
        })
    }

    pub fn socks5_local_addr(&self) -> SocketAddr {
        self.socks5_listener
            .local_addr()
            .unwrap_or(self.context.settings.socks5_addr)
    }

    pub fn http_local_addr(&self) -> Option<SocketAddr> {
        self.http_listener
            .as_ref()
            .and_then(|listener| listener.local_addr().ok())
    }

    pub fn credentials(&self) -> CredentialHandle {
        self.context.credentials.clone()
    }

    pub fn tracker(&self) -> Arc<Tracker> {
        Arc::clone(&self.context.tracker)
    }

    pub async fn run(self, shutdown: CancellationToken) -> Result<()> {
        let Self {
            context,
            socks5_listener,
            http_listener,
            tasks,
            cancel,
            #[cfg(windows)]
            mut divert,
        } = self;

        if let Ok(addr) = socks5_listener.local_addr() {
            if !addr.ip().is_loopback() {
                warn!(%addr, "本地 SOCKS5 入口不在回环地址上，请确认访问控制");
            }
        }

        let limiter = Arc::new(Semaphore::new(context.settings.max_connections));
        #[cfg(windows)]
        if let Some(d) = divert.as_mut() {
            d.start(context.clone(), limiter.clone(), &tasks);
        }
        let socks5_task = tokio::spawn(accept_loop(
            socks5_listener,
            ListenerKind::Socks5,
            Arc::clone(&context),
            Arc::clone(&limiter),
            tasks.clone(),
            cancel.clone(),
        ));

        #[cfg(windows)]
        let hook_task = if context.settings.hook_ipc_enabled {
            let pipe = context.settings.hook_ipc_pipe.clone();
            let hook_context = Arc::clone(&context);
            let hook_limiter = Arc::clone(&limiter);
            let hook_tasks = tasks.clone();
            let hook_cancel = cancel.clone();
            Some(tokio::spawn(async move {
                if let Err(error) = crate::hook_ipc::serve(
                    pipe,
                    hook_context,
                    hook_limiter,
                    hook_tasks,
                    hook_cancel,
                )
                .await
                {
                    tracing::warn!(error = %error, "Hook 命名管道服务退出");
                }
            }))
        } else {
            None
        };

        let http_task = match http_listener {
            Some(listener) => {
                if let Ok(addr) = listener.local_addr() {
                    if !addr.ip().is_loopback() {
                        warn!(%addr, "本地 HTTP CONNECT 入口不在回环地址上，请确认访问控制");
                    }
                }
                Some(tokio::spawn(accept_loop(
                    listener,
                    ListenerKind::HttpConnect,
                    Arc::clone(&context),
                    Arc::clone(&limiter),
                    tasks.clone(),
                    cancel.clone(),
                )))
            }
            None => None,
        };

        #[cfg(windows)]
        let control_task: Option<tokio::task::JoinHandle<()>> = if context
            .settings
            .control_ipc_enabled
        {
            let pipe = context.settings.control_ipc_pipe.clone();
            let control_context = Arc::clone(&context);
            let control_shutdown = shutdown.clone();
            let control_cancel = cancel.clone();
            Some(tokio::spawn(async move {
                if let Err(error) =
                    crate::control::serve(pipe, control_context, control_shutdown, control_cancel)
                        .await
                {
                    tracing::warn!(error = %error, "控制管道服务退出");
                }
            }))
        } else {
            None
        };

        let interrupted = tokio::select! {_=shutdown.cancelled()=>false,_=cancel.cancelled()=>true};
        cancel.cancel();
        #[cfg(windows)]
        drop(divert);

        let _ = socks5_task.await;
        #[cfg(windows)]
        if let Some(task) = hook_task {
            let _ = task.await;
        }
        #[cfg(windows)]
        if let Some(task) = control_task {
            let _ = task.await;
        }
        if let Some(task) = http_task {
            let _ = task.await;
        }

        tasks.close();
        let _ = timeout(Duration::from_secs(5), tasks.wait()).await;
        if interrupted {
            bail!("透明代理意外停止，请检查驱动状态。");
        }
        info!("agent stopped");
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum ListenerKind {
    Socks5,
    HttpConnect,
}

async fn accept_loop(
    listener: TcpListener,
    kind: ListenerKind,
    context: Arc<AgentContext>,
    limiter: Arc<Semaphore>,
    tasks: TaskTracker,
    cancel: CancellationToken,
) {
    loop {
        let accepted = tokio::select! {
            _ = cancel.cancelled() => break,
            result = listener.accept() => result,
        };

        match accepted {
            Ok((stream, peer)) => {
                let permit = match limiter.clone().try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        warn!(%peer, "连接数达到上限，拒绝新连接");
                        drop(stream);
                        continue;
                    }
                };

                let context = Arc::clone(&context);
                tasks.spawn(async move {
                    let _permit = permit;
                    let result = match kind {
                        ListenerKind::Socks5 => socks5_local::serve(stream, peer, context).await,
                        ListenerKind::HttpConnect => {
                            http_connect::serve(stream, peer, context).await
                        }
                    };
                    if let Err(error) = result {
                        debug!(%peer, error = %error, "connection handler failed");
                    }
                });
            }
            Err(error) => {
                warn!(error = %error, "接受本地连接失败");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

fn validate_credentials(
    engine: &Engine,
    credentials: &HashMap<String, ResolvedCredential>,
) -> Result<()> {
    for server in engine.servers() {
        let credential = credentials
            .get(&server.name)
            .with_context(|| format!("服务器 {} 缺少已解析的凭据", server.name))?;
        if credential.username != server.username {
            bail!("服务器 {} 的凭据用户名与配置不一致", server.name);
        }
        let password_len = credential.password.expose_secret().len();
        if password_len == 0 || password_len > 255 {
            bail!("服务器 {} 的密码长度必须在 1..=255 字节之间", server.name);
        }
    }
    Ok(())
}

// 每次改密更换该服务器的冷却状态，旧请求的迟到失败不会影响新密码。
type Login = (ResolvedCredential, Arc<AuthCooldown>);
#[derive(Clone)]
pub struct CredentialHandle {
    entries: Arc<RwLock<HashMap<String, Login>>>,
    duration: Duration,
}
impl CredentialHandle {
    fn new(credentials: HashMap<String, ResolvedCredential>, duration: Duration) -> Self {
        let entries = credentials
            .into_iter()
            .map(|(name, c)| (name, (c, Arc::new(AuthCooldown::new(duration)))))
            .collect();
        Self {
            entries: Arc::new(RwLock::new(entries)),
            duration,
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<Login> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }
    pub fn update_password(&self, server: &str, username: &str, password: &str) -> bool {
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get_mut(server) else {
            return false;
        };
        if entry.0.username != username {
            return false;
        }
        *entry = (
            ResolvedCredential::new(username, password),
            Arc::new(AuthCooldown::new(self.duration)),
        );
        true
    }
}

#[test]
fn hot_password_replaces_only_matching_credentials() {
    let handle = CredentialHandle::new(
        HashMap::from([("node".into(), ResolvedCredential::new("alice", "before"))]),
        Duration::from_secs(30),
    );
    let old = handle.get("node").unwrap().1;
    old.mark_failure("node");
    assert!(!handle.update_password("node", "bob", "wrong"));
    assert!(handle.clone().update_password("node", "alice", "after!"));
    old.mark_failure("node");
    let (c, cooldown) = handle.get("node").unwrap();
    assert_eq!(c.password.expose_secret(), "after!");
    assert!(cooldown.remaining("node").is_none());
}
