// M1 最小 Hook：x64 主模块 IAT 的 connect / WSAConnect / getaddrinfo / GetAddrInfoW / WSAIoctl。
// DNS 拦截把域名解析请求交给 agent，返回 198.18.0.0/15 内的假 IP；
// 后续 connect 到假 IP 时由 agent 还原域名（见 tmp/plan/dns-hook-design.md）。
// rendezvous 的 nonce 经管道回传（不在数据流内），使非阻塞 connect 保留 WSAEWOULDBLOCK
// 语义、ConnectEx 的初始数据与完成字节数不被破坏；WSAIoctl 拦截用于替换 ConnectEx 函数指针。
// 运行时加载覆盖：拦截 LoadLibrary 系列，加载完成后补丁新模块 IAT（含注入时已加载模块；
// 注入前已存在的连接不接管）。不包含 UDP、QUIC 处理。
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <set>

#include <psapi.h>

#pragma comment(lib, "ws2_32.lib")

namespace {

constexpr wchar_t kPipeName[] = L"\\\\.\\pipe\\socks5-gateway-client";
constexpr char kRequestMagic[4] = {'S', '5', 'G', '1'};
constexpr char kResponseMagic[4] = {'S', '5', 'R', '1'};
constexpr char kDnsRequestMagic[4] = {'S', '5', 'D', '1'};
constexpr char kDnsResponseMagic[4] = {'S', '5', 'A', '1'};
constexpr size_t kMaxDomainLength = 253;

using ConnectFn = int(WSAAPI*)(SOCKET, const sockaddr*, int);
using WsaConnectFn = int(WSAAPI*)(SOCKET, const sockaddr*, int, LPWSABUF, LPWSABUF,
                                  LPQOS, LPQOS);
using GetAddrInfoFn = int(WSAAPI*)(const char*, const char*, const ADDRINFOA*, PADDRINFOA*);
using GetAddrInfoWFn = int(WSAAPI*)(const wchar_t*, const wchar_t*, const ADDRINFOW*,
                                    PADDRINFOW*);
using WsaIoctlFn = int(WSAAPI*)(SOCKET, DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD,
                                LPWSAOVERLAPPED, LPWSAOVERLAPPED_COMPLETION_ROUTINE);
using ConnectExFn = BOOL(PASCAL*)(SOCKET, const sockaddr*, int, PVOID, DWORD, LPDWORD,
                                  LPOVERLAPPED);

ConnectFn g_real_connect = nullptr;
WsaConnectFn g_real_wsa_connect = nullptr;
GetAddrInfoFn g_real_getaddrinfo = nullptr;
GetAddrInfoWFn g_real_getaddrinfo_w = nullptr;
WsaIoctlFn g_real_wsaioctl = nullptr;
std::atomic<ConnectExFn> g_real_connectex{nullptr};
std::atomic<bool> g_installed{false};

HMODULE g_self_module = nullptr;
std::mutex g_patch_mutex;
std::set<void*> g_patched_modules;

const char* const kInterceptedNames[] = {
    "connect", "WSAConnect", "getaddrinfo", "GetAddrInfoW", "WSAIoctl",
};

const GUID kWsaIdConnectEx = {
    0x25a19911,
    0xf49c,
    0x45a3,
    {0x9a, 0x43, 0x5b, 0x21, 0x27, 0x27, 0xd2, 0xbf}};

// 惰性解析真实 ConnectEx 指针（首次 HookConnectEx 时）。
bool EnsureRealConnectEx() {
    ConnectExFn cached = g_real_connectex.load(std::memory_order_acquire);
    if (cached != nullptr) {
        return true;
    }
    if (g_real_wsaioctl == nullptr) {
        return false;
    }
    SOCKET probe = ::socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (probe == INVALID_SOCKET) {
        return false;
    }
    ConnectExFn resolved = nullptr;
    DWORD bytes = 0;
    int rc = g_real_wsaioctl(probe, SIO_GET_EXTENSION_FUNCTION_POINTER, 
                             const_cast<GUID*>(&kWsaIdConnectEx), sizeof(GUID),
                             &resolved, sizeof(resolved), &bytes, nullptr, nullptr);
    closesocket(probe);
    if (rc != 0 || resolved == nullptr) {
        return false;
    }
    g_real_connectex.store(resolved, std::memory_order_release);
    return true;
}

struct HookRequest {
    char magic[4];
    uint8_t version;
    uint8_t family;
    uint16_t port;
    uint8_t address[16];
    uint8_t reserved[8];
};
static_assert(sizeof(HookRequest) == 32, "HookRequest 必须是 32 字节");

struct HookResponse {
    char magic[4];
    uint8_t version;
    uint8_t status;
    uint16_t port;
    uint8_t nonce[16];
    uint8_t reserved[8];
};
static_assert(sizeof(HookResponse) == 32, "HookResponse 必须是 32 字节");

struct DnsRequestHeader {
    char magic[4];
    uint8_t version;
    uint8_t name_len;
    uint16_t reserved;
};
static_assert(sizeof(DnsRequestHeader) == 8, "DnsRequestHeader 必须是 8 字节");

struct DnsResponse {
    char magic[4];
    uint8_t version;
    uint8_t status;
    uint16_t reserved;
    uint8_t address[4];
    uint8_t reserved2[20];
};
static_assert(sizeof(DnsResponse) == 32, "DnsResponse 必须是 32 字节");

bool IsLoopback(const sockaddr* name) {
    if (name->sa_family == AF_INET) {
        const auto* addr = reinterpret_cast<const sockaddr_in*>(name);
        return (ntohl(addr->sin_addr.s_addr) >> 24) == 127;
    }
    if (name->sa_family == AF_INET6) {
        const auto* addr = reinterpret_cast<const sockaddr_in6*>(name);
        return IN6_IS_ADDR_LOOPBACK(&addr->sin6_addr) != 0;
    }
    return false;
}

bool FillRequest(const sockaddr* name, HookRequest& request) {
    std::memset(&request, 0, sizeof(request));
    std::memcpy(request.magic, kRequestMagic, 4);
    request.version = 1;
    if (name->sa_family == AF_INET) {
        const auto* addr = reinterpret_cast<const sockaddr_in*>(name);
        request.family = 4;
        request.port = addr->sin_port;
        std::memcpy(request.address, &addr->sin_addr, 4);
        return true;
    }
    if (name->sa_family == AF_INET6) {
        const auto* addr = reinterpret_cast<const sockaddr_in6*>(name);
        request.family = 6;
        request.port = addr->sin6_port;
        std::memcpy(request.address, &addr->sin6_addr, 16);
        return true;
    }
    return false;
}

bool WriteAll(HANDLE handle, const void* data, DWORD size) {
    const auto* bytes = static_cast<const uint8_t*>(data);
    DWORD total = 0;
    while (total < size) {
        DWORD written = 0;
        if (!WriteFile(handle, bytes + total, size - total, &written, nullptr) || written == 0) {
            return false;
        }
        total += written;
    }
    return true;
}

bool ReadAll(HANDLE handle, void* data, DWORD size) {
    auto* bytes = static_cast<uint8_t*>(data);
    DWORD total = 0;
    while (total < size) {
        DWORD read = 0;
        if (!ReadFile(handle, bytes + total, size - total, &read, nullptr) || read == 0) {
            return false;
        }
        total += read;
    }
    return true;
}

HANDLE OpenControlPipe() {
    HANDLE pipe = CreateFileW(
        kPipeName, GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    if (pipe != INVALID_HANDLE_VALUE) {
        return pipe;
    }
    if (!WaitNamedPipeW(kPipeName, 500)) {
        return INVALID_HANDLE_VALUE;
    }
    return CreateFileW(
        kPipeName, GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
}

bool SendAll(SOCKET socket, const void* data, int size) {
    const auto* bytes = static_cast<const char*>(data);
    int total = 0;
    while (total < size) {
        int sent = ::send(socket, bytes + total, size - total, 0);
        if (sent <= 0) {
            return false;
        }
        total += sent;
    }
    return true;
}

int FailWith(int error) {
    WSASetLastError(error);
    return SOCKET_ERROR;
}

int ProxyConnect(SOCKET socket, const sockaddr* name, LPWSABUF caller_data) {
    if (g_real_connect == nullptr) {
        return FailWith(WSAECONNREFUSED);
    }

    HookRequest request{};
    if (!FillRequest(name, request)) {
        return g_real_connect(socket, name, name->sa_family == AF_INET
                                                   ? sizeof(sockaddr_in)
                                                   : sizeof(sockaddr_in6));
    }

    HANDLE pipe = OpenControlPipe();
    if (pipe == INVALID_HANDLE_VALUE) {
        return FailWith(WSAECONNREFUSED);
    }
    HookResponse response{};
    bool ok = WriteAll(pipe, &request, sizeof(request)) &&
              ReadAll(pipe, &response, sizeof(response));
    if (ok && response.status == 0 && response.port != 0) {
        // nonce 经管道回传给 agent（认证不在数据流内），非阻塞 socket 的
        // WSAEWOULDBLOCK 语义与 ConnectEx 初始数据不被破坏。
        ok = WriteAll(pipe, response.nonce, 16);
    }
    CloseHandle(pipe);
    if (!ok || std::memcmp(response.magic, kResponseMagic, 4) != 0 || response.version != 1) {
        return FailWith(WSAECONNREFUSED);
    }
    if (response.status != 0) {
        return FailWith(response.status == 1 ? WSAEACCES : WSAECONNREFUSED);
    }
    if (response.port == 0) {
        return FailWith(WSAECONNREFUSED);
    }

    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    local.sin_port = response.port;
    int connected = g_real_connect(
        socket, reinterpret_cast<const sockaddr*>(&local), sizeof(local));
    if (connected == SOCKET_ERROR) {
        int error = WSAGetLastError();
        if (error != WSAEWOULDBLOCK) {
            closesocket(socket);
        }
        // 非阻塞 connect 返回 WSAEWOULDBLOCK 属预期，连接在后台建立，保留 socket。
        return FailWith(error);
    }
    if (caller_data != nullptr && caller_data->buf != nullptr && caller_data->len > 0) {
        if (!SendAll(socket, caller_data->buf, static_cast<int>(caller_data->len))) {
            closesocket(socket);
            return FailWith(WSAECONNREFUSED);
        }
    }
    return 0;
}

BOOL WSAAPI HookConnectEx(SOCKET socket, const sockaddr* name, int namelen, PVOID send_buffer,
                          DWORD send_length, LPDWORD bytes_sent, LPOVERLAPPED overlapped);
int WSAAPI HookConnect(SOCKET socket, const sockaddr* name, int namelen);
int WSAAPI HookWsaConnect(SOCKET socket, const sockaddr* name, int namelen, LPWSABUF caller_data,
                          LPWSABUF callee_data, LPQOS sqos, LPQOS gqos);
int WSAAPI HookGetAddrInfo(const char* node, const char* service, const ADDRINFOA* hints,
                           PADDRINFOA* res);
int WSAAPI HookGetAddrInfoW(const wchar_t* node, const wchar_t* service,
                            const ADDRINFOW* hints, PADDRINFOW* res);
int WSAAPI HookWsaIoctl(SOCKET socket, DWORD code, LPVOID in_buffer, DWORD in_length,
                        LPVOID out_buffer, DWORD out_length, LPDWORD out_bytes,
                        LPWSAOVERLAPPED overlapped,
                        LPWSAOVERLAPPED_COMPLETION_ROUTINE completion);
bool PatchIatEntry(HMODULE module, const char* dll_name, const char* function_name,
                   void* replacement, void** original);

using LoadLibraryWFn = HMODULE(WINAPI*)(LPCWSTR);
using LoadLibraryAFn = HMODULE(WINAPI*)(LPCSTR);
using LoadLibraryExWFn = HMODULE(WINAPI*)(LPCWSTR, HANDLE, DWORD);
using LoadLibraryExAFn = HMODULE(WINAPI*)(LPCSTR, HANDLE, DWORD);

LoadLibraryWFn g_real_loadlibrary_w = nullptr;
LoadLibraryAFn g_real_loadlibrary_a = nullptr;
LoadLibraryExWFn g_real_loadlibrary_ex_w = nullptr;
LoadLibraryExAFn g_real_loadlibrary_ex_a = nullptr;

// 主模块 IAT 各函数对应的 Hook 实现。
void* ReplacementFor(const char* name) {
    if (std::strcmp(name, "connect") == 0) {
        return reinterpret_cast<void*>(&HookConnect);
    }
    if (std::strcmp(name, "WSAConnect") == 0) {
        return reinterpret_cast<void*>(&HookWsaConnect);
    }
    if (std::strcmp(name, "getaddrinfo") == 0) {
        return reinterpret_cast<void*>(&HookGetAddrInfo);
    }
    if (std::strcmp(name, "GetAddrInfoW") == 0) {
        return reinterpret_cast<void*>(&HookGetAddrInfoW);
    }
    if (std::strcmp(name, "WSAIoctl") == 0) {
        return reinterpret_cast<void*>(&HookWsaIoctl);
    }
    return nullptr;
}

// 对单个模块的 IAT 应用全部 Hook（幂等；不导入 ws2_32 的模块自然跳过）。
void PatchModuleImports(HMODULE module) {
    if (module == nullptr || module == g_self_module) {
        return;
    }
    void* base = reinterpret_cast<void*>(module);
    std::lock_guard<std::mutex> lock(g_patch_mutex);
    if (!g_patched_modules.insert(base).second) {
        return;
    }
    for (const char* name : kInterceptedNames) {
        void* replacement = ReplacementFor(name);
        if (replacement == nullptr) {
            continue;
        }
        void* original = nullptr;
        PatchIatEntry(module, "ws2_32.dll", name, replacement, &original);
    }
}

// 枚举当前所有已加载模块并补丁（覆盖注入前已加载与运行时新加载的模块）。
// 限制：注入前已存在的网络连接不会被接管，行为如实记录于限制文档。
void PatchLoadedModules() {
    HMODULE modules[2048];
    DWORD needed = 0;
    if (!EnumProcessModules(GetCurrentProcess(), modules, sizeof(modules), &needed)) {
        return;
    }
    const DWORD count = needed / sizeof(HMODULE);
    for (DWORD index = 0; index < count && index < 2048; ++index) {
        PatchModuleImports(modules[index]);
    }
}

void PatchAfterLoad(HMODULE module, DWORD flags) {
    constexpr DWORD kResourceLoads =
        LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE;
    if (module == nullptr || (flags & kResourceLoads) != 0) {
        return;
    }
    PatchLoadedModules();
}

HMODULE WINAPI HookLoadLibraryW(LPCWSTR file) {
    HMODULE module = g_real_loadlibrary_w != nullptr ? g_real_loadlibrary_w(file) : nullptr;
    if (module != nullptr && g_installed.load(std::memory_order_acquire)) {
        PatchLoadedModules();
    }
    return module;
}

HMODULE WINAPI HookLoadLibraryA(LPCSTR file) {
    HMODULE module = g_real_loadlibrary_a != nullptr ? g_real_loadlibrary_a(file) : nullptr;
    if (module != nullptr && g_installed.load(std::memory_order_acquire)) {
        PatchLoadedModules();
    }
    return module;
}

HMODULE WINAPI HookLoadLibraryExW(LPCWSTR file, HANDLE file_handle, DWORD flags) {
    HMODULE module = g_real_loadlibrary_ex_w != nullptr
                         ? g_real_loadlibrary_ex_w(file, file_handle, flags)
                         : nullptr;
    if (module != nullptr && g_installed.load(std::memory_order_acquire)) {
        PatchAfterLoad(module, flags);
    }
    return module;
}

HMODULE WINAPI HookLoadLibraryExA(LPCSTR file, HANDLE file_handle, DWORD flags) {
    HMODULE module = g_real_loadlibrary_ex_a != nullptr
                         ? g_real_loadlibrary_ex_a(file, file_handle, flags)
                         : nullptr;
    if (module != nullptr && g_installed.load(std::memory_order_acquire)) {
        PatchAfterLoad(module, flags);
    }
    return module;
}

int WSAAPI HookWsaIoctl(SOCKET socket, DWORD code, LPVOID in_buffer, DWORD in_length,
                        LPVOID out_buffer, DWORD out_length, LPDWORD out_bytes,
                        LPWSAOVERLAPPED overlapped,
                        LPWSAOVERLAPPED_COMPLETION_ROUTINE completion) {
    if (g_real_wsaioctl == nullptr) {
        return FailWith(WSAEOPNOTSUPP);
    }
    if (g_installed.load(std::memory_order_acquire) && code == SIO_GET_EXTENSION_FUNCTION_POINTER &&
        in_buffer != nullptr && in_length == sizeof(GUID) && out_buffer != nullptr &&
        out_bytes != nullptr && std::memcmp(in_buffer, &kWsaIdConnectEx, sizeof(GUID)) == 0) {
        // 返回我们的 ConnectEx 实现，替换应用取得的函数指针。
        if (EnsureRealConnectEx()) {
            *static_cast<void**>(out_buffer) = reinterpret_cast<void*>(&HookConnectEx);
            *out_bytes = sizeof(void*);
            return 0;
        }
    }
    return g_real_wsaioctl(socket, code, in_buffer, in_length, out_buffer, out_length, out_bytes,
                           overlapped, completion);
}

// ConnectEx 只支持重叠 I/O：nonce 经管道回传后，原样调用真实 ConnectEx 连接
// rendezvous（含应用初始数据），完成通知与字节数保持原生语义。
BOOL WSAAPI HookConnectEx(SOCKET socket, const sockaddr* name, int namelen, PVOID send_buffer,
                          DWORD send_length, LPDWORD bytes_sent, LPOVERLAPPED overlapped) {
    ConnectExFn real_connectex = g_real_connectex.load(std::memory_order_acquire);
    if (!g_installed.load(std::memory_order_acquire) || real_connectex == nullptr) {
        WSASetLastError(WSAECONNREFUSED);
        return FALSE;
    }
    if (name != nullptr && IsLoopback(name)) {
        WSASetLastError(WSAEFAULT);
        return FALSE;
    }
    if (overlapped == nullptr) {
        WSASetLastError(WSAEINVAL);
        return FALSE;
    }

    HookRequest request{};
    if (!FillRequest(name, request)) {
        WSASetLastError(WSAEAFNOSUPPORT);
        return FALSE;
    }
    HANDLE pipe = OpenControlPipe();
    if (pipe == INVALID_HANDLE_VALUE) {
        WSASetLastError(WSAECONNREFUSED);
        return FALSE;
    }
    HookResponse response{};
    bool ok = WriteAll(pipe, &request, sizeof(request)) &&
              ReadAll(pipe, &response, sizeof(response));
    if (ok && response.status == 0 && response.port != 0) {
        ok = WriteAll(pipe, response.nonce, 16);
    }
    CloseHandle(pipe);
    if (!ok || std::memcmp(response.magic, kResponseMagic, 4) != 0 || response.version != 1) {
        WSASetLastError(WSAECONNREFUSED);
        return FALSE;
    }
    if (response.status != 0) {
        WSASetLastError(response.status == 1 ? WSAEACCES : WSAECONNREFUSED);
        return FALSE;
    }

    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    local.sin_port = response.port;
    BOOL result = real_connectex(socket, reinterpret_cast<const sockaddr*>(&local),
                                 sizeof(local), send_buffer, send_length, bytes_sent,
                                 overlapped);
    if (!result) {
        // WSA_IO_PENDING 属预期；其他错误保留原样，由应用按重叠语义处理。
        return FALSE;
    }
    return TRUE;
}

bool ShouldIntercept(SOCKET socket, const sockaddr* name) {
    if (name == nullptr || (name->sa_family != AF_INET && name->sa_family != AF_INET6)) {
        return false;
    }
    if (IsLoopback(name)) {
        return false;
    }
    int type = 0;
    int length = sizeof(type);
    if (getsockopt(socket, SOL_SOCKET, SO_TYPE, reinterpret_cast<char*>(&type), &length) != 0) {
        return false;
    }
    return type == SOCK_STREAM;
}

// 向 agent 请求假 IP。成功返回 true 并写出 4 字节（网络序）。
bool RequestFakeIp(const char* node, size_t length, uint8_t out[4]) {
    HANDLE pipe = OpenControlPipe();
    if (pipe == INVALID_HANDLE_VALUE) {
        return false;
    }
    DnsRequestHeader header{};
    std::memcpy(header.magic, kDnsRequestMagic, 4);
    header.version = 1;
    header.name_len = static_cast<uint8_t>(length);
    DnsResponse response{};
    bool ok = WriteAll(pipe, &header, sizeof(header)) &&
              WriteAll(pipe, node, static_cast<DWORD>(length)) &&
              ReadAll(pipe, &response, sizeof(response));
    CloseHandle(pipe);
    if (!ok || std::memcmp(response.magic, kDnsResponseMagic, 4) != 0 ||
        response.version != 1 || response.status != 0) {
        return false;
    }
    std::memcpy(out, response.address, 4);
    return true;
}

// 域名是否可拦截：ASCII、非 IP 字面量、长度合规。不可拦截的交给真实解析。
bool CanInterceptNode(const char* node, size_t length) {
    if (length == 0 || length > kMaxDomainLength) {
        return false;
    }
    for (size_t index = 0; index < length; ++index) {
        if (static_cast<unsigned char>(node[index]) >= 0x80) {
            return false;
        }
    }
    if (std::strchr(node, ':') != nullptr) {
        return false;
    }
    IN_ADDR literal{};
    return InetPtonA(AF_INET, node, &literal) != 1;
}

// 模板链用真实 getaddrinfo("127.0.0.1", service) 生成：结构由 ws2_32 分配，
// 应用调用 freeaddrinfo 释放安全；再把 AF_INET 节点的地址改写为假 IP。
int OverwriteTemplateWithFakeIp(uint8_t fake_ip[4], const char* service,
                                const ADDRINFOA* hints, PADDRINFOA* res) {
    ADDRINFOA* info = nullptr;
    int rc = g_real_getaddrinfo("127.0.0.1", service, hints, &info);
    if (rc != 0 || info == nullptr) {
        return rc;
    }
    for (ADDRINFOA* entry = info; entry != nullptr; entry = entry->ai_next) {
        if (entry->ai_family == AF_INET && entry->ai_addr != nullptr) {
            auto* address = reinterpret_cast<sockaddr_in*>(entry->ai_addr);
            std::memcpy(&address->sin_addr, fake_ip, 4);
        }
    }
    *res = info;
    return 0;
}

int OverwriteTemplateWithFakeIpW(uint8_t fake_ip[4], const wchar_t* service,
                                 const ADDRINFOW* hints, PADDRINFOW* res) {
    ADDRINFOW* info = nullptr;
    int rc = g_real_getaddrinfo_w(L"127.0.0.1", service, hints, &info);
    if (rc != 0 || info == nullptr) {
        return rc;
    }
    for (ADDRINFOW* entry = info; entry != nullptr; entry = entry->ai_next) {
        if (entry->ai_family == AF_INET && entry->ai_addr != nullptr) {
            auto* address = reinterpret_cast<sockaddr_in*>(entry->ai_addr);
            std::memcpy(&address->sin_addr, fake_ip, 4);
        }
    }
    *res = info;
    return 0;
}

int WSAAPI HookGetAddrInfo(const char* node, const char* service, const ADDRINFOA* hints,
                           PADDRINFOA* res) {
    if (!g_installed.load(std::memory_order_acquire) || g_real_getaddrinfo == nullptr ||
        node == nullptr || res == nullptr) {
        return g_real_getaddrinfo != nullptr
                   ? g_real_getaddrinfo(node, service, hints, res)
                   : FailWith(WSAHOST_NOT_FOUND);
    }
    // 纯 IPv6 请求不拦截（假 IP 只有 IPv4），行为与无 Hook 一致。
    if (hints != nullptr && hints->ai_family == AF_INET6) {
        return g_real_getaddrinfo(node, service, hints, res);
    }
    size_t length = std::strlen(node);
    if (!CanInterceptNode(node, length)) {
        return g_real_getaddrinfo(node, service, hints, res);
    }
    uint8_t fake_ip[4]{};
    if (!RequestFakeIp(node, length, fake_ip)) {
        return FailWith(WSAHOST_NOT_FOUND);
    }
    return OverwriteTemplateWithFakeIp(fake_ip, service, hints, res);
}

int WSAAPI HookGetAddrInfoW(const wchar_t* node, const wchar_t* service,
                            const ADDRINFOW* hints, PADDRINFOW* res) {
    if (!g_installed.load(std::memory_order_acquire) || g_real_getaddrinfo_w == nullptr ||
        node == nullptr || res == nullptr) {
        return g_real_getaddrinfo_w != nullptr
                   ? g_real_getaddrinfo_w(node, service, hints, res)
                   : FailWith(WSAHOST_NOT_FOUND);
    }
    if (hints != nullptr && hints->ai_family == AF_INET6) {
        return g_real_getaddrinfo_w(node, service, hints, res);
    }
    char narrow[256]{};
    size_t length = 0;
    while (node[length] != L'\0') {
        ++length;
    }
    if (length == 0 || length >= sizeof(narrow)) {
        return g_real_getaddrinfo_w(node, service, hints, res);
    }
    for (size_t index = 0; index < length; ++index) {
        if (node[index] >= 0x80) {
            return g_real_getaddrinfo_w(node, service, hints, res);
        }
        narrow[index] = static_cast<char>(node[index]);
    }
    if (!CanInterceptNode(narrow, length)) {
        return g_real_getaddrinfo_w(node, service, hints, res);
    }
    uint8_t fake_ip[4]{};
    if (!RequestFakeIp(narrow, length, fake_ip)) {
        return FailWith(WSAHOST_NOT_FOUND);
    }
    return OverwriteTemplateWithFakeIpW(fake_ip, service, hints, res);
}

int WSAAPI HookConnect(SOCKET socket, const sockaddr* name, int namelen) {
    if (!g_installed.load(std::memory_order_acquire) || g_real_connect == nullptr) {
        return g_real_connect != nullptr ? g_real_connect(socket, name, namelen)
                                         : FailWith(WSAECONNREFUSED);
    }
    if (!ShouldIntercept(socket, name)) {
        return g_real_connect(socket, name, namelen);
    }
    return ProxyConnect(socket, name, nullptr);
}

int WSAAPI HookWsaConnect(SOCKET socket, const sockaddr* name, int namelen,
                          LPWSABUF caller_data, LPWSABUF callee_data, LPQOS sqos,
                          LPQOS gqos) {
    if (g_real_wsa_connect == nullptr) {
        return FailWith(WSAECONNREFUSED);
    }
    if (!g_installed.load(std::memory_order_acquire) || !ShouldIntercept(socket, name)) {
        return g_real_wsa_connect(socket, name, namelen, caller_data, callee_data, sqos, gqos);
    }
    return ProxyConnect(socket, name, caller_data);
}

bool PatchIatEntry(HMODULE module, const char* dll_name, const char* function_name,
                   void* replacement, void** original) {
    auto* base = reinterpret_cast<uint8_t*>(module);
    auto* dos = reinterpret_cast<IMAGE_DOS_HEADER*>(base);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) {
        return false;
    }
    auto* nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) {
        return false;
    }
    const auto& directory =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    if (directory.VirtualAddress == 0 || directory.Size == 0) {
        return false;
    }

    HMODULE imported_module = GetModuleHandleA(dll_name);
    if (imported_module == nullptr) {
        return false;
    }
    FARPROC expected = GetProcAddress(imported_module, function_name);

    auto* descriptor = reinterpret_cast<IMAGE_IMPORT_DESCRIPTOR*>(
        base + directory.VirtualAddress);
    for (; descriptor->Name != 0; ++descriptor) {
        const char* module_name = reinterpret_cast<const char*>(base + descriptor->Name);
        if (_stricmp(module_name, dll_name) != 0 || descriptor->FirstThunk == 0) {
            continue;
        }
        auto* thunk = reinterpret_cast<IMAGE_THUNK_DATA64*>(base + descriptor->FirstThunk);
        IMAGE_THUNK_DATA64* original_thunk = descriptor->OriginalFirstThunk == 0
                                                 ? nullptr
                                                 : reinterpret_cast<IMAGE_THUNK_DATA64*>(
                                                       base + descriptor->OriginalFirstThunk);
        for (size_t index = 0; thunk[index].u1.Function != 0; ++index) {
            bool matches = false;
            if (original_thunk != nullptr && original_thunk[index].u1.AddressOfData != 0 &&
                (original_thunk[index].u1.Ordinal & IMAGE_ORDINAL_FLAG64) == 0) {
                auto* import = reinterpret_cast<IMAGE_IMPORT_BY_NAME*>(
                    base + original_thunk[index].u1.AddressOfData);
                matches = std::strcmp(reinterpret_cast<const char*>(import->Name),
                                      function_name) == 0;
            }
            if (!matches && expected != nullptr) {
                matches = reinterpret_cast<FARPROC>(thunk[index].u1.Function) == expected;
            }
            if (!matches) {
                continue;
            }
            if (reinterpret_cast<void*>(thunk[index].u1.Function) == replacement) {
                return true;
            }
            if (original != nullptr) {
                *original = reinterpret_cast<void*>(thunk[index].u1.Function);
            }
            DWORD old_protection = 0;
            if (!VirtualProtect(&thunk[index].u1.Function, sizeof(void*),
                                PAGE_READWRITE, &old_protection)) {
                return false;
            }
            thunk[index].u1.Function = reinterpret_cast<ULONGLONG>(replacement);
            VirtualProtect(&thunk[index].u1.Function, sizeof(void*),
                           old_protection, &old_protection);
            FlushInstructionCache(GetCurrentProcess(), &thunk[index].u1.Function,
                                  sizeof(void*));
            return true;
        }
    }
    return false;
}

void SignalReady() {
    wchar_t event_name[128]{};
    swprintf_s(event_name, L"Local\\socks5gateway-hook-ready-%lu", GetCurrentProcessId());
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, event_name);
    if (event != nullptr) {
        SetEvent(event);
        CloseHandle(event);
    }
}

}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason != DLL_PROCESS_ATTACH) {
        return TRUE;
    }
    DisableThreadLibraryCalls(module);
    g_self_module = module;
    HMODULE main_module = GetModuleHandleW(nullptr);
    bool connect_ok = PatchIatEntry(main_module, "ws2_32.dll", "connect",
                                    reinterpret_cast<void*>(&HookConnect),
                                    reinterpret_cast<void**>(&g_real_connect));
    PatchIatEntry(main_module, "ws2_32.dll", "WSAConnect",
                  reinterpret_cast<void*>(&HookWsaConnect),
                  reinterpret_cast<void**>(&g_real_wsa_connect));
    // DNS 拦截失败不阻止就绪：应用仍按 connect Hook 的 IP 行为工作。
    PatchIatEntry(main_module, "ws2_32.dll", "getaddrinfo",
                  reinterpret_cast<void*>(&HookGetAddrInfo),
                  reinterpret_cast<void**>(&g_real_getaddrinfo));
    PatchIatEntry(main_module, "ws2_32.dll", "GetAddrInfoW",
                  reinterpret_cast<void*>(&HookGetAddrInfoW),
                  reinterpret_cast<void**>(&g_real_getaddrinfo_w));
    // WSAIoctl 拦截用于在应用请求 ConnectEx 指针时替换为 Hook 实现。
    bool wsaioctl_ok = PatchIatEntry(main_module, "ws2_32.dll", "WSAIoctl",
                                     reinterpret_cast<void*>(&HookWsaIoctl),
                                     reinterpret_cast<void**>(&g_real_wsaioctl));
    if (wsaioctl_ok) {
        EnsureRealConnectEx();
    }
    // 运行时加载覆盖：拦截 LoadLibrary 系列，加载完成后补丁新模块的 IAT；
    // 初始化时先补丁已加载模块（注入前已存在的连接不接管，见限制文档）。
    PatchIatEntry(main_module, "kernel32.dll", "LoadLibraryW",
                  reinterpret_cast<void*>(&HookLoadLibraryW),
                  reinterpret_cast<void**>(&g_real_loadlibrary_w));
    PatchIatEntry(main_module, "kernel32.dll", "LoadLibraryA",
                  reinterpret_cast<void*>(&HookLoadLibraryA),
                  reinterpret_cast<void**>(&g_real_loadlibrary_a));
    PatchIatEntry(main_module, "kernel32.dll", "LoadLibraryExW",
                  reinterpret_cast<void*>(&HookLoadLibraryExW),
                  reinterpret_cast<void**>(&g_real_loadlibrary_ex_w));
    PatchIatEntry(main_module, "kernel32.dll", "LoadLibraryExA",
                  reinterpret_cast<void*>(&HookLoadLibraryExA),
                  reinterpret_cast<void**>(&g_real_loadlibrary_ex_a));
    PatchLoadedModules();
    if (connect_ok) {
        g_installed.store(true, std::memory_order_release);
        SignalReady();
    } else {
        OutputDebugStringW(L"[socks5-hook] 未找到 connect IAT 项\n");
    }
    return TRUE;
}
