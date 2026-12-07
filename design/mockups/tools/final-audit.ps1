# Runs the rendered design audit on every screen, light and dark, at both viewports. Needs dd.mjs (design-director skill) path in $env:DD_SCRIPT.
param([string]$dd = "$env:TEMP\ddcopy\scripts\dd.mjs")
Set-Location (Split-Path $PSScriptRoot -Parent)
$env:DD_BROWSER_PATH = 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'
$html = Get-Content index.html -Raw -Encoding UTF8
foreach ($v in 'studio', 'prepare', 'tuning', 'assets', 'logs') {
  foreach ($th in 'light', 'dark') {
    $inj = "<script>history.replaceState(null,'','?still&theme=$th#/$v');</script>"
    $f = "_audit-$v-$th.html"
    Set-Content $f ($html.Replace('<script src="app.js"></script>', $inj + '<script src="app.js"></script>')) -Encoding UTF8
    $o = node $dd audit $f --out "$env:TEMP/ddaudit/f-$v-$th" --viewports 1280x800,1024x700 2>&1 | Out-String
    $keep = ($o -split "`n") | Where-Object { $_ -match '^Status|contrast failures|small targets|focus without|focus obscured|console errors|^- overflow' } | ForEach-Object { $_.Trim() }
    "$v $th : " + ($keep -join '; ')
    Remove-Item $f
  }
}
