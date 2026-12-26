cmake_minimum_required(VERSION 3.20)
project(socks5_gateway_hook LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")
if(MSVC)
    add_compile_options(/utf-8)
endif()

if(NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "M1 Hook 只支持 x64")
endif()

set(OUTPUT_DIR "${CMAKE_BINARY_DIR}/bin")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${OUTPUT_DIR}")
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY "${OUTPUT_DIR}")
foreach(CONFIG DEBUG RELEASE RELWITHDEBINFO MINSIZEREL)
    set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_${CONFIG} "${OUTPUT_DIR}")
    set(CMAKE_LIBRARY_OUTPUT_DIRECTORY_${CONFIG} "${OUTPUT_DIR}")
endforeach()

add_library(socks5hook SHARED src/hook.cpp)
target_compile_definitions(socks5hook PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(socks5hook PRIVATE ws2_32)

add_executable(socks5-hook-launcher src/launcher.cpp)
target_compile_definitions(socks5-hook-launcher PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(socks5-hook-launcher PRIVATE advapi32)

add_executable(hook-test-target src/target.cpp)
target_compile_definitions(hook-test-target PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(hook-test-target PRIVATE ws2_32)

# 运行时加载测试用：模拟“网络代码在运行时 DLL”的应用（Chromium 模式）。
add_library(hook-test-helper SHARED src/helper.cpp)
target_compile_definitions(hook-test-helper PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(hook-test-helper PRIVATE ws2_32)
