# socks5-gateway

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

面向 Linux 部署的 SOCKS5 代理服务，提供用户管理、在线会话、流量统计，以及基于 Token 的管理 API / Web UI。服务端使用 Docker 部署，数据库使用 SQLite。配套 Windows 10/11 x64 客户端提供桌面界面和命令行入口。

## 下载和版本

在 [GitHub Releases](https://github.com/zhxchen/socks5-gateway/releases) 选择版本。以 `v0.2.0-beta.1` 为例，以下是发布后的对应产物。

| 平台 | 获取方式 |
| --- | --- |
| Windows 10/11 x64 | 下载 `socks5-client-0.2.0-beta.1-windows-x64.zip` 和 `SHA256SUMS` |
| Linux amd64 / arm64 | `docker pull ghcr.io/zhxchen/socks5-gateway:0.2.0-beta.1` |

Windows 使用 PowerShell 的 `Get-FileHash .\socks5-client-0.2.0-beta.1-windows-x64.zip -Algorithm SHA256` 核对校验值。完整解压后运行 `socks5-client-ui.exe`，新建或导入配置。详见[客户端说明](client/README.md)。请选带有 `windows-x64` 的附件，GitHub 自动生成的 Source code 包只包含源码。

建议生产环境固定镜像版本。预发布版不会更新 `latest`。后台侧栏、服务端 `--version`、客户端“查看”菜单和 CLI `--version` 均可查看版本。统一发行号不改变 `/api/client/v1` 协议版本，也不要求两端同时升级。

## 功能特性

- **SOCKS5 代理**：支持用户名/密码认证，可按用户动态开关
- **用户管理**：通过管理 API 创建、启用/禁用、删除用户
- **在线会话**：实时查看当前活跃连接及其来源 IP、目标地址
- **流量统计**：按用户汇总上下行字节数及连接次数
- **管理 API**：基于 Token 认证的 REST API，支持 Web UI 集成
- **轻量部署**：单一二进制 + SQLite，使用 Docker 镜像开箱即用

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

3. 如需数据持久化，再额外挂载数据库目录。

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

容器内数据库默认使用 `/app/data/socks5proxy.db`，挂载 `/app/data` 后会自动在该目录创建并初始化 SQLite 文件。镜像默认以 UID 1000 的非 root 用户运行；如果宿主机 `./data` 目录没有对 UID 1000 开放写权限，SQLite 会报 `unable to open database file`，这时先执行 `sudo chown -R 1000:1000 ./data`。日志当前默认输出到容器标准输出，直接使用 `docker logs` 查看；如果后续增加文件日志能力，再补充日志目录挂载。

4. 如需自行编译镜像，在本地构建。

```bash
docker build -t socks5-gateway:latest .
```

## 使用说明

- SOCKS5 代理监听地址：以 `SOCKS5PROXY_PROXY_LISTEN` 或 `proxy.listen` 为准
- 管理页面入口：以 `SOCKS5PROXY_ADMIN_LISTEN` 或 `admin.listen` 为准
- 健康检查：`http://127.0.0.1:<admin.listen 对应端口>/healthz`
- 管理 API 前缀：`/api/v1`
- 管理 API 认证头：`Authorization: Bearer <admin.token>` 或 `Authorization: Bearer <SOCKS5PROXY_ADMIN_TOKEN>`
- `admin.token` / `SOCKS5PROXY_ADMIN_TOKEN` 不能为空，服务会拒绝空 token 配置启动

服务启动时会自动执行 `migrations/` 下的数据库迁移。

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

## 维护者发布流程

[CI](.github/workflows/ci.yml) 在 PR 与推送到 main 时执行 Go 静态检查、单测、镜像版本检查和 Windows 原生 Rust 检查、测试及试打包。试打包使用临时密钥，不供分发。正式发布由 [Release](.github/workflows/release.yml) 复用这些检查，并单独构建正式 ZIP。

### 首次发布

1. 在 GitHub 创建 `release` Environment，仅允许受保护的版本标签部署。在仓库限制 `v*` 标签的创建、移动和删除。确保 Actions 可写 Release 和对应 GHCR 包。私有仓库的下载者需具备仓库读取权限，镜像拉取权限另行配置。
2. 将 **32 字节随机发行密钥的 Base64 编码**保存为该环境的 Secret `S5_PROFILE_KEY_BASE64`，妥善离线备份。缺失、格式错误或长度错误会阻止发布。若已分发受保护配置，优先沿用原密钥。无法沿用时，先用旧客户端解锁并在可信环境中迁移，确认新版能读取后再替换。不要把密钥、真实配置或用户凭据提交到仓库。
3. 先发布预发布版，在 Windows 10/11 x64 实机验收升级后读取旧配置、桌面交互、凭据管理器、UAC、WinDivert 和 Hook。自动化构建不覆盖这些验收项。

### 每次发布

1. 更新 [Rust workspace 版本](client/Cargo.toml) 和 [锁文件](client/Cargo.lock) 中的工作区包，合入通过 CI 的提交。支持 `X.Y.Z` 及带 `-alpha.N`、`-beta.N` 或 `-rc.N` 的版本。
2. 从目标提交创建并推送同版本标签，例如 `git tag -a v0.2.0-beta.1 -m "Release v0.2.0-beta.1"` 和 `git push origin v0.2.0-beta.1`。标签、工作区与锁文件必须一致。两端均从该提交构建。
3. 检查 GitHub Release 的 ZIP、SHA256SUMS、镜像摘要和 GHCR 两个平台。发布流水线先推版本镜像，再创建 Release，最后仅为最高稳定版更新 `latest`。分发不触发服务部署。

若中途失败，优先在 Actions 重跑失败的任务，也可手动运行 Release 并指定已有标签。流水线会复用版本、提交和平台匹配的已有镜像，核对已发布附件，不覆盖已有版本。遇到未完成的草稿需先人工核查。修改过源码或发行内容时使用新版本号。

## 许可证

本项目基于 [MIT License](LICENSE) 开源。Windows 包内动态加载的 [WinDivert 2.2.2-A](https://reqrypt.org/windivert.html) 单独采用 LGPLv3，许可文本和对应源码随包提供。
