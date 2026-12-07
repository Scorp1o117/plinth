# Basalt official Qwen4-35B-A3B pack vs our converted pack

A measurement, not a product change. No Plinth code was changed. Date: 2026-12-07.

Question: how fast is Basalt's official `Qwen4-35B-A3B-NVFP4.basalt` (34.4 GB) next to the pack Plinth converts from the SC117 UD-Q4_K_XL GGUF, on this PC, with the same engine and the same settings?

**Result in one paragraph.** On the same Basalt v0.7.1 build and the same flags, our pack decodes at 0.72 to 0.81 of the official pack's speed (MTP drafter: 188 / 292 / 190 tok/s against 260 / 367 / 246 on conversation / structured / prose; no drafting: 138 / 150 / 144 against 175 / 189 / 178). Its prompt reading is far slower: 0.18 to 0.63 of the official speed at the same drafting setting (1.5K to 6.0K tok/s against 4.3K to 14.8K). The official pack with its default DFlash 2 drafter is the fastest configuration here: 287 / 682 / 239 tok/s decode and 14.8K tok/s at 16K prompt tokens. Speed only. Nothing here compares answer quality.

## Setup (identical for all five runs)

| Item | Value |
|---|---|
| PC | AMD Ryzen 7 9800X3D (8 cores), 31.6 GB RAM (42.1 GB/s read), NVIDIA GeForce RTX 5070 Ti 16 GB (300 W limit), Windows |
| Driver | **621.47**, CUDA driver 13.5. All counted runs use it (the owner updated it from 621.40 after the old driver stopped creating CUDA contexts, see "What went wrong") |
| Engine | Basalt v0.7.1, commit 7f065b409b, CUDA toolkit 13.0.88, the build installed in the library (`engines/basalt/v0.7.1-cuda13`) |
| Plinth | release `plinth.exe` built from origin/main f29a1c3 (`cargo build --release -p plinth-cli`, `CARGO_BUILD_JOBS=4`, 1 min 25 s), used only for our reconversion |
| Official pack | `jesdga/Qwen4-35B-A3B-Basalt`, `Qwen4-35B-A3B-NVFP4.basalt`, 34,384,266,513 bytes, SHA-256 `82d6bdee6ec49ecf56ba38c55265d698d0954070ca8089c368820c14bfdd9371` (matches the Hugging Face page). Has a DFlash 2 drafter and an MTP drafter |
| Our pack | `pack-6972ae648a41bdee`, 38,717,441,500 bytes, converted by Plinth from the SC117 UD-Q4_K_XL GGUF (Q4_K / Q5_K / Q8_0 experts) with the trunk adapter, Q8_0 down experts and the MTP drafter taken from the file's own next-token layer. MTP drafter only, no DFlash 2 |
| Flags (both packs) | `--kv int8 --max-context 16384 --ple-io direct --max-running 1`, plus `--drafter mtp` or `--spec 0` where the row says so. Nothing else: Basalt made its own RAM and expert plan (no resident budget, no `--ram-reserve-mib`) |
| Tool | `basalt-bench` without `--community`, because `--community` refuses `--spec`, `--drafter` and `--kv`. `-t conv,struct,prose -p 1024,4096,16000 -r 3`. One request at a time. The prompts are Basalt's own fixtures (`data/bench`, Qwen family token ids), the same for both packs |
| Repetitions | 3 per row. The tables show the mean and the standard deviation; "cold" is repetition 1 |

The prefill depth is 16000, not 16384: a 16384-token body makes a 16,676-token prompt, which does not fit in a 16,384-token context (`context_overflow`, attempt 1 below). The 16000 body is a 16,286-token prompt. The 1024 and 4096 bodies are 1,069 and 4,191 prompt tokens.

Run rules the owner set for this measurement: no available-RAM floor before a start; start as soon as the previous engine had exited and no `cargo.exe` or `rustc.exe` ran; stop a run only if available RAM stayed under 1.5 GB for 10 seconds. "Available RAM" is Windows' available physical memory (free plus standby cache), sampled every second. No run was stopped.

## Decode speed, tok/s (mean ± standard deviation of 3; cold repetition in brackets)

| Configuration | Conversation | Structured output | Prose |
|---|---:|---:|---:|
| Official, DFlash 2 (default) | 286.6 ± 9.1 (288.5) | 682.4 ± 4.0 (685.4) | 239.3 ± 5.3 (235.0) |
| Official, `--drafter mtp` | 259.9 ± 2.9 (258.7) | 367.4 ± 6.4 (370.1) | 245.9 ± 5.4 (240.2) |
| Official, `--spec 0` | 175.2 ± 1.3 (174.1) | 188.8 ± 0.5 (188.2) | 178.0 ± 1.5 (177.7) |
| Ours, `--drafter mtp` | 188.0 ± 1.6 (186.5) | 292.0 ± 1.8 (289.9) | 190.1 ± 4.4 (189.9) |
| Ours, `--spec 0` | 138.2 ± 1.6 (140.0) | 149.9 ± 0.1 (149.9) | 144.4 ± 1.3 (143.7) |
| Ours / official, MTP | 0.72 | 0.79 | 0.77 |
| Ours / official, `--spec 0` | 0.79 | 0.79 | 0.81 |

Draft acceptance and mean draft length (conversation / structured / prose): official DFlash 2 67% / 94% / 61% and 2.57 / 6.82 / 1.67 tokens; official MTP 71% / 79% / 67% and 1.50 / 2.64 / 1.23; ours MTP 72% / 76% / 65% and 1.42 / 2.82 / 1.16.

## Prompt reading, tok/s (engine figure, mean ± standard deviation of 3; cold in brackets)

| Configuration | ~1K (1,069 tokens) | ~4K (4,191 tokens) | ~16K (16,286 tokens) |
|---|---:|---:|---:|
| Official, DFlash 2 (default) | 4,399 ± 433 (3,902) | 11,451 ± 1,422 (9,884) | 14,776 ± 370 (14,349) |
| Official, `--drafter mtp` | 4,342 ± 398 (3,887) | 10,145 ± 1,457 (8,484) | 12,079 ± 257 (11,784) |
| Official, `--spec 0` | 4,478 ± 474 (3,930) | 12,000 ± 1,689 (10,050) | 14,832 ± 441 (14,324) |
| Ours, `--drafter mtp` | 1,547 ± 116 (1,416) | 3,502 ± 330 (3,121) | 2,163 ± 156 (2,338) |
| Ours, `--spec 0` | 2,834 ± 208 (2,595) | 5,966 ± 429 (5,471) | 3,283 ± 373 (3,700) |
| Ours / official, MTP | 0.36 | 0.35 | 0.18 |
| Ours / official, `--spec 0` | 0.63 | 0.50 | 0.22 |

## Load, memory and placement

Each row is one `basalt-bench` run (load, 3 repetitions of the decode and prompt tests, exit). Memory is sampled once a second.

| Configuration | Weights load / engine ready | Experts in VRAM / RAM / SSD | Peak VRAM in use (nvidia-smi, whole card) | Peak engine RAM (working set / private) | Lowest available RAM | Available RAM at start | Run time |
|---|---:|---|---:|---:|---:|---:|---:|
| Official, DFlash 2 | 9 s / 14 s | 10.5 / 6.4 / 0.0 GiB (16.9 GiB) | 15,403 MiB (+14,673 over 730 before) | 13.5 / 17.8 GB | 3.78 GB | 17.6 GB | 83 s |
| Official, `--drafter mtp` | 9 s / 12 s | 11.0 / 5.8 / 0.0 GiB (16.9 GiB) | 15,327 MiB (+14,617 over 710) | 13.0 / 17.7 GB | 4.21 GB | 17.6 GB | 109 s |
| Official, `--spec 0` | 9 s / 13 s | 11.4 / 5.4 / 0.0 GiB (16.9 GiB) | 15,327 MiB (+14,642 over 685) | 12.3 / 17.6 GB | 5.21 GB | 17.4 GB | 175 s |
| Ours, `--drafter mtp` | 7 s / 11 s | 11.1 / 10.3 / 0.0 GiB (21.4 GiB) | 15,199 MiB (+14,534 over 665) | 15.7 / 17.9 GB | **2.54 GB** | 17.8 GB | 157 s |
| Ours, `--spec 0` | 7 s / 13 s | 11.6 / 9.8 / 0.0 GiB (21.4 GiB) | 15,556 MiB (+14,958 over 598) | 16.2 / 17.9 GB | **2.03 GB** | 19.1 GB | 228 s |

Notes on these figures:

* The lowest available RAM of the whole measurement was 2.03 GB (ours, `--spec 0`), above the 1.5 GB stop line. Our pack keeps 10 GiB of experts in RAM against 5 to 6 GiB for the official one, and its lowest available RAM was 2.0 to 2.5 GB against 3.8 to 5.2 GB for the official pack.
* The official run with DFlash 2 waited twice (2 x 120 s) before its start because another worker's `cargo.exe` was running; the waits are in its monitor summary. They are not in the run time.
* "Peak engine RAM" is the working set and the private bytes of `basalt` and `basalt-bench` together, as Windows reports them. The private figure includes pinned and committed memory that is not all resident, so use the lowest available RAM for how much the PC lost.
* Load times are warm (the pack files were in the Windows file cache). The first start of the official pack after the reboot was cold: weights 15 s, engine ready in 29 s (`logs/attempts/1-depth16384-overflow.bench-progress.log`). Only the official pack was started cold.
* Only 19.6 to 19.9 GiB of the official pack's 34.4 GB are loaded to memory (the n-gram table stays on the SSD with `--ple-io direct`). Ours loads 23.9 to 24.1 GiB.

What the engine said about our pack (`logs/ours-*.bench-progress.log`, `logs/ours-*.engine.log`): "the device-planned MoE tail is off: an expert format the kernels do not cover". The converter said, while converting: "packs converted yourself are significantly slower than the official .basalt files". The official pack gave no such warnings. These messages fit the gap in the tables (Q4_K/Q5_K/Q8_0 experts instead of NVFP4, a drafter rebuilt from the GGUF's own layer), but this measurement does not isolate which part causes how much.

## Our pack's reconversion

`plinth engine prepare <GGUF shard 1> --engine basalt --build v0.7.1 --max-write-bytes 47500000000` (with `PLINTH_MAX_NEW_BYTES` raised to 330 GB for this one command: the library's disk budget file already counted 280.7 GB).

* The pack identity changed (the GGUF content digest joined it), so the pack is rebuilt as `pack-6972ae648a41bdee`. `pack-8788c37729faeec3`, `pack-cec7060d4cd7baea` (the v0.6.2 pack) and the official pack were kept.
* Time: 205.8 s for all 7 steps and checks (every tensor against the GGUF, four split tensors byte by byte). Lowest available RAM during it: 6.33 GB.
* Bytes written: **47,280,260,503** (47.28 GB), equal to the increase of the library's disk budget file. That is the Q8_0 temporary file 6,845,110,068 + the BF16 drafter folder 1,717,692,292 + the pack and its small files 38,717,458,143 (the pack file itself is 38,717,441,500). Both temporary items were deleted after the checks passed.
* The first command with `--max-write-bytes 45000000000` refused at once, before writing anything: the plan needs 47.33 GB, and the plan's own default cap is 47.5 GB. The cap was raised to 47.5 GB with the owner's approval (45 GB was an estimate).
* The new content-digest check did not hash the 36 GB GGUF in this run: both shards' digests were already in `derived/.source-verified.json`, and the log shows no hashing step. So no hashing time exists to report; the whole command, digest check included, took 205.8 s.

## What went wrong on the way (attempts kept in `logs/attempts/`)

0. **CUDA broke on the PC mid-way.** After the conversion, every program that created a CUDA context crashed with `EXCEPTION_ACCESS_VIOLATION` (read from 0x8, inside the NVIDIA driver library): Basalt with both packs, `llama-server --list-devices`, and a Python `cuCtxCreate`. `cuInit`, `cuDeviceGet` and `nvidia-smi` worked, and it failed the same from an Orca terminal. The owner updated the driver from 621.40 to 621.47 and CUDA worked again. All numbers above are from 621.47. Nothing else was changed. Cause on the old driver: not found.
1. **Depth 16384 overflowed the context.** `pp16384` gave `context_overflow (prompt=16676 max_new=32 context=16384)`. The depth was changed to 16000.
2. **Default settings hit the old 3 GB stop line.** The first full official run with the earlier rule (stop under 3 GB) was stopped at 2.97 GB available during the 16K prompt, after the decode and the 1K and 4K tests had finished (conversation 261, structured 684, prose 233 tok/s; 1K 3,859 and 4K 9,376 tok/s).
3. **A set with `--ram-reserve-mib 4096` is superseded.** I first reran everything with that flag to stay above 3 GB. The owner then asked for Basalt's own plan with the same flags for both packs, so all five runs were repeated without it. The superseded logs are in `logs/superseded-ram-reserve-4096/`. They show the same ordering, with our pack slower still because that flag moved 2.1 GiB (MTP run) and 0.8 GiB (`--spec 0` run) of its experts to the SSD (conversation / structured / prose: ours MTP 156 / 269 / 167, ours `--spec 0` 132 / 148 / 141; official DFlash 2 285 / 684 / 229, MTP 254 / 381 / 234, `--spec 0` 174 / 187 / 177; 16K prompt: ours 2,128 and 2,561, official 10,419 / 10,046 / 12,643).

## Limits of this measurement

* One PC, one engine build, one driver. Each row is the mean of 3 repetitions inside one engine start; there is no repeat across starts.
* The decode fixtures sample (temperature 0.6 for conversation and prose), so token counts differ a little between runs; speeds are tokens divided by decode time.
* The two packs differ in expert format, drafter and size at the same time. This does not separate those causes.
* `--ple-io direct` was used for both packs (the model page recommends `ram` on large cards; it would take RAM this PC does not have to spare).
* The 16K prompt row of our pack is slower than its 4K row, which fits its experts streaming from RAM; this was not investigated further.

## Commands (paths shortened: `<library>` is the Plinth library folder, `<official-pack-dir>` is the folder with the official pack)

```powershell
# Official pack download (phase 1): one file, onto D:, the approval raised the size guard for this shell only
$env:PLINTH_MAX_NEW_BYTES = '40000000000'
hf download jesdga/Qwen4-35B-A3B-Basalt Qwen4-35B-A3B-NVFP4.basalt --local-dir <official-pack-dir>
Get-FileHash <official-pack-dir>\Qwen4-35B-A3B-NVFP4.basalt -Algorithm SHA256

# Plinth, built from origin/main f29a1c3
. .\scripts\msvc-env.ps1
$env:CARGO_BUILD_JOBS = '4'
cargo build --release -p plinth-cli

# Our pack's reconversion for Basalt v0.7.1
$env:PLINTH_LIBRARY = '<library>'
$env:PLINTH_MAX_NEW_BYTES = '330000000000'
.\target\release\plinth.exe engine prepare <models>\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf `
    --engine basalt --build v0.7.1 --max-write-bytes 47500000000

# The five benchmark runs ($B = <library>\engines\basalt\v0.7.1-cuda13; $env:PATH starts with $B\runtime)
$base = '-t conv,struct,prose -p 1024,4096,16000 -r 3 --kv int8 --max-context 16384 --ple-io direct --max-running 1 -o json'
# official: <official-pack-dir>\Qwen4-35B-A3B-NVFP4.basalt     ours: <library>\derived\basalt\pack-6972ae648a41bdee\qwen4-35b-a3b-ud-q4-k-xl.basalt
$B\bin\basalt-bench.exe --model OFFICIAL $base                  --logs LOGDIR   # official, DFlash 2 (default)
$B\bin\basalt-bench.exe --model OFFICIAL $base --drafter mtp    --logs LOGDIR   # official, MTP
$B\bin\basalt-bench.exe --model OFFICIAL $base --spec 0         --logs LOGDIR   # official, no drafting
$B\bin\basalt-bench.exe --model OURS     $base --drafter mtp    --logs LOGDIR   # ours, MTP
$B\bin\basalt-bench.exe --model OURS     $base --spec 0         --logs LOGDIR   # ours, no drafting
```

Every run went through `run-monitored.ps1` in this folder, which waits while `cargo` or `rustc` runs, samples available RAM, video memory and the engine's memory every second, and stops the command if available RAM stays under 1.5 GB for 10 s.

## Files

| File | What it is |
|---|---|
| `run-monitored.ps1` | The watcher described above |
| `logs/<run>.results.json` | The `basalt-bench -o json` output: per-repetition values, summary, engine arguments, expert placement, driver |
| `logs/<run>.bench-progress.log` | The bench's progress lines (load time, engine warnings, per-test speeds) |
| `logs/<run>.monitor-summary.json`, `logs/<run>.samples.csv` | Waits, lowest available RAM, peak VRAM and engine RAM; the per-second samples (seconds, available GB, VRAM MiB, working set GB, private GB) |
| `logs/<run>.engine.log` | The engine's own log |
| `logs/convert-ours.*` | The reconversion: plan and result, progress, monitor summary, samples |
| `logs/attempts/`, `logs/superseded-ram-reserve-4096/` | The attempts under "What went wrong" |

`<run>` is `off-dflash2`, `off-mtp`, `off-spec0`, `ours-mtp` or `ours-spec0`. Logs have local folders replaced by `<library>`, `<models>`, `<repo>`, `<bench-raw>` and similar, and the user name removed. The engine's per-window draft logs (0.3 to 0.8 MB each) are not included.
