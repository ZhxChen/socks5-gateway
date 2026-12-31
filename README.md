# socks5-gateway

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

面向 Linux 部署的 SOCKS5 代理服务，提供用户管理、在线会话、流量统计，以及基于 Token 的管理 API / Web UI。服务端使用 Docker 部署，数据库使用 SQLite。配套 Windows 10/11 x64 客户端提供桌面界面和命令行入口。

## 下载和版本

在 [GitHub Releases](https://github.com/zhxchen/socks5-gateway/releases) 选择版本。当前最新正式版为 `v0.2.0`。

| 平台 | 获取方式 |
| --- | --- |
| Windows 10/11 x64 | 下载 `socks5-client-0.2.0-windows-x64.zip` 和 `SHA256SUMS` |
| Linux amd64 / arm64 | `docker pull ghcr.io/zhxchen/socks5-gateway:0.2.0` |

最新正式版发布时会同时更新镜像标签 `latest`，预发布版不会更新该标签。生产环境建议固定镜像版本。

## 功能特性

- 通过管理 Web UI 或基于 Token 认证的管理 API 创建、启用、禁用和删除用户。
- 可限制同一账号同时只从一个源 IP 接入，并设置流量配额、有效期和可用时段。
- 查看在线会话的来源 IP 和目标地址，按用户统计上下行流量及连接次数。

## 快速部署

1. 直接拉取 GitHub Actions 已构建好的最新镜像。

```bash
docker pull ghcr.io/zhxchen/socks5-gateway:latest
```

已发布镜像当前支持 `linux/amd64` 和 `linux/arm64`。

2. 直接用环境变量启动服务。

```bash
docker run -d \
  --name socks5-gateway \
  --network host \
  -e SOCKS5PROXY_PROXY_LISTEN=0.0.0.0:1080 \
  -e SOCKS5PROXY_ADMIN_LISTEN=0.0.0.0:8080 \
  -e SOCKS5PROXY_ADMIN_TOKEN=replace-with-a-secure-token \
  ghcr.io/zhxchen/socks5-gateway:latest
```

host 网络模式下不使用端口映射，实际监听地址由环境变量覆盖或镜像内默认配置决定。这里默认使用 host 网络，是为了减少 Docker NAT / 端口转发链路带来的额外开销，尽量降低代理转发路径上的性能损耗与网络时延。

3. 如需持久化数据，请用以下命令替代第 2 步，挂载数据库目录。

```bash
mkdir -p ./data
sudo chown -R 1000:1000 ./data

docker run -d \
  --name socks5-gateway \
  --network host \
  -e SOCKS5PROXY_ADMIN_TOKEN=replace-with-a-secure-token \
  -v "$(pwd)/data:/app/data" \
  ghcr.io/zhxchen/socks5-gateway:latest
```

容器内数据库默认使用 `/app/data/socks5proxy.db`，挂载 `/app/data` 后会自动在该目录创建并初始化 SQLite 文件。镜像默认以 UID 1000 的非 root 用户运行；如果宿主机 `./data` 目录没有对 UID 1000 开放写权限，SQLite 会报 `unable to open database file`，这时先执行 `sudo chown -R 1000:1000 ./data`。可用 `docker logs socks5-gateway` 查看日志。

4. 如需自行编译镜像，在本地构建。

```bash
docker build -t socks5-gateway:latest .
```

## 服务端入口说明

按第 2 步启动后，代理端口为 `1080`，管理页面地址为 `http://<服务器地址>:8080/`。请替换示例中的管理 Token，并限制管理端口的访问范围。

- SOCKS5 代理监听地址：以 `SOCKS5PROXY_PROXY_LISTEN` 或 `proxy.listen` 为准
- 管理页面入口：以 `SOCKS5PROXY_ADMIN_LISTEN` 或 `admin.listen` 为准
- 健康检查：`http://127.0.0.1:<admin.listen 对应端口>/healthz`
- 管理 API 前缀：`/api/v1`
- 管理 API 认证头：`Authorization: Bearer <admin.token>` 或 `Authorization: Bearer <SOCKS5PROXY_ADMIN_TOKEN>`
- `admin.token` / `SOCKS5PROXY_ADMIN_TOKEN` 不能为空，服务会拒绝空 token 配置启动

服务启动时会自动执行 `migrations/` 下的数据库迁移。

## 使用方法

### 方式一：仅部署服务端（跨平台）

服务端使用标准 SOCKS5 协议，支持 TCP CONNECT 和用户名/密码认证。管理员在管理 Web UI 或管理 API 中创建用户后，用户无需安装本项目客户端。

在 Windows、macOS、Linux 或移动端，选择支持 SOCKS5 及用户名/密码认证的系统代理设置、浏览器扩展或其他软件。将代理类型设为 SOCKS5，填写服务器地址、代理端口（上例为 `1080`）和个人账号密码即可。

### 方式二：搭配本项目客户端（仅支持 Windows 10/11 x64）

1. 从 [GitHub Releases](https://github.com/zhxchen/socks5-gateway/releases) 下载文件名含 `windows-x64` 的 ZIP 和同版本的 `SHA256SUMS`。在下载目录打开 PowerShell，运行以下命令，确认结果与 `SHA256SUMS` 中对应文件的哈希值一致。

   ```powershell
   Get-FileHash .\socks5-client-0.2.0-windows-x64.zip -Algorithm SHA256
   ```

2. 完整解压 ZIP，运行 `socks5-client-ui.exe`。
3. 新建配置并填写服务器地址和代理端口，或导入 `.s5profile` / `.toml` 配置。填入个人账号密码后开启代理。

- **流量与账号状态**：主界面显示实时上下行速率、今日流量、历史总流量，以及账号剩余时长、到期时间等配额信息。点击「修改密码…」可自助修改代理账号密码。
- **透明代理与分流**：内置官方签名的 WinDivert 2.2，启用透明代理需要管理员权限。可按程序、域名、IP 或端口分流，也可按需阻断 QUIC，让支持回退的应用改用 TCP。
- **远程 DNS**：启用 Fake-IP 接管后，由服务端解析代理连接的域名。使用浏览器时需关闭安全 DNS（DoH）。
- **其他接入方式**：提供本地 SOCKS5（`127.0.0.1:1081`）和 HTTP CONNECT（`127.0.0.1:1082`）入口，也支持 x64 Hook 快捷启动。
- **系统托盘**：点击关闭按钮后，客户端最小化到 Windows 右下角通知区域，不占用任务栏。右键点击托盘图标可开关代理、切换配置文件、恢复主窗口或退出程序。
- **受保护配置分发**：管理员可导出加密的 `.s5profile` 配置，并用管理员密码锁定。详见[客户端说明](client/README.md)。

> **安全提示**：SOCKS5 本身不加密，建议在可信网络内使用。建议为管理端的账号接口配置 HTTPS。

## 开发常用命令

```bash
# 构建生产镜像
make build

# 运行测试
make test

# 启动开发环境
make dev

# 进入构建容器
make shell
```

## 许可证

本项目基于 [MIT License](LICENSE) 开源。Windows 包内动态加载的 [WinDivert 2.2.2-A](https://reqrypt.org/windivert.html) 单独采用 LGPLv3，许可文本和对应源码随包提供。
