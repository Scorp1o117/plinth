# Basalt official Qwen4-35B-A3B pack vs our converted pack

A measurement, not a product change. No Plinth code was changed. Date: 2026-12-07. (The section "Round 7" at the end measures a change to Plinth's own conversion: the Q5_K down experts are re-encoded too, so the engine's device-planned MoE tail turns on. "Round 8" makes that a per-model choice and measures all three packs to pick the default.)

Question: how fast is Basalt's official `Qwen4-35B-A3B-NVFP4.basalt` (34.4 GB) next to the pack Plinth converts from the SC117 UD-Q4_K_XL GGUF, on this PC, with the same engine and the same settings?

**Result in one paragraph.** On the same Basalt v0.7.1 build and the same flags, our pack decodes at 0.72 to 0.81 of the official pack's speed (MTP drafter: 188 / 292 / 190 tok/s against 260 / 367 / 246 on conversation / structured / prose; no drafting: 138 / 150 / 144 against 175 / 189 / 178). Its prompt reading is far slower: 0.18 to 0.63 of the official speed at the same drafting setting (1.5K to 6.0K tok/s against 4.3K to 14.8K). The official pack with its default DFlash 2 drafter is the fastest configuration here: 287 / 682 / 239 tok/s decode and 14.8K tok/s at 16K prompt tokens. Speed only. Nothing here compares answer quality.

## Setup (identical for all five runs)

| Item | Value |
|---|---|
| PC | AMD Ryzen 7 9800X3D (8 cores), 31.6 GB RAM (42.1 GB/s read), NVIDIA GeForce RTX 5070 Ti 16 GB (300 W limit), Windows |
| Driver | **621.47**, CUDA driver 13.5. All counted runs use it (the owner updated it from 621.40 after the old driver stopped creating CUDA contexts, see "What went wrong") |
| Engine | Basalt v0.7.1, commit 7f065b409b, CUDA toolkit 13.0.88, the build installed in the library (`engines/basalt/v0.7.1-cuda13`) |
| Plinth | release `plinth.exe` built from origin/main f29a1c3 (`cargo build --release -p plinth-cli`, `CARGO_BUILD_JOBS=4`, 1 min 25 s), used only for our reconversion |
| Official pack | `jesdga/Qwen4-35B-A3B-Basalt`, `Qwen4-35B-A3B-NVFP4.basalt`, 34,384,266,513 bytes, SHA-256 `82d6bdee6ec49ecf56ba38c55265d698d0954070ca8089c368820c14bfdd9371` at measurement time (2026-12-07; later re-uploaded — Plinth now pins `09bc931b…07c0` for this base and `75c5399d…36edf` for the SC117 pack, issue #98). Has a DFlash 2 drafter and an MTP drafter |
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

What the engine said about our pack (`logs/ours-*.bench-progress.log`, `logs/ours-*.engine.log`): "the device-planned MoE tail is off: an expert format the kernels do not cover". The converter said, while converting: "packs converted yourself are significantly slower than the official .basalt files". The official pack gave no such warnings. These messages fit the gap in the tables (Q4_K/Q5_K/Q8_0 experts instead of NVFP4, a drafter rebuilt from the GGUF's own layer), but this measurement does not isolate which part causes how much. That warning was about the pack of this measurement; the pack Plinth makes now has the tail on, see "Round 7" below, which also measures what re-encoding the Q5_K downs costs.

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

## Round 7: the Q5_K down experts re-encoded too, so the device-planned MoE tail turns on (2026-12-07)

**Why the tail was off, read from the pinned v0.7.1 source (commit 7f065b409b).** The device-planned MoE tail is set up by `Verifier::dm_init` (`src/models/qwen4exp/decode/verify/expert_resources.cpp:89-95`): it is switched off, with the warning this README quoted above, when any layer fails `dec_moe_layer_ok`. That check (`src/models/qwen4exp/kernels/dec_moe_host.cuh:254-295`) needs the layer's (gate/up, down) pair in `DM_PAIRS` and the down type in `DM_D_FMTS` (`src/models/qwen4exp/kernels/dec_moe.cuh:1065-1073`): IQ4_NL 20, Q2_0 42, NVFP4 40, Q5_1 7, Q5_0 6 and Q8_0 8. Our pack's down types were Q5_K 13 (layers 0-15) and Q6_K 14 (layers 16-39), neither of which is in that list. **Q5_K gate/up is covered** (`DM_GU_FMTS` has 13, with the pair `(13, 8)` = Q5_K gate/up and Q8_0 down), so the gate/up experts of layers 24-39 needed nothing; only the down tensors did. The next-token block (`blk.40`, Q5_K/Q5_K/Q5_K) is hidden from the pack by the trunk adapter, and the step leaves it alone.

**The step.** `crates/plinth-engines/src/basalt/requant.rs` now re-encodes the down tensor of every layer whose down type `DM_D_FMTS` does not read, decided per tensor from the GGUF header (not by layer number): the 16 Q5_K downs of layers 0-15 next to the 24 Q6_K downs of layers 16-39, 40 tensors, all as Q8_0. Both encoders are implemented bit for bit after the pinned ggml reference (`src/kernels/cpu/ggml/ggml_quants.c`: `dequantize_row_q5_K`, `dequantize_row_q6_K`, `quantize_row_q8_0_ref`, `quantize_row_q5_1_ref`); the Q5_K dequantizer is cross-checked against the official converter's own `ggufq.dequantize`, and `requant_fixture.txt` holds six real Q5_K blocks, their ggml floats and both encoders' bytes. The Q8_0 encoder is the one the earlier pack already used. Which format a tensor gets follows the pair table: Q8_0 (the chosen one) when the layer's gate/up has a pair for it, else Q5_1.

**Q5_1 or Q8_0: measured on all 16 real L0-L15 tensors** (4.3 G values; `q5k-requant/measure.py`, its output in `q5k-requant/measure.out` and per tensor in `measure.json`). Relative RMS error = sqrt(sum of squared error / sum of squared value), the error being what the engine reads back from the quantized bytes:

| Encoding | Bytes for the 16 tensors | Pack growth | Relative RMS error | Worst error, as a share of the bound |
|---|---:|---:|---:|---:|
| Q5_K (in the file) | 2,952,790,016 | — | — | — |
| Q8_0 | 4,563,402,752 | +1.61 GB | **0.5567 %** | 1.0000 of `0.5 d + 127·abs(d - f16(d))` |
| Q5_1 | 3,221,225,472 | +0.27 GB | **2.6333 %** | 1.0000 of `0.5 d + 31·abs(d - f16(d)) + abs(min - f16(min))` |

Q5_1's error is **4.64 times** Q8_0's (per layer 4.6 to 4.9), more than twice, so the step wrote Q8_0 at the time (then one fixed constant, `DOWN_ENCODING`; Round 8 makes it a per-model choice, `DownChoice`) and the Q5_1 encoder stays implemented and tested. For context: layer 16's Q6_K downs as Q8_0 are 0.5342 %; over all 40 tensors the step reported 335,544,320 blocks, worst error 0.5602 of a Q8_0 step, 1.0000197 of the per-value bound, relative RMS 0.542 %.

**The conversion** (`logs/q5k/convert-q5k.*`): `plinth engine prepare <shard 1> --engine basalt --build v0.7.1` with the release CLI from this branch (commit `ce127c9`), `PLINTH_MAX_NEW_BYTES` raised to 383 GB for that one command only (the library's budget ledger already counted 328.0 GB and the plan needs 53.5 GB). The plan: 53.5 GB (exact, the files are the verified set), write cap 53.6 GB, 7 steps, pack identity `pack-b1547bca0ce8a415` (fingerprint `b1547bca0ce8a415…`) — the step's identity changed, so the old packs are stale, as expected. Prepared in 234.4 s (250.9 s wall by the watcher), exit 0, 53.45 GB written (the ledger's own delta: 11.41 GB re-encoding side file + 1.72 GB drafter folder + 40.33 GB pack and its small files; both temporary items deleted after the checks), lowest available RAM 5.35 GB during it.

The pack is **40,328,054,236 bytes**, against 38,717,441,500 for the previous one (`pack-6972ae648a41bdee`): +1,610,612,736 bytes, exactly the difference between the 16 Q5_K downs (2.95 GB) and their Q8_0 copies (4.56 GB). Its expert section is 22.9 GiB against 21.4 GiB — the number that matters below.

**The tail is on.** The engine's own log of every new run (`logs/q5k/bench-ours-q5k-*/engine.log`) says:

```
basalt generate: experts Q4_K/Q8_0, layers 0-23: decode device-planned tail + grouped kernels, prefill MMQ, CPU tier dot
basalt generate: experts Q5_K/Q8_0, layers 24-39: decode device-planned tail + grouped kernels, prefill MMQ, CPU tier dot
basalt verify: the MoE tail planned on the device
```

and the words "the device-planned MoE tail is off" are in none of their logs. `verify_split.py` also warns now when a pack's down type is outside `DM_D_FMTS` (the verify rule's id changed with it, so an older pack is checked again with its body kept).

**The benchmark** (same flags as above: `--kv int8 --max-context 16384 --ple-io direct --max-running 1`, `-t conv,struct,prose -p 1024,4096,16000 -r 3`, no `--community`, through `run-monitored.ps1`; logs in `logs/q5k/`). The old rows are the ones above. `new MTP` started with 15.0 GB available, `new spec 0` with 16.7 GB; the old rows started with 17.8 and 19.1 GB.

| Configuration | Decode conv / struct / prose, tok/s | Prompt 1K / 4K / 16K, tok/s | Experts VRAM / RAM / SSD (all) | Available RAM at start → lowest | Run time |
|---|---:|---:|---|---:|---:|
| Old pack, `--drafter mtp` (tail off) | 188.0 / 292.0 / 190.1 | 1,547 / 3,502 / 2,163 | 11.1 / 10.3 / 0.0 GiB (21.4) | 17.8 → 2.54 GB | 157 s |
| New pack, `--drafter mtp` (tail on) | **63.2 / 135.5 / 96.4** | **527 / 1,477 / 1,606** | 7.5 / 3.6 / 11.8 GiB (22.9) | 15.0 → 2.85 GB | 317 s |
| Old pack, `--spec 0` (tail off) | 138.2 / 149.9 / 144.4 | 2,834 / 5,966 / 3,283 | 11.6 / 9.8 / 0.0 GiB (21.4) | 19.1 → 2.03 GB | 228 s |
| New pack, `--spec 0` (tail on) | **116.1 / 149.3 / 129.6** | **823 / 1,438 / 1,829** | 10.9 / 8.0 / 4.0 GiB (22.9) | 16.7 → 2.59 GB | 256 s |
| New pack, `--drafter mtp`, more free RAM (tail on; **stopped**) | 161.0 / 271.5 / 181.5 and 157.8 / 270.1 / 166.4 (two repetitions) | 1,049 / 2,119 / 1,981 | 11.15 GiB pinned in RAM, nothing on the SSD (its plan) | 18.0 → **0.60 GB** | stopped at 132 s |

The run with more free RAM is the interesting one. With 18.0 GB available the engine's plan fitted the whole complement (12.08 GiB resident, 11.15 GiB pinned in RAM), loaded 23.9 GiB, and left the PC with 0.60 GB available: the watcher stopped it after 10 s under 1.5 GB, in the middle of the third repetition. What it finished decodes at 161 / 272 / 182 tok/s — 0.84 to 0.96 of the old pack — with the tail on and every expert resident. Its log is `logs/q5k/attempts/1-mtp-at-18gb-stopped.*`.

**What this says.** The re-encoding does exactly what it was meant to do: the device-planned MoE tail is planned on the device for every layer, and the warning is gone. But on this 32 GB PC it does not make the pack faster: the 16 Q5_K downs grow from 6.56 to 8.5 bits per weight, the expert section grows by 1.5 GiB (21.4 → 22.9), and each expert is about 7 % bigger, so the VRAM cache holds fewer of them (4,843 slots in 10.8 GiB against 5,336 in 11.1 GiB). With 15 to 17 GB free the pack no longer fits, so 4 to 12 GiB of experts are read from the SSD and decode falls to 0.34-0.51 (MTP) or 0.84-1.00 (spec 0) of the old pack; with 18 GB free it fits, but the engine's own RAM plan leaves the machine at 0.60 GB available, and decode is still 0.84-0.96 of the old pack. Prompt reading does not benefit at all (0.24-0.74 of the old pack here, and the old pack was already 0.18-0.63 of the official one): that needs the all-NVFP4 W4A4 path, which only the native pack has. This is what the native `Qwen4-35B-A3B-NVFP4.basalt` is for — 16.9 GiB of experts, all of it fitting here — and it is why a GGUF on Basalt is offered as a compatibility route with the notice Plinth now shows. The other encoding of the two was one constant away (`DownEncoding::Q5_1`): it keeps the pack at 39.0 GB (+0.27 GB instead of +1.61 GB) at 4.64 times the added error. The twice-the-error rule above chose Q8_0 here; Round 8 makes the choice per model and measures all three.

## Round 8: the Q5_K downs as a per-model choice, and why the default leaves them as they are (2026-12-07)

**The question.** Round 7 showed that turning the device-planned MoE tail on (the 16 Q5_K downs of layers 0-15 re-encoded as Q8_0) makes this PC slower: the expert section no longer fits. This round adds the third answer, leave them as the file has them, makes the choice a setting of the model, and picks the default by speed: Q5_1 becomes the default only if it is faster than the old pack on decode and not slower on the 16K prompt read; otherwise the old behaviour stays the default and both encoders sit behind the setting, off.

**The four packs of the same file.** The choice is part of the pack identity (with the step's code and the two tables), so every choice makes its own folder, and all of them coexist in the library.

| Pack folder | Q5_K downs | Pack bytes | Against the old pack | MoE tail |
|---|---|---:|---:|---|
| `pack-6972ae648a41bdee` (Round 6, kept) | left as they are | 38,717,441,500 | — | off for layers 0-15 |
| `pack-dd083698611b6933` (**the new default**) | left as they are | 38,717,441,500 | ±0 | off for layers 0-15 |
| `pack-3bdc036f1cd33d85` (new) | Q5_1 | 38,985,876,956 | +0.27 GB | on for every layer |
| `pack-b1547bca0ce8a415` (Round 7, kept) | Q8_0 | 40,328,054,236 | +1.61 GB | on for every layer |

The default pack has the **same SHA-256 as the old one**, `62b1c226d3c9762b08d3ec01004db8dfe9807eace4c9e982fdaf7bfcbe244193`, so a model that says nothing gets exactly the bytes it got before this choice existed; only the folder name changes, because the step's code and the choice are in the identity (the old folder is reported stale and its checks are run again, as in Round 7).

**The two conversions** (`logs/q5-1/`, `logs/default/`), both through the normal `plinth engine prepare`, both exit 0, both with the write cap the owner's rule gives (the plan's own need plus 1 GB, on top of what the library's ledger already counted):

| Run | Plan (exact) | Ledger before → cap | Written | Time | Lowest available RAM |
|---|---:|---:|---:|---:|---:|
| Q5_1 pack | 50,823,049,575 | 381,458,504,293 → 439,518,271,781 | 50,770,011,916 | 208.3 s (224.7 s wall) | 6.13 GB |
| Default pack | 47,333,388,647 | 432,228,476,209 → 480,600,000,000 | 47,280,308,747 | 196.8 s wall | 5.28 GB |

The Q5_1 side file is 10,066,341,817 bytes (3.2 GB as Q5_1 + 6.8 GB as Q8_0 for the Q6_K downs, which no choice can leave), the default one 6,845,111,620; the BF16 drafter folder is 1,717,692,660 in both and is deleted after the checks, as are the side files. The model's choice lives in the `plinth.model.json` next to the GGUF, so the two shards were hardlinked into `<library>\models\local\sc117\main` and the settings file written there (the folder the PC's model lives in is read only for this work; the links take no space and were removed afterwards).

**The benchmarks** (same flags as every other row here: `--kv int8 --max-context 16384 --ple-io direct --max-running 1`, `-t conv,struct,prose -p 1024,4096,16000 -r 3`, no `--community`, through `run-monitored.ps1`; the Q5_1 logs are in `logs/q5-1/`). The old and Q8_0 rows are the ones in "Round 7".

| Configuration | Decode conv / struct / prose, tok/s | Prompt 1K / 4K / 16K, tok/s | Expert cache (slots) / RAM / from the SSD | Available RAM at start → lowest | Run time |
|---|---:|---:|---|---:|---:|
| Old pack, `--drafter mtp` (tail off) | 188.0 / 292.0 / 190.1 | 1,547 / 3,502 / 2,163 | 11,338 MiB (5,336) / 11,631 MiB / none | 17.8 → 2.54 GB | 157 s |
| Q5_1 pack, `--drafter mtp` (tail on) | **101.0 / 226.1 / 139.6** | **640 / 1,180 / 1,934** | 9,881 MiB (4,588) / 6,215 MiB / 3,127 experts, 6,831 MiB | 15.3 → 2.92 GB | 220 s |
| Q8_0 pack, `--drafter mtp` (tail on) | 63.2 / 135.5 / 96.4 | 527 / 1,477 / 1,606 | 7,582 MiB (3,314) / 4,545 MiB / 5,296 experts, 12,130 MiB | 15.0 → 2.85 GB | 317 s |
| Old pack, `--spec 0` (tail off) | 138.2 / 149.9 / 144.4 | 2,834 / 5,966 / 3,283 | 11,792 MiB (5,555) / 12,994 MiB / none | 19.1 → 2.03 GB | 228 s |
| Q5_1 pack, `--spec 0` (tail on) | **104.3 / 145.5 / 125.3** | **744 / 1,487 / 1,810** | 10,230 MiB (4,750) / 7,595 MiB / 2,359 experts, 5,151 MiB | 15.8 → 2.06 GB | 275 s |
| Q8_0 pack, `--spec 0` (tail on) | 116.1 / 149.3 / 129.6 | 823 / 1,438 / 1,829 | 11,063 MiB (4,843) / 9,096 MiB / 1,787 experts, 4,096 MiB | 16.7 → 2.59 GB | 256 s |

The Q5_1 rows are means of 3 with these standard deviations: decode 9.8 / 9.5 / 6.9 (MTP) and 9.7 / 4.8 / 4.9 (`--spec 0`); prompt 23.7 / 67.6 / 400.6 and 21.4 / 138.4 / 75.6.

**The tail is on** in both Q5_1 runs; the engine's own lines are kept in `logs/q5-1/engine-lines.txt`:

```
basalt generate: experts Q4_K/Q5_1, layers 0-15: decode device-planned tail + grouped kernels, prefill MMQ, CPU tier dot
basalt generate: experts Q4_K/Q8_0, layers 16-23: decode device-planned tail + grouped kernels, prefill MMQ, CPU tier dot
basalt generate: experts Q5_K/Q8_0, layers 24-39: decode device-planned tail + grouped kernels, prefill MMQ, CPU tier dot
basalt verify: the MoE tail planned on the device
```

and the words "the device-planned MoE tail is off" are in neither log.

**The choice: leave them as they are.** Q5_1 decodes at 0.54 / 0.77 / 0.73 of the old pack (101.0 / 226.1 / 139.6 against 188.0 / 292.0 / 190.1) and reads the 16K prompt at 0.89 (MTP) and 0.55 (`--spec 0`) of it, so it is not faster on decode and it is slower on the prompt: by the rule above the default stays `AsIs` and the encoders are only reached by a model's own setting, off by default. The reason is the same one Round 7 found, in smaller measure: the expert cache holds 4,588 instead of 5,336 experts, 6.2 instead of 11.6 GiB stay in RAM, and 3,127 experts (6.7 GiB) are read from the SSD while generating. The Q5_1 pack is much better than the Q8_0 one with the drafter (101/226/140 against 63/136/96, 1,934 against 1,606 at the 16K prompt) and about equal without it (104/146/125 against 116/149/130, 1,810 against 1,829), so it is the one a model should ask for if it wants the tail; Q8_0 stays for the least error, +1.61 GB.

**The setting.** A model puts `"basalt_down_experts": "q5_1"` (or `"q8_0"`, or `"as_is"`) in its own `plinth.model.json` next to its GGUF; absent means `as_is`. It only decides what happens to the Q5_K downs: the Q6_K downs are always Q8_0, because the engine refuses to start a pack that has them as Q6_K, and a layer whose gate/up has no pair for Q5_1 gets Q8_0 even when the setting asks for Q5_1. The setting never decides whether a model runs: a file that cannot be read, or a value the step does not know, is the default. Both encoders are implemented bit for bit after ggml and the error measurement on all 16 real down tensors is in `q5k-requant/` (Q5_1 adds 2.6333 % relative RMS error against Q8_0's 0.5567 %, 4.64 times, for 0.27 GB instead of 1.61 GB).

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

Round 7 (the Q5_K downs re-encoded too; Plinth from this branch):

```powershell
# The conversion: the plan needs 53.5 GB and the library's ledger already counted 328.0 GB, so the guard was raised for this
# one command; the write cap is the plan's own estimate (53.6 GB), nothing else was passed.
$env:PLINTH_LIBRARY = '<library>'
$env:PLINTH_MAX_NEW_BYTES = '383000000000'
.\target\release\plinth.exe engine prepare <models>\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf `
    --engine basalt --build v0.7.1

# The two completed runs and the one the RAM rule stopped ($base as above, both models = the new pack)
$P = '<library>\derived\basalt\pack-b1547bca0ce8a415\qwen4-35b-a3b-ud-q4-k-xl.basalt'
$B\bin\basalt-bench.exe --model $P $base --drafter mtp --logs logs\q5k\bench-ours-q5k-mtp
$B\bin\basalt-bench.exe --model $P $base --spec 0      --logs logs\q5k\bench-ours-q5k-spec0
run-monitored.ps1 -Exe "$B\bin\basalt-bench.exe" -Tag ours-q5k-mtp -OutDir logs\q5k -StopAvailGB 1.5 -StopHoldSec 10 `
    -ArgLine "--model $P $base --drafter mtp --logs logs\q5k\bench-ours-q5k-mtp"
```

Round 8 (the choice; Plinth from this branch). The model's shards are hardlinked into the library first, because the setting is read from the `plinth.model.json` next to the GGUF and the folder the PC's model lives in was not written:

```powershell
$env:PLINTH_LIBRARY = '<library>'
$M = '<library>\models\local\sc117\main'
New-Item -ItemType Directory -Force $M | Out-Null
New-Item -ItemType HardLink -Path "$M\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf" -Target '<models>\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf'
New-Item -ItemType HardLink -Path "$M\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf" -Target '<models>\SC117\Qwen4-35B-A3B-abliterated-UD-GGUF\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf'
Set-Content "$M\plinth.model.json" '{"schema":1,"models":{"Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf":{"basalt_down_experts":"q5_1"}}}'

# The Q5_1 pack: ledger 381.46 GB + plan 50.82 GB + 1 GB
$env:PLINTH_MAX_NEW_BYTES = '439518271781'
.\target\release\plinth.exe engine prepare "$M\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf" --engine basalt --build v0.7.1

# The two benchmarks, $P = <library>\derived\basalt\pack-3bdc036f1cd33d85\qwen4-35b-a3b-ud-q4-k-xl.basalt ($base and $B as above)
$B\bin\basalt-bench.exe --model $P $base --drafter mtp --logs logs\q5-1\bench-q5-1-mtp
$B\bin\basalt-bench.exe --model $P $base --spec 0      --logs logs\q5-1\bench-q5-1-spec0

# The default pack: the settings file removed, ledger 432.23 GB + plan 47.33 GB + 1 GB
Remove-Item "$M\plinth.model.json"
$env:PLINTH_MAX_NEW_BYTES = '480600000000'
.\target\release\plinth.exe engine prepare "$M\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf" --engine basalt --build v0.7.1
```

Every run went through `run-monitored.ps1` in this folder, which waits while `cargo` or `rustc` runs, samples available RAM, video memory and the engine's memory every second, and stops the command if available RAM stays under 1.5 GB for 10 s.

## Files

| File | What it is |
|---|---|
| `run-monitored.ps1` | The watcher described above |
| `logs/<run>.results.json` | The `basalt-bench -o json` output: per-repetition values, summary, engine arguments, expert placement, driver |
| `logs/<run>.monitor-summary.json`, `logs/<run>.samples.csv` | Waits, lowest available RAM, peak VRAM and engine RAM; the per-second samples (seconds, available GB, VRAM MiB, working set GB, private GB) |
| `logs/convert-ours.*` | The reconversion: plan and result, progress, monitor summary, samples |
| `logs/attempts/`, `logs/superseded-ram-reserve-4096/` | The attempts under "What went wrong" |
| `logs/q5k/convert-q5k.*` | Round 7's conversion: the plan and result, progress, monitor summary, samples |
| `logs/q5k/ours-q5k-mtp.*`, `logs/q5k/ours-q5k-spec0.*` | Round 7's two completed runs: monitor summary and samples (the engine's lines are quoted in that section) |
| `logs/q5k/attempts/1-mtp-at-18gb-stopped.*` | The run the RAM rule stopped (0.60 GB available after 2 of 3 repetitions), with its engine log |
| `q5k-requant/measure.py`, `measure.out`, `measure.json` | The Q5_1/Q8_0 error and size measurement on all 16 real L0-15 down tensors |
| `logs/q5-1/convert-q5-1.*` | Round 8's Q5_1 conversion: the plan and result JSON, monitor summary, samples |
| `logs/q5-1/ours-q5-1-mtp.*`, `logs/q5-1/ours-q5-1-spec0.*` | Round 8's two runs on the Q5_1 pack: monitor summary and samples |
| `logs/q5-1/engine-lines.txt` | The engine's own lines of those two runs (the tail, the expert cache) |
| `logs/default/convert-default.*` | Round 8's conversion with no setting: the default pack (the plan and result, monitor summary, samples) |

`<run>` is `off-dflash2`, `off-mtp`, `off-spec0`, `ours-mtp` or `ours-spec0`. The engine's and the bench's own logs are not kept (they name this PC's folders); the lines quoted in this document are from them. Logs have local folders replaced by `<library>`, `<models>`, `<repo>`, `<bench-raw>` and similar, and the user name removed. The engine's per-window draft logs (0.3 to 0.8 MB each) are not included.
