# Stage 1: Development builder (for docker-compose.build.yml)
FROM golang:1.22-alpine AS builder
RUN apk add --no-cache git make gcc musl-dev
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .

# Stage 2: Production build with embedded web assets
FROM golang:1.22-alpine AS production-builder
RUN apk add --no-cache git gcc musl-dev
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .

# Build with embed.FS (web/ directory embedded in binary)
ARG VERSION=dev
ARG COMMIT=unknown
RUN CGO_ENABLED=1 GOOS=linux go build -a -installsuffix cgo \
    -ldflags="-w -s -X socks5proxy/internal/buildinfo.Version=${VERSION} -X socks5proxy/internal/buildinfo.Commit=${COMMIT}" \
    -o bin/socks5proxy ./cmd/server

# Stage 3: Production runtime
FROM alpine:latest

ARG VERSION=dev
ARG COMMIT=unknown
LABEL org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${COMMIT}"

RUN apk --no-cache add ca-certificates sqlite-libs

WORKDIR /app

# Copy binary (contains embedded web assets)
COPY --from=production-builder /src/bin/socks5proxy .

# Copy migrations and example config
COPY --from=production-builder /src/migrations ./migrations
COPY --from=production-builder /src/configs/config.example.yaml ./configs/config.example.yaml

# Create data directory and non-root user
RUN mkdir -p /app/data && \
    addgroup -g 1000 appuser && \
    adduser -D -u 1000 -G appuser appuser && \
    chown -R appuser:appuser /app

USER appuser

ENTRYPOINT ["/app/socks5proxy"]
