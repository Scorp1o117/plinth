# Builds the update test material under <workspace>\tmp\update-server (<workspace> = PLINTH_WORK, default: the folder above this checkout):
#   ok/latest.json       version 0.2.0, valid signature, multi-line notes (English first, then Chinese)
#   badsig/latest.json   version 0.2.0, the package was changed after it was signed
#   foreignkey/latest.json  version 0.2.0, signed with a different key
#   same/latest.json     version 0.1.0 (nothing newer), with the old placeholder notes "Plinth 0.1.0"
# The signing keys live OUTSIDE the repo (<workspace>\keys-test) and are never committed.
param([string]$Out = (Join-Path (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..\..") }) 'tmp') 'update-server'), [string]$Keys = (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..\..") }) 'keys-test'), [string]$Version = '0.2.0', [int]$Port = 8123)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
. (Join-Path $here '..\..\scripts-env.ps1') | Out-Null
New-Item -ItemType Directory -Force "$Out\files","$Out\ok","$Out\badsig","$Out\foreignkey","$Out\same" | Out-Null
$exe = "$Out\files\plinth_${Version}_x64-setup.exe"
$tmp = Join-Path $Out 'fakesetup_build'; New-Item -ItemType Directory -Force $tmp | Out-Null
rustc -O -C target-feature=+crt-static "$here\fake_installer.rs" --crate-name fakesetup --out-dir $tmp 2>&1 | Out-Null
Copy-Item "$tmp\fakesetup.exe" $exe -Force
Remove-Item $tmp -Recurse -Force
if (-not (Test-Path "$Keys\other.key")) { npx --yes '@tauri-apps/cli@2' signer generate -w "$Keys\other.key" -p 'plinth-test' --ci | Out-Null }
function Sign($file, $key) {
    $env:TAURI_SIGNING_PRIVATE_KEY_PATH = $key; $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = 'plinth-test'
    npx --yes '@tauri-apps/cli@2' signer sign --app-version $Version $file 2>&1 | Out-Null
    (Get-Content "$file.sig" -Raw).Trim()
}
$good = Sign $exe "$Keys\test.key"
$foreign = Sign $exe "$Keys\other.key"   # overwrites the .sig file, so keep the value
$good = Sign $exe "$Keys\test.key"
# a package that differs from what was signed
$tampered = "$Out\files\plinth_${Version}_x64-setup-tampered.exe"
[IO.File]::WriteAllBytes($tampered, ([IO.File]::ReadAllBytes($exe) + [byte[]](1, 2, 3, 4)))
# The notes latest.json carries (what the Updates card shows): multi-line, English first and then Chinese, longer than the
# card's eight lines so the "show all notes" control is exercised too.
$testNotes = @"
Update test ${Version}: what changed

- The Updates card shows these notes, line by line.
- It links to the release page of this version.

中文测试说明

- 更新卡片会显示这些说明，保留换行。
- 还会给出这一版本的发布页链接。
"@.Trim()
function Manifest($ver, $url, $sig, $notes) { @{ version = $ver; notes = $notes; pub_date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'); platforms = @{ 'windows-x86_64' = @{ signature = $sig; url = $url } } } | ConvertTo-Json -Depth 5 }
$base = "http://127.0.0.1:$Port/files"
Manifest $Version "$base/$(Split-Path $exe -Leaf)" $good $testNotes | Set-Content "$Out\ok\latest.json" -Encoding utf8
Manifest $Version "$base/$(Split-Path $tampered -Leaf)" $good $testNotes | Set-Content "$Out\badsig\latest.json" -Encoding utf8
Manifest $Version "$base/$(Split-Path $exe -Leaf)" $foreign $testNotes | Set-Content "$Out\foreignkey\latest.json" -Encoding utf8
# the old placeholder notes, as a manifest from before this change carries them (nothing newer, so the card shows no notes)
Manifest '0.1.0' "$base/$(Split-Path $exe -Leaf)" $good 'Plinth 0.1.0' | Set-Content "$Out\same\latest.json" -Encoding utf8
Write-Host "update test material in $Out (key: $Keys\test.key.pub)"



