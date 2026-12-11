# Tests for scripts\release-build.ps1 -DryRun (no cargo, no tauri, no build): with and without -Version, with -TestRelease, and with bad input.
# Checks that a dry run changes nothing (hashes and git status of the version files before and after), that the PowerShell version rule
# gives the same answer as tools\version-lib.mjs, and where the latest.json notes come from (-Notes, docs\release-notes-<version>.md,
# or the placeholder with a warning). Run:  pwsh scripts\test-release-build.ps1 [-Show]   (-Show prints the full dry-run output)
# The plain build is checked against the version the checkout carries (tauri.conf.json), so a release bump does not break these checks.
param([switch]$Show)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$script = Join-Path $PSScriptRoot 'release-build.ps1'
$pwsh = (Get-Process -Id $PID).Path
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$fail = 0
function Check([string]$name, [bool]$ok, [string]$detail = '') { if (-not $ok) { $script:fail++ }; '{0}  {1}{2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $(if ($detail) { "  -- $detail" } else { '' }) }
function Invoke-Dry([string[]]$extra) {
  $o = & $pwsh -NoProfile -File $script -DryRun @extra 2>&1 | ForEach-Object { "$_" }
  [pscustomobject]@{ Code = $LASTEXITCODE; Text = ($o -join "`n") }
}
$watched = 'Cargo.toml', 'Cargo.lock', 'crates/plinth-desktop/tauri.conf.json', 'crates/plinth-desktop/tools/make-latest-json.mjs'
function Get-State { (($watched | ForEach-Object { (Get-FileHash (Join-Path $root $_) -Algorithm SHA256).Hash }) -join ',') + '|' + (git -C $root status --porcelain | Out-String) }
$before = Get-State
$current = [string](Get-Content (Join-Path $root 'crates\plinth-desktop\tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version
$plinthLockEntries = @(Get-Content (Join-Path $root 'Cargo.lock') -Encoding UTF8 | Where-Object { $_ -match '^name = "plinth-' }).Count
$c = [regex]::Escape($current)

# 1. no -Version: nothing is touched, the names are today's
$r = Invoke-Dry @()
if ($Show) { "----- -DryRun`n$($r.Text)`n-----" }
Check 'no -Version: exit 0' ($r.Code -eq 0) "exit $($r.Code)"
Check 'no -Version: no file would be changed' ($r.Text -match 'files that would be changed: none')
Check 'no -Version: installer is Plinth_<current>_x64-setup.exe' ($r.Text -match "installer:\s+Plinth_$($c)_x64-setup\.exe") "current version $current"
Check 'no -Version: the notes come from docs/release-notes-<current>.md (not the placeholder)' (($r.Text -match "latest\.json notes \(docs/release-notes-$($c)\.md\):") -and ($r.Text -match '\| ## English') -and ($r.Text -notmatch '\(placeholder'))
$notesLines = $r.Text -split "`n"
$enAt = ($notesLines | Select-String -Pattern '\| ## English$' | Select-Object -First 1).LineNumber
$zhAt = ($notesLines | Select-String -Pattern '\| ## 中文$' | Select-Object -First 1).LineNumber
Check 'no -Version: the release notes are English first, then Chinese' ($enAt -gt 0 -and $zhAt -gt 0 -and $enAt -lt $zhAt) "English line $enAt, Chinese line $zhAt"
$r = Invoke-Dry @('-Notes', 'only this line')
Check '-Notes wins over docs/release-notes-<version>.md' (($r.Text -match 'latest\.json notes \(-Notes\):') -and ($r.Text -match '\| only this line') -and ($r.Text -notmatch '\| ## English'))

# 2. -Version: the three files and the final values
$r = Invoke-Dry @('-Version', '0.1.0-rc.4')
if ($Show) { "----- -DryRun -Version 0.1.0-rc.4`n$($r.Text)`n-----" }
Check '-Version 0.1.0-rc.4: exit 0' ($r.Code -eq 0) "exit $($r.Code)"
Check '-Version: Cargo.toml, Cargo.lock and tauri.conf.json are listed' (($r.Text -match '(?m)^  Cargo\.toml  \(1 line\)') -and ($r.Text -match "(?m)^  Cargo\.lock  \($plinthLockEntries lines\)") -and ($r.Text -match '(?m)^  crates/plinth-desktop/tauri\.conf\.json  \(1 line\)'))
Check "-Version: each changed line is shown as $current -> 0.1.0-rc.4" (([regex]::Matches($r.Text, '"?version"?(?: = |: )"' + $c + '"[,]?  ->  "?version"?(?: = |: )"0\.1\.0-rc\.4"')).Count -eq ($plinthLockEntries + 2))
Check '-Version: setup name, tag, asset url and update address' (($r.Text -match 'installer:\s+Plinth_0\.1\.0-rc\.4_x64-setup\.exe') -and ($r.Text -match 'git tag / release:\s+v0\.1\.0-rc\.4') -and ($r.Text -match 'releases/download/v0\.1\.0-rc\.4/Plinth_0\.1\.0-rc\.4_x64-setup\.exe') -and ($r.Text -match 'releases/latest/download/latest\.json'))
Check '-Version without -TestRelease: no test wording, no release-notes.md' (($r.Text -notmatch 'TEST BUILD') -and ($r.Text -notmatch 'release-notes\.md') -and ($r.Text -match '\| Plinth 0\.1\.0-rc\.4'))
Check '-Version with no notes file: placeholder notes, and the warning says the update card only names the version' (($r.Text -match 'no docs/release-notes-0\.1\.0-rc\.4\.md:') -and ($r.Text -match 'only names the version') -and ($r.Text -match 'latest\.json notes \(placeholder'))
$r = Invoke-Dry @('-Version', '0.1.0-rc.4', '-Notes', "first line`nsecond line")
Check '-Version with -Notes: the text wins over the file, and every line is planned as written' (($r.Text -match 'latest\.json notes \(-Notes\):') -and ($r.Text -match '\| first line') -and ($r.Text -match '\| second line') -and ($r.Text -notmatch 'no docs/release-notes'))

# 3. -TestRelease
$r = Invoke-Dry @('-Version', '0.1.0-rc.5', '-TestRelease')
if ($Show) { "----- -DryRun -Version 0.1.0-rc.5 -TestRelease`n$($r.Text)`n-----" }
Check '-TestRelease: exit 0' ($r.Code -eq 0) "exit $($r.Code)"
Check '-TestRelease: latest.json notes say test build / not the 0.1.0 release, in English and Chinese' (($r.Text -match 'TEST BUILD 0\.1\.0-rc\.5') -and ($r.Text -match 'NOT the 0\.1\.0 release') -and ($r.Text -match '测试版本 0\.1\.0-rc\.5') -and ($r.Text -match '不是 0\.1\.0 正式版'))
Check '-TestRelease: release-notes.md is planned and says the same in both languages' (($r.Text -match 'nsis\\release-notes\.md') -and ($r.Text -match 'This is a test build') -and ($r.Text -match '这是一个测试版本') -and ($r.Text -match '# Plinth 0\.1\.0-rc\.5 \(test build, not the 0\.1\.0 release\)'))
$r = Invoke-Dry @('-Version', '0.1.0-rc.5', '-TestRelease', '-Notes', 'extra words')
Check '-TestRelease with -Notes: both are kept' (($r.Text -match 'TEST BUILD') -and ($r.Text -match '\| extra words'))

# 4. bad input
foreach ($bad in 'v0.1.0-rc.4', '0.1', '0.1.0.0', '01.0.0', '0.1.0+build.1', '0.1.0-rc.04', '0.1.0-', '70000.0.0', '0.1.0 rc.4', '', 'latest') {
  $r = Invoke-Dry @('-Version', $bad)
  Check "bad -Version '$bad' is refused" (($r.Code -ne 0) -and ($r.Text -match '-Version: ')) "exit $($r.Code); $((($r.Text -split "`n") | Where-Object { $_ -match '\| -Version: ' } | Select-Object -First 1) -replace '^.*\| ', '')"
}
$r = Invoke-Dry @('-TestRelease')
Check '-TestRelease without -Version is refused' (($r.Code -ne 0) -and ($r.Text -match '-TestRelease needs -Version')) "exit $($r.Code)"
$r = Invoke-Dry @('-TestRelease', '-Version', '0.1.0')
Check '-TestRelease with the real version 0.1.0 is refused' (($r.Code -ne 0) -and ($r.Text -match 'needs a pre-release version')) "exit $($r.Code)"
$r = Invoke-Dry @('-Version', $current)
Check '-Version equal to the current one: exit 0, no file changes' (($r.Code -eq 0) -and ($r.Text -match 'files that would be changed: none'))

# 5. the PowerShell rule and the JavaScript rule agree
$ps = (Select-String -Path $script -Pattern '^\$semver = ''(.*)''$').Matches[0].Groups[1].Value
$js = (node -e "import('./crates/plinth-desktop/tools/version-lib.mjs').then(m=>process.stdout.write(m.SEMVER.source))")
Check 'the semver pattern is the same in release-build.ps1 and version-lib.mjs' (($ps -replace '\\z$', '$') -eq ($js -replace '\\/', '/')) 
$samples = '0.1.0', '0.1.0-rc.4', '0.1.0-rc.5', '1.0.0-x.7.z.92', '65535.0.0', '65536.0.0', '0.1', 'v1.0.0', '01.0.0', '1.0.0+b', '1.0.0-rc.04', '1.0.0-', '1.0.0-rc..1', 'rc'
$disagree = @()
foreach ($s in $samples) {
  $r = Invoke-Dry @('-Version', $s)
  $jsProblem = node -e "import('./crates/plinth-desktop/tools/version-lib.mjs').then(m=>process.stdout.write(m.versionProblem(process.argv[1])))" -- $s
  if ((($r.Code -eq 0) -ne (-not $jsProblem))) { $disagree += $s }
}
Check "the dry run accepts and refuses the same $($samples.Count) samples as version-lib.mjs" ($disagree.Count -eq 0) ($disagree -join ', ')

# 6. nothing changed
Check 'every dry run left the version files and git status as they were' ((Get-State) -eq $before)
if ($fail) { "$fail check(s) FAILED"; exit 1 } else { 'all checks passed' }