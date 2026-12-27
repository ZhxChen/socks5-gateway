# socks5-client

`socks5-gateway` 的 Windows 10/11 x64 客户端，提供 GPUI 桌面界面、CLI、本地 SOCKS5/HTTP CONNECT 入口、按应用分流、WinDivert 透明代理和 x64 Hook 快捷启动。

## 下载和升级

从 [GitHub Releases](https://github.com/zhxchen/socks5-gateway/releases) 下载对应版本的 Windows x64 ZIP，核对同页 SHA256SUMS 后完整解压。启动 `socks5-client-ui.exe`，在“文件”中新建配置或导入管理员提供的 `.s5profile`。启用透明代理需要管理员权限。应用本身未签名，WinDivert 驱动使用官方签名版本。详见[随包说明](README.txt)。

升级时先退出旧版，再解压到新目录。保留旧版直到确认新版本可以读取原有受保护配置。各版本需要使用相同的发行密钥，普通开发构建生成的临时密钥不能保证互通。密钥嵌入可执行文件，无法防范控制本机的用户。请勿在配置中分发管理员 Token 或密码。

历史验证（M1 阶段）：Windows 原生构建通过，`cargo test --workspace --all-targets` 的 74 个测试通过、3 个真实服务端测试默认 ignored（含 Hook 经真实服务端的 IP/域名代理链路测试，单独执行通过）。`cargo fmt --check` 和 `cargo clippy -- -D warnings` 已通过。受控 Hook 冒烟覆盖直连、阻断、应用规则和 agent 未运行失败关闭；Hook 命名管道以“仅当前用户”的显式 DACL 创建。支持常驻 agent：`socks5-client start/stop/status` 经控制命名管道管理（Windows）。

## Windows 构建

需要 Rust MSVC 工具链、Visual Studio Build Tools（C++ 生成工具 + Windows SDK）和 `vswhere`。脚本也支持回退到 `C:\BuildTools`：

```bat
scripts\build-windows.cmd check --workspace --all-targets
scripts\build-windows.cmd test --workspace --all-targets
scripts\build-windows.cmd build --workspace
```

生成 `target\debug\socks5-client.exe`。

Hook 原型（x64）单独构建：

```bat
scripts\build-hook-windows.cmd
```

生成 `build\hook\bin\socks5hook.dll`、`socks5-hook-launcher.exe` 和 `hook-test-target.exe`。
默认使用 `C:\BuildTools`，可用 `VS_INSTALL` 覆盖。构建、运行和限制见 [hook/README.md](hook/README.md)。

格式与 lint（需要 Rust 组件 `rustfmt`、`clippy`）：

```bat
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

## 快速开始

```bat
copy configs\client.example.toml client.toml
rem 修改 client.toml 中的 servers[].host / username

socks5-client check --config client.toml
socks5-client credential doctor
socks5-client credential set --server home --config client.toml
socks5-client run --config client.toml
```

本地入口默认：

- SOCKS5：`127.0.0.1:1081`
- HTTP CONNECT：`127.0.0.1:1082`
- Hook IPC：默认关闭；启用后 agent 创建 `\\.\pipe\socks5-gateway-client`

Windows PowerShell 5.1 若把中文显示为乱码，先执行 `chcp 65001` 并设置 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)`；显示方框则改用带中文字形的终端字体。

密码保存在 Windows Credential Manager，不写入 TOML。凭据管理器需要交互式桌面会话；`credential doctor` 和 `credential set/status/delete` 已在本机交互式桌面验证，通过 SSH 运行时仍可能收到错误码 `1312`。

## 常用命令

```bat
socks5-client explain --host example.com --port 443 --config client.toml
socks5-client test --server home --target example.com:80 --config client.toml
socks5-client credential status --server home --config client.toml
socks5-client credential doctor
socks5-client run --config client.toml --run-for-seconds 30
```

M1 Hook 受控启动：

```bat
build\hook\bin\socks5-hook-launcher.exe --wait ^
  --dll build\hook\bin\socks5hook.dll ^
  -- build\hook\bin\hook-test-target.exe <目标 IP> <端口>
```

先在配置中设置 `hook_ipc_enabled = true` 并启动 agent。Hook 只处理 x64 TCP 的
`connect`/`WSAConnect`；`ConnectEx`、非阻塞/重叠 I/O、UDP/QUIC 和运行时加载 DLL 不在 M1 范围。

`credential doctor` 会创建、读取并删除一个唯一的临时凭据，验证 Windows Credential Manager 的完整往返；它不会修改已有服务器凭据。SSH 会话通常会在写入阶段返回 `1312`，此时请在 Windows 桌面交互式会话中运行。

## 真实服务端测试

需要先有一个可用的测试服务端和临时用户。Windows 本机可用：

```powershell
.\scripts\test-real-server.ps1 -Upstream 172.20.10.21:11080 -Username clienttest
```

脚本从 `SOCKS5_TEST_PASSWORD` 读取密码；未设置时会安全提示输入，不把密码写入仓库。在 Docker 宿主机上，`scripts/test-real-server.sh` 可自动启动临时容器、创建临时用户、通过 SSH 运行 ignored 测试并清理容器。脚本假设客户端源码已同步到 `D:\socks5gateway`。

详细配置、规则语义、安全边界和验证记录见 [docs/CLIENT.md](../docs/CLIENT.md)（`docs/` 按当前仓库规则被忽略）。
