# Debug build with the TEST updater public key compiled in (TAURI_CONFIG merges over tauri.conf.json at build time).
# The committed tauri.conf.json holds the real release public key; this build swaps in the test key so the local update server (signed with the test key) verifies. Rebuild without TAURI_CONFIG afterwards to get the normal exe.
param([string]$Keys = (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..\..") }) 'keys-test'))
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\..\scripts-env.ps1') | Out-Null
$env:CARGO_BUILD_JOBS = '4'
$pub = (Get-Content "$Keys\test.key.pub" -Raw).Trim()
$env:TAURI_CONFIG = (@{ plugins = @{ updater = @{ pubkey = $pub } } } | ConvertTo-Json -Compress -Depth 5)
cargo build -p plinth-desktop --features custom-protocol
