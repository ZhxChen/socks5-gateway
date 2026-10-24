// 受控 Hook 测试程序：只使用阻塞 connect，便于 M1 验证。
// 用法:
//   hook-test-target <ip> <port> [--http <host>]   直连 IP 模式（默认 PING 回显）
//   hook-test-target --dns <host> <port>           域名模式：getaddrinfo + connect + HTTP 校验
#include <winsock2.h>
#include <ws2tcpip.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cwchar>

#pragma comment(lib, "ws2_32.lib")

namespace {

int SendAll(SOCKET socket, const char* data, int length) {
    int sent = 0;
    while (sent < length) {
        int n = ::send(socket, data + sent, length - sent, 0);
        if (n == SOCKET_ERROR) {
            return SOCKET_ERROR;
        }
        sent += n;
    }
    return sent;
}

int ReadAndDrain(SOCKET socket, char* reply, int reply_size, int& received) {
    received = ::recv(socket, reply, reply_size - 1, 0);
    if (received <= 0) {
        std::fwprintf(stderr, L"recv 失败: %d\n", WSAGetLastError());
        return 1;
    }
    reply[received] = '\0';
    // 读到 EOF 再关闭，避免“未读数据 + closesocket”触发 RST 干扰 agent 的连接记录。
    char drain[1024]{};
    for (;;) {
        int n = ::recv(socket, drain, sizeof(drain), 0);
        if (n <= 0) {
            break;
        }
    }
    return 0;
}

int RunEcho(SOCKET socket) {
    const char payload[] = "PING";
    if (SendAll(socket, payload, 4) != 4) {
        std::fwprintf(stderr, L"send 失败: %d\n", WSAGetLastError());
        return 1;
    }

    char reply[4]{};
    int received = 0;
    while (received < 4) {
        int n = ::recv(socket, reply + received, 4 - received, 0);
        if (n <= 0) {
            std::fwprintf(stderr, L"recv 失败: %d\n", WSAGetLastError());
            return 1;
        }
        received += n;
    }

    bool ok = std::memcmp(reply, payload, 4) == 0;
    std::printf("%s\n", ok ? "HOOK_OK" : "HOOK_BAD_ECHO");
    return ok ? 0 : 1;
}

int RunHttp(SOCKET socket, const wchar_t* host) {
    char request[512]{};
    int length = std::snprintf(request, sizeof(request),
                               "GET / HTTP/1.1\r\nHost: %ls\r\nConnection: close\r\n\r\n", host);
    if (length <= 0 || static_cast<size_t>(length) >= sizeof(request)) {
        std::fwprintf(stderr, L"构造 HTTP 请求失败\n");
        return 2;
    }
    if (SendAll(socket, request, length) != length) {
        std::fwprintf(stderr, L"send 失败: %d\n", WSAGetLastError());
        return 1;
    }

    char reply[256]{};
    int received = 0;
    if (ReadAndDrain(socket, reply, sizeof(reply), received) != 0) {
        return 1;
    }

    bool ok = received >= 5 && std::memcmp(reply, "HTTP/", 5) == 0;
    if (ok) {
        char* line_end = std::strchr(reply, '\r');
        if (line_end != nullptr) {
            *line_end = '\0';
        }
        std::printf("HOOK_OK_HTTP %s\n", reply);
    } else {
        std::printf("HOOK_BAD_HTTP\n");
    }
    return ok ? 0 : 1;
}

// 域名模式：经 getaddrinfo 解析（Hook 下应得到假 IP），再 connect 并发 HTTP 请求。
int RunDns(const wchar_t* host, const wchar_t* port_text) {
    char request[512]{};
    int length = std::snprintf(request, sizeof(request),
                               "GET / HTTP/1.1\r\nHost: %ls\r\nConnection: close\r\n\r\n", host);
    if (length <= 0 || static_cast<size_t>(length) >= sizeof(request)) {
        std::fwprintf(stderr, L"构造 HTTP 请求失败\n");
        return 2;
    }

    char host_narrow[256]{};
    size_t index = 0;
    for (; host[index] != L'\0' && index + 1 < sizeof(host_narrow); ++index) {
        host_narrow[index] = static_cast<char>(host[index]);
    }
    host_narrow[index] = '\0';
    char port_narrow[16]{};
    index = 0;
    for (; port_text[index] != L'\0' && index + 1 < sizeof(port_narrow); ++index) {
        port_narrow[index] = static_cast<char>(port_text[index]);
    }
    port_narrow[index] = '\0';

    ADDRINFOA hints{};
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    ADDRINFOA* info = nullptr;
    int rc = ::getaddrinfo(host_narrow, port_narrow, &hints, &info);
    if (rc != 0 || info == nullptr) {
        std::fwprintf(stderr, L"getaddrinfo 失败: %d\n", rc);
        return 1;
    }
    sockaddr* target_address = nullptr;
    size_t target_length = 0;
    bool is_ipv4 = false;
    for (ADDRINFOA* entry = info; entry != nullptr; entry = entry->ai_next) {
        if (entry->ai_family == AF_INET && entry->ai_addr != nullptr) {
            target_address = entry->ai_addr;
            target_length = entry->ai_addrlen;
            is_ipv4 = true;
            break;
        }
    }
    if (target_address == nullptr) {
        std::fwprintf(stderr, L"getaddrinfo 未返回 IPv4 结果\n");
        ::freeaddrinfo(info);
        return 1;
    }
    const auto* resolved = reinterpret_cast<const sockaddr_in*>(target_address);
    std::printf(
        "RESOLVED %hhu.%hhu.%hhu.%hhu\n", resolved->sin_addr.S_un.S_un_b.s_b1,
        resolved->sin_addr.S_un.S_un_b.s_b2, resolved->sin_addr.S_un.S_un_b.s_b3,
        resolved->sin_addr.S_un.S_un_b.s_b4);

    SOCKET socket = ::socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (socket == INVALID_SOCKET) {
        std::fwprintf(stderr, L"socket 失败: %d\n", WSAGetLastError());
        ::freeaddrinfo(info);
        return 1;
    }
    if (::connect(socket, target_address, static_cast<int>(target_length)) == SOCKET_ERROR) {
        std::fwprintf(stderr, L"connect 失败: %d\n", WSAGetLastError());
        closesocket(socket);
        ::freeaddrinfo(info);
        return 1;
    }
    ::freeaddrinfo(info);

    if (SendAll(socket, request, length) != length) {
        std::fwprintf(stderr, L"send 失败: %d\n", WSAGetLastError());
        closesocket(socket);
        return 1;
    }
    char reply[256]{};
    int received = 0;
    if (ReadAndDrain(socket, reply, sizeof(reply), received) != 0) {
        closesocket(socket);
        return 1;
    }
    closesocket(socket);

    bool ok = received >= 5 && std::memcmp(reply, "HTTP/", 5) == 0;
    if (ok) {
        char* line_end = std::strchr(reply, '\r');
        if (line_end != nullptr) {
            *line_end = '\0';
        }
        std::printf("HOOK_OK_DNS %s\n", reply);
    } else {
        std::printf("HOOK_BAD_DNS\n");
    }
    return ok ? 0 : 1;
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
    if (argc >= 4 && std::wcscmp(argv[1], L"--dns") == 0) {
        WSADATA data{};
        if (WSAStartup(MAKEWORD(2, 2), &data) != 0) {
            std::fwprintf(stderr, L"WSAStartup 失败\n");
            return 2;
        }
        int result = RunDns(argv[2], argv[3]);
        WSACleanup();
        return result;
    }
    if (argc < 3) {
        std::fwprintf(stderr, L"用法: hook-test-target <ip> <port> [--http <host>]\n"
                              L"       hook-test-target --dns <host> <port>\n");
        return 2;
    }
    int port = _wtoi(argv[2]);
    if (port <= 0 || port > 65535) {
        std::fwprintf(stderr, L"端口无效\n");
        return 2;
    }

    const wchar_t* http_host = nullptr;
    for (int index = 3; index < argc; ++index) {
        if (std::wcscmp(argv[index], L"--http") == 0 && index + 1 < argc) {
            http_host = argv[index + 1];
            ++index;
        } else {
            std::fwprintf(stderr, L"用法: hook-test-target <ip> <port> [--http <host>]\n");
            return 2;
        }
    }

    WSADATA data{};
    if (WSAStartup(MAKEWORD(2, 2), &data) != 0) {
        std::fwprintf(stderr, L"WSAStartup 失败\n");
        return 2;
    }

    sockaddr_in target{};
    target.sin_family = AF_INET;
    target.sin_port = htons(static_cast<u_short>(port));
    if (InetPtonW(AF_INET, argv[1], &target.sin_addr) != 1) {
        std::fwprintf(stderr, L"IP 地址无效: %s\n", argv[1]);
        WSACleanup();
        return 2;
    }

    SOCKET socket = ::socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (socket == INVALID_SOCKET) {
        std::fwprintf(stderr, L"socket 失败: %d\n", WSAGetLastError());
        WSACleanup();
        return 1;
    }

    if (::connect(socket, reinterpret_cast<sockaddr*>(&target), sizeof(target)) == SOCKET_ERROR) {
        std::fwprintf(stderr, L"connect 失败: %d\n", WSAGetLastError());
        closesocket(socket);
        WSACleanup();
        return 1;
    }

    int result = http_host != nullptr ? RunHttp(socket, http_host) : RunEcho(socket);
    closesocket(socket);
    WSACleanup();
    return result;
}
