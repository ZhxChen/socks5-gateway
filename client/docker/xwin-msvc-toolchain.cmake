# 在 ubuntu-6f 构建镜像内使用 Ninja，保留原生 Windows 工程设置。
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)
set(CMAKE_CXX_COMPILER clang-cl)
set(CMAKE_CXX_COMPILER_TARGET x86_64-pc-windows-msvc)
find_program(CMAKE_LINKER NAMES lld-link REQUIRED)
find_program(CMAKE_AR NAMES llvm-lib REQUIRED)
find_program(CMAKE_RC_COMPILER NAMES llvm-rc REQUIRED)
find_program(CMAKE_MT NAMES llvm-mt REQUIRED)

# clang-cl 的参数分开传，lld-link 使用冒号。运行库与原工程的 /MT 一致。
set(CMAKE_CXX_FLAGS_INIT "/winsysroot /opt/xwin")
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)
foreach(kind EXE SHARED MODULE)
    set(CMAKE_${kind}_LINKER_FLAGS_INIT "/winsysroot:/opt/xwin")
endforeach()
