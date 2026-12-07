# plinth-hub: worker report (2026-12-06)

Model that did this work: claude-sonnet-5.5 (Kiro). Branch `Scorp1o117/plinth-hub`, worktree `<workspace>\plinth-hub`.

## What works (commands run, results)

```powershell
. .\scripts\msvc-env.ps1
cargo test -p plinth-hub          # 56 unit tests + 11 HTTP tests pass, 1 live test ignored
cargo test --workspace            # all green
cargo build -p plinth-cli
.\target\debug\plinth.exe hub probe <repo> --out x.json
.\target\debug\plinth.exe hub catalog --top 50 --out crates\plinth-hub\data\catalog.json
.\target\debug\plinth.exe hub starters crates\plinth-hub\data\catalog.json --vram-gib 8 --ram-gib 16
```

### Live probes (PC: RTX 5070 Ti 16 GB, cc 12.0; hardware detected; llama.cpp pin b12971)

Bytes are response bodies only (no weights). "Read" is for the whole probe: file list, model info, headers, shard tensor tables.

| Repository | Architecture | llama.cpp verdict | Recommended variant and plan on this PC | Read | Requests |
|---|---|---|---|---|---|
| SC117/Qwen4-35B-A3B-abliterated-UD-GGUF | qwen4exp (MoE 256x, hybrid, split) | runnable with offload; **verified** for UD-Q4_K_XL (`--variant UD-Q4_K_XL`: llama.cpp, Strata, PolyStrata, Basalt all `[verified]`) | UD-Q5_K_XL by default: experts of 24/41 layers in RAM, ctx 16384, VRAM 14.7 GiB, RAM 27.4 GiB. UD-Q4_K_XL: 20/41 layers, VRAM 14.8 GiB, RAM 20.8 GiB | 16.1 MiB | 8 |
| unsloth/Qwen4-35B-A3B-GGUF | qwen4exp | runnable with offload | UD-Q5_K_M, experts of 24/41 layers in RAM, ctx 16384, VRAM 14.4 GiB, RAM 26.8 GiB | 16.1 MiB | 8 |
| unsloth/Qwen3.8-27B-GGUF | qwen35 (hybrid, recurrent state) | runnable | UD-IQ4_XS, full GPU, ctx 8192, VRAM 14.3 GiB | 16.0 MiB | 7 |
| unsloth/gemma-4-26B-A4B-it-GGUF | gemma4 (MoE 128x, sliding window) | runnable | UD-IQ4_NL, full GPU, ctx 32768, VRAM 14.8 GiB | 16.0 MiB | 7 |
| unsloth/gemma-3-270m-it-GGUF | gemma3 | runnable | Q6_K, full GPU, ctx 32768, VRAM 1.2 GiB | 8.0 MiB | 7 |
| bartowski/Llama-3.2-3B-Instruct-GGUF | llama | runnable | Q6_K, full GPU, ctx 32768, VRAM 6.6 GiB | 8.0 MiB | 6 |
| ggml-org/gpt-oss-20b-GGUF | gpt-oss (MoE 32x) | runnable | MXFP4, full GPU, ctx 32768, VRAM 12.2 GiB (eagle3 draft heads in the repo are not offered as variants) | 16.0 MiB | 7 |
| Qwen/Qwen3-VL-8B-Instruct-GGUF | qwen3vl (+ mmproj) | runnable | Q8_0, full GPU, ctx 32768, VRAM 12.7 GiB | 8.0 MiB | 6 |
| Qwen/Qwen4-35B-A3B (safetensors only) | qwen4_moe (HF) -> qwen4exp | needs conversion; 16 of 33 shard headers read, 105.8 GiB, GGUF repos of it found by quantized-variant discovery | if converted: 17/40 layers on GPU at ctx 16384 | 1.2 MiB | 22 |
| SC117/Qwen4-35B-A3B-abliterated-Strata | native packs | Strata runnable [verified] (Compact pack, SHA-256 matched) | Strata only | 2.0 MiB | 4 |
| ISTA-DASLab/DeepSeek-V4.1-Flash-1017-GSQ-RCO-GGUF | (companion table only complete file) | unsupported (files): all 3 split variants miss shard 6 | none | 1.0 MiB | 3 |
| audio-cpp/audio.cpp-gguf | audiocpp | unsupported (architecture unknown to b12971) | none | 1.9 MiB | 8 |

Total for these 12 probes: about 110 MiB. Each probe takes 5 to 15 s, a few up to 37 s, served mostly by hf-mirror.com.
The 16 MiB figure is the largest GGUF window (1, 2, 4, 8, 16 MiB; only new bytes are requested each time): the Qwen4 and
Gemma 4 headers are 6.5 to 11 MB because of the tokenizer tables, and doubling overshoots.

### Catalog

`plinth hub catalog --top 50` (committed as `crates/plinth-hub/data/catalog.json`, 220 KB, dated 2026-12-06, b12971):
75 repositories listed (trending and downloads merged alternately), 50 usable GGUF chat repositories kept,
20 skipped (17 not chat GGUF: audio, TTS, image, LoRA, native packs, incomplete; 3 gated and answered 401 without a token).
**Total read: 1,097,249,818 bytes (1.02 GiB) in 552 requests, 8 failed attempts**, 243 s. Starters per tier (3 each) are in the file; e.g.

* 4 GB: gemma-4-E2B-it-Artemis Q3_K_M, ZeroApp-2B q8_0, VisionPsy2-850M q8_0
* 8 GB: gemma-4-12b-it Q3_K_S, Ornith-1.5-9B Q5_K_M, Qwen3.5-9B-based Q5_K_M
* 16 GB: Tiel-Coder-35B-A3B UD-IQ3_S, Qwen3.6-35B-A3B UD-IQ3_S, Qwen3.8-27B UD-IQ4_XS
* 24 GB: Qwen4-35B-A3B UD-Q4_K_S, SC117 UD-IQ4_XS, MXFP4 build

## Estimated vs measured

* Exact (from tensor tables, not estimated): file sizes per quantisation, parameter counts (56.4B for the GGUF of Qwen4-35B-A3B; the safetensors headers give 56.8B), the split between RAM-only tables (11.5 GB per-layer embedding of the SC117 files) and per-layer weights.
* Formulas, **not measured**: KV cache, compute buffers, overhead table, usable VRAM/RAM margins, offload class and recommended context. I did not load any model in this task and found no buffer sizes in the prototype logs (searched for "KV buffer size", "model buffer size", "compute buffer size"), so there is nothing to compare them with. The overhead table carries `measured: false` entries.
* The verified UD-Q4_K_XL plan (20 of 41 expert layers in RAM at 16k context, VRAM 14.8 GiB of 16) is plausible against the prototype's successful runs on this 16 GB card, but I did not compare numbers.

## Deviations from ADR 0002

Listed in the crate README (section "Deviations from ADR 0002"): `filter=gguf` instead of `library=gguf`; tensor tables of the other shards are also read; token only to huggingface.co; the 308 redirect of hf-mirror.com; overhead table not measured; recommendation penalty for sub-3.5-bit files and stubs; draft heads and companion tables are not variants. Pin: b12971, the same build as the prototype.

## Disk used

`target/` 3.3 GiB (Rust build), `target/tmp` 0.4 MiB, committed data 230 KB. No weights downloaded. D: has 1,632 GiB free. Nothing outside the worktree was touched (`models` and `local-inference-manager` only read).

## Open risks

* Overhead and KV numbers are formulas; they need calibration against real runs (ask the engines worker for buffer sizes from llama.cpp logs and Strata).
* The pinned architecture list is as old as b12971; models newer than it are reported unsupported until the pin moves. The same holds for HF `model_type` to GGUF architecture aliases (one alias table, `qwen4_moe` -> `qwen4exp` added).
* Gated repositories (3 of 75 in the catalog) cannot be probed without a token; without one they are skipped, with a message.
* The catalog probe reads about 1 GiB; a bigger `--top` scales linearly. The tokenizer tables dominate (6 to 11 MB per repository).
* Mirror behaviour: hf-mirror.com lags or redirects; the fallback and the 60 s endpoint cool-down handle that, but a long mirror outage adds one connect timeout per probe start.
* `plinth-cli` edits are `src/hub.rs` (new) plus 3 lines in `main.rs` and 2 dependency lines; merge conflicts are possible if another worker edits the same lines.
