#Requires -Version 5.1
<#
Runs the ignored real-server integration tests with a temporary environment.
The SOCKS5 test server and test user must already exist; this script does not
start Docker. Use test-real-server.sh on the Docker host for the full flow.

Examples:
  .\test-real-server.ps1 -Upstream 172.20.10.21:11080 -Username clienttest
  $env:SOCKS5_TEST_PASSWORD = "..." ; .\test-real-server.ps1 -Upstream ... -Username ...
#>
[CmdletBinding()]
param(
    [string]$Upstream = $env:SOCKS5_TEST_UPSTREAM,
    [string]$Username = $env:SOCKS5_TEST_USERNAME,
    [string]$Target = $(if ($env:SOCKS5_TEST_TARGET) { $env:SOCKS5_TEST_TARGET } else { "example.com:80" })
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Upstream)) {
    throw "Missing -Upstream (or set SOCKS5_TEST_UPSTREAM), for example 172.20.10.21:11080"
}
if ([string]::IsNullOrWhiteSpace($Username)) {
    throw "Missing -Username (or set SOCKS5_TEST_USERNAME)"
}

$password = $env:SOCKS5_TEST_PASSWORD
$bstr = [IntPtr]::Zero
if ([string]::IsNullOrEmpty($password)) {
    $secure = Read-Host "SOCKS5 test password" -AsSecureString
    $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    try {
        $password = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
    }
    finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
    }
}
if ([string]::IsNullOrEmpty($password)) {
    throw "The SOCKS5 test password is empty"
}

$names = @("SOCKS5_TEST_UPSTREAM", "SOCKS5_TEST_USERNAME", "SOCKS5_TEST_PASSWORD", "SOCKS5_TEST_TARGET")
$previous = @{}
foreach ($name in $names) {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
}

try {
    $env:SOCKS5_TEST_UPSTREAM = $Upstream
    $env:SOCKS5_TEST_USERNAME = $Username
    $env:SOCKS5_TEST_PASSWORD = $password
    $env:SOCKS5_TEST_TARGET = $Target

    $build = Join-Path $PSScriptRoot "build-windows.cmd"
    if (-not (Test-Path -LiteralPath $build)) {
        throw "Build script not found: $build"
    }

    Write-Host "Running real-server tests against $Upstream as $Username (target: $Target)"
    & $build test -p client-agent --test real_server -- --ignored --nocapture
    if ($LASTEXITCODE -ne 0) {
        throw "Real-server tests failed with exit code $LASTEXITCODE"
    }
}
finally {
    foreach ($name in $names) {
        if ($null -eq $previous[$name]) {
            Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue
        }
        else {
            Set-Item -Path "Env:$name" -Value $previous[$name]
        }
    }
}
