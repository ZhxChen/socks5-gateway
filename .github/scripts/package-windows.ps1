# Run from the repository root on a fresh GitHub Windows runner.
param([Parameter(Mandatory)][string]$Version, [switch]$Distribution)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-StrictMode -Version Latest

if ($Distribution -and ($env:GITHUB_REF -cne "refs/tags/v$Version")) {
    throw 'Distribution builds require a matching v-prefixed tag'
}
$work = Join-Path $env:RUNNER_TEMP "s5-$([guid]::NewGuid())"
$null = New-Item -ItemType Directory $work
$env:S5_COMMIT = $env:GITHUB_SHA.Substring(0, 8)
$keyFile = Join-Path $work 'profile.key'
try {
    if ($Distribution) {
        if (!$env:S5_PROFILE_KEY_BASE64) { throw 'Missing release secret S5_PROFILE_KEY_BASE64' }
        $bytes = [Convert]::FromBase64String($env:S5_PROFILE_KEY_BASE64)
        $env:S5_PROFILE_KEY_BASE64 = $null
        if ($bytes.Length -ne 32) { throw 'The profile key must contain exactly 32 bytes' }
        [IO.File]::WriteAllBytes($keyFile, $bytes)
        $env:S5_PROFILE_KEY_FILE = $keyFile
        $env:S5_DISTRIBUTION = '1'
    }
    cargo build --manifest-path client/Cargo.toml --locked --workspace --release
} finally {
    if (Test-Path -LiteralPath $keyFile) { Remove-Item -LiteralPath $keyFile }
    $env:S5_PROFILE_KEY_FILE = $null
    $env:S5_DISTRIBUTION = $null
}

cmake -S client/hook -B client/build/hook -G 'Visual Studio 17 2022' -A x64
cmake --build client/build/hook --config Release --target socks5hook socks5-hook-launcher

# Hashes published by the maintainer at https://github.com/basil00/WinDivert/issues/411
function Get-VerifiedArchive([string]$Url, [string]$Expected) {
    $file = Join-Path $work ([IO.Path]::GetFileName(([uri]$Url).AbsolutePath))
    Invoke-WebRequest -Uri $Url -OutFile $file -MaximumRetryCount 3
    if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $Expected) {
        throw "SHA256 mismatch for $Url"
    }
    return $file
}
$binary = Get-VerifiedArchive 'https://github.com/basil00/WinDivert/releases/download/v2.2.2/WinDivert-2.2.2-A.zip' '63cb41763bb4b20f600b6de04e991a9c2be73279e317d4d82f237b150c5f3f15'
$source = Get-VerifiedArchive 'https://reqrypt.org/download/WinDivert-2.2.2-Source.zip' '8e904fbeef2a6180ffc533e9b636afd14282af7510e421a9cb381d978302acd9'
Expand-Archive -LiteralPath $binary -DestinationPath "$work/vendor"
$vendor = (Get-ChildItem "$work/vendor" -Directory -Filter 'WinDivert-2.2.2*').FullName
$signature = Get-AuthenticodeSignature -LiteralPath "$vendor/x64/WinDivert64.sys"
if ($signature.Status -ne 'Valid') { throw "Driver signature: $($signature.Status)" }

# Use an explicit allowlist so test executables, config files and build keys stay out.
$name = "socks5-client-$Version-windows-x64"
$stage = Join-Path $work $name
$null = New-Item -ItemType Directory -Force "$stage/licenses/WinDivert"
Copy-Item LICENSE "$stage/licenses/"
Copy-Item client/README.txt $stage
$license = Get-ChildItem $vendor -File | Where-Object BaseName -eq 'LICENSE'
if (!$license) { throw 'WinDivert license is missing' }
Copy-Item $license.FullName, $source "$stage/licenses/WinDivert/"
Copy-Item client/target/release/socks5-client.exe, client/target/release/socks5-client-ui.exe $stage
Copy-Item client/build/hook/bin/socks5-hook-launcher.exe, client/build/hook/bin/socks5hook.dll $stage
Copy-Item "$vendor/x64/WinDivert.dll", "$vendor/x64/WinDivert64.sys" $stage
Set-Content "$stage/VERSION.txt" -Value @($Version, $env:GITHUB_SHA) -Encoding ascii

$cli = & "$stage/socks5-client.exe" --version
if ($cli -cne "socks5-client $Version") { throw "CLI version mismatch: $cli" }
$null = New-Item -ItemType Directory -Force dist
$zip = "dist/$name.zip"
Compress-Archive -LiteralPath $stage -DestinationPath $zip
$archive = [IO.Compression.ZipFile]::OpenRead((Resolve-Path $zip).Path)
try {
    foreach ($file in Get-ChildItem $stage -File -Recurse) {
        $path = [IO.Path]::GetRelativePath($work, $file.FullName).Replace('\', '/')
        $entry = $archive.GetEntry($path)
        if (!$entry -or !$entry.Length -or $entry.Length -ne $file.Length) {
            throw "Missing or incomplete ZIP entry: $path"
        }
    }
} finally {
    $archive.Dispose()
}
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $PWD 'dist/SHA256SUMS'), "$hash  $name.zip" + [char]10)
