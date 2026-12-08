# Builds an English-only copy of the Plinth setup from the files `tauri build` left in target\release\nsis\x64, to see the English pages
# on a PC whose Windows language is Chinese (the real setup picks English or Chinese itself from the Windows display language,
# English for any other). Probe only: the copy is not shipped. Usage: pwsh tools\make-en-installer-probe.ps1 -Out D:\x\en-setup.exe
param([Parameter(Mandatory)][string]$Out)
$d = Join-Path $PSScriptRoot '..\..\..\target\release\nsis\x64' | Resolve-Path | % Path
$s = Get-Content "$d\installer.nsi" -Raw -Encoding UTF8
$str = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\installer\strings.nsh'))
$lines = $str -split "`r?`n" | ? { $_ -notmatch 'LANG_SIMPCHINESE' }
[IO.File]::WriteAllText("$d\strings-en.nsh", ($lines -join "`r`n"), (New-Object Text.UTF8Encoding($true)))
# PLINTH: the `choowHowToInstall` line is gone from the template (the "already installed" page is our own), so the
# SimpChinese language line is removed on its own, whichever line follows it.
$s = [regex]::Replace($s, '!insertmacro MUI_LANGUAGE "SimpChinese"\r?\n', '')
$s = [regex]::Replace($s, '!include "[^"]*SimpChinese\.nsh"', '')
$s = [regex]::Replace($s, '!include "\$\{TAURIDIR\}\\installer\\strings\.nsh"', "!include `"$d\strings-en.nsh`"")
$s = $s.Replace('!define OUTFILE "nsis-output.exe"', "!define OUTFILE `"$Out`"")
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
[IO.File]::WriteAllText("$d\installer-en-only.nsi", $s, (New-Object Text.UTF8Encoding($true)))
Push-Location $d
& "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe" /V2 installer-en-only.nsi
Pop-Location
