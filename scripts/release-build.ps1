# Builds the signed Plinth setup with the command line in it, in the one order that keeps both from the same commit:
#   1. cargo build --release -p plinth-cli          (plinth.exe)
#   2. copy it to target\cli-stage\plinth.exe        (what crates\plinth-desktop\tauri.release.json bundles next to the app)
#   3. tauri build --bundles nsis --config tauri.release.json   (compiles the desktop app, bundles, signs the updater file)
#   4. tools\make-latest-json.mjs                    (latest.json, checked against the public key in tauri.conf.json)
# Nothing is pushed or published. The updater key and its password are read from -SecretsDir and never printed.
# Usage:  pwsh scripts\release-build.ps1 [-SecretsDir <work>\secrets] [-Notes "text"] [-Version <semver>] [-TestRelease] [-DryRun]
# <work> is PLINTH_WORK, or the folder that holds this checkout when it is not set.
#
# -Version 0.1.0-rc.5   Builds that version without leaving the repo changed. The version lives in three files, and the build
#                       needs it in all of them: Cargo.toml ([workspace.package] version, which plinth-desktop, plinth-cli and
#                       the other crates inherit; CARGO_PKG_VERSION: log line, About, user agents), Cargo.lock (the six plinth
#                       entries, or cargo rewrites it) and crates\plinth-desktop\tauri.conf.json (the app's own version, the
#                       setup file name Plinth_<version>_x64-setup.exe, the signed trusted comment, latest.json). The script
#                       refuses to start when any of the three has uncommitted changes, changes them, builds, and puts the
#                       original bytes back in a finally block (also after an error or Ctrl+C), then checks git agrees.
#                       Semver only: 0.1.0-rc.4 < 0.1.0-rc.5 < 0.1.0. No leading v, no +build, numbers up to 65535.
# -TestRelease          Needs -Version with a pre-release part. latest.json notes and target\release\bundle\nsis\release-notes.md
#                       say in English and Chinese that this is a test build for the self-update check, not the 0.1.0 release.
#                       The texts are in scripts\test-release\ (English first, then Chinese).
# -Notes "text"         What latest.json carries as the new version's notes (the update card shows it). Without it the script
#                       reads docs\release-notes-<version>.md (English first, then Chinese, like docs\release-notes-0.1.1.md).
#                       When that file does not exist either, the notes are the placeholder "Plinth <version>" and the script
#                       warns: the update card then only names the version. -TestRelease wins over the file.
#                       Notes that come from a file go to tools\make-latest-json.mjs as --notes-file <a file under target\>, not on
#                       the command line: a real release's notes do not fit in one argument (0.1.7's are 60 KB, over the Windows
#                       limit of about 32 KB, which made the 0.1.0 build stop after the setup was signed).
# -DryRun               Prints every file it would change and the final values; changes nothing, builds nothing, exits 0.
#                       (Exits 1 with the reason when the real run would refuse to start.)
# Without -Version nothing changes from the plain build.
param(
  [string]$SecretsDir = '',
  [string]$Notes = '',
  [string]$Version = '',
  [switch]$TestRelease,
  [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$desktop = Join-Path $root 'crates\plinth-desktop'
$override = $PSBoundParameters.ContainsKey('Version')

# ---- the version rules (the same as tools\version-lib.mjs; scripts\test-release-build.ps1 checks that they agree)
$semver = '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?\z'
function Get-VersionProblem([string]$v) {
  if (-not $v) { return 'the version is empty' }
  if ($v -match '^[vV]') { return "`"$v`" starts with `"v`"; give the version without it (the tag adds the `"v`")" }
  if ($v.Contains('+')) { return "`"$v`" has build metadata (+...); the updater ignores it when comparing, so it is not allowed" }
  $m = [regex]::Match($v, $semver)
  $bad = "`"$v`" is not a version like 0.1.0 or 0.1.0-rc.5 (semver, numbers up to 65535, no leading zeros)"
  if (-not $m.Success -or $v.Length -gt 64) { return $bad }
  foreach ($i in 1..3) { $g = $m.Groups[$i].Value; if ($g.Length -gt 5 -or [int]$g -gt 65535) { return $bad } }
  return ''
}
if ($override) { $p = Get-VersionProblem $Version; if ($p) { throw "-Version: $p" } }
if ($TestRelease) {
  if (-not $override) { throw '-TestRelease needs -Version (for example -Version 0.1.0-rc.5): a test build must not carry the version of the real release' }
  if (-not $Version.Contains('-')) { throw "-TestRelease needs a pre-release version such as 0.1.0-rc.5, not $Version (that would look like the real release)" }
}

# ---- what is in the checkout now
$files = @(
  @{ Rel = 'Cargo.toml'; Kind = 'cargo-toml' },
  @{ Rel = 'Cargo.lock'; Kind = 'cargo-lock' },
  @{ Rel = 'crates/plinth-desktop/tauri.conf.json'; Kind = 'tauri-conf' }
)
foreach ($f in $files) { $f.Path = Join-Path $root ($f.Rel -replace '/', '\') }
$utf8 = New-Object System.Text.UTF8Encoding($false)
$cargoText = [IO.File]::ReadAllText($files[0].Path)
$cargoRe = [regex]'(?m)^\[workspace\.package\]\r?\n(?:(?!\[)[^\r\n]*\r?\n)*?version\s*=\s*"([^"]+)"'
$cm = $cargoRe.Match($cargoText)
if (-not $cm.Success) { throw 'Cargo.toml: no version under [workspace.package]' }
$cargoVersion = $cm.Groups[1].Value
$conf = Get-Content $files[2].Path -Raw -Encoding UTF8 | ConvertFrom-Json
$confVersion = [string]$conf.version
$productName = [string]$conf.productName
if ($cargoVersion -ne $confVersion) { Write-Warning "Cargo.toml says $cargoVersion but tauri.conf.json says $confVersion" }
$effective = if ($override) { $Version } else { $confVersion }
$tag = "v$effective"
$setupName = "${productName}_${effective}_x64-setup.exe"
function Get-RelPath([string]$p) { $p.Substring($root.Length + 1) }
$nsisDir = Join-Path $root 'target\release\bundle\nsis'
$setup = Join-Path $nsisDir $setupName
$repo = $env:PLINTH_REPO
if (-not $repo) { $line = Select-String -Path (Join-Path $desktop 'release-config.env') -Pattern '^PLINTH_REPO=(.*)$' | Select-Object -First 1; if ($line) { $repo = $line.Matches[0].Groups[1].Value.Trim() } }
$latestUrl = "https://github.com/$repo/releases/latest/download/latest.json"
$assetUrl = "https://github.com/$repo/releases/download/$tag/$setupName"

# ---- the notes: -Notes wins; else docs\release-notes-<version>.md (English first, then Chinese); else a placeholder
$notesGiven = $PSBoundParameters.ContainsKey('Notes')
$notesFile = Join-Path (Join-Path $root 'docs') "release-notes-$effective.md"
$notesText = ''
$notesSource = ''
$notesFromFile = $false
$releaseNotesTemplate = ''
if ($TestRelease) {
  $testNotes = (Get-Content (Join-Path $PSScriptRoot 'test-release\updater-notes.txt') -Raw -Encoding UTF8).Replace('{{VERSION}}', $effective).Trim()
  $notesText = if ($notesGiven) { "$testNotes`n`n$Notes" } else { $testNotes }
  $notesSource = '-TestRelease (scripts\test-release\updater-notes.txt)'
  $releaseNotesTemplate = Get-Content (Join-Path $PSScriptRoot 'test-release\release-notes.md') -Raw -Encoding UTF8
} elseif ($notesGiven) {
  $notesText = $Notes
  $notesSource = '-Notes'
} elseif (Test-Path $notesFile) {
  $notesText = (Get-Content $notesFile -Raw -Encoding UTF8).Trim()
  $notesSource = "docs/release-notes-$effective.md"
  $notesFromFile = $true
} else {
  $notesText = "Plinth $effective"
  $notesSource = "placeholder, no docs/release-notes-$effective.md"
  Write-Warning "no docs/release-notes-$effective.md: the notes in latest.json are the placeholder `"Plinth $effective`", so the app's update card only names the version. Write that file (English first, then Chinese, like docs/release-notes-0.1.1.md) or pass -Notes."
}
function Expand-ReleaseNotes([string]$sha) {
  $releaseNotesTemplate.Replace('{{VERSION}}', $effective).Replace('{{TAG}}', $tag).Replace('{{SETUP}}', $setupName).Replace('{{SHA256}}', $sha).Replace('{{REPO}}', "$repo")
}

# ---- the three files with the version put in (nothing is written here)
function Convert-VersionText([string]$kind, [string]$text, [string]$old, [string]$new) {
  $o = [regex]::Escape($old)
  switch ($kind) {
    'cargo-toml' { $re = [regex]('(?m)(^\[workspace\.package\]\r?\n(?:(?!\[)[^\r\n]*\r?\n)*?version\s*=\s*")' + $o + '(")'); $n = 1 }
    'cargo-lock' { $re = [regex]('(?m)(^name = "plinth-[a-z0-9-]+"\r?\nversion = ")' + $o + '(")'); $n = -1 }
    'tauri-conf' { $re = [regex]('(?m)(^\s*"version"\s*:\s*")' + $o + '(")'); $n = 1 }
  }
  if (-not $re.IsMatch($text)) { throw "$kind : the version $old was not found where it should be" }
  if ($kind -eq 'cargo-lock') {
    $names = @($re.Matches($text) | ForEach-Object { ($_.Groups[1].Value -split '"')[1] })
    foreach ($need in 'plinth-cli', 'plinth-desktop') { if ($names -notcontains $need) { throw "Cargo.lock: no entry for $need at version $old" } }
  }
  return $re.Replace($text, ('${1}' + $new + '${2}'), $n)
}
function Get-ChangedLines([string]$old, [string]$new) {
  $a = $old -split "`n"; $b = $new -split "`n"
  for ($i = 0; $i -lt $a.Count; $i++) { if ($a[$i] -ne $b[$i]) { [pscustomobject]@{ Line = $i + 1; Before = $a[$i].Trim(); After = $b[$i].Trim() } } }
}
$changes = @()
if ($override -and ($Version -ne $cargoVersion -or $Version -ne $confVersion)) {
  foreach ($f in $files) {
    $old = if ($f.Kind -eq 'tauri-conf') { $confVersion } else { $cargoVersion }
    $before = [IO.File]::ReadAllText($f.Path)
    $after = Convert-VersionText $f.Kind $before $old $Version
    $changes += [pscustomobject]@{ Rel = $f.Rel; Path = $f.Path; Before = $before; After = $after; Lines = @(Get-ChangedLines $before $after) }
  }
}

# ---- the three files must be as committed, or the original bytes put back afterwards would not be what git has
$dirtyFiles = ''
if ($changes.Count) {
  $dirtyFiles = (git -C $root status --porcelain -- ($files | ForEach-Object { $_.Rel }) | Out-String).Trim()
  if ($dirtyFiles) { throw "-Version needs Cargo.toml, Cargo.lock and tauri.conf.json without uncommitted changes (it changes them for the build and restores them). Commit, stash or restore them first:`n$dirtyFiles`nIf an earlier -Version build was killed, run: git checkout -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json" }
}

$key = $null
if (-not $SecretsDir) { $work = if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { (Resolve-Path (Join-Path $root '..')).Path }; $SecretsDir = Join-Path $work 'secrets' }
$key = Join-Path $SecretsDir 'plinth-updater.key'; $pw = Join-Path $SecretsDir 'plinth-updater.key.password.txt'

if ($DryRun) {
  Write-Host 'DRY RUN: nothing is changed, nothing is built, nothing is written.'
  Write-Host ("mode:            {0}" -f $(if ($override) { "version override ($confVersion -> $Version)" } else { 'plain build (no -Version): no source file is touched' }))
  Write-Host ("test release:    {0}" -f $(if ($TestRelease) { 'yes (-TestRelease)' } else { 'no' }))
  if ($changes.Count) {
    Write-Host 'files that would be changed for the build and put back afterwards (the original bytes are restored in a finally block):'
    foreach ($c in $changes) {
      Write-Host ("  {0}  ({1} line{2})" -f $c.Rel, $c.Lines.Count, $(if ($c.Lines.Count -ne 1) { 's' }))
      foreach ($l in $c.Lines) { Write-Host ("    line {0}: {1}  ->  {2}" -f $l.Line, $l.Before, $l.After) }
    }
    Write-Host 'git status of those three files: clean (the real run needs that)'
  } elseif ($override) {
    Write-Host "files that would be changed: none (-Version $Version is the version already in the checkout)"
  } else {
    Write-Host 'files that would be changed: none'
  }
  Write-Host 'files the build would write or replace (all under target\, git-ignored):'
  Write-Host '  target\release\plinth.exe, target\cli-stage\plinth.exe'
  Write-Host "  $(Get-RelPath $setup)"
  Write-Host "  $(Get-RelPath $setup).sig   (made by tauri build)"
  Write-Host "  $(Get-RelPath (Join-Path $nsisDir 'latest.json'))   (an older one is deleted first)"
  if ($TestRelease) { Write-Host "  $(Get-RelPath (Join-Path $nsisDir 'release-notes.md'))" }
  Write-Host 'final values:'
  Write-Host "  version (tauri.conf.json, Cargo.toml, Cargo.lock, About, installer, latest.json): $effective"
  Write-Host "  git tag / release:  $tag"
  Write-Host "  installer:          $setupName"
  Write-Host "  asset url in latest.json: $assetUrl"
  Write-Host "  update address in the app: $latestUrl"
  Write-Host "  latest.json notes ($notesSource):"
  foreach ($l in ($notesText -split "`n")) { Write-Host "    | $l" }
  if ($notesFromFile) { Write-Host "    (goes to make-latest-json.mjs as --notes-file target\latest-notes-$effective.txt, not on the command line)" }
  if ($TestRelease) {
    Write-Host '  release-notes.md:'
    foreach ($l in ((Expand-ReleaseNotes '<computed after the build>') -split "`n")) { Write-Host "    | $($l.TrimEnd())" }
  }
  Write-Host ("updater key and password in {0}: {1}" -f $SecretsDir, $(if ((Test-Path $key) -and (Test-Path $pw)) { 'found' } else { 'NOT FOUND (the real run would stop here)' }))
  Write-Host 'DRY RUN done, exit 0.'
  exit 0
}

. (Join-Path $desktop 'scripts-env.ps1')                 # MSVC, SDK, CARGO_BUILD_JOBS=4 unless set
if (-not $env:PLINTH_MAX_NEW_BYTES) { $env:PLINTH_MAX_NEW_BYTES = '5000000000' }
if (-not (Test-Path $key) -or -not (Test-Path $pw)) { throw "updater key or password file not found in $SecretsDir" }
$dirty = git -C $root status --porcelain -- . ':!crates/plinth-desktop/gen'
if ($dirty) { Write-Warning "the working tree is not clean; the build record must say so:`n$dirty" }
$originals = @{}
foreach ($c in $changes) { $originals[$c.Path] = [IO.File]::ReadAllBytes($c.Path) }
$notesTmp = ''
$t0 = Get-Date
Push-Location $root
try {
  foreach ($c in $changes) { [IO.File]::WriteAllText($c.Path, $c.After, $utf8); Write-Host "version override: $($c.Rel) -> $Version (restored when the script ends)" }
  if ($changes.Count) {
    $check = Get-Content $files[2].Path -Raw -Encoding UTF8 | ConvertFrom-Json
    if ([string]$check.version -ne $Version -or -not ([IO.File]::ReadAllText($files[0].Path) -match ('(?m)^version\s*=\s*"' + [regex]::Escape($Version) + '"'))) { throw 'the version override did not take' }
  }
  $latest = Join-Path $nsisDir 'latest.json'
  Remove-Item $latest, (Join-Path $nsisDir 'release-notes.md') -ErrorAction SilentlyContinue   # never leave an older one to be uploaded by mistake
  cargo build --release -p plinth-cli; if ($LASTEXITCODE) { throw 'cargo build -p plinth-cli failed' }
  New-Item -ItemType Directory -Force (Join-Path $root 'target\cli-stage') | Out-Null
  Copy-Item (Join-Path $root 'target\release\plinth.exe') (Join-Path $root 'target\cli-stage\plinth.exe') -Force
  if (-not (Test-Path (Join-Path $desktop 'node_modules\.bin\tauri.cmd'))) { Push-Location $desktop; npm ci; Pop-Location }
  $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content $key -Raw)
  $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = (Get-Content $pw -Raw).Trim()
  Push-Location $desktop
  try { & .\node_modules\.bin\tauri.cmd build --bundles nsis --config tauri.release.json; if ($LASTEXITCODE) { throw 'tauri build failed' } } finally { Pop-Location }
  $mk = @((Join-Path $desktop 'tools\make-latest-json.mjs'), $setup, $latest)
  if ($notesFromFile) {
    # Through a file under target\: a release's notes are too long for one command-line argument on Windows (0.1.7: 60 KB).
    $notesTmp = Join-Path (Join-Path $root 'target') "latest-notes-$effective.txt"
    [IO.File]::WriteAllText($notesTmp, $notesText, $utf8)
    $mk += @('--notes-file', $notesTmp)
  } else {
    $mk += @('--notes', $notesText)
  }
  if ($override) { $mk += @('--version', $Version) }
  node @mk
  if ($LASTEXITCODE) { throw 'latest.json check failed' }
  # The detached manifest signature. Optional: a build without the manifest key (the 0.1.5-0.1.7 migration window) still
  # produces a usable latest.json. With it, latest.json.minisig is published beside latest.json (release asset and
  # Pages), and a 0.1.8+ client verifies the manifest before it uses any URL or checksum.
  if ($env:PLINTH_UPDATE_SIGN_KEY_FILE) {
    node (Join-Path $desktop 'tools\sign-latest-json.mjs') $latest --key $env:PLINTH_UPDATE_SIGN_KEY_FILE
    if ($LASTEXITCODE) { throw 'latest.json signing failed' }
    Write-Host "  signed: $latest.minisig (upload it beside latest.json)"
  } else {
    Write-Warning 'PLINTH_UPDATE_SIGN_KEY_FILE is not set: latest.json is not signed, so a 0.1.8+ build with the manifest key will refuse it'
  }
  if ($notesTmp) { Remove-Item $notesTmp -ErrorAction SilentlyContinue }
  $f = Get-Item $setup
  $sha = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
  if ($TestRelease) { [IO.File]::WriteAllText((Join-Path (Split-Path $setup) 'release-notes.md'), (Expand-ReleaseNotes $sha), $utf8); Write-Host "wrote $(Join-Path (Split-Path $setup) 'release-notes.md')" }
  '{0}  {1:N0} bytes  SHA-256 {2}  ({3:N0} s)' -f $f.Name, $f.Length, $sha, ((Get-Date) - $t0).TotalSeconds
} finally {
  if ($notesTmp) { Remove-Item $notesTmp -ErrorAction SilentlyContinue }
  Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
  Pop-Location
  git -C $root checkout -- crates/plinth-desktop/gen 2>$null   # the build rewrites two generated schema files (line endings only)
  foreach ($path in $originals.Keys) {
    try { [IO.File]::WriteAllBytes($path, $originals[$path]) } catch { Write-Error "COULD NOT RESTORE ${path}: $_ . Run: git checkout -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json" -ErrorAction Continue }
  }
  if ($originals.Count) {
    $left = (git -C $root status --porcelain -- ($files | ForEach-Object { $_.Rel }) | Out-String).Trim()
    if ($left) { Write-Warning "the version files are still different from git after the restore:`n$left`nRun: git checkout -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json" }
    else { Write-Host 'version files restored: git status of Cargo.toml, Cargo.lock and tauri.conf.json is clean' }
  }
}