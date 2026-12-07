# Run one command and watch the PC while it runs.
#   - waits until no cargo or rustc runs (and, when MinAvailGB is above 0, that much RAM is available; standby cache counts),
#     and records every wait;
#   - samples available RAM, video memory in use and the memory of the engine processes every 2 s;
#   - stops the command when available RAM stays below StopAvailGB for StopHoldSec seconds (1.5 GB for 10 s);
#   - writes <Tag>.summary.json beside the logs.
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $ArgLine,
    [Parameter(Mandatory)] [string] $Tag,
    [Parameter(Mandatory)] [string] $OutDir,
    [double] $MinAvailGB = 0,
    [double] $StopAvailGB = 1.5,
    [int]    $StopHoldSec = 10,
    [int]    $TimeoutSec = 1700,
    [string] $ProcPattern = '^(basalt|basalt-bench|python|plinth)$'
)
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class Mem {
  [StructLayout(LayoutKind.Sequential)] public struct S { public uint len; public uint load; public ulong totPhys; public ulong availPhys; public ulong totPage; public ulong availPage; public ulong totVirt; public ulong availVirt; public ulong ext; }
  [DllImport("kernel32.dll")] static extern bool GlobalMemoryStatusEx(ref S s);
  public static double AvailGB() { var s = new S(); s.len = (uint)Marshal.SizeOf(typeof(S)); GlobalMemoryStatusEx(ref s); return s.availPhys / 1073741824.0; }
}
'@
New-Item -ItemType Directory -Force $OutDir | Out-Null
$waits = @()
while ($true) {
    $busy = Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue
    $avail = [Mem]::AvailGB()
    if (-not $busy -and $avail -ge $MinAvailGB) { break }
    $why = if ($busy) { 'cargo or rustc running' } else { ('available RAM {0:N1} GB below {1}' -f $avail, $MinAvailGB) }
    $waits += [pscustomobject]@{ at = (Get-Date -Format o); why = $why }
    Write-Host "wait 120 s: $why"
    Start-Sleep 120
}
function GpuUsed { [int]((& nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits) | Select-Object -First 1) }
$availStart = [Mem]::AvailGB(); $gpuBase = GpuUsed
$stdout = Join-Path $OutDir "$Tag.stdout.log"; $stderr = Join-Path $OutDir "$Tag.stderr.log"
$sw = [Diagnostics.Stopwatch]::StartNew()
$p = Start-Process -FilePath $Exe -ArgumentList $ArgLine -PassThru -NoNewWindow -RedirectStandardOutput $stdout -RedirectStandardError $stderr
$minAvail = $availStart; $peakGpu = $gpuBase; $peakWs = 0.0; $peakPriv = 0.0; $killed = $null; $samples = @(); $lowSince = $null
$null = $p.Handle
while (-not $p.HasExited) {
    Start-Sleep -Seconds 1
    $a = [Mem]::AvailGB(); if ($a -lt $minAvail) { $minAvail = $a }
    $g = GpuUsed; if ($g -gt $peakGpu) { $peakGpu = $g }
    $ps = Get-Process | Where-Object { $_.ProcessName -match $ProcPattern }
    $ws = ($ps | Measure-Object WorkingSet64 -Sum).Sum / 1GB; $pv = ($ps | Measure-Object PrivateMemorySize64 -Sum).Sum / 1GB
    if ($ws -gt $peakWs) { $peakWs = $ws }; if ($pv -gt $peakPriv) { $peakPriv = $pv }
    $samples += ('{0:N0},{1:N2},{2},{3:N2},{4:N2}' -f $sw.Elapsed.TotalSeconds, $a, $g, $ws, $pv)
    if ($a -lt $StopAvailGB) { if (-not $lowSince) { $lowSince = $sw.Elapsed.TotalSeconds } elseif ($sw.Elapsed.TotalSeconds - $lowSince -ge $StopHoldSec) { $killed = "stopped: available RAM below $StopAvailGB GB for $StopHoldSec s (now $([math]::Round($a,2)) GB)"; break } } else { $lowSince = $null }
    if ($sw.Elapsed.TotalSeconds -gt $TimeoutSec) { $killed = "stopped: timeout $TimeoutSec s"; break }
}
if ($killed) {
    Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $p.Id -or $_.ProcessId -eq $p.Id } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Get-Process | Where-Object { $_.ProcessName -match '^(basalt|basalt-bench)$' } | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 3
}
$exit = if ($p.HasExited) { $p.ExitCode } else { $null }
$sw.Stop()
$samples | Set-Content (Join-Path $OutDir "$Tag.samples.csv") -Encoding utf8
$sum = [ordered]@{
    tag = $Tag; exe = $Exe; args = $ArgLine; exit_code = $exit; stopped = $killed
    elapsed_s = [math]::Round($sw.Elapsed.TotalSeconds, 1)
    waits = $waits
    avail_ram_gb_at_start = [math]::Round($availStart, 2); lowest_avail_ram_gb = [math]::Round($minAvail, 2)
    gpu_used_mib_before = $gpuBase; gpu_used_mib_peak = $peakGpu; gpu_used_mib_peak_delta = $peakGpu - $gpuBase
    engine_ws_gb_peak = [math]::Round($peakWs, 2); engine_private_gb_peak = [math]::Round($peakPriv, 2)
}
$sum | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $OutDir "$Tag.summary.json") -Encoding utf8
$sum | ConvertTo-Json -Depth 4

