// 运行时加载测试用 DLL：导出一个阻塞 HTTP 请求函数。
// 模拟“网络代码在运行时 DLL 里”的应用（如 Chromium 的网络服务）：
// DLL 在 Hook 安装之后才被加载，其 IAT 应被 Hook 补丁，请求须经 agent。
#include <winsock2.h>
#include <ws2tcpip.h>
#include <cstring>

#pragma comment(lib, "ws2_32.lib")

// 发送 GET / 并把响应前缀写入 out（NUL 结尾）。
// 返回 0 表示收到 HTTP/ 响应；1 表示连接/请求失败；2 表示响应非 HTTP。
extern "C" __declspec(dllexport) int __cdecl DoHttpRequest(const char* ip,
                                                           unsigned short port,
                                                           char* out,
                                                           unsigned out_len) {
    if (out == nullptr || out_len == 0) {
        return 1;
    }
    out[0] = '\0';

    SOCKET socket = ::socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (socket == INVALID_SOCKET) {
        return 1;
    }
    sockaddr_in target{};
    target.sin_family = AF_INET;
    target.sin_port = htons(port);
    if (InetPtonA(AF_INET, ip, &target.sin_addr) != 1) {
        closesocket(socket);
        return 1;
    }
    if (::connect(socket, reinterpret_cast<sockaddr*>(&target), sizeof(target)) == SOCKET_ERROR) {
        closesocket(socket);
        return 1;
    }

    const char request[] = "GET / HTTP/1.1\r\nHost: hook-test-helper\r\nConnection: close\r\n\r\n";
    int total = 0;
    while (total < static_cast<int>(sizeof(request) - 1)) {
        int sent = ::send(socket, request + total, static_cast<int>(sizeof(request) - 1 - total), 0);
        if (sent <= 0) {
            closesocket(socket);
            return 1;
        }
        total += sent;
    }

    unsigned received = 0;
    while (received + 1 < out_len) {
        int n = ::recv(socket, out + received, static_cast<int>(out_len - 1 - received), 0);
        if (n <= 0) {
            break;
        }
        received += static_cast<unsigned>(n);
    }
    out[received] = '\0';
    closesocket(socket);

    return received >= 5 && std::memcmp(out, "HTTP/", 5) == 0 ? 0 : 2;
}

BOOL WINAPI DllMain(HMODULE, DWORD, LPVOID) {
    return TRUE;
}
