# Renders the brand SVGs to PNG with headless Edge (transparent background), then packs
# Windows .ico files from those PNGs. Run after build-brand.mjs.
#   powershell -File design/brand/tools/render.ps1
$ErrorActionPreference = 'Stop'
$brand = Split-Path $PSScriptRoot -Parent
$edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $edge) { throw 'msedge.exe not found' }
$tmp = Join-Path $env:TEMP ("plinth-brand-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $tmp, (Join-Path $brand 'png'), (Join-Path $brand 'ico') | Out-Null

function Render([string]$svgRel, [string]$pngRel, [int]$w, [int]$h) {
  $src = (Resolve-Path (Join-Path $brand $svgRel)).Path
  $uri = ([Uri]$src).AbsoluteUri
  $html = Join-Path $tmp ([IO.Path]::GetFileNameWithoutExtension($pngRel) + '.html')
  $svgText = [IO.File]::ReadAllText($src)
  if ($svgText -match '<text') {
    # An SVG loaded through <img> cannot use web fonts, so text SVGs are inlined into the page, which loads the
    # Resource Han Rounded subset (design/mockups/fonts) with @font-face. The SVG files keep their font stack.
    $fonts = ([Uri](Join-Path $brand '../mockups/fonts')).AbsoluteUri
    $faces = @(@('Regular', '300 400'), @('Medium', '500 600'), @('Bold', '700 900')) | ForEach-Object { "@font-face{font-family:'Resource Han Rounded';font-weight:$($_[1]);unicode-range:U+0-B6,U+B8-10FFFF;src:url('$fonts/ResourceHanRounded-$($_[0]).woff2') format('woff2')}" }
    $inline = $svgText -replace '^\s*<\?xml[^>]*\?>', ''
    "<!doctype html><html><head><style>$($faces -join '')html,body{margin:0;background:transparent;overflow:hidden}svg{display:block;width:${w}px;height:${h}px}</style></head><body>$inline</body></html>" | Set-Content $html -Encoding utf8
  } else {
    "<!doctype html><html><head><style>html,body{margin:0;background:transparent;overflow:hidden}img{display:block;width:${w}px;height:${h}px}</style></head><body><img src=`"$uri`"></body></html>" | Set-Content $html -Encoding utf8
  }
  $png = Join-Path $brand $pngRel
  if (Test-Path $png) { Remove-Item $png }
  $ErrorActionPreference = 'Continue'
  & $edge --headless=new --disable-gpu --hide-scrollbars --default-background-color=00000000 --force-device-scale-factor=1 `
    --user-data-dir="$tmp\profile" --virtual-time-budget=2000 --window-size="$w,$h" --screenshot="$png" ([Uri]$html).AbsoluteUri 2>$null | Out-Null
  if (-not (Test-Path $png)) { throw "render failed: $pngRel" }
}

# App icons: 16-32 px use the small mark (drawn for that size), 48 px and up the full emblem.
foreach ($ed in 'slab', 'pebble') {
  foreach ($s in 16, 24, 32) { Render "icons/plinth-mark-small-$ed.svg" "png/$ed-$s.png" $s $s }
  foreach ($s in 48, 64, 128, 256, 512, 1024) { Render "icons/plinth-app-$ed.svg" "png/$ed-$s.png" $s $s }
}
Render 'icons/plinth-app-slab-edge.svg' 'png/slab-edge-512.png' 512 512
Render 'lockups/plinth-lockup-light.svg' 'png/plinth-lockup-light-2x.png' 1072 336
Render 'lockups/plinth-lockup-dark.svg' 'png/plinth-lockup-dark-2x.png' 1072 336
Render 'lockups/github-social-banner.svg' 'png/github-social-banner.png' 1280 640

# .ico: sizes below 256 as 32-bit BMP entries (what every Windows loader reads), 256 as PNG.
Add-Type -AssemblyName System.Drawing
function Dib-Entry([string]$pngPath) {
  $bmp = [Drawing.Bitmap]::new($pngPath); $w = $bmp.Width; $h = $bmp.Height
  $ms = New-Object IO.MemoryStream; $bw = New-Object IO.BinaryWriter $ms
  $maskStride = [int]([Math]::Ceiling($w / 32.0) * 4)
  $bw.Write([uint32]40); $bw.Write([int32]$w); $bw.Write([int32]($h * 2)); $bw.Write([uint16]1); $bw.Write([uint16]32)
  $bw.Write([uint32]0); $bw.Write([uint32]($w * $h * 4 + $maskStride * $h)); $bw.Write([int32]0); $bw.Write([int32]0); $bw.Write([uint32]0); $bw.Write([uint32]0)
  for ($y = $h - 1; $y -ge 0; $y--) { for ($x = 0; $x -lt $w; $x++) { $c = $bmp.GetPixel($x, $y); $bw.Write([byte]$c.B); $bw.Write([byte]$c.G); $bw.Write([byte]$c.R); $bw.Write([byte]$c.A) } }
  for ($y = $h - 1; $y -ge 0; $y--) {
    $row = New-Object byte[] $maskStride
    for ($x = 0; $x -lt $w; $x++) { if ($bmp.GetPixel($x, $y).A -eq 0) { $row[[int][Math]::Floor($x / 8)] = $row[[int][Math]::Floor($x / 8)] -bor (0x80 -shr ($x % 8)) } }
    $bw.Write($row)
  }
  $bmp.Dispose(); $bw.Flush(); return , $ms.ToArray()
}
function Pack-Ico([string]$name, [int[]]$sizes) {
  $imgs = @($sizes | ForEach-Object { $p = Join-Path $brand "png/$name-$_.png"; if ($_ -ge 256) { , [IO.File]::ReadAllBytes($p) } else { , (Dib-Entry $p) } })
  $ms = New-Object IO.MemoryStream; $bw = New-Object IO.BinaryWriter $ms
  $bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$sizes.Count)
  $offset = 6 + 16 * $sizes.Count
  for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]; $b = if ($s -ge 256) { 0 } else { $s }
    $bw.Write([byte]$b); $bw.Write([byte]$b); $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32); $bw.Write([uint32]$imgs[$i].Length); $bw.Write([uint32]$offset)
    $offset += $imgs[$i].Length
  }
  foreach ($img in $imgs) { $bw.Write([byte[]]$img) }
  $bw.Flush(); [IO.File]::WriteAllBytes((Join-Path $brand "ico/plinth-$name.ico"), $ms.ToArray())
}
Pack-Ico 'slab' @(16, 24, 32, 48, 64, 128, 256)
Pack-Ico 'pebble' @(16, 24, 32, 48, 64, 128, 256)

Remove-Item -Recurse -Force $tmp
Get-ChildItem (Join-Path $brand 'png'), (Join-Path $brand 'ico') | Select-Object Name, Length
