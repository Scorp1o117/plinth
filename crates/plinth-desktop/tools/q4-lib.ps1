# Puts the Qwen4-35B-A3B files into a library as hardlinks (no copy, no hashing, no new bytes), laid out as an imported
# folder: <lib>\models\local\<folder>\imported\... . `-Remove` takes the links away again (the sources are never touched).
# Usage: .\q4-lib.ps1 -Lib <workspace>\tmp\desk-lib-q4cancel [-Native] [-Remove]
param([Parameter(Mandatory)][string]$Lib, [switch]$Native, [switch]$Remove, [string]$EnginesFrom = '',
      [string]$Gguf = (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..") }) 'models\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF'),
      [string]$NativeDir = (Join-Path $(if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { [IO.Path]::GetFullPath("$PSScriptRoot\..\..\..\..") }) 'local-inference-manager\data\validation-assets\strata'))
$ErrorActionPreference = 'Stop'
if (-not $Lib.StartsWith('D:', 'OrdinalIgnoreCase')) { throw 'D: only' }
function Link($srcDir, $dstDir, $filter) {
    New-Item -ItemType Directory -Force $dstDir | Out-Null
    Get-ChildItem $srcDir -Recurse -File | Where-Object { $_.FullName -notmatch '\\\.cache\\' -and ($filter -eq $null -or (& $filter $_)) } | ForEach-Object {
        $rel = $_.FullName.Substring($srcDir.Length).TrimStart('\')
        $dst = Join-Path $dstDir $rel
        New-Item -ItemType Directory -Force (Split-Path $dst) | Out-Null
        if (-not (Test-Path $dst)) { New-Item -ItemType HardLink -Path $dst -Target $_.FullName | Out-Null }
    }
}
$g = Join-Path $Lib 'models\local\Qwen4-35B-A3B-abliterated-UD-GGUF'
$n = Join-Path $Lib 'models\local\Qwen4-Strata-native'
if ($Remove) {
    $dirs = @($g, $n); if ($EnginesFrom) { $dirs += (Join-Path $Lib 'engines') }   # engines\ is only ever removed when it was linked here by -EnginesFrom
    foreach ($d in $dirs) { if (Test-Path $d) { Remove-Item $d -Recurse -Force } }
    Write-Host "links removed from $Lib"
    return
}
Link $Gguf "$g\imported" $null
if ($EnginesFrom) { foreach ($e in 'strata','polystrata','basalt') { if (Test-Path (Join-Path $EnginesFrom $e)) { Link (Join-Path $EnginesFrom $e) (Join-Path $Lib "engines\$e") $null } } }
if ($Native) { Link $NativeDir "$n\imported" $null }
Get-ChildItem "$Lib\models\local" -Recurse -File | Measure-Object Length -Sum | ForEach-Object { Write-Host ("{0} files linked, {1:N1} GB visible, 0 bytes new" -f $_.Count, ($_.Sum / 1GB)) }


