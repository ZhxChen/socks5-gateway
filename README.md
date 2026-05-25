# socks5-gateway

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

面向 Linux 部署的 SOCKS5 代理服务，提供用户管理、在线会话、流量统计，以及基于 Token 的管理 API / Web UI。项目默认使用 Docker 完成构建、测试和部署，数据库使用 SQLite。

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

## 许可证

本项目基于 [MIT License](LICENSE) 开源。
