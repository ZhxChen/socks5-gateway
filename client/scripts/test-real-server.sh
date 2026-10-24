#!/usr/bin/env bash
# Start a temporary socks5-gateway container, create a temporary user, and run
# the ignored real-server tests on the Windows build host.
#
# Run this from the Docker host (the macOS machine used during development).
# The client source must already be synced to the remote directory.
#
# Required: docker, curl, openssl, ssh.
# Optional environment:
#   SOCKS5_TEST_REMOTE       Windows build host (default 172.20.10.4)
#   SOCKS5_TEST_REMOTE_DIR   remote checkout (default D:\socks5gateway)
#   SOCKS5_TEST_UPSTREAM     address reachable from Windows (default 172.20.10.21:11080)
#   SOCKS5_TEST_IMAGE        server image (default socks5-gateway:latest)
#   SOCKS5_TEST_PROXY_PORT   published SOCKS5 port (default 11080)
#   SOCKS5_TEST_ADMIN_PORT   published admin port (default 18080)
#   SOCKS5_TEST_TARGET       test target (default example.com:80)
#   SOCKS5_TEST_USERNAME     temporary username (default clienttest)
#   SOCKS5_TEST_PASSWORD     temporary password (default random)
#   SOCKS5_TEST_ADMIN_TOKEN  temporary admin token (default random)
#   SOCKS5_TEST_HOOK_BIN_DIR Hook build output on remote (default remote build\hook\bin)

set -euo pipefail

IMAGE="${SOCKS5_TEST_IMAGE:-socks5-gateway:latest}"
CONTAINER="${SOCKS5_TEST_CONTAINER:-socks5-client-e2e}"
REMOTE="${SOCKS5_TEST_REMOTE:-172.20.10.4}"
REMOTE_DIR="${SOCKS5_TEST_REMOTE_DIR:-D:\\socks5gateway}"
PROXY_PORT="${SOCKS5_TEST_PROXY_PORT:-11080}"
ADMIN_PORT="${SOCKS5_TEST_ADMIN_PORT:-18080}"
UPSTREAM="${SOCKS5_TEST_UPSTREAM:-172.20.10.21:${PROXY_PORT}}"
TARGET="${SOCKS5_TEST_TARGET:-example.com:80}"
USERNAME="${SOCKS5_TEST_USERNAME:-clienttest}"
PASSWORD="${SOCKS5_TEST_PASSWORD:-$(openssl rand -hex 16)}"
ADMIN_TOKEN="${SOCKS5_TEST_ADMIN_TOKEN:-$(openssl rand -hex 16)}"

for command in docker curl openssl ssh; do
    if ! command -v "$command" >/dev/null 2>&1; then
        echo "missing required command: $command" >&2
        exit 1
    fi
done

# Keep the generated values out of the remote shell's special syntax.
for value in "$UPSTREAM" "$TARGET" "$USERNAME" "$PASSWORD" "$ADMIN_TOKEN"; do
    if [[ ! "$value" =~ ^[A-Za-z0-9_.:-]+$ ]]; then
        echo "test values contain unsupported shell characters" >&2
        exit 1
    fi
done

cleanup() {
    docker stop "$CONTAINER" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

if docker ps -a --format '{{.Names}}' | grep -Fxq "$CONTAINER"; then
    echo "container already exists: $CONTAINER; remove it or set SOCKS5_TEST_CONTAINER" >&2
    exit 1
fi

echo "starting $IMAGE as $CONTAINER"
docker run -d --rm --name "$CONTAINER" \
    -p "${PROXY_PORT}:1080" \
    -p "${ADMIN_PORT}:8080" \
    -e "SOCKS5PROXY_ADMIN_TOKEN=${ADMIN_TOKEN}" \
    -e SOCKS5PROXY_TRAFFIC_PERSIST_ENABLED=false \
    -e SOCKS5PROXY_AUDIT_PERSIST_ENABLED=false \
    "$IMAGE" >/dev/null

for _ in $(seq 1 30); do
    if curl -fsS "http://127.0.0.1:${ADMIN_PORT}/healthz" >/dev/null 2>&1; then
        break
    fi
    sleep 0.5
done
curl -fsS "http://127.0.0.1:${ADMIN_PORT}/healthz" >/dev/null

curl -fsS -X POST "http://127.0.0.1:${ADMIN_PORT}/api/v1/users" \
    -H "Authorization: Bearer ${ADMIN_TOKEN}" \
    -H 'Content-Type: application/json' \
    -d "{\"username\":\"${USERNAME}\",\"password\":\"${PASSWORD}\",\"note\":\"temporary client e2e\"}" \
    >/dev/null

echo "running real-server tests on ${REMOTE}"
# Hook 链路测试用纯 IP 目标（Docker 宿主机自身的管理端口），不依赖 Windows 本地 DNS。
HOOK_TARGET="${SOCKS5_TEST_HOOK_TARGET:-${UPSTREAM%%:*}:${ADMIN_PORT}}"
REMOTE_CMD="set SOCKS5_TEST_UPSTREAM=${UPSTREAM}&& set SOCKS5_TEST_USERNAME=${USERNAME}&& set SOCKS5_TEST_PASSWORD=${PASSWORD}&& set SOCKS5_TEST_TARGET=${TARGET}&& set SOCKS5_TEST_HOOK_TARGET=${HOOK_TARGET}&& set SOCKS5_TEST_HOOK_BIN_DIR=${REMOTE_DIR}\\build\\hook\\bin&& ${REMOTE_DIR}\\scripts\\build-windows.cmd test -p client-agent --test real_server -- --ignored --nocapture"
ssh "$REMOTE" "cmd.exe /c \"${REMOTE_CMD}\""

echo "real-server tests passed; temporary container will be removed"
