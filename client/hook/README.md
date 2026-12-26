# M1 Windows Hook 原型

这是受控验证用的最小 x64 Hook，不是可直接分发的产品组件。

## 范围

- 仅 Windows 10/11 x64。
- Hook 主模块 IAT 的 `connect`、`WSAConnect`、`WSAIoctl`；经 `WSAIoctl` 替换应用取得的
  `ConnectEx` 函数指针（支持 ConnectEx 初始数据，要求 OVERLAPPED——ConnectEx 本身的要求）。
- 运行时加载覆盖：拦截 `LoadLibraryW/A/ExW/ExA`，加载完成后对新模块 IAT 应用全部 Hook；
  注入时已加载的模块一并补丁，但**注入前已存在的连接不接管**。
- 通过 `GetProcAddress` 直接取得函数指针（绕过 IAT）的调用不可见。
- Hook 主模块 IAT 的 `getaddrinfo`、`GetAddrInfoW`：域名解析请求经命名管道交给 agent，返回
  198.18.0.0/15 内的假 IP；后续 connect 到假 IP 时由 agent 还原域名，使域名规则和上游远程
  解析生效（D5 修订，设计见 `tmp/plan/dns-hook-design.md`）。
- `GetAddrInfoExW`（异步）、`gethostbyname`（遗留）、`DnsQuery_*` 直用、非 ASCII（IDN）域名、
  纯 AF_INET6 请求、应用内置 DoH 和硬编码 IP 不拦截，行为与无 Hook 一致。
- agent 未运行或 DNS 请求失败时 `getaddrinfo` 返回 `WSAHOST_NOT_FOUND`，失败关闭，不本地兜底解析。
- 只拦截 `AF_INET`/`AF_INET6`、`SOCK_STREAM`，跳过回环目标。
- 依赖常驻 `socks5-client run` 的命名管道 `\\.\pipe\socks5-gateway-client`。
- DLL 固定使用上述默认管道名；M1 修改 `hook_ipc_pipe` 后必须同步修改 `src/hook.cpp` 并重新构建。
- 不做 UDP、QUIC、DoH/DoT、驱动、TUN 或路由表修改；UDP/QUIC 不处理是已确认的最终行为（见“已知限制”）。
- 管道不可用、agent 未运行或规则阻断时返回连接错误，**不回退直连**。

## 构建

在 Windows 构建机：

```bat
cd D:\socks5gateway
scripts\build-hook-windows.cmd
```

默认使用 `C:\BuildTools`；可用 `VS_INSTALL` 指向其他 Visual Studio/Build Tools 根目录。
输出：

```text
build\hook\bin\socks5hook.dll
build\hook\bin\socks5-hook-launcher.exe
build\hook\bin\hook-test-target.exe
```

## 受控运行

先启动 agent（配置中启用 `hook_ipc_enabled = true`），再注入测试程序：

```bat
build\hook\bin\socks5-hook-launcher.exe --wait ^
  --dll build\hook\bin\socks5hook.dll ^
  -- build\hook\bin\hook-test-target.exe 203.0.113.10 80
```

`hook-test-target.exe <ip> <port>` 只做阻塞 `connect`、发送 `PING`、等待回显；
成功输出 `HOOK_OK`。加 `--http <host>` 时改为发送 `GET /`，响应以 `HTTP/` 开头即输出
`HOOK_OK_HTTP <状态行>`，用于验证经真实服务端的代理链路。
`hook-test-target --dns <host> <port>` 走 `getaddrinfo`（Hook 下返回假 IP，输出 `RESOLVED` 行）
再 connect 并发 HTTP 请求，成功输出 `HOOK_OK_DNS`，用于验证 DNS 拦截与域名代理链路。

launcher 以 `CREATE_SUSPENDED` 启动目标，注入 DLL 后等待
`Local\socks5gateway-hook-ready-<pid>` 事件；事件由 DLL 在 `connect` IAT 安装成功后设置。
超时会终止目标，不会让它无 Hook 继续运行。

## 已验证

在 Windows 构建机 `172.20.10.4` 上实测：

- 直连：测试目标经 agent 连接 macOS 回显服务，输出 `HOOK_OK`，agent 日志记录应用路径和 PID。
- 阻断：`default_action = "block"` 时目标 `connect` 失败，agent 记录 `action=block`。
- 应用规则：`apps = ["*/hook-test-target.exe"]` 命中 `hook-app-block`，目标无法直连回显服务。
- agent 未运行：目标 `connect` 失败，没有回退直连。
- 2026-10-24 新增：`hook_pipe_relays_to_real_server` 通过——受控目标经 Hook DLL、命名管道、
  agent 上游 SOCKS5 认证和真实 socks5-gateway 完成 HTTP 请求；连接记录为 `proxy`、命中规则、
  应用身份正确。`hook-test-target.exe` 的 `--http` 模式会读到 EOF 再关闭，避免残留数据触发 RST。
- 2026-10-24 新增（D5 修订）：DNS 拦截——`--dns` 模式实测 `getaddrinfo` 返回 198.18/15 假 IP
  （输出 `RESOLVED 198.18.x`），connect 后 agent 还原域名，按**域名**经真实服务端完成 HTTP 请求
  （`HOOK_OK_DNS`）；`hook_pipe_relays_to_real_server` 支持 `SOCKS5_TEST_HOOK_TARGET=example.com:80`
  走域名模式。`hook_pipe_dns_allocates_fake_ip_and_rejects_literals`、
  `hook_pipe_connect_restores_domain_for_upstream` 覆盖管道协议。

Rust 集成测试还覆盖了管道代理、阻断、畸形帧和应用身份记录：

```bat
cargo test -p client-agent --test integration hook_pipe
```

经真实服务端的 Hook 代理链路是单独的 ignored 测试（需要临时容器/用户和
`SOCKS5_TEST_HOOK_BIN_DIR` 指向 Hook 构建输出，详见 `docs/CLIENT.md`）：

```bat
set SOCKS5_TEST_HOOK_BIN_DIR=D:\socks5gateway\build\hook\bin
scripts\build-windows.cmd test -p client-agent --test real_server hook_pipe_relays_to_real_server -- --ignored --nocapture
```

## 已知限制

- 延迟加载（delayimp 的 IAT 惰性解析）与 `GetProcAddress` 直取指针不可见；x86 不在 M1。
  非阻塞 `connect`（`WSAEWOULDBLOCK` 原样返回）、`ConnectEx`（重叠 I/O）与运行时加载 DLL
  的 IAT 补丁已支持。
- DNS 拦截只覆盖 `getaddrinfo`/`GetAddrInfoW`；`GetAddrInfoExW`、`DnsQuery_*`、`gethostbyname`、
  非 ASCII 域名、应用内置 DoH（如浏览器“安全 DNS”）和硬编码 IP 不拦截，域名规则对这些目标不生效。
- 假 IP 段 `198.18.0.0/15` 内的地址不再对应真实目标；`ips` 规则对假 IP 无意义，域名目标用 `domains` 规则。
- 目标只有 IP 时（未经拦截的解析路径）域名规则不会因反查而命中。
- 命名管道以显式 DACL 创建（SDDL `D:P(A;;GA;;;<当前用户 SID>)`，仅当前用户可访问）；2026-10-24
  改动并随管道集成测试在 Windows 实机回归通过（对其他用户的拒绝路径未单独测试）。
- UDP/QUIC 不会被拦截，也不会被阻断。这是已确认的最终策略（D5：不做处理），不是待实现项：这些流量不经代理也不被阻断，应用可能经直发 UDP/QUIC 绕过代理。不要把此原型当作完整流量接管。
- DLL 只创建就绪事件，不持有代理凭据；规则、上游认证和连接都由 agent 完成。
