<#
Measure what llama-server really uses, to calibrate the plinth-hub estimator.

For each run: start llama-server with the arguments `plinth run --print-only` prints (plus `-lv 4`, which makes
llama.cpp log its buffer sizes), wait until /health answers, send one short chat completion, and read
  * the buffer sizes llama.cpp logs (model / KV / compute, per device),
  * the process's own dedicated video memory (Windows "GPU Process Memory" counter, other programs do not count),
  * the card's total used video memory (nvidia-smi) before and during the run,
  * the process's working set and private bytes (host RAM).
Then it stops the process. Results go to <OutDir>\<label>.json and one line is printed.

Example:
  .\calibrate.ps1 -Exe D:\lib\engines\llama_cpp\b12971-cuda12\llama-server.exe -Model D:\lib\models\x.gguf `
      -Label qwen3-0.6b-c8192 -ExtraArgs '-c','8192','-ngl','99' -OutDir D:\lib\calibration
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Model,
    [Parameter(Mandatory)] [string] $Label,
    [Parameter(Mandatory)] [string] $OutDir,
    [string[]] $ExtraArgs = @('-c', '4096', '-ngl', '99'),
    [int] $Port = 56111,
    [int] $TimeoutSec = 300
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$log = Join-Path $OutDir "$Label.stderr.log"

function Get-UsedMiB {
    [int](& nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits | Select-Object -First 1)
}
function Get-PrivateWsMiB([int] $ProcId) {
    # Working set without shared (file-backed) pages: memory-mapped model weights and mapped DLLs do not count.
    try { [math]::Round((Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$ProcId" -ErrorAction Stop).WorkingSetPrivate / 1MB, 1) } catch { $null }
}
function Get-ProcGpuMiB([int] $ProcId) {
    try {
        $c = Get-Counter "\GPU Process Memory(pid_${ProcId}_*)\Dedicated Usage" -ErrorAction Stop
        $b = ($c.CounterSamples | Measure-Object CookedValue -Sum).Sum
        [math]::Round($b / 1MB, 1)
    } catch { $null }
}

$before = Get-UsedMiB
$args = @('-m', $Model, '--host', '127.0.0.1', '--port', "$Port", '-np', '1', '-b', '512', '-ub', '256', '--no-webui', '-lv', '4') + $ExtraArgs
$p = Start-Process -FilePath $Exe -ArgumentList $args -RedirectStandardError $log -RedirectStandardOutput "$log.out" -PassThru -WindowStyle Hidden
$t0 = Get-Date
$ready = $false
while (((Get-Date) - $t0).TotalSeconds -lt $TimeoutSec) {
    if ($p.HasExited) { break }
    try {
        $r = Invoke-WebRequest -UseBasicParsing -NoProxy -Uri "http://127.0.0.1:$Port/health" -TimeoutSec 2
        if ($r.StatusCode -eq 200) { $ready = $true; break }
    } catch { }
    Start-Sleep -Milliseconds 300
}
$loadSec = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
if (-not $ready) {
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
    throw "$Label did not become ready (exited=$($p.HasExited)); see $log"
}
Start-Sleep -Seconds 1
$p.Refresh()
$idle = [ordered]@{
    used_mib      = Get-UsedMiB
    proc_gpu_mib  = Get-ProcGpuMiB $p.Id
    working_set_mib = [math]::Round($p.WorkingSet64 / 1MB, 1)
    private_ws_mib = Get-PrivateWsMiB $p.Id
    private_mib   = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
}
$body = '{"model":"x","messages":[{"role":"user","content":"Say hello in one short sentence."}],"max_tokens":24,"temperature":0}'
$ans = Invoke-RestMethod -NoProxy -Uri "http://127.0.0.1:$Port/v1/chat/completions" -Method Post -ContentType 'application/json' -Body $body -TimeoutSec 120
$p.Refresh()
$after = [ordered]@{
    used_mib      = Get-UsedMiB
    proc_gpu_mib  = Get-ProcGpuMiB $p.Id
    working_set_mib = [math]::Round($p.WorkingSet64 / 1MB, 1)
    peak_working_set_mib = [math]::Round($p.PeakWorkingSet64 / 1MB, 1)
    private_ws_mib = Get-PrivateWsMiB $p.Id
    private_mib   = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
}
Stop-Process -Id $p.Id -Force
Start-Sleep -Seconds 2
$p.Refresh(); $stopped = $p.HasExited -or -not (Get-Process -Id $p.Id -ErrorAction SilentlyContinue)
$text = Get-Content $log -Raw

# buffer lines: "load_tensors:   CPU_Mapped model buffer size =   157.65 MiB", "llama_kv_cache:      CUDA0 KV buffer size = ..."
$bufs = @()
foreach ($m in [regex]::Matches($text, '(?m)^\S+\s+\S+\s+(?:\S+:)\s+(\S+) (model|KV|compute|RS|output) buffer size =\s+([\d.]+) MiB')) {
    $bufs += [pscustomobject]@{ device = $m.Groups[1].Value; kind = $m.Groups[2].Value; mib = [double]$m.Groups[3].Value }
}
$bufSummary = [ordered]@{}
foreach ($g in ($bufs | Group-Object { "$($_.device)|$($_.kind)" })) {
    $bufSummary[$g.Name] = [math]::Round(($g.Group | Measure-Object mib -Sum).Sum, 2)
}
$result = [ordered]@{
    label = $Label; model = $Model; args = $args; load_seconds = $loadSec
    card_used_before_mib = $before
    idle = $idle; after_chat = $after
    llama_buffers_mib = $bufSummary
    reply = "$($ans.choices[0].message.content)$($ans.choices[0].message.reasoning_content)".Trim()
    stopped_clean = $stopped
}
$result | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $OutDir "$Label.json")
"{0}: load {1}s; process VRAM {2} MiB (card {3} -> {4}); working set {5} MiB (private {6} MiB), commit {8} MiB; buffers {7}" -f $Label, $loadSec, $after.proc_gpu_mib, $before, $after.used_mib, $after.working_set_mib, $after.private_ws_mib, (($bufSummary.GetEnumerator() | % { "$($_.Key)=$($_.Value)" }) -join ', '), $after.private_mib

