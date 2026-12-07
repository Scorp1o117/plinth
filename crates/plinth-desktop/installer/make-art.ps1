# Draws the installer's two images (NSIS wants 24-bit BMP): sidebar 164x314 (welcome and finish pages) and header 150x57.
# Same brand as the app: basalt slab, white P on a grey plinth, Resource Han Rounded. Edge headless draws, System.Drawing converts.
#   powershell -ExecutionPolicy Bypass -File crates\plinth-desktop\installer\make-art.ps1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$here = $PSScriptRoot
$fonts = ([Uri](Join-Path $here '..\..\..\design\mockups\fonts')).AbsoluteUri
$edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $edge) { throw 'msedge.exe not found' }
$work = $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..") })
$tmp = Join-Path (Join-Path $work 'tmp') ('installer-art-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $tmp | Out-Null
$faces = "@font-face{font-family:'Resource Han Rounded';font-weight:700;unicode-range:U+0-B6,U+B8-10FFFF;src:url('$fonts/ResourceHanRounded-Bold.woff2') format('woff2')}@font-face{font-family:'Resource Han Rounded';font-weight:500;unicode-range:U+0-B6,U+B8-10FFFF;src:url('$fonts/ResourceHanRounded-Medium.woff2') format('woff2')}"
# The emblem of design/brand (512 artboard, P and plinth), cropped to its own box.
$emblem = { param($p, $base) "<svg xmlns='http://www.w3.org/2000/svg' viewBox='112 96 288 320'><path fill='$p' fill-rule='evenodd' d='M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z'/><rect x='112' y='360' width='288' height='56' rx='16' fill='$base'/></svg>" }
$pages = @{
  'sidebar' = @{ w = 164; h = 314; html = "<div style='position:absolute;inset:0;background:linear-gradient(to bottom left,#030303,#161718 45%,#3A3B3C)'></div><div style='position:absolute;left:34px;top:46px;width:96px'>$(& $emblem '#FFFFFF' '#58595A')</div><div style='position:absolute;left:0;right:0;top:182px;text-align:center;color:#fff;font:700 28px/1 ""Resource Han Rounded"",sans-serif;letter-spacing:-.5px'>plinth.</div><div style='position:absolute;left:0;right:0;bottom:20px;text-align:center;color:rgba(255,255,255,.62);font:500 8.5px/1.4 ""Resource Han Rounded"",sans-serif;letter-spacing:2.2px'>LOCAL INFERENCE<br>BY SC117</div>" }
  'header'  = @{ w = 150; h = 57;  html = "<div style='position:absolute;inset:0;background:#fff'></div><div style='position:absolute;right:14px;top:9px;width:36px'>$(& $emblem '#161718' '#58595A')</div><div style='position:absolute;right:58px;top:20px;color:#161718;font:700 17px/1 ""Resource Han Rounded"",sans-serif;letter-spacing:-.3px'>plinth.</div>" }
}
foreach ($name in $pages.Keys) {
  $pg = $pages[$name]
  $html = Join-Path $tmp "$name.html"
  "<!doctype html><html><head><meta charset='utf-8'><style>$faces html,body{margin:0;overflow:hidden;width:$($pg.w)px;height:$($pg.h)px;position:relative}</style></head><body>$($pg.html)</body></html>" | Set-Content $html -Encoding utf8
  $png = Join-Path $tmp "$name.png"
  $ErrorActionPreference = 'Continue'
  & $edge --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 --user-data-dir="$tmp\profile" --virtual-time-budget=2000 --window-size="$($pg.w),$($pg.h)" --screenshot="$png" ([Uri]$html).AbsoluteUri 2>$null | Out-Null
  $ErrorActionPreference = 'Stop'
  if (-not (Test-Path $png)) { throw "render failed: $name" }
  $src = [System.Drawing.Image]::FromFile($png)
  $bmp = New-Object System.Drawing.Bitmap $pg.w, $pg.h, ([System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp); $g.DrawImage($src, 0, 0, $pg.w, $pg.h); $g.Dispose(); $src.Dispose()
  $bmp.Save((Join-Path $here "$name.bmp"), [System.Drawing.Imaging.ImageFormat]::Bmp); $bmp.Dispose()
  Copy-Item $png (Join-Path $tmp "$name-preview.png")
}
Remove-Item -Recurse -Force "$tmp\profile" -ErrorAction SilentlyContinue
"Wrote sidebar.bmp and header.bmp (previews in $tmp)"