# Builds a throw-away library for the monitor and remote-access proofs out of hardlinks: no copy, no hash, no new bytes.
# Source is the metrics test library (llama.cpp b12971 CUDA 12, granite-4.0-h-350m Q4_K_M, Qwen3-0.6B Q8_0). `-Remove` deletes only the links.
# Usage: .\monitor-lib.ps1 -Lib <workspace>\monitor-test-library [-Remove]   (<workspace> = PLINTH_WORK, default: the folder above this checkout)
param([Parameter(Mandatory)][string]$Lib, [switch]$Remove, [string]$From = (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..") }) 'metrics-test-library'))
$ErrorActionPreference = 'Stop'
if (-not $Lib.StartsWith('D:', 'OrdinalIgnoreCase') -or -not $From.StartsWith('D:', 'OrdinalIgnoreCase')) { throw 'D: only' }
if ($Remove) { if (Test-Path $Lib) { Remove-Item $Lib -Recurse -Force }; Write-Host "removed $Lib (links only)"; return }
foreach ($sub in 'engines', 'models') {
    $src = Join-Path $From $sub
    Get-ChildItem $src -Recurse -File | Where-Object { $_.FullName -notmatch '\\\.cache\\' } | ForEach-Object {
        $rel = $_.FullName.Substring($src.Length).TrimStart('\')
        $dst = Join-Path (Join-Path $Lib $sub) $rel
        New-Item -ItemType Directory -Force (Split-Path $dst) | Out-Null
        if (-not (Test-Path $dst)) { New-Item -ItemType HardLink -Path $dst -Target $_.FullName | Out-Null }
    }
}
Get-ChildItem $Lib -Recurse -File | Measure-Object Length -Sum | ForEach-Object { Write-Host ('{0} files linked, {1:N2} GB visible, 0 bytes new' -f $_.Count, ($_.Sum / 1GB)) }
