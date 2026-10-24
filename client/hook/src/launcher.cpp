// 受控启动器：挂起启动目标，注入 Hook DLL，等待 Hook 就绪事件后恢复主线程。
#include <windows.h>
#include <cstdio>
#include <cstdlib>
#include <iterator>
#include <string>
#include <vector>

namespace {

std::wstring QuoteArgument(const std::wstring& value) {
    std::wstring result = L"\"";
    size_t backslashes = 0;
    for (wchar_t ch : value) {
        if (ch == L'\\') {
            ++backslashes;
            continue;
        }
        if (ch == L'"') {
            result.append(backslashes * 2 + 1, L'\\');
            result.push_back(L'"');
            backslashes = 0;
            continue;
        }
        result.append(backslashes, L'\\');
        backslashes = 0;
        result.push_back(ch);
    }
    result.append(backslashes * 2, L'\\');
    result.push_back(L'"');
    return result;
}

void PrintError(const wchar_t* action) {
    std::fwprintf(stderr, L"%s 失败: %lu\n", action, GetLastError());
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
    SetConsoleOutputCP(CP_UTF8);
    bool wait_for_target = false;
    int first = 1;
    if (argc > 1 && std::wcscmp(argv[1], L"--wait") == 0) {
        wait_for_target = true;
        first = 2;
    }
    if (argc < first + 4 || std::wcscmp(argv[first], L"--dll") != 0 ||
        std::wcscmp(argv[first + 2], L"--") != 0) {
        std::fwprintf(stderr,
                      L"用法: socks5-hook-launcher [--wait] --dll <hook.dll> -- <exe> [args...]\n");
        return 2;
    }

    wchar_t full_dll[MAX_PATH * 4]{};
    if (GetFullPathNameW(argv[first + 1], static_cast<DWORD>(std::size(full_dll)), full_dll,
                         nullptr) == 0) {
        PrintError(L"GetFullPathNameW");
        return 2;
    }

    std::wstring command_line;
    for (int index = first + 3; index < argc; ++index) {
        if (!command_line.empty()) {
            command_line.push_back(L' ');
        }
        command_line += QuoteArgument(argv[index]);
    }
    std::vector<wchar_t> mutable_command(command_line.begin(), command_line.end());
    mutable_command.push_back(L'\0');

    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION process{};
    if (!CreateProcessW(
            nullptr,
            mutable_command.data(),
            nullptr,
            nullptr,
            FALSE,
            CREATE_SUSPENDED,
            nullptr,
            nullptr,
            &startup,
            &process)) {
        PrintError(L"CreateProcessW");
        return 1;
    }

    const std::wstring event_name =
        L"Local\\socks5gateway-hook-ready-" + std::to_wstring(process.dwProcessId);
    HANDLE ready = CreateEventW(nullptr, TRUE, FALSE, event_name.c_str());
    if (ready == nullptr) {
        PrintError(L"CreateEventW");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    const size_t dll_bytes = (std::wcslen(full_dll) + 1) * sizeof(wchar_t);
    void* remote = VirtualAllocEx(
        process.hProcess, nullptr, dll_bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (remote == nullptr) {
        PrintError(L"VirtualAllocEx");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    if (!WriteProcessMemory(process.hProcess, remote, full_dll, dll_bytes, nullptr)) {
        PrintError(L"WriteProcessMemory");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    auto load_library = reinterpret_cast<LPTHREAD_START_ROUTINE>(
        GetProcAddress(kernel, "LoadLibraryW"));
    if (load_library == nullptr) {
        PrintError(L"GetProcAddress(LoadLibraryW)");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    HANDLE thread = CreateRemoteThread(
        process.hProcess, nullptr, 0, load_library, remote, 0, nullptr);
    if (thread == nullptr) {
        PrintError(L"CreateRemoteThread");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    DWORD load_result = 0;
    bool loaded = WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0 &&
                  GetExitCodeThread(thread, &load_result) != 0 && load_result != 0;
    CloseHandle(thread);

    if (!loaded) {
        std::fwprintf(stderr, L"注入 DLL 失败或超时\n");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    DWORD wait = WaitForSingleObject(ready, 5000);
    if (wait != WAIT_OBJECT_0) {
        std::fwprintf(stderr, L"Hook 未在 5 秒内就绪，已终止目标进程\n");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    if (ResumeThread(process.hThread) == static_cast<DWORD>(-1)) {
        PrintError(L"ResumeThread");
        TerminateProcess(process.hProcess, 1);
        CloseHandle(ready);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        return 1;
    }

    std::wprintf(L"已注入 PID %lu，Hook 已就绪\n", process.dwProcessId);
    DWORD target_exit = 0;
    if (wait_for_target) {
        WaitForSingleObject(process.hProcess, INFINITE);
        GetExitCodeProcess(process.hProcess, &target_exit);
    }
    CloseHandle(ready);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return wait_for_target ? static_cast<int>(target_exit) : 0;
}
