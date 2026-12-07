# Keep the owner's PC usable: cap parallel compile jobs unless the caller set a value.
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
# Dot-source before building the desktop crate:  . .\crates\plinth-desktop\scripts-env.ps1
# Adds the Windows SDK resource compiler (rc.exe) to PATH on top of scripts/msvc-env.ps1.
. "$PSScriptRoot\..\..\scripts\msvc-env.ps1"
$bb = if ($env:PLINTH_MSVC_ROOT) { $env:PLINTH_MSVC_ROOT } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\local-inference-manager\data\basalt-build") }
$rc = Join-Path $bb 'sdk\c\bin\10.0.28000.0\x64'
if (-not (Test-Path "$rc\rc.exe")) { throw "scripts-env.ps1: rc.exe not found in $rc" }
$env:PATH = "$rc;$env:PATH"

# The project-local MSVC lacks legacy_stdio_definitions.lib (rustc asks for it with a static CRT). An empty stub is enough:
# modern UCRT headers define the stdio functions inline. The stub lives in target/ (git-ignored).
$stub = Join-Path $PSScriptRoot '..\..\target\shim'
if (-not (Test-Path "$stub\legacy_stdio_definitions.lib")) {
    New-Item -ItemType Directory -Force $stub | Out-Null
    Copy-Item (Join-Path $bb 'shim\empty.obj') "$stub\empty.obj"
    $libexe = Join-Path (Split-Path (Get-Command link.exe).Source) 'lib.exe'
    & $libexe /nologo /machine:x64 "/out:$stub\legacy_stdio_definitions.lib" "$stub\empty.obj" | Out-Null
}
$env:LIB = "$((Resolve-Path $stub).Path);$env:LIB"
