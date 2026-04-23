# Makefile for socks5-gateway - Docker-based development

IMAGE ?= socks5-gateway:latest
BUILD_COMPOSE = docker-compose -f docker-compose.build.yml
RUN_CONTAINER = socks5-gateway
DEV_CONTAINER = socks5-gateway-dev
PROXY_LISTEN ?= 0.0.0.0:1080
ADMIN_LISTEN ?= 0.0.0.0:8080
ADMIN_TOKEN ?= change-me
LOG_LEVEL ?= info
TRAFFIC_PERSIST_ENABLED ?= true
AUDIT_PERSIST_ENABLED ?= true
EXTRA_RUN_ARGS ?=

.PHONY: help build run dev dev-up dev-down test logs stop clean shell status

# 默认目标
help:
	@echo "socks5-gateway - Docker Development Commands"
	@echo ""
	@echo "Available commands:"
	@echo "  make build    - Build production Docker image"
	@echo "  make run      - Run production container with host network and env overrides"
	@echo "  make dev      - Start development server in foreground with host network and env overrides"
	@echo "  make dev-up   - Start dev server in background with host network and env overrides"
	@echo "  make dev-down - Stop development server"
	@echo "  make test     - Run tests in Docker"
	@echo "  make logs     - View container logs"
	@echo "  make shell    - Open shell in build container"
	@echo "  make stop     - Stop all containers"
	@echo "  make clean    - Remove all containers and images"

# 构建生产镜像
build:
	@echo "Building production image..."
	docker build -f Dockerfile -t $(IMAGE) .
	@echo "Build complete!"

# 运行生产容器
run: build
	@echo "Running production container..."
	@docker rm -f $(RUN_CONTAINER) 2>/dev/null || true
	docker run --rm \
		--network host \
		-e SOCKS5PROXY_PROXY_LISTEN="$(PROXY_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_LISTEN="$(ADMIN_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_TOKEN="$(ADMIN_TOKEN)" \
		-e SOCKS5PROXY_LOG_LEVEL="$(LOG_LEVEL)" \
		-e SOCKS5PROXY_TRAFFIC_PERSIST_ENABLED="$(TRAFFIC_PERSIST_ENABLED)" \
		-e SOCKS5PROXY_AUDIT_PERSIST_ENABLED="$(AUDIT_PERSIST_ENABLED)" \
		$(EXTRA_RUN_ARGS) \
		--name $(RUN_CONTAINER) \
		$(IMAGE)

# 开发模式 - 前台运行
dev: build
	@echo "Starting development server..."
	@docker rm -f $(DEV_CONTAINER) 2>/dev/null || true
	docker run --rm \
		--network host \
		-e SOCKS5PROXY_PROXY_LISTEN="$(PROXY_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_LISTEN="$(ADMIN_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_TOKEN="$(ADMIN_TOKEN)" \
		-e SOCKS5PROXY_LOG_LEVEL="$(LOG_LEVEL)" \
		-e SOCKS5PROXY_TRAFFIC_PERSIST_ENABLED="$(TRAFFIC_PERSIST_ENABLED)" \
		-e SOCKS5PROXY_AUDIT_PERSIST_ENABLED="$(AUDIT_PERSIST_ENABLED)" \
		$(EXTRA_RUN_ARGS) \
		--name $(DEV_CONTAINER) \
		$(IMAGE)

# 开发模式 - 后台运行
dev-up: build
	@echo "Starting development server in background..."
	@docker rm -f $(DEV_CONTAINER) 2>/dev/null || true
	docker run -d \
		--network host \
		-e SOCKS5PROXY_PROXY_LISTEN="$(PROXY_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_LISTEN="$(ADMIN_LISTEN)" \
		-e SOCKS5PROXY_ADMIN_TOKEN="$(ADMIN_TOKEN)" \
		-e SOCKS5PROXY_LOG_LEVEL="$(LOG_LEVEL)" \
		-e SOCKS5PROXY_TRAFFIC_PERSIST_ENABLED="$(TRAFFIC_PERSIST_ENABLED)" \
		-e SOCKS5PROXY_AUDIT_PERSIST_ENABLED="$(AUDIT_PERSIST_ENABLED)" \
		$(EXTRA_RUN_ARGS) \
		--name $(DEV_CONTAINER) \
		$(IMAGE)
	@echo "Development server started!"
	@echo "View logs: make logs"

# 停止开发服务器
dev-down:
	@echo "Stopping development server..."
	@docker stop $(DEV_CONTAINER) 2>/dev/null || true
	@echo "Development server stopped!"

# 运行测试
test:
	@echo "Running tests..."
	$(BUILD_COMPOSE) run --rm dev-builder go test ./...

# 查看日志
logs:
	@echo "Viewing logs..."
	docker logs -f $(DEV_CONTAINER)

# 进入开发容器 shell
shell:
	@echo "Opening shell in build container..."
	$(BUILD_COMPOSE) run --rm dev-builder sh

# 停止所有容器
stop:
	@echo "Stopping all containers..."
	@docker stop $(DEV_CONTAINER) 2>/dev/null || true
	@docker stop $(RUN_CONTAINER) 2>/dev/null || true
	@echo "All containers stopped!"

# 清理所有容器和镜像
clean:
	@echo "Cleaning up containers and images..."
	@docker rm -f $(DEV_CONTAINER) 2>/dev/null || true
	@docker rm -f $(RUN_CONTAINER) 2>/dev/null || true
	$(BUILD_COMPOSE) down -v --remove-orphans
	docker rmi -f $(IMAGE) 2>/dev/null || true
	docker system prune -f
	@echo "Cleanup complete!"

# 显示容器状态
status:
	@echo "Container status:"
	docker ps -a | grep -E "(CONTAINER|socks5proxy)" || echo "No socks5proxy containers found"
	@echo ""
	@echo "Images:"
	docker images | grep -E "(REPOSITORY|socks5proxy)" || echo "No socks5proxy images found"
