use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "socks5-client",
    version,
    about = "socks5-gateway 客户端（本地 SOCKS5/HTTP CONNECT -> 远程 SOCKS5）",
    propagate_version = true
)]
pub struct Cli {
    /// TOML 配置文件路径
    #[arg(
        long,
        global = true,
        default_value = "client.toml",
        value_name = "PATH"
    )]
    pub config: PathBuf,

    /// 覆盖配置中的日志级别，例如 info、debug
    #[arg(long, global = true, value_name = "LEVEL")]
    pub log_level: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// 启动本地代理入口和转发核心（前台运行，Ctrl+C 停止）
    Run(RunArgs),
    /// 启动常驻 agent 后台进程（当前用户会话）
    Start,
    /// 停止常驻 agent
    Stop,
    /// 查询常驻 agent 状态和最近连接
    Status,
    /// 校验配置并打印摘要，不读取密码
    Check,
    /// 解释一个目标会命中哪条规则
    Explain(ExplainArgs),
    /// 测试代理服务器的 TCP、认证和 CONNECT
    Test(TestArgs),
    /// 管理 Windows 凭据管理器中的代理密码
    Credential(CredentialArgs),
    /// （内部）常驻 agent 进程入口，由 start 拉起
    #[command(hide = true)]
    Agent,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// 运行指定秒数后自动停止，便于脚本冒烟测试
    #[arg(long, value_name = "SECONDS")]
    pub run_for_seconds: Option<u64>,
}

#[derive(Debug, Args)]
pub struct ExplainArgs {
    /// 目标域名或 IP（IPv6 可写成 [::1]）
    #[arg(long, value_name = "HOST")]
    pub host: String,

    /// 目标端口
    #[arg(long, default_value_t = 443, value_name = "PORT")]
    pub port: u16,

    /// 应用可执行文件完整路径，用于测试应用规则
    #[arg(long, value_name = "PATH")]
    pub app: Option<PathBuf>,

    /// 应用 PID，需与 --app 一起使用
    #[arg(long, value_name = "PID")]
    pub pid: Option<u32>,
}

#[derive(Debug, Args)]
pub struct TestArgs {
    /// 配置中的服务器名称
    #[arg(long, value_name = "NAME")]
    pub server: String,

    /// 测试目标，格式 host:port 或 [IPv6]:port
    #[arg(long, value_name = "AUTHORITY")]
    pub target: String,
}

#[derive(Debug, Args)]
pub struct CredentialArgs {
    #[command(subcommand)]
    pub command: CredentialCommand,
}

#[derive(Debug, Subcommand)]
pub enum CredentialCommand {
    /// 保存或更新代理密码
    Set(CredentialSetArgs),
    /// 删除代理密码
    Delete(CredentialTargetArgs),
    /// 查询是否已保存（不打印密码）
    Status(CredentialTargetArgs),
    /// 用临时凭据自检 Windows 凭据管理器的写入、读取和删除
    Doctor,
}

#[derive(Debug, Args)]
pub struct CredentialSetArgs {
    /// 凭据目标名；与 --server 二选一
    #[arg(long, value_name = "TARGET")]
    pub target: Option<String>,

    /// 从配置中的服务器推导凭据目标名和用户名
    #[arg(long, value_name = "NAME")]
    pub server: Option<String>,

    /// 用户名；--server 模式下必须与配置一致
    #[arg(long, value_name = "USERNAME")]
    pub username: Option<String>,

    /// 从标准输入读取密码，供脚本使用
    #[arg(long)]
    pub stdin: bool,
}

#[derive(Debug, Args)]
pub struct CredentialTargetArgs {
    /// 凭据目标名；与 --server 二选一
    #[arg(long, value_name = "TARGET")]
    pub target: Option<String>,

    /// 从配置中的服务器推导凭据目标名
    #[arg(long, value_name = "NAME")]
    pub server: Option<String>,
}
