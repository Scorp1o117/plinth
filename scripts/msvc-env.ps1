# Keep the owner's PC usable: cap parallel compile jobs unless the caller set a value.
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
# Dot-source this file before using cargo on this machine:
#
#     . .\scripts\msvc-env.ps1
#
# It keeps the whole Rust toolchain on D: and points the MSVC linker at the project-local
# MSVC 14.44 + Windows SDK 10.0.28000.0 that the Basalt build already uses. No Visual Studio,
# Build Tools or administrator rights are needed.
#
# Override any root with an environment variable before sourcing:
#   PLINTH_RUST_ROOT   (default <workspace>\..\toolchains\rust, where <workspace> is the folder above this checkout)
#   PLINTH_MSVC_ROOT   (default <workspace>\local-inference-manager\data\basalt-build)

$rustRoot = if ($env:PLINTH_RUST_ROOT) { $env:PLINTH_RUST_ROOT } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\toolchains\rust") }
$bb       = if ($env:PLINTH_MSVC_ROOT) { $env:PLINTH_MSVC_ROOT } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\local-inference-manager\data\basalt-build") }
$msvcVer  = '14.44.35207'
$sdkVer   = '10.0.28000.0'

$msvc = Join-Path $bb "msvc\Contents\VC\Tools\MSVC\$msvcVer"
$sdk  = Join-Path $bb 'sdk\c'
$shim = Join-Path $bb 'shim'   # contains an empty OLDNAMES.lib, which the SDK-only layout lacks

foreach ($p in @("$msvc\bin\Hostx64\x64\link.exe", "$sdk\Include\$sdkVer\ucrt", "$sdk\ucrt\x64", "$sdk\um\x64", "$rustRoot\cargo\bin\cargo.exe")) {
    if (-not (Test-Path $p)) { throw "msvc-env.ps1: missing $p" }
}

$env:RUSTUP_HOME = Join-Path $rustRoot 'rustup'
$env:CARGO_HOME  = Join-Path $rustRoot 'cargo'
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'

$env:INCLUDE = "$msvc\include;$sdk\Include\$sdkVer\ucrt;$sdk\Include\$sdkVer\um;$sdk\Include\$sdkVer\shared"
$env:LIB     = "$shim;$msvc\lib\x64;$sdk\ucrt\x64;$sdk\um\x64"
# The MSVC link.exe must come before Git's /usr/bin/link, and the SDK's resource compiler (rc.exe) has to be on PATH too:
# tauri-winres fails the desktop build without it, and `scripts\cargo.cmd` only sets up this file.
$env:PATH    = "$sdk\bin\$sdkVer\x64;$msvc\bin\Hostx64\x64;$env:CARGO_HOME\bin;$env:PATH"

Write-Host "plinth: Rust at $rustRoot, MSVC $msvcVer, SDK $sdkVer"
