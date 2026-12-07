# Builds the signed Plinth setup with the command line in it, in the one order that keeps both from the same commit:
#   1. cargo build --release -p plinth-cli          (plinth.exe)
#   2. copy it to target\cli-stage\plinth.exe        (what crates\plinth-desktop\tauri.release.json bundles next to the app)
#   3. tauri build --bundles nsis --config tauri.release.json   (compiles the desktop app, bundles, signs the updater file)
#   4. tools\make-latest-json.mjs                    (latest.json, checked against the public key in tauri.conf.json)
# Nothing is pushed or published. The updater key and its password are read from -SecretsDir and never printed.
# Usage:  pwsh scripts\release-build.ps1 [-SecretsDir <work>\secrets] [-Notes "text"]
# <work> is PLINTH_WORK, or the folder that holds this checkout when it is not set.
param(
  [string]$SecretsDir = '',
  [string]$Notes = 'Plinth 0.1.0'
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $SecretsDir) { $work = if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { (Resolve-Path (Join-Path $root '..')).Path }; $SecretsDir = Join-Path $work 'secrets' }
$desktop = Join-Path $root 'crates\plinth-desktop'
. (Join-Path $desktop 'scripts-env.ps1')                 # MSVC, SDK, CARGO_BUILD_JOBS=4 unless set
if (-not $env:PLINTH_MAX_NEW_BYTES) { $env:PLINTH_MAX_NEW_BYTES = '5000000000' }
$key = Join-Path $SecretsDir 'plinth-updater.key'; $pw = Join-Path $SecretsDir 'plinth-updater.key.password.txt'
if (-not (Test-Path $key) -or -not (Test-Path $pw)) { throw "updater key or password file not found in $SecretsDir" }
$dirty = git -C $root status --porcelain -- . ':!crates/plinth-desktop/gen'
if ($dirty) { Write-Warning "the working tree is not clean; the build record must say so:`n$dirty" }
$t0 = Get-Date
Push-Location $root
try {
  cargo build --release -p plinth-cli; if ($LASTEXITCODE) { throw 'cargo build -p plinth-cli failed' }
  New-Item -ItemType Directory -Force (Join-Path $root 'target\cli-stage') | Out-Null
  Copy-Item (Join-Path $root 'target\release\plinth.exe') (Join-Path $root 'target\cli-stage\plinth.exe') -Force
  if (-not (Test-Path (Join-Path $desktop 'node_modules\.bin\tauri.cmd'))) { Push-Location $desktop; npm ci; Pop-Location }
  $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content $key -Raw)
  $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = (Get-Content $pw -Raw).Trim()
  Push-Location $desktop
  try { & .\node_modules\.bin\tauri.cmd build --bundles nsis --config tauri.release.json; if ($LASTEXITCODE) { throw 'tauri build failed' } } finally { Pop-Location }
  $setup = Join-Path $root 'target\release\bundle\nsis\Plinth_0.1.0_x64-setup.exe'
  node (Join-Path $desktop 'tools\make-latest-json.mjs') $setup (Join-Path (Split-Path $setup) 'latest.json') --notes $Notes
  if ($LASTEXITCODE) { throw 'latest.json check failed' }
  $f = Get-Item $setup
  '{0}  {1:N0} bytes  SHA-256 {2}  ({3:N0} s)' -f $f.Name, $f.Length, (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower(), ((Get-Date) - $t0).TotalSeconds
} finally {
  Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
  Pop-Location
  git -C $root checkout -- crates/plinth-desktop/gen 2>$null   # the build rewrites two generated schema files (line endings only)
}
