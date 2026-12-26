use std::io::{self, BufRead};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use client_agent::{Agent, AgentSettings, AuthCooldown, UpstreamClient};
use client_core::{Action, AppIdentity, ClientConfig, Engine, MatchContext, RuleConfig, Target};
use client_platform::{system_store, CredentialError, CredentialStore};
use secrecy::ExposeSecret;
use time::format_description::well_known::Rfc3339;
use tokio_util::sync::CancellationToken;

use crate::cli::{
    Cli, Command, CredentialArgs, CredentialCommand, CredentialSetArgs, CredentialTargetArgs,
    ExplainArgs, RunArgs, TestArgs,
};
use crate::logging;

pub async fn dispatch(cli: Cli) -> Result<()> {
    let Cli {
        config,
        log_level,
        command,
    } = cli;

    match command {
        Command::Run(args) => run(&config, log_level.as_deref(), args).await,
        Command::Start => start(&config).await,
        Command::Stop => stop(&config).await,
        Command::Status => status(&config).await,
        Command::Agent => resident_agent(&config, log_level.as_deref()).await,
        Command::Check => check(&config),
        Command::Explain(args) => explain(&config, args),
        Command::Test(args) => test(&config, log_level.as_deref(), args).await,
        Command::Credential(args) => credential(&config, args),
    }
}

async fn run(config_path: &Path, log_level: Option<&str>, args: RunArgs) -> Result<()> {
    let config = load_config(config_path)?;
    logging::init(log_level.unwrap_or(&config.agent.log_level))?;

    let store = system_store();
    let credentials = client_agent::resolve_credentials(&config, store.as_ref())?;
    let agent = Agent::bind(&config, credentials).await?;
    let tracker = agent.tracker();

    println!("本地 SOCKS5: {}", agent.socks5_local_addr());
    match agent.http_local_addr() {
        Some(addr) => println!("本地 HTTP CONNECT: {addr}"),
        None => println!("本地 HTTP CONNECT: 已禁用"),
    }
    if config.agent.local_auth_token.is_none() {
        println!("警告: 未启用本地入口认证，仅依赖回环监听。");
    }
    println!("按 Ctrl+C 停止。");

    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    tokio::spawn(async move {
        match tokio::signal::ctrl_c().await {
            Ok(()) => signal_cancel.cancel(),
            Err(error) => eprintln!("监听 Ctrl+C 失败: {error}"),
        }
    });

    if let Some(seconds) = args.run_for_seconds {
        let timer_cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            timer_cancel.cancel();
        });
        println!("将在 {seconds} 秒后自动停止。");
    }

    agent.run(cancel).await?;

    let snapshot = tracker.snapshot();
    println!(
        "已停止: 活跃 {}，累计 {}，保留最近 {} 条连接记录。",
        snapshot.active,
        snapshot.total,
        snapshot.recent.len()
    );
    for record in snapshot.recent.iter().rev().take(5) {
        println!(
            "  {} {} {} up={} down={} {}ms",
            format_time(record.started_at),
            record.target,
            record.state.as_str(),
            record.bytes_up,
            record.bytes_down,
            record.duration_ms
        );
    }

    Ok(())
}

/// 拉起常驻 agent：以分离方式重新执行自身 `agent` 子命令，等待控制管道就绪。
#[cfg(windows)]
async fn start(config_path: &Path) -> Result<()> {
    let config = load_config(config_path)?;
    if !config.agent.control_ipc_enabled {
        bail!("配置中 agent.control_ipc_enabled = false，无法使用 start/stop/status");
    }

    let pipe = config.agent.control_ipc_pipe.clone();

    // 已有 agent 在运行（前台 run 或常驻进程共用控制管道）则不再拉起。
    if matches!(
        client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS).await,
        Ok((client_agent::control::RESPONSE_OK, _))
    ) {
        bail!("已有 agent 在运行（控制管道 {pipe} 可用）；如需重启请先 stop。");
    }

    let exe = std::env::current_exe().context("定位当前可执行文件失败")?;
    let mut command = std::process::Command::new(&exe);
    command
        .arg("agent")
        .arg("--config")
        .arg(config_path)
        .arg("--log-level")
        .arg(&config.agent.log_level);
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .with_context(|| format!("启动常驻 agent 失败: {}", exe.display()))?;

    // 轮询控制管道直到 agent 就绪。
    let started = Instant::now();
    loop {
        match client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS).await {
            Ok((client_agent::control::RESPONSE_OK, Some(text))) => {
                println!("常驻 agent 已启动（{}）", text.lines().next().unwrap_or(""));
                return Ok(());
            }
            Ok((code, message)) => {
                bail!(
                    "常驻 agent 状态异常: code={code} {}",
                    message.unwrap_or_default()
                );
            }
            Err(error) => {
                if started.elapsed() > Duration::from_secs(15) {
                    return Err(error).context("等待常驻 agent 就绪超时");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(not(windows))]
async fn start(_config_path: &Path) -> Result<()> {
    bail!("start/stop/status 目前仅支持 Windows")
}

#[cfg(windows)]
async fn stop(config_path: &Path) -> Result<()> {
    let pipe = load_config(config_path)?.agent.control_ipc_pipe;
    match client_agent::control::request(&pipe, client_agent::control::COMMAND_STOP).await? {
        (client_agent::control::RESPONSE_OK, _) => {
            println!("已发送停止命令，agent 正在退出。");
            Ok(())
        }
        (code, message) => bail!("停止失败: code={code} {}", message.unwrap_or_default()),
    }
}

#[cfg(not(windows))]
async fn stop(_config_path: &Path) -> Result<()> {
    bail!("start/stop/status 目前仅支持 Windows")
}

#[cfg(windows)]
async fn status(config_path: &Path) -> Result<()> {
    let pipe = load_config(config_path)?.agent.control_ipc_pipe;
    match client_agent::control::request(&pipe, client_agent::control::COMMAND_STATUS).await? {
        (client_agent::control::RESPONSE_OK, Some(text)) => {
            println!("{text}");
            Ok(())
        }
        (code, message) => bail!("查询状态失败: code={code} {}", message.unwrap_or_default()),
    }
}

#[cfg(not(windows))]
async fn status(_config_path: &Path) -> Result<()> {
    bail!("start/stop/status 目前仅支持 Windows")
}

/// `agent` 子命令：常驻进程入口。与 run 的区别是不绑定终端生命周期，
/// 由控制管道 stop 或进程信号结束。
async fn resident_agent(config_path: &Path, log_level: Option<&str>) -> Result<()> {
    let config = load_config(config_path)?;
    logging::init(log_level.unwrap_or(&config.agent.log_level))?;

    let store = system_store();
    let credentials = client_agent::resolve_credentials(&config, store.as_ref())?;
    let agent = Agent::bind(&config, credentials).await?;

    info_ready(&agent, &config);
    let shutdown = CancellationToken::new();
    agent.run(shutdown).await?;
    Ok(())
}

#[cfg(windows)]
fn info_ready(agent: &Agent, config: &ClientConfig) {
    use tracing::info;
    info!(
        socks5 = %agent.socks5_local_addr(),
        http = ?agent.http_local_addr(),
        control = %config.agent.control_ipc_pipe,
        "常驻 agent 已就绪"
    );
}

#[cfg(not(windows))]
fn info_ready(_agent: &Agent, _config: &ClientConfig) {}

fn check(config_path: &Path) -> Result<()> {
    let config = load_config(config_path)?;
    let engine = Engine::compile(&config)?;
    let settings = AgentSettings::from_config(&config)?;

    println!("配置: {}", config_path.display());
    println!("本地 SOCKS5: {}", settings.socks5_addr);
    match settings.http_addr {
        Some(addr) => println!("本地 HTTP CONNECT: {addr}"),
        None => println!("本地 HTTP CONNECT: 已禁用"),
    }
    println!(
        "本地认证: {}",
        if settings.local_auth_token.is_some() {
            "已启用"
        } else {
            "未启用（警告：同一用户的其他本机进程可能使用该代理）"
        }
    );

    match engine.default_action() {
        Action::Proxy => println!(
            "默认动作: proxy -> {}",
            engine.default_server().unwrap_or("-")
        ),
        action => println!("默认动作: {action}"),
    }

    println!("服务器: {}", config.servers.len());
    for server in &config.servers {
        println!(
            "  - {}: {}:{}, 用户 {}, 凭据 {}",
            server.name,
            server.host,
            server.port,
            server.username,
            server.effective_credential_target()
        );
    }

    println!("规则: {}", config.rules.len());
    if config.rules.is_empty() {
        println!("  （无）");
    }
    for (index, rule) in config.rules.iter().enumerate() {
        let action = match rule.action {
            Action::Proxy => format!("proxy -> {}", rule.server.as_deref().unwrap_or("-")),
            other => other.to_string(),
        };
        println!(
            "  [{}] {} {} {}（{}）",
            index,
            if rule.enabled { "启用" } else { "禁用" },
            rule.name,
            action,
            format_conditions(rule)
        );
    }

    Ok(())
}

fn explain(config_path: &Path, args: ExplainArgs) -> Result<()> {
    if args.pid.is_some() && args.app.is_none() {
        bail!("--pid 需要与 --app 一起使用");
    }

    let config = load_config(config_path)?;
    let engine = Engine::compile(&config)?;
    let target = Target::parse(&args.host, args.port)?;
    let app = args.app.as_ref().map(|path| {
        let identity = AppIdentity::new(path.as_path());
        match args.pid {
            Some(pid) => identity.with_pid(pid),
            None => identity,
        }
    });
    let context = MatchContext::for_target(&target, app.as_ref());
    let evaluation = engine.evaluate(&context);

    println!("目标: {target}");
    if let Some(app) = &app {
        match app.pid {
            Some(pid) => println!("应用: {} (pid {pid})", app.path.display()),
            None => println!("应用: {}", app.path.display()),
        }
    }

    println!("规则:");
    if evaluation.traces.is_empty() {
        println!("  （无）");
    }
    for trace in &evaluation.traces {
        println!(
            "  [{}] {:<24} {}  {}",
            trace.index,
            trace.name,
            if trace.matched { "命中" } else { "未命中" },
            trace.detail
        );
    }

    match engine.default_action() {
        Action::Proxy => println!(
            "默认动作: proxy -> {}",
            engine.default_server().unwrap_or("-")
        ),
        action => println!("默认动作: {action}"),
    }

    let server = evaluation
        .decision
        .server
        .as_deref()
        .map(|server| format!(" -> {server}"))
        .unwrap_or_default();
    println!(
        "最终决策: {}{}（{}）",
        evaluation.decision.action, server, evaluation.decision.reason
    );

    Ok(())
}

async fn test(config_path: &Path, log_level: Option<&str>, args: TestArgs) -> Result<()> {
    let config = load_config(config_path)?;
    logging::init(log_level.unwrap_or(&config.agent.log_level))?;
    let engine = Engine::compile(&config)?;
    let server = engine
        .server(&args.server)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("未知服务器: {}", args.server))?;
    let target = Target::parse_authority(&args.target)
        .with_context(|| format!("目标地址无效: {}", args.target))?;

    let store = system_store();
    let credential = client_agent::resolve_server_credential(&server, store.as_ref())?;
    let connect_timeout =
        server.connect_timeout(Duration::from_secs(config.agent.connect_timeout_seconds));
    let cooldowns = Arc::new(AuthCooldown::new(Duration::ZERO));
    let client = UpstreamClient::new(server.clone(), credential, connect_timeout, cooldowns);

    let started = Instant::now();
    match client.connect(&target).await {
        Ok(_stream) => {
            println!(
                "成功: {} -> {}（{} ms）",
                server.name,
                target,
                started.elapsed().as_millis()
            );
            Ok(())
        }
        Err(error) => {
            Err(error).with_context(|| format!("测试服务器 {} -> {} 失败", server.name, target))
        }
    }
}

fn credential(config_path: &Path, args: CredentialArgs) -> Result<()> {
    match args.command {
        CredentialCommand::Set(args) => credential_set(config_path, args),
        CredentialCommand::Delete(args) => credential_delete(config_path, args),
        CredentialCommand::Status(args) => credential_status(config_path, args),
        CredentialCommand::Doctor => credential_doctor(),
    }
}

fn credential_set(config_path: &Path, args: CredentialSetArgs) -> Result<()> {
    let (target, username) = match (args.target.as_deref(), args.server.as_deref()) {
        (Some(_), Some(_)) => bail!("--target 与 --server 只能选一个"),
        (Some(target), None) => {
            let username = args
                .username
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("使用 --target 时必须提供 --username"))?;
            (target.to_string(), username.to_string())
        }
        (None, Some(server_name)) => {
            let server = find_server(config_path, server_name)?;
            if let Some(username) = args.username.as_deref() {
                if username != server.username {
                    bail!(
                        "--username {:?} 与配置中服务器 {} 的用户名 {:?} 不一致",
                        username,
                        server.name,
                        server.username
                    );
                }
            }
            (server.effective_credential_target(), server.username)
        }
        (None, None) => bail!("需要 --target 或 --server"),
    };

    let password = read_password(args.stdin)?;
    let store = system_store();
    store
        .set(&target, &username, &password)
        .with_context(|| format!("保存凭据 {target} 失败"))?;
    println!("已保存凭据: {target}（用户 {username}）");
    Ok(())
}

fn credential_delete(config_path: &Path, args: CredentialTargetArgs) -> Result<()> {
    let target = target_from_args(config_path, &args)?;
    let store = system_store();
    match store.delete(&target) {
        Ok(()) => {
            println!("已删除凭据: {target}");
            Ok(())
        }
        Err(CredentialError::NotFound(_)) => {
            println!("凭据不存在: {target}");
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("删除凭据 {target} 失败")),
    }
}

fn credential_status(config_path: &Path, args: CredentialTargetArgs) -> Result<()> {
    let target = target_from_args(config_path, &args)?;
    let store = system_store();
    match store.get(&target) {
        Ok(stored) => {
            println!("已保存: {target}（用户 {}）", stored.username);
            Ok(())
        }
        Err(CredentialError::NotFound(_)) => {
            println!("未保存: {target}");
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("读取凭据 {target} 失败")),
    }
}

fn credential_doctor() -> Result<()> {
    run_credential_doctor(system_store().as_ref())
}

fn run_credential_doctor(store: &dyn CredentialStore) -> Result<()> {
    let suffix = unique_test_suffix();
    let target = format!("socks5-gateway-client/doctor/{suffix}");
    let username = "doctor";
    let secret = format!("doctor-{suffix}");

    println!("凭据管理器自检: {target}");
    println!("  1/4 写入临时凭据...");
    store
        .set(&target, username, &secret)
        .with_context(|| format!("写入临时凭据 {target} 失败"))?;

    let outcome = (|| -> Result<()> {
        println!("  2/4 读取并校验...");
        let stored = store
            .get(&target)
            .with_context(|| format!("读取临时凭据 {target} 失败"))?;
        if stored.username != username {
            bail!(
                "临时凭据用户名不一致: 期望 {username:?}，实际 {:?}",
                stored.username
            );
        }
        if stored.secret.expose_secret().as_str() != secret.as_str() {
            bail!("临时凭据内容不一致；请勿使用该凭据");
        }

        println!("  3/4 删除临时凭据...");
        store
            .delete(&target)
            .with_context(|| format!("删除临时凭据 {target} 失败"))?;

        println!("  4/4 确认删除...");
        match store.get(&target) {
            Err(CredentialError::NotFound(_)) => Ok(()),
            Ok(_) => {
                let _ = store.delete(&target);
                bail!("临时凭据删除后仍可读取")
            }
            Err(error) => Err(error).with_context(|| format!("确认临时凭据 {target} 已删除失败")),
        }
    })();

    if outcome.is_err() {
        if let Err(cleanup) = store.delete(&target) {
            if !matches!(cleanup, CredentialError::NotFound(_)) {
                eprintln!("警告: 清理临时凭据 {target} 失败: {cleanup}");
            }
        }
    }
    outcome?;

    println!("凭据管理器自检通过（写入、读取、删除均正常）。");
    Ok(())
}

fn unique_test_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

fn target_from_args(config_path: &Path, args: &CredentialTargetArgs) -> Result<String> {
    match (args.target.as_deref(), args.server.as_deref()) {
        (Some(_), Some(_)) => bail!("--target 与 --server 只能选一个"),
        (Some(target), None) => Ok(target.to_string()),
        (None, Some(server_name)) => {
            Ok(find_server(config_path, server_name)?.effective_credential_target())
        }
        (None, None) => bail!("需要 --target 或 --server"),
    }
}

fn find_server(config_path: &Path, name: &str) -> Result<client_core::ServerConfig> {
    let config = load_config(config_path)?;
    config
        .servers
        .into_iter()
        .find(|server| server.name == name)
        .ok_or_else(|| anyhow::anyhow!("未知服务器: {name}"))
}

fn read_password(from_stdin: bool) -> Result<String> {
    if from_stdin {
        let stdin = io::stdin();
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .context("读取标准输入失败")?;
        let password = line.trim_end_matches(['\r', '\n']).to_string();
        if password.is_empty() {
            bail!("标准输入为空");
        }
        return Ok(password);
    }

    let first = rpassword::prompt_password("代理密码: ").context("读取密码失败")?;
    let second = rpassword::prompt_password("再次输入: ").context("读取密码失败")?;
    if first != second {
        bail!("两次输入不一致");
    }
    if first.is_empty() {
        bail!("密码不能为空");
    }
    Ok(first)
}

fn load_config(path: &Path) -> Result<ClientConfig> {
    ClientConfig::load(path).with_context(|| format!("加载配置 {} 失败", path.display()))
}

fn format_conditions(rule: &RuleConfig) -> String {
    let mut parts = Vec::new();
    if !rule.apps.is_empty() {
        parts.push(format!("apps=[{}]", rule.apps.join(", ")));
    }
    if !rule.domains.is_empty() {
        parts.push(format!("domains=[{}]", rule.domains.join(", ")));
    }
    if !rule.ips.is_empty() {
        parts.push(format!("ips=[{}]", rule.ips.join(", ")));
    }
    if !rule.ports.is_empty() {
        parts.push(format!("ports=[{}]", rule.ports.join(", ")));
    }
    if parts.is_empty() {
        "全部目标".into()
    } else {
        parts.join(" AND ")
    }
}

fn format_time(value: time::OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_platform::MemoryCredentialStore;

    #[test]
    fn doctor_roundtrip_with_memory_store() {
        let store = MemoryCredentialStore::new();
        run_credential_doctor(&store).unwrap();
    }
}
