# Phase 1 validation on real local files. Reads originals, hardlinks only, downloads nothing,
# runs no engine and converts nothing. See docs/validation/phase1.md for a recorded run.
#
#   . .\scripts\msvc-env.ps1
#   .\scripts\validate-phase1.ps1 *>&1 | Tee-Object phase1-run.log
#
# Two store roots are needed because the SC117 GGUF shards live on C: (Downloads) while the
# Strata assets live on D:. A hardlink cannot cross volumes, so each root sits on the volume
# of the files it holds.

param(
    [string]$Proto  = [IO.Path]::GetFullPath("$PSScriptRoot\..\..\local-inference-manager"),
    [string]$CasD   = [IO.Path]::GetFullPath("$PSScriptRoot\..\..\cas-validate"),
    [string]$CasC   = (Join-Path $env:LOCALAPPDATA 'Plinth\cas-validate-c'),
    [string]$Downloads = [IO.Path]::GetFullPath("$PSScriptRoot\..\..\models\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF")
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)   # the CLI prints UTF-8 (Windows error text is localized)
$repo = Split-Path $PSScriptRoot -Parent
$exe  = Join-Path $repo 'target\release\plinth.exe'
$work = Join-Path $CasD 'validation'          # manifests, inputs and stamps live here, not in the prototype
New-Item -ItemType Directory -Force $work, $CasC | Out-Null

function Section($t) { Write-Host "`n=== $t ===" -ForegroundColor Cyan }
function Plinth { Write-Host "> plinth $($args -join ' ')" -ForegroundColor DarkGray; & $exe @args; $script:rc = $LASTEXITCODE; Write-Host "  (exit $script:rc)" -ForegroundColor DarkGray }
function Free($d) { (Get-PSDrive $d.Substring(0,1)).Free }

$clock = [Diagnostics.Stopwatch]::StartNew()
$freeC0 = Free 'C'; $freeD0 = Free 'D'
Write-Host "free before: C $freeC0  D $freeD0"

$pinned = Get-Content (Join-Path $Proto 'src\manifest.json') -Raw | ConvertFrom-Json
function PinLlama($name) { $pinned.llama.files | Where-Object name -eq $name | Select-Object -First 1 }
function PinStrata($name) { $pinned.strata.files | Where-Object name -eq $name | Select-Object -First 1 }

$s1n = 'UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf'
$s2n = 'UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf'
$pin1 = PinLlama $s1n; $pin2 = PinLlama $s2n
$shard1 = Join-Path $Downloads (Split-Path $s1n -Leaf)
$shard2 = Join-Path $Downloads (Split-Path $s2n -Leaf)
$strataDir = Join-Path $Proto 'data\validation-assets\strata'
$tokDir    = Join-Path $Proto 'data\models\strata\tokenizer'
$compactN  = 'Qwen4-35B-A3B-Compact-abliterated.strata'
$pleN      = 'Qwen4-35B-A3B-PLE-Q4.gguf'
$tokNames  = 'chat_template.jinja','generation_config.json','tokenizer.json','tokenizer_config.json'
$mirrorShard2 = Join-Path $Proto 'data\onboarding-clean\iq2-full-mirror\downloads\419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4-Qwen4-35B-A3B-abliterated-UD-IQ2_XS-00002-of-00002.gguf'
function Snap($paths) { $paths | ForEach-Object { $i = Get-Item $_; "{0}|{1}|{2}|{3}" -f $i.FullName, $i.Length, $i.LastWriteTimeUtc.Ticks, $i.Attributes } }
$originals = @($shard1, $shard2, (Join-Path $strataDir $pleN), (Join-Path $strataDir $compactN), $mirrorShard2) + ($tokNames | ForEach-Object { Join-Path $tokDir $_ })
$before = Snap $originals

function ImportOne($root, $path, $expect, $manifest) {
    $o = & $exe cas --root $root import $path --expect-sha256 $expect --manifest $manifest 2>&1
    Write-Host ($o -join "`n")
    if ($LASTEXITCODE -ne 0) { throw "import failed: $path" }
    $line = ($o | Where-Object { $_ -match '^(hardlinked|already-present|COPIED)' } | Select-Object -First 1)
    return ($line -split '\s+')[1]
}

# ---------------------------------------------------------------- 1. import
Section '1a. GGUF shards into the C: store (hardlink, SHA-256 checked against the prototype manifest)'
$h1 = ImportOne $CasC $shard1 $pin1.sha256 'qwen4-35b-a3b/abliterated/ud-q4-k-xl'
$h2 = ImportOne $CasC $shard2 $pin2.sha256 'qwen4-35b-a3b/abliterated/ud-q4-k-xl'

Section '1b. Cross-volume: the same shard into the D: store must be refused, instantly, without reading it'
$t = [Diagnostics.Stopwatch]::StartNew()
Plinth cas --root $CasD import $shard2
Write-Host ("  refused in {0:N2}s" -f $t.Elapsed.TotalSeconds)

Section '1c. Strata assets and the identical IQ2_XS-tier copy of GGUF shard 2 into the D: store'
$pleP   = PinStrata $pleN;     $hPle     = ImportOne $CasD (Join-Path $strataDir $pleN)     $pleP.sha256 'qwen4-35b-a3b/abliterated/strata-compact'
$compP  = PinStrata $compactN; $hCompact = ImportOne $CasD (Join-Path $strataDir $compactN) $compP.sha256 'qwen4-35b-a3b/abliterated/strata-compact'
$hTok = @{}
foreach ($n in $tokNames) {
    $p = PinStrata "tokenizer/$n"
    $hTok[$n] = ImportOne $CasD (Join-Path $tokDir $n) $p.sha256 'qwen4-35b-a3b/abliterated/strata-compact'
}
$hMirror2 = ImportOne $CasD $mirrorShard2 $pin2.sha256 'qwen4-35b-a3b/abliterated/ud-q4-k-xl'

Section '1d. Byte-identical groups among everything imported'
$all = [ordered]@{
    'GGUF shard 1 (C:)'         = @($h1, $pin1.size)
    'GGUF shard 2 (C:)'         = @($h2, $pin2.size)
    'GGUF shard 2 (D:, IQ2_XS mirror copy)' = @($hMirror2, (Get-Item $mirrorShard2).Length)
    'Strata PLE-Q4.gguf'        = @($hPle, $pleP.size)
    'Strata Compact .strata'    = @($hCompact, $compP.size)
}
foreach ($n in $tokNames) { $all["tokenizer/$n"] = @($hTok[$n], (Get-Item (Join-Path $tokDir $n)).Length) }
$all.GetEnumerator() | ForEach-Object { '{0,-42} {1}  {2,14}' -f $_.Key, $_.Value[0], $_.Value[1] }
$groups = $all.GetEnumerator() | Group-Object { $_.Value[0] } | Where-Object Count -gt 1
if ($groups) { foreach ($g in $groups) { "IDENTICAL: " + (($g.Group | % Key) -join '  ==  ') + "  ($($g.Group[0].Value[1]) bytes each)" } } else { 'no identical pairs' }
"GGUF shard 2 == Strata PLE-Q4 ? " + ($(if ($h2 -eq $hPle) { 'YES' } else { "NO (sizes $($pin2.size) vs $($pleP.size), sha $h2 vs $hPle)" }))
$tiers = @($pinned.llama.files | Where-Object { $_.sha256 -eq $pin2.sha256 })
$saved = ($tiers.Count - 1) * [int64]$pin2.size
"Pinned manifest: shard 2 sha256 $($pin2.sha256) is used by $($tiers.Count) UD tiers ($(($tiers | % { ($_.name -split '/')[0] }) -join ', '))."
"A store keeps it once: saves $saved bytes ($([math]::Round($saved/1e9,2)) GB) versus one copy per tier."

Section '1e. Register manifests, materialize, verify a few blobs'
# Manifests are written below (step 2) but registered here so gc keeps the real blobs.
function MF($path,$role,$size,$sha,$shared) { [ordered]@{ path=$path; role=$role; size=[int64]$size; sha256=$sha; shared=$shared } }
$engines = 'llama','strata-gguf','polystrata','basalt'
$mUD = [ordered]@{ schema=1; id='qwen4-35b-a3b/abliterated/ud-q4-k-xl'; family='qwen4-35b-a3b'; variant='abliterated'; name='UD-Q4_K_XL'; engines=$engines
    files=@( (MF $s1n 'weights' $pin1.size $h1 $false), (MF $s2n 'ple' $pin2.size $h2 $true) ) }
$fakeHash = ([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes('plinth hypothetical shard 1')) | ForEach-Object { $_.ToString('x2') }) -join ''   # a valid hash that is not the real shard 1
$mFake = [ordered]@{ schema=1; id='qwen4-35b-a3b/custom/ud-q4-k-xl-variant-b'; family='qwen4-35b-a3b'; variant='custom'; name='UD-Q4_K_XL (hypothetical shard 1)'; engines=$engines
    files=@( (MF $s1n 'weights' $pin1.size $fakeHash $false), (MF $s2n 'ple' $pin2.size $h2 $true) ) }
$strataFiles = @( (MF $compactN 'weights' $compP.size $hCompact $false), (MF $pleN 'ple' $pleP.size $hPle $true) )
foreach ($n in $tokNames) { $strataFiles += ,(MF "tokenizer/$n" 'tokenizer' (Get-Item (Join-Path $tokDir $n)).Length $hTok[$n] $true) }
$mStrata = [ordered]@{ schema=1; id='qwen4-35b-a3b/abliterated/strata-compact'; family='qwen4-35b-a3b'; variant='abliterated'; name='Compact'; engines=@('strata'); files=$strataFiles }
$paths = @{}
foreach ($m in $mUD,$mFake,$mStrata) { $p = Join-Path $work (($m.id -replace '/','__') + '.manifest.json'); $m | ConvertTo-Json -Depth 6 | Set-Content $p -Encoding utf8NoBOM; $paths[$m.id] = $p }

Plinth manifest check $paths[$mUD.id]
Plinth manifest register $paths[$mUD.id] --root $CasC
Plinth manifest register $paths[$mStrata.id] --root $CasD

$mat = Join-Path $CasD 'materialized'
Plinth cas --root $CasD materialize $hTok['tokenizer.json'] (Join-Path $mat 'strata-engine\tokenizer\tokenizer.json')
Plinth cas --root $CasD materialize $hPle (Join-Path $mat 'strata-engine\Qwen4-35B-A3B-PLE-Q4.gguf')
Plinth cas --root $CasD verify $hTok['tokenizer.json']
Plinth cas --root $CasD verify $hTok['tokenizer_config.json']

Section '1f. Fallback copy and gc, on a tiny file (a few hundred bytes of real extra disk)'
$tiny = Join-Path $CasC 'index.json'   # a few hundred bytes on C:, so the D: store has to copy it
Plinth cas --root $CasD import $tiny --allow-copy
Plinth cas --root $CasD gc
Plinth cas --root $CasD gc --delete
Plinth cas --root $CasD gc
Write-Host ("  source still there: " + (Test-Path $tiny))
Plinth cas --root $CasD list
Plinth cas --root $CasC list

# ---------------------------------------------------------------- 2. plan
Section '2. plan(): the UD-Q4_K_XL manifest against the C: store, then a variant that changes only shard 1'
Plinth manifest plan $paths[$mUD.id]    --root $CasC
Plinth manifest plan $paths[$mFake.id]  --root $CasC
Plinth manifest plan $paths[$mStrata.id] --root $CasD
Write-Host "`n(for contrast) the hypothetical variant against an empty store:"
$empty = Join-Path $work 'empty-store'
Plinth manifest plan $paths[$mFake.id] --root $empty

# ------------------------------------------------------------- 3. stamps
Section '3. build stamp for the existing Basalt pack directory'
$key  = 'b325d7da64190c591bddd9106fc9b7f0122783ad4e6afa049f8af06944afb79f'
$pack = Join-Path $Proto "data\derived\basalt\$key"
$ready = Get-Content (Join-Path $pack 'ready.json') -Raw | ConvertFrom-Json
$convDir = Join-Path $Proto 'data\basalt-v070\src'
$sources = @(
    [ordered]@{ role = "weights:$s1n"; sha256 = $h1 },
    [ordered]@{ role = "weights:$s2n"; sha256 = $h2 }
)
$mismatch = @()
foreach ($prop in $ready.identity.converter.PSObject.Properties) {
    $out = & $exe hash (Join-Path $convDir $prop.Name)
    $hh = $out.Split(' ')[0]
    if ($hh -ne $prop.Value) { $mismatch += $prop.Name }
    $sources += [ordered]@{ role = "tool:$($prop.Name)"; sha256 = $hh }
}
"converter files hashed now: $(@($ready.identity.converter.PSObject.Properties).Count); differing from ready.json: $($mismatch.Count) $($mismatch -join ',')"
"shard hashes equal ready.json: " + (($h1 -eq $ready.identity.sources[0].sha256) -and ($h2 -eq $ready.identity.sources[1].sha256))
$commit = ($ready.identity.engine.source -replace '.*head ','')
$inputs = [ordered]@{
    engine_id = 'basalt'; engine_version = "$($ready.identity.engine.version)+$commit"; format_version = 1
    prep_flags = @($ready.identity.flags); sources = $sources
}
$stampDir = Join-Path $work 'basalt-stamp'
$inputsP  = Join-Path $work 'basalt.inputs.json'
$inputs | ConvertTo-Json -Depth 6 | Set-Content $inputsP -Encoding utf8NoBOM
$packFile = Join-Path $pack $ready.pack

Write-Host "`n3a. The prototype pack directory has no build_stamp.json, so it is Missing (read-only check):"
Plinth stamp check --inputs $inputsP --dir $pack
Write-Host "`n3b. Write the stamp into the validation folder (never into the prototype), recording the real pack's size:"
Plinth stamp write --inputs $inputsP --dir $stampDir --artifact $packFile
Get-Content (Join-Path $stampDir 'build_stamp.json') -TotalCount 12
Write-Host "`n3c. Check against the real inputs -> Fresh:"
Plinth stamp check --inputs $inputsP --dir $stampDir

Write-Host "`n3d. Shard 1's hash changed (hypothetical abliterated shard 1) -> Stale, naming shard 1:"
$t1 = Get-Content $inputsP -Raw | ConvertFrom-Json
$t1.sources[0].sha256 = $fakeHash
$t1p = Join-Path $work 'basalt.shard1-changed.inputs.json'; $t1 | ConvertTo-Json -Depth 6 | Set-Content $t1p -Encoding utf8NoBOM
Plinth stamp check --inputs $t1p --dir $stampDir

Write-Host "`n3e. Other input kinds against the same stamp:"
foreach ($case in 'engine_version','prep_flags','format_version','converter') {
    $t2 = Get-Content $inputsP -Raw | ConvertFrom-Json
    switch ($case) {
        'engine_version' { $t2.engine_version = 'v0.7.0+deadbeef' }
        'prep_flags'     { $t2.prep_flags = @($t2.prep_flags | Where-Object { $_ -ne '--no-draft' }) }
        'format_version' { $t2.format_version = 2 }
        'converter'      { ($t2.sources | Where-Object role -eq 'tool:convert.py').sha256 = $fakeHash }
    }
    $p2 = Join-Path $work "basalt.$case-changed.inputs.json"; $t2 | ConvertTo-Json -Depth 6 | Set-Content $p2 -Encoding utf8NoBOM
    Write-Host "  [$case]"; Plinth stamp check --inputs $p2 --dir $stampDir
}

Write-Host ""
"originals unchanged (size, mtime, attributes) after all steps: " + (($before -join "`n") -eq ((Snap $originals) -join "`n"))
"link counts (names per file) of the two 11.5 GB shard-2 originals: C: copy " + @(fsutil hardlink list $shard2).Where({ $_ }).Count + ", D: mirror copy " + @(fsutil hardlink list $mirrorShard2).Where({ $_ }).Count
$exclusive = 0L; $blobs = 0
foreach ($root in $CasC, $CasD) {
    Get-ChildItem (Join-Path $root 'sha256') -Recurse -File | ForEach-Object {
        $blobs++; $names = @(fsutil hardlink list $_.FullName).Where({ $_ }).Count
        if ($names -lt 2) { $exclusive += $_.Length; "  blob with no other link: $($_.Name)" }
    }
}
"blobs in both stores: $blobs; bytes held only by a store (no other hardlink): $exclusive"
# --------------------------------------------------------------- summary
Section 'Summary'
$freeC1 = Free 'C'; $freeD1 = Free 'D'
"wall time: {0:N0} s" -f $clock.Elapsed.TotalSeconds
"free space change (negative = used): C {0:N0} bytes, D {1:N0} bytes (includes unrelated activity)" -f ($freeC1 - $freeC0), ($freeD1 - $freeD0)


