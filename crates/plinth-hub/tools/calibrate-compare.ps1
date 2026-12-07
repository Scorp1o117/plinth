<#
Compare the plinth-hub estimate with the measurements made by calibrate.ps1.

For every case it runs `plinth hub probe <repo> --variant <v> --context <n> [--cpu-moe N]` (full header read, so the
tensor table is exact), reads the JSON that calibrate.ps1 wrote for the same case, and prints the error per
component. Run calibrate.ps1 first (see README, section "Calibration").

  .\calibrate-compare.ps1 -Plinth .\target\debug\plinth.exe -CalDir D:\lib\calibration -OutMd D:\lib\calibration\compare.md
#>
param(
    [Parameter(Mandatory)] [string] $Plinth,
    [Parameter(Mandatory)] [string] $CalDir,
    [string] $OutMd = ''
)
$ErrorActionPreference = 'Stop'
$cases = @(
    @{ Label = 'qwen3-0.6b-c2048';  Repo = 'Qwen/Qwen3-0.6B-GGUF';                  Variant = 'Q8_0';   Ctx = 2048;  Extra = @() },
    @{ Label = 'qwen3-0.6b-c4096';  Repo = 'Qwen/Qwen3-0.6B-GGUF';                  Variant = 'Q8_0';   Ctx = 4096;  Extra = @() },
    @{ Label = 'qwen3-0.6b-c8192';  Repo = 'Qwen/Qwen3-0.6B-GGUF';                  Variant = 'Q8_0';   Ctx = 8192;  Extra = @() },
    @{ Label = 'qwen3-0.6b-c32768'; Repo = 'Qwen/Qwen3-0.6B-GGUF';                  Variant = 'Q8_0';   Ctx = 32768; Extra = @() },
    @{ Label = 'gemma3-1b-q4km-c4096';  Repo = 'unsloth/gemma-3-1b-it-GGUF';        Variant = 'Q4_K_M'; Ctx = 4096;  Extra = @() },
    @{ Label = 'gemma3-1b-q4km-c32768'; Repo = 'unsloth/gemma-3-1b-it-GGUF';        Variant = 'Q4_K_M'; Ctx = 32768; Extra = @() },
    @{ Label = 'llama32-1b-q4km-c4096';  Repo = 'bartowski/Llama-3.2-1B-Instruct-GGUF'; Variant = 'Q4_K_M'; Ctx = 4096;  Extra = @() },
    @{ Label = 'llama32-1b-q4km-c32768'; Repo = 'bartowski/Llama-3.2-1B-Instruct-GGUF'; Variant = 'Q4_K_M'; Ctx = 32768; Extra = @() },
    @{ Label = 'granite4h-350m-q4km-c4096';  Repo = 'unsloth/granite-4.0-h-350m-GGUF'; Variant = 'Q4_K_M'; Ctx = 4096;  Extra = @() },
    @{ Label = 'granite4h-350m-q4km-c32768'; Repo = 'unsloth/granite-4.0-h-350m-GGUF'; Variant = 'Q4_K_M'; Ctx = 32768; Extra = @() },
    @{ Label = 'held-granite3moe-1b-a400m-q4km-c4096'; Repo = 'bartowski/granite-3.0-1b-a400m-instruct-GGUF'; Variant = 'Q4_K_M'; Ctx = 4096; Extra = @() },
    @{ Label = 'held-qwen3-1.7b-q4km-c4096';  Repo = 'unsloth/Qwen3-1.7B-GGUF'; Variant = 'Q4_K_M'; Ctx = 4096;  Extra = @() },
    @{ Label = 'held-qwen3-1.7b-q4km-c16384'; Repo = 'unsloth/Qwen3-1.7B-GGUF'; Variant = 'Q4_K_M'; Ctx = 16384; Extra = @() },
    @{ Label = 'qwen4-35b-a3b-q4kxl-c4096-moe25'; Repo = 'SC117/Qwen4-35B-A3B-abliterated-UD-GGUF'; Variant = 'UD-Q4_K_XL'; Ctx = 4096; Extra = @('--cpu-moe', '25') }
)
$mib = 1048576.0
function Pct($est, $meas) { if ($meas -le 0) { return 'n/a' }; '{0:+0.0;-0.0}%' -f (($est - $meas) / $meas * 100) }
$rows = @()
foreach ($c in $cases) {
    $calFile = Join-Path $CalDir "$($c.Label).json"
    if (-not (Test-Path $calFile)) { Write-Warning "no measurement for $($c.Label)"; continue }
    $m = Get-Content $calFile -Raw | ConvertFrom-Json
    $tmp = Join-Path $CalDir "$($c.Label).estimate.json"
    $probeArgs = @('hub', 'probe', $c.Repo, '--variant', $c.Variant, '--context', "$($c.Ctx)") + $c.Extra + @('--out', $tmp)
    $ErrorActionPreference = 'Continue'; & $Plinth @probeArgs 2>&1 | Out-Null; $ErrorActionPreference = 'Stop'
    $e = (Get-Content $tmp -Raw | ConvertFrom-Json).plan_at
    $b = $m.llama_buffers_mib
    $get = { param($k) if ($b.PSObject.Properties.Name -contains $k) { [double]$b.$k } else { 0.0 } }
    $mWeights = (& $get 'CUDA0|model'); $mKv = (& $get 'CUDA0|KV') + (& $get 'CUDA0|RS'); $mComp = (& $get 'CUDA0|compute')
    $mVram = [double]$m.after_chat.proc_gpu_mib
    $mCtx = $mVram - $mWeights - $mKv - $mComp
    $mapped = (& $get 'CPU_Mapped|model'); $hostComp = (& $get 'CUDA_Host|compute')
    $mWs = [double]$m.after_chat.working_set_mib
    $hasPriv = $m.after_chat.PSObject.Properties.Name -contains "private_ws_mib"
    # RAM definition: process private working set + CPU-resident/mmapped weights (the shared DLL and file pages in the Task Manager figure are excluded)
    $mRam = if ($hasPriv) { [double]$m.after_chat.private_ws_mib + $mapped } else { 0.0 }
    $rows += [pscustomobject]@{
        case = $c.Label
        vram_est = [math]::Round($e.vram_bytes / $mib); vram_meas = [math]::Round($mVram); vram_err = (Pct ($e.vram_bytes / $mib) $mVram)
        weights_est = [math]::Round($e.vram_parts.weights / $mib, 1); weights_meas = $mWeights
        kv_est = [math]::Round($e.vram_parts.kv / $mib, 1); kv_meas = $mKv
        compute_est = [math]::Round($e.vram_parts.compute / $mib, 1); compute_meas = $mComp
        cudactx_est = [math]::Round($e.vram_parts.fixed / $mib, 1); cudactx_meas = [math]::Round($mCtx, 1)
        ram_est = [math]::Round($e.ram_bytes / $mib); ram_meas = [math]::Round($mRam); ram_ws_meas = [math]::Round($mWs)
        ram_err = (Pct ($e.ram_bytes / $mib) $mRam)
        ram_weights_est = [math]::Round($e.ram_parts.weights / $mib, 1); ram_weights_meas = $mapped
    }
}
$rows | Format-Table -AutoSize | Out-String -Width 300
if ($OutMd) {
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine('| case | VRAM est | VRAM meas | err | weights est/meas | KV est/meas | compute est/meas | CUDA ctx est/meas | RAM est | RAM meas (private WS + mapped) | err | Task Manager WS | mapped weights est/meas |')
    [void]$sb.AppendLine('|---|---|---|---|---|---|---|---|---|---|---|---|---|')
    foreach ($r in $rows) {
        [void]$sb.AppendLine("| $($r.case) | $($r.vram_est) | $($r.vram_meas) | $($r.vram_err) | $($r.weights_est) / $($r.weights_meas) | $($r.kv_est) / $($r.kv_meas) | $($r.compute_est) / $($r.compute_meas) | $($r.cudactx_est) / $($r.cudactx_meas) | $($r.ram_est) | $($r.ram_meas) | $($r.ram_err) | $($r.ram_ws_meas) | $($r.ram_weights_est) / $($r.ram_weights_meas) |")
    }
    Set-Content -Path $OutMd -Value $sb.ToString()
    "wrote $OutMd"
}
