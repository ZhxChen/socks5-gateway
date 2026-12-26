#!/usr/bin/env bash
# 在 ubuntu-6f 项目目录执行。image/all 会下载并接受 Microsoft SDK/CRT 许可。
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "用法: $0 {image|rust-check|rust-test-linux|rust-build|hook-build|all}" >&2
    exit 2
fi
client=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
if [[ $(uname -s) != Linux || $(hostname -s) != ubuntu-6f ||
      $client != /home/zhxchen/socks5-gateway/client ]]; then
    echo "仅允许在 ubuntu-6f 的 socks5-gateway/client 下构建" >&2
    exit 1
fi
cd "$client"
image=socks5-client-xwin:latest
cache=socks5-client-xwin-cargo-cache
target=x86_64-pc-windows-msvc
# GPUI 0.3.0 使用 std::mem::DropGuard，镜像内的 1.98.1 尚未稳定该接口。
# 使用与 Windows 原生构建相同的版本，仅安装在项目的 Cargo 缓存卷内。
rust_version=1.101.0
# 固定本机 Docker 引擎。仅使用 host/none，不创建 bridge 或 Compose 网络。
export DOCKER_CONTEXT=default
[[ $(docker info --format '{{.Name}}') == ubuntu-6f ]] || exit 1

build_image() {
    # 只将 Dockerfile 交给构建器，不传源码、配置或已有产物。
    docker build --network=host --tag "$image" - < Dockerfile.xwin
}

run_build() {
    local network=$1
    shift
    for dir in target build; do
        [[ ! -L $dir ]] || { echo "拒绝挂载符号链接 $dir" >&2; exit 1; }
        mkdir -p "$dir"
    done
    docker run --rm --network="$network" --user "$(id -u):$(id -g)" \
        --env HOME=/tmp --env CARGO_HOME=/cache \
        --env RUSTUP_HOME=/cache/rustup --env RUSTUP_TOOLCHAIN="$rust_version" \
        --mount "type=volume,src=$cache,dst=/cache" \
        --mount "type=bind,src=$client,dst=/client,readonly" \
        --mount "type=bind,src=$client/target,dst=/client/target" \
        --mount "type=bind,src=$client/build,dst=/client/build" \
        "$image" "$@"
}

prepare_rust() {
    run_build host bash -euc '
        if [[ ! -f "$RUSTUP_HOME/.ready-$RUSTUP_TOOLCHAIN" ]]; then
            rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal \
                --component rustfmt,clippy --target "$1" --no-self-update
            touch "$RUSTUP_HOME/.ready-$RUSTUP_TOOLCHAIN"
        fi
        rustc --version
    ' bash "$target"
}

build_release() {
    local shaders=/client/tmp/gpui-0.3.0-shaders
    # 在容器内部校验 8 组顶点/像素着色器，拒绝空文件和 Debug 占位产物。
    run_build none bash -euc '
        for shader in "$1"/{monochrome_sprite,opaque_quad,path_tile,polychrome_sprite,quad,shadow,subpixel_sprite,underline}_{vs,ps}.cso; do
            if [[ ! -f "$shader" || $(head -c 4 "$shader") != DXBC ]]; then
                echo "缺少或无效的 GPUI 0.3.0 着色器，请从同版本 Windows Release 构建复制到 $shader" >&2
                exit 1
            fi
        done
        echo "GPUI_SHADERS_DIR=$1 (16 DXBC)"
    ' bash "$shaders"
    prepare_rust
    run_build host env GPUI_SHADERS_DIR="$shaders" \
        cargo xwin build --locked --workspace --release --target "$target"
    check_pe "target/$target/release/socks5-client.exe" "target/$target/release/socks5-client-ui.exe"
}

# 同时检查 PE 位数、机器架构及 DLL 标志，不能只依赖 file 的退出码。
check_pe() {
    run_build none bash -euc '
        for artifact in "$@"; do
            desc=$(file -b "$artifact")
            echo "$artifact: $desc"
            [[ $desc == "PE32+ executable"* && $desc == *x86-64* && $desc == *"MS Windows"* ]]
            case "$artifact" in
                *.dll) [[ $desc == *"(DLL)"* ]] ;;
                *.exe) [[ $desc != *"(DLL)"* ]] ;;
            esac
        done
    ' bash "$@"
}

stage() {
    echo "=== $1 ==="
    case "$1" in
        image) build_image ;;
        rust-check)
            prepare_rust
            run_build none cargo fmt --all -- --check
            run_build host cargo xwin clippy --locked --workspace --all-targets --target "$target" -- -D warnings
            ;;
        rust-test-linux)
            prepare_rust
            run_build host cargo fetch --locked --target x86_64-unknown-linux-gnu
            run_build none cargo test --locked --offline --workspace --all-targets
            ;;
        rust-build) build_release ;;
        hook-build)
            run_build none cmake -S hook -B build/xwin -G Ninja -DCMAKE_BUILD_TYPE=Release \
                -DCMAKE_TOOLCHAIN_FILE=/client/docker/xwin-msvc-toolchain.cmake
            run_build none cmake --build build/xwin --parallel 4
            check_pe build/xwin/bin/{socks5hook.dll,hook-test-helper.dll,socks5-hook-launcher.exe,hook-test-target.exe}
            ;;
        *) echo "未知阶段: $1" >&2; exit 2 ;;
    esac
    echo "=== $1 OK ==="
}

if [[ $1 == all ]]; then
    for step in image rust-check rust-test-linux rust-build hook-build; do
        stage "$step"
    done
else
    stage "$1"
fi
