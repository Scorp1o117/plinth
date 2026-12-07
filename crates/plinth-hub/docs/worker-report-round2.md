# plinth-hub: round 2 (end-to-end proof, estimator calibration, early-stop probing)

Model that did this work: claude-sonnet-5.5 (Kiro). Branch `Scorp1o117/plinth-hub`, worktree `<workspace>\plinth-hub`.
Main was merged first (fast-forward to 69f25fb). Test library: `<workspace>\hub-test-library` (`PLINTH_LIBRARY`).
`<workspace>\models` and the prototype folder were not touched; `plinth-runtime` and `plinth-engines` were not edited.

## 1. End-to-end proof (Qwen/Qwen3-0.6B-GGUF, Q8_0, 639,446,688 bytes)

By hand, with the commands as they were before this round:

```powershell
. .\scripts\msvc-env.ps1
$env:PLINTH_LIBRARY = '<workspace>\hub-test-library'
$env:PLINTH_ENGINE_SCAN = '<workspace>\engines-test-library\engines\llama_cpp'   # the already imported b12971 CUDA 12 build
plinth hub probe Qwen/Qwen3-0.6B-GGUF --out hub-test-library\probe-qwen3-0.6b.json       # 8.0 MiB, 6 requests, 11.8 s (full read)
plinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --library $env:PLINTH_LIBRARY  # 163.6 s, sha256 9465e63a...b031 verified, via hf-mirror.com, link count 2
plinth run <library>\models\Qwen\Qwen3-0.6B-GGUF\main\Qwen3-0.6B-Q8_0.gguf --engine llama_cpp --preset balanced
```

Results: ready in 1.1 s with `-c 4096 -np 1 -b 512 -ub 256 -ngl 99 --no-webui`; `/health` ok; the gateway on 127.0.0.1:17870 listed
the alias; non-streaming chat answered in 252 ms ("Hi there!", 88 completion tokens, about 500 tok/s); the first streamed event came after
37 ms; process VRAM 1292 MiB, working set 1116 MiB. Stopped, no `llama-server` left, port free. The engine was imported into the library by
hardlink (0 bytes), nothing was downloaded for it.

With the new subcommand (the model was already in the store, so the download step reports `Skipped`; port 17870 was held by another
worker's desktop prototype, so `--listen` chose 17871):

```powershell
plinth quickstart Qwen/Qwen3-0.6B-GGUF --library <workspace>\hub-test-library --listen 127.0.0.1:17871
```

Probe 38.5 KiB in 3 requests; context 8192 (probe recommends 32768, quickstart caps it); ready in 1.3 s; six checks through the gateway
(OpenAI non-streaming and streaming, Anthropic native and translated, streaming and not) all `ok`, first byte 4 to 332 ms; stopped in 2.2 s,
port free; exit code 0.

Rough edges: see "Quickstart and the rough edges a beginner hits" in `README.md`.

## 2. Calibration

Method, formulas and the per-case table are in `README.md`, section "Calibration". Summary:

| | VRAM error (estimate against per-process GPU memory) |
|---|---|
| 13 small-model cases (4 models, 2 to 4 contexts each) | -0.4% to +0.4% |
| Qwen3-1.7B at 4096 and 16384 (not used for fitting) | +0.3%, +0.2% |
| Qwen4-35B-A3B UD-Q4_K_XL, `--n-cpu-moe 25`, 4096 | -0.7% (compute and CUDA-context errors cancel) |
| RAM (private working set + mapped weights), small models | -8% to +4% |

Disk used by the calibration models (five extra GGUF files, each under 2 GB, so no stop was needed): the library holds 4.41 GB in
`models\` (hardlinks of `store\`, counted once); `engines\` holds 1.45 GB of hardlinks to the existing build (0 new bytes);
`calibration\` 0.8 MB. Qwen4 was run once, short (load 11.6 s).

Old table (before): CUDA context 350 MiB, ubatch 512, host 600 MiB (`measured: false`). New: 230 MiB, 256, 370 MiB, plus compute-buffer
coefficients (`measured: true`). The old RAM figure (base 950 MiB) was compared with Task Manager's working set and was off by -11% to +31%;
the working set is not a stable model-RAM figure (shared DLL and file pages), so the definition changed to private working set + mapped weights.

Scripts: `tools\calibrate.ps1`, `tools\calibrate-compare.ps1` (needs `powershell -ExecutionPolicy Bypass -File`).

## 3. Early-stop probing

```powershell
plinth hub catalog --top 50 --full-headers --concurrency 1 --out hub-test-library\catalog-full.json      # before
plinth hub catalog --top 50 --concurrency 1 --out crates\plinth-hub\data\catalog.json                    # after (quick is the default)
```

`--concurrency 1` makes the per-repository counters exact (they are client-wide); it is also slower, so wall times are not comparable with the
earlier 243 s run.

| | Before (full headers) | After (quick) |
|---|---|---|
| Whole run | 1,081,508,995 bytes (1.01 GiB), 546 requests, 1075 s | 6,969,943 bytes (6.6 MiB), 288 requests, 450 s |
| 49 repositories in both runs: bytes per repository, mean | 18,468,670 | 68,107 |
| ... min / max | 1,201,641 / 50,345,291 | 35,011 / 271,450 |
| ... requests per repository (mean) | 7.9 | 3.3 |
| Repositories rejected (not language models), bytes | about 160 MB | 2.85 MB (largest: audio-cpp/audio.cpp-gguf 1.0 MB) |

One probe, same repository: Qwen3-0.6B 8,395,220 bytes in 6 requests (full) against 39,380 bytes in 3 (quick); gemma-3-1b 8,403,003
against 47,163; Qwen3-1.7B 8,406,652 against 50,812; Qwen4-35B-A3B-abliterated-UD 16,853,207 in 8 against 43,223 in 3.

Quality of the quick result (49 repositories present in both snapshots):

* Architecture, shape (embedding length, heads, vocabulary, KV layout), layer count and trained context are equal in 48 of 49 entries. The exception is
  `peculiar-ragdoll/Tiel-Coder-35B-A3B-GGUF-MTP`: its `nextn_predict_layers` key sits behind the tokenizer table, so quick reports 41 layers
  instead of 40 (about 2.5% too much KV). Keys behind the tokenizer are the known blind spot of the early stop.
* Parameter counts are derived (no tensor infos): median error 2.8%, 90th percentile 11.9%, worst 39.7% (a 512-expert MoE). The weight split between GPU and RAM is approximate: on SC117/Qwen4-35B-A3B-abliterated-UD-GGUF the recommended `--n-cpu-moe`
  is 19 layers (quick) against 23 (full), VRAM 14.9 against 14.6 GiB.
* `has_chat_template` and `general.file_type` are not available (they come after the tokenizer); the quantisation name comes from the file name.
* The starter picks differ in some slots between the two runs (for example 4 GB: medgemma-2-E4B first in quick), partly because the trending
  list changed between the runs and partly because of the parameter estimates. Use `--full-headers` when exact picks matter.
* Two repositories changed sides because the listings moved (`Ternary-Bonsai-2.5-27B-Uncensored` only in the first run, `YuE2` only in the second).
* A speculative-decoding head that declares a block count (GLM-5.3-Flash-Maya's 9 MB `vision` file) was first taken as the model by the quick
  read (751 M parameters, 1 layer). It is now rejected when the file holds fewer than 0.75 bits per weight for the shape.

Unknown architectures (speech, image models) cost 100 to 300 KB instead of up to 33 MiB, which was the largest single cost after the first
quick run (`handy-computer/Qwen3-ASR-1.7B-gguf`: 33.5 MB, now 134 KB).

## Files

`crates/plinth-hub`: `estimate.rs`, `gguf.rs`, `remote.rs`, `probe.rs`, `catalog.rs`, `README.md`, `data/catalog.json`, `tools/calibrate*.ps1`,
`tests/http.rs`. `crates/plinth-cli`: `src/hub.rs` (quickstart, probe and catalog flags), `src/main.rs` (one enum variant),
`src/engines.rs` (smoke test accepts reasoning replies, 128 tokens).

## Risks

* One machine, one GPU, one llama.cpp build (b12971, CUDA 12.4), `-ub 256`. CPU-only, Vulkan, CUDA 13, other drivers and quantised KV are not measured. A first run on another GPU should be compared with the estimate before the table is trusted.
* The Qwen4 compute buffer carries a float32 logits term that is measured but not explained; the near-zero total error there comes from two errors that cancel.
* The shared GPU: another worker's process used 2 to 15 GB of the card during some runs. The per-process counter is reliable; card-wide figures are not.
* Quick mode trades exactness for bytes (see above). The catalog now defaults to it; the committed `catalog.json` was made with it.
* `engines.rs` was edited for the smoke test; that file is outside the two forbidden crates but another worker may touch it.
